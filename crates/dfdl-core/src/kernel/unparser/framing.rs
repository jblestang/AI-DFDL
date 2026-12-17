//! Framing, delimiters, padding, and alignment logic for DFDL unparser.
//!
//! Normative reference: [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::bitstream::BitWriter;
use crate::io::traits::{ByteOrder, ByteSink};
use crate::schema::semantic::{DelimiterKind, ExprOrigin, SemanticSchema, SemanticTerm};
use super::{value_into_string, UnparserEngine};

/// Core `dfdl:fillByte` resolution shared by unit test helpers.
#[cfg(test)]
pub(crate) fn fill_byte_value_core(
    fill_byte_defined: bool,
    fill_byte: u8,
    fill_byte_raw: Option<&str>,
    has_dynamic_encoding: bool,
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<u64> {
    if fill_byte_defined {
        if let Some(raw) = fill_byte_raw {
            let is_raw =
                raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
            if !is_raw && !has_dynamic_encoding {
                let decoded =
                    crate::expr::properties::entities::decode_dfdl_character_entities(raw);
                if let Some(unmapped) = crate::encoding::find_unmappable_char(&decoded, encoding) {
                    let msg = alloc::format!(
                        "Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
                        unmapped,
                        encoding.as_str()
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
        Ok(u64::from(fill_byte))
    } else {
        Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property fillByte is not defined.",
        ))
    }
}

/// `dfdl:fillByte` is needed (padding is actually emitted) — validate presence and representability.
#[inline]
pub(crate) fn fill_byte_value_sir(
    schema: &SemanticSchema,
    term: &SemanticTerm,
) -> DFDLResult<u64> {
    let f = &term.framing;
    if !f.fill_byte_defined {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Property fillByte is not defined.",
        ));
    }
    if let Some(unmapped) = f.fill_byte_unmappable {
        let msg = alloc::format!(
            "Schema Definition Error: fillByte character '{}' is not representable in encoding '{}'",
            unmapped,
            schema.encoding(f.encoding_id).as_str()
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    Ok(u64::from(f.fill_byte))
}

/// Test-only `dfdl:fillByte` resolver for hand-built `ResolvedProperties` unit tests.
#[cfg(test)]
pub(crate) fn fill_byte_value(props: &crate::schema::ir::ResolvedProperties) -> DFDLResult<u64> {
    fill_byte_value_core(
        props.fill_byte_defined,
        props.fill_byte,
        props.fill_byte_raw(),
        props.encoding_prop.is_expression(),
        &props.encoding,
    )
}

/// Extracts the low `count` bits of `fill_byte` for sub-byte alignment/unused fill regions
/// (matching Daffodil `DataOutputStreamImplMixin::skip` across MSBF and LSBF).
#[inline]
fn fill_low_bits(fill_byte: u8, count: usize) -> u8 {
    let mask = ((1u16 << count).saturating_sub(1)) as u8;
    fill_byte & mask
}

/// Writes `pad_bits` bits of `fillByte` padding, splitting at byte boundaries and streaming full
/// bytes in 64-byte chunks via [`BitWriter::write_bytes`].
pub(crate) fn write_fill_padding(
    writer: &mut BitWriter<dyn ByteSink + '_>,
    fill: u64,
    pad_bits: usize,
) -> DFDLResult<()> {
    if pad_bits == 0 {
        return Ok(());
    }
    let fill_byte = (fill & 0xFF) as u8;
    let mut remaining = pad_bits;

    let byte_bit_off = writer.position().0 % 8;
    if byte_bit_off != 0 {
        let head = remaining.min(8usize.saturating_sub(byte_bit_off));
        let val = fill_low_bits(fill_byte, head);
        writer.write_bits(u64::from(val), head)?;
        remaining = remaining.saturating_sub(head);
    }

    let mut full_bytes = remaining / 8;
    if full_bytes > 0 {
        let buf = [fill_byte; 64];
        while full_bytes > 0 {
            let chunk = full_bytes.min(buf.len());
            if let Some(slice) = buf.get(..chunk) {
                writer.write_bytes(slice)?;
            }
            full_bytes = full_bytes.saturating_sub(chunk);
        }
    }

    let rem_bits = remaining % 8;
    if rem_bits > 0 {
        let val = fill_low_bits(fill_byte, rem_bits);
        writer.write_bits(u64::from(val), rem_bits)?;
    }
    Ok(())
}

/// Decoded segment of an unparse DFDL string literal (either encoded text or an encoding-independent raw byte).
pub(crate) enum UnparseDelimPiece {
    Text(String),
    RawByte(u8),
}

/// Decodes DFDL character and raw-byte (`%#rXX;`) entities in a delimiter string for unparsing.
pub(crate) fn decode_unparse_delimiter_pieces(val: &str, output_new_line: &str) -> Vec<UnparseDelimPiece> {
    use crate::expr::properties::entity_parser::{RawEntityToken, parse_delim_alt_tokens};

    let mut pieces: Vec<UnparseDelimPiece> = Vec::new();
    let mut text_buf = String::new();
    let flush_text = |pieces: &mut Vec<UnparseDelimPiece>, buf: &mut String| {
        if !buf.is_empty() {
            pieces.push(UnparseDelimPiece::Text(core::mem::take(buf)));
        }
    };

    for tok in parse_delim_alt_tokens(val) {
        match tok {
            RawEntityToken::Plain(s) => text_buf.push_str(s),
            RawEntityToken::EscapedPercent | RawEntityToken::DanglingPercent { .. } => {
                text_buf.push('%')
            }
            RawEntityToken::EscapedComma => text_buf.push(','),
            RawEntityToken::Named("NL") => text_buf.push_str(output_new_line),
            RawEntityToken::Named("ES" | "WSP*") => {}
            RawEntityToken::Named("WSP" | "WSP+") => text_buf.push(' '),
            RawEntityToken::RawByte { byte, .. } => {
                flush_text(&mut pieces, &mut text_buf);
                pieces.push(UnparseDelimPiece::RawByte(byte));
            }
            RawEntityToken::HexChar { raw_body, .. } | RawEntityToken::DecChar { raw_body, .. } => {
                if let Some(ch) = tok.decode_char(true) {
                    text_buf.push(ch);
                } else {
                    text_buf.push('%');
                    text_buf.push_str(raw_body);
                    text_buf.push(';');
                }
            }
            RawEntityToken::Named(name) => {
                if let Some(ch) = tok.decode_char(true) {
                    text_buf.push(ch);
                } else {
                    text_buf.push('%');
                    text_buf.push_str(name);
                    text_buf.push(';');
                }
            }
        }
    }

    flush_text(&mut pieces, &mut text_buf);
    pieces
}

/// Returns `true` when delimiter `alt` contains an unescaped `%#rXX;` raw-byte entity.
#[inline]
pub(super) fn delimiter_has_raw_byte_entity(alt: &str) -> bool {
    if !alt.contains("%#r") {
        return false;
    }
    decode_unparse_delimiter_pieces(alt, "\n")
        .into_iter()
        .any(|p| matches!(p, UnparseDelimPiece::RawByte(_)))
}

/// Decodes DFDL character entities in a delimiter string for unparsing.
pub fn decode_unparse_delimiter<'a>(val: &'a str, output_new_line: &str) -> Cow<'a, str> {
    if !val.contains('%') {
        return Cow::Borrowed(val);
    }
    let mut out = String::with_capacity(val.len());
    for piece in decode_unparse_delimiter_pieces(val, output_new_line) {
        match piece {
            UnparseDelimPiece::Text(t) => out.push_str(&t),
            UnparseDelimPiece::RawByte(b) => out.push(char::from(b)),
        }
    }
    Cow::Owned(out)
}

impl<'a> UnparserEngine<'a> {
    /// Shared delimiter evaluator resolving a term's separator/initiator/terminator AST or raw literal.
    fn eval_delimiter_spec<'d>(
        &mut self,
        prop_hint: &str,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<(Cow<'d, str>, &'d str)> {
        let match_raw_or_dyn = |kind: DelimiterKind, dyn_raw: Option<&str>| -> bool {
            self.schema.static_delim_raw(kind) == Some(raw_delim) || dyn_raw == Some(raw_delim)
        };
        let pi = if prop_hint.is_empty() {
            self.schema.term_property_introspection(term.id)
        } else {
            None
        };

        let ep = self.schema.expr_plan(term.id);
        let (matched_known, prop_name, is_dyn, ast_id) = match prop_hint {
            "separator" => (
                true,
                "separator",
                term.framing.separator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.separator_expr),
            ),
            "initiator" => (
                true,
                "initiator",
                term.framing.initiator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.initiator_expr),
            ),
            "terminator" => (
                true,
                "terminator",
                term.framing.terminator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.terminator_expr),
            ),
            _ if match_raw_or_dyn(
                term.framing.separator,
                pi.and_then(|p| p.separator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "separator",
                    term.framing.separator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.separator_expr),
                )
            }
            _ if match_raw_or_dyn(
                term.framing.initiator,
                pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "initiator",
                    term.framing.initiator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.initiator_expr),
                )
            }
            _ if match_raw_or_dyn(
                term.framing.terminator,
                pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
            ) =>
            {
                (
                    true,
                    "terminator",
                    term.framing.terminator == DelimiterKind::Dynamic,
                    ep.and_then(|p| p.terminator_expr),
                )
            }
            _ => (false, "delimiter", false, None),
        };

        let (eval_str, was_expr): (Cow<'d, str>, bool) = if is_dyn {
            let ast = if let Some(a) = ast_id
                .and_then(|eid| self.schema.expr_entry(eid))
                .and_then(|e| e.ast.as_ref())
            {
                a
            } else {
                let inner = match crate::expr::PropertySyntax::parse(raw_delim) {
                    crate::expr::PropertySyntax::Expression(body) => body,
                    crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(crate::expr::PropertySyntax::unterminated_error(u));
                    }
                    crate::expr::PropertySyntax::Literal(lit) => {
                        return Ok((Cow::Borrowed(lit), prop_name));
                    }
                };
                let parsed = crate::expr::parse_expr(inner)?;
                let mut ctx = self.try_make_expr_context()?;
                let val = crate::expr::eval_expr(&parsed, &mut ctx)?;
                let s = value_into_string(val);
                crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    prop_name, &s,
                )?;
                return Ok((Cow::Owned(s), prop_name));
            };
            let mut ctx = self.try_make_expr_context()?;
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            (Cow::Owned(value_into_string(val)), true)
        } else if matched_known {
            (Cow::Borrowed(raw_delim), false)
        } else {
            match crate::expr::PropertySyntax::parse(raw_delim) {
                crate::expr::PropertySyntax::Expression(body) => {
                    let ast = crate::expr::parse_expr(body).map_err(|e| {
                        if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() {
                            e
                        } else {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid delimiter expression '{}': {}",
                                    raw_delim, e
                                ),
                            )
                        }
                    })?;
                    let mut ctx = self.try_make_expr_context()?;
                    let val = crate::expr::eval_expr(&ast, &mut ctx)?;
                    (Cow::Owned(value_into_string(val)), true)
                }
                crate::expr::PropertySyntax::Literal(lit) => (Cow::Borrowed(lit), false),
                crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
                }
            }
        };
        if was_expr {
            crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name,
                eval_str.as_ref(),
            )?;
        }
        Ok((eval_str, prop_name))
    }

    /// Evaluates a delimiter expression (if not a literal-only property such as `nilValue`)
    /// and extracts its first whitespace-separated alternative for unparsing (§12.3).
    pub(crate) fn eval_first_delimiter_alt<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        if raw_delim.is_empty() {
            return Ok(Cow::Borrowed(""));
        }
        if self
            .schema
            .term_nil_plan(term.id)
            .and_then(|n| n.nil_value.as_deref())
            == Some(raw_delim)
        {
            return Ok(Cow::Borrowed(
                crate::kernel::shared::delimiters::first_delimiter_alternative(raw_delim),
            ));
        }
        let (eval_str, _) = self.eval_delimiter_spec("", raw_delim, term)?;

        // If delimiter contains alternatives, choose the first alternative for unparsing (DFDL §12.3)
        match eval_str {
            Cow::Borrowed(borrowed_str) => Ok(Cow::Borrowed(
                crate::kernel::shared::delimiters::first_delimiter_alternative(borrowed_str),
            )),
            Cow::Owned(ref owned_str) => Ok(Cow::Owned(alloc::string::ToString::to_string(
                crate::kernel::shared::delimiters::first_delimiter_alternative(owned_str.as_str()),
            ))),
        }
    }

/// Returns `true` if `s` contains an unescaped `%NL;` entity (skipping `%%` literal percent escapes).
fn contains_unescaped_nl_entity(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            if bytes.get(i.saturating_add(1)) == Some(&b'%') {
                i = i.saturating_add(2);
                continue;
            }
            if s.get(i..).is_some_and(|rest| rest.starts_with("%NL;")) {
                return true;
            }
        }
        i = i.saturating_add(1);
    }
    false
}

    pub(crate) fn resolve_delimiter_string<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?;
        match first_alt {
            Cow::Borrowed(s) => {
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(decode_unparse_delimiter(s, &nl_replacement).into_owned()))
                } else if s.contains('%') {
                    Ok(Cow::Owned(decode_unparse_delimiter(s, "\n").into_owned()))
                } else {
                    Ok(Cow::Borrowed(s))
                }
            }
            Cow::Owned(ref s) => {
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(decode_unparse_delimiter(s.as_str(), &nl_replacement).into_owned()))
                } else if s.contains('%') {
                    Ok(Cow::Owned(decode_unparse_delimiter(s.as_str(), "\n").into_owned()))
                } else {
                    Ok(Cow::Owned(s.clone()))
                }
            }
        }
    }

    /// Borrows a static UTF-8/DFDL representation for standard `dfdl:outputNewLine` values without
    /// heap allocation, falling back to [`Self::resolve_output_new_line`] for dynamic expressions.
    pub(crate) fn resolve_output_new_line_cow(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<Cow<'static, str>> {
        if self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
            .is_some()
        {
            return self.resolve_output_new_line(term).map(Cow::Owned);
        }
        match self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            Some("%LF;" | "\n") | None => Ok(Cow::Borrowed("\n")),
            Some("%CR;%LF;" | "\r\n") => Ok(Cow::Borrowed("\r\n")),
            Some("%CR;" | "\r") => Ok(Cow::Borrowed("\r")),
            Some("%NEL;" | "\u{0085}") => Ok(Cow::Borrowed("\u{0085}")),
            Some("%LS;" | "\u{2028}") => Ok(Cow::Borrowed("\u{2028}")),
            Some(_) => self.resolve_output_new_line(term).map(Cow::Owned),
        }
    }

    /// Resolves the target newline string from `dfdl:outputNewLine`, evaluating dynamic expressions if present.
    pub(crate) fn resolve_output_new_line(&mut self, term: &SemanticTerm) -> DFDLResult<String> {
        let eval_str: Cow<'_, str> = if let Some(ast) = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
        {
            let mut ctx = self.try_make_expr_context()?;
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            Cow::Owned(value_into_string(val))
        } else if let Some(raw) = self
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            Cow::Borrowed(raw)
        } else {
            return Ok(String::from("\n"));
        };

        let decoded = crate::expr::properties::decode_dfdl_character_entities(eval_str.as_ref());
        let has_disallowed =
            eval_str.contains("%NL;") || eval_str.contains("%ES;") || eval_str.contains("%#r");
        if !has_disallowed
            && matches!(decoded.as_str(), "\r" | "\n" | "\r\n" | "\u{0085}" | "\u{2028}")
        {
            Ok(decoded)
        } else {
            Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Invalid value '{}' for property 'outputNewLine'. Must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;.",
                    eval_str
                ),
            ))
        }
    }

    /// Encodes a single text segment using `term` effective encoding and `encodingErrorPolicy`.
    fn encode_delimiter_text_bytes(
        &self,
        text: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let eff_encoding = self.eff_encoding_ref(term);
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(text, eff_encoding) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_encoding
                    ),
                ));
            }
        }
        if *eff_encoding == crate::encoding::EncodingKind::Utf8
            || (text.is_ascii()
                && matches!(
                    eff_encoding,
                    crate::encoding::EncodingKind::Ascii
                        | crate::encoding::EncodingKind::Iso8859_1
                        | crate::encoding::EncodingKind::Cp1252
                        | crate::encoding::EncodingKind::Iso8859_13
                ))
        {
            Ok(text.as_bytes().to_vec())
        } else {
            Ok(crate::encoding::encode_text_string(text, eff_encoding))
        }
    }

    /// Writes `text` directly to the writer when byte-aligned UTF-8 or ASCII-compatible,
    /// avoiding temporary `Vec<u8>` allocations per delimiter.
    fn write_delimiter_text_bytes(
        &mut self,
        text: &str,
        term: &SemanticTerm,
        eff_char_bits: Option<usize>,
    ) -> DFDLResult<()> {
        if let Some(cb) = eff_char_bits {
            let eff_encoding = self.eff_encoding(term);
            return self.write_sub_byte_text(
                text,
                &eff_encoding,
                cb,
                term.framing.encoding_error_policy_error,
            );
        }
        let eff_encoding = self.eff_encoding_ref(term);
        if *eff_encoding == crate::encoding::EncodingKind::Utf8
            || (text.is_ascii()
                && matches!(
                    eff_encoding,
                    crate::encoding::EncodingKind::Ascii
                        | crate::encoding::EncodingKind::Iso8859_1
                        | crate::encoding::EncodingKind::Cp1252
                        | crate::encoding::EncodingKind::Iso8859_13
                ))
        {
            return self.writer.write_bytes(text.as_bytes());
        }
        let encoded = self.encode_delimiter_text_bytes(text, term)?;
        self.writer.write_bytes(&encoded)
    }

    /// Encodes a DFDL string literal (preserving `%#rXX;` raw bytes) into wire bytes for `unparse_nil_payload`.
    pub(crate) fn encode_unparse_delimiter_bytes(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let nl = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line(term)?
        } else {
            String::from("\n")
        };
        let mut out = Vec::new();
        for piece in decode_unparse_delimiter_pieces(first_alt, &nl) {
            match piece {
                UnparseDelimPiece::RawByte(b) => {
                    let _ = crate::util::try_push(&mut out, b);
                }
                UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    let enc_bytes = self.encode_delimiter_text_bytes(&t, term)?;
                    let _ = crate::util::try_extend_from_slice(&mut out, &enc_bytes);
                }
                UnparseDelimPiece::Text(_) => {}
            }
        }
        Ok(out)
    }

    /// Evaluates a delimiter and writes its encoded bytes according to the target character set.
    pub(crate) fn write_evaluated_delimiter(
        &mut self,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        if raw_delim.is_empty() {
            return Ok(());
        }
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?.into_owned();
        if first_alt.is_empty() {
            return Ok(());
        }
        self.write_delimiter_first_alt(&first_alt, term)
    }

    /// Encodes and writes a single already-resolved delimiter alternative without MTA alignment.
    pub(super) fn write_delimiter_first_alt(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        self.write_delimiter_first_alt_with_mta(first_alt, term, false)
    }

    /// Single-pass delimiter encoder with optional mandatory text alignment (§12.1.2).
    ///
    /// Preserves `%ES;` semantics (empty decoded strings emit nothing and never trigger alignment)
    /// while streaming literal UTF-8/ASCII and `%NL;` delimiters directly without heap allocation.
    pub(super) fn write_delimiter_first_alt_with_mta(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
        apply_mta: bool,
    ) -> DFDLResult<()> {
        if first_alt.is_empty() {
            return Ok(());
        }
        let eff_char_bits = self.eff_encoding_char_bits(term);

        // Zero-allocation fast paths for plain literals (e.g. `,`) and `%NL;`.
        if !first_alt.contains('%') {
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(first_alt, term, eff_char_bits);
        }
        if first_alt == "%NL;" {
            let nl = self.resolve_output_new_line_cow(term)?;
            if nl.is_empty() {
                return Ok(());
            }
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(nl.as_ref(), term, eff_char_bits);
        }

        if delimiter_has_raw_byte_entity(first_alt) {
            let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
                self.resolve_output_new_line_cow(term)?
            } else {
                Cow::Borrowed("\n")
            };
            let pieces = decode_unparse_delimiter_pieces(first_alt, nl.as_ref());
            if pieces.is_empty() {
                return Ok(());
            }
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            for piece in pieces {
                match piece {
                    UnparseDelimPiece::RawByte(b) => {
                        // DFDL §6.3.1.3: %#rXX; emits raw byte XX independent of encoding.
                        self.writer.write_bits(u64::from(b), 8)?;
                    }
                    UnparseDelimPiece::Text(t) if !t.is_empty() => {
                        self.write_delimiter_text_bytes(&t, term, eff_char_bits)?;
                    }
                    UnparseDelimPiece::Text(_) => {}
                }
            }
            return Ok(());
        }

        let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line_cow(term)?
        } else {
            Cow::Borrowed("\n")
        };
        let decoded = decode_unparse_delimiter(first_alt, nl.as_ref());
        if decoded.is_empty() {
            return Ok(());
        }
        if apply_mta {
            self.align_for_delimiter(term)?;
            self.ensure_bit_order(term.framing.bit_order)?;
        }
        self.write_delimiter_text_bytes(decoded.as_ref(), term, eff_char_bits)
    }

    /// Emits `term`'s initiator or terminator delimiter using precompiled static data when constant
    /// or dynamic AST evaluation when runtime-computed (§12.1–§12.3).
    pub(crate) fn emit_term_delimiter(
        &mut self,
        term: &SemanticTerm,
        prop_name: &'static str,
        kind: DelimiterKind,
    ) -> DFDLResult<()> {
        match kind {
            DelimiterKind::None => Ok(()),
            DelimiterKind::Static(sd_id) => {
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                if let Some(decoded) = sd.unparse_decoded_text.as_deref() {
                    if decoded.is_empty() {
                        return Ok(());
                    }
                    self.align_for_delimiter(term)?;
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let eff_char_bits = self.eff_encoding_char_bits(term);
                    return self.write_delimiter_text_bytes(decoded, term, eff_char_bits);
                }
                self.write_delimiter_first_alt_with_mta(&sd.unparse_first_alt, term, true)
            }
            DelimiterKind::Dynamic => {
                let origin = ExprOrigin::DynamicProperty(prop_name);
                let evaluated = if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
                    let mut ctx = self.try_make_expr_context()?;
                    let val = crate::expr::eval_expr(ast, &mut ctx)?;
                    let s = value_into_string(val);
                    crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                        prop_name, &s,
                    )?;
                    s
                } else {
                    let pi = self.schema.term_property_introspection(term.id);
                    let raw = match prop_name {
                        "initiator" => pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
                        "terminator" => pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
                        "separator" => pi.and_then(|p| p.separator_dyn_raw.as_deref()),
                        _ => None,
                    };
                    let Some(raw_str) = raw.filter(|s| !s.is_empty()) else {
                        return Ok(());
                    };
                    let (s, _) = self.eval_delimiter_spec(prop_name, raw_str, term)?;
                    s.into_owned()
                };
                if evaluated.is_empty() {
                    return Ok(());
                }
                let first_alt =
                    crate::kernel::shared::delimiters::first_delimiter_alternative(&evaluated);
                self.write_delimiter_first_alt_with_mta(first_alt, term, true)
            }
        }
    }

    /// Evaluates `kind` for `term` and pushes its non-empty delimiter alternatives onto
    /// `self.active_delimiters`.
    pub(crate) fn push_term_active_delimiters(
        &mut self,
        prop_name: &'static str,
        kind: DelimiterKind,
        term: &SemanticTerm,
        allow_defer: bool,
    ) -> DFDLResult<()> {
        match kind {
            DelimiterKind::None => Ok(()),
            DelimiterKind::Static(sd_id) => {
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                if !sd.raw.is_empty() {
                    let alts = crate::kernel::shared::delimiters::split_delimiter_alternatives(
                        &sd.raw,
                    );
                    let ic = term.framing.ignore_case;
                    for alt in alts {
                        if !alt.is_empty() && alt != "%ES;" {
                            self.active_delimiters.push((alt, ic, false));
                        }
                    }
                }
                Ok(())
            }
            DelimiterKind::Dynamic => {
                let pi = self.schema.term_property_introspection(term.id);
                let raw = match prop_name {
                    "separator" => pi.and_then(|p| p.separator_dyn_raw.as_deref()),
                    "terminator" => pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
                    "initiator" => pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
                    _ => None,
                };
                let raw_or_placeholder = raw.unwrap_or("{}");
                match self.extract_delimiter_tokens(prop_name, raw_or_placeholder, term) {
                    Ok(tokens) => {
                        self.active_delimiters
                            .extend(tokens.into_iter().map(|(tok, ic)| (tok, ic, true)));
                        Ok(())
                    }
                    Err(e) if allow_defer && e.is_suspension_retryable() => Ok(()),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// Evaluates a delimiter property and extracts non-empty delimiter alternatives with ignore-case flags.
    pub(crate) fn extract_delimiter_tokens(
        &mut self,
        prop_name: &str,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<(String, bool)>> {
        if raw_delim.is_empty() {
            return Ok(Vec::new());
        }
        let (eval_str, _) = self.eval_delimiter_spec(prop_name, raw_delim, term)?;

        let alts = crate::kernel::shared::delimiters::split_delimiter_alternatives(eval_str.as_ref());
        let mut tokens = Vec::with_capacity(alts.len());
        for alt in alts {
            if !alt.is_empty() && alt != "%ES;" {
                tokens.push((alt, term.framing.ignore_case));
            }
        }
        Ok(tokens)
    }

    /// Evaluates, entity-validates, decodes, and checks cardinality for a runtime escape char property.
    pub(crate) fn eval_escape_char_prop(
        &mut self,
        raw: &str,
        precompiled_ast: Option<&crate::expr::ExprAst>,
        key: &'static str,
        allow_empty: bool,
    ) -> DFDLResult<String> {
        if !crate::expr::is_expression(raw) {
            let lit = match crate::expr::PropertySyntax::parse(raw) {
                crate::expr::PropertySyntax::Literal(l) => l,
                _ => raw,
            };
            return Ok(String::from(lit));
        }
        let esc_origin = crate::schema::semantic::ExprOrigin::EscapeScheme(key);
        let ast_opt = precompiled_ast.or_else(|| {
            self.current_term_id
                .and_then(|tid| self.schema.term_expr_ast(tid, esc_origin))
        });
        let evaluated: alloc::borrow::Cow<'_, str> = if let Some(ast) = ast_opt {
            let ns_override = self
                .current_term_id
                .map(|tid| self.schema.term_origin_namespaces(tid, esc_origin));
            let mut ctx = self.try_make_expr_context()?;
            if let Some(ns) = ns_override {
                ctx.in_scope_namespaces = ns;
            }
            let val = crate::expr::eval_expr(ast, &mut ctx)?;
            alloc::borrow::Cow::Owned(alloc::format!("{}", val))
        } else {
            self.eval_runtime_prop_str(raw)?
        };
        crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
            key,
            &evaluated,
        )?;
        let decoded = crate::expr::properties::decode_dfdl_character_entities(&evaluated);
        let char_len = decoded.chars().count();
        if (!allow_empty && char_len != 1) || (allow_empty && char_len > 1) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Property '{}' must evaluate to a single character, got '{}'",
                    key, decoded
                ),
            ));
        }
        Ok(decoded)
    }

    #[allow(dead_code)]
    pub(crate) fn apply_escape_scheme(
        &mut self,
        text: &str,
        scheme: &crate::schema::semantic::CompiledEscapeScheme,
    ) -> DFDLResult<String> {
        self.apply_escape_scheme_with_delims(text, scheme, true, None)
    }

    pub(crate) fn apply_escape_scheme_with_delims(
        &mut self,
        text: &str,
        scheme: &crate::schema::semantic::CompiledEscapeScheme,
        use_active_delims: bool,
        encoding: Option<&crate::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        let eval_ec = match scheme.escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_character_ast.as_deref(),
                "escapeCharacter",
                false,
            )?),
            None => None,
        };
        let eval_eec = match scheme.escape_escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_escape_character_ast.as_deref(),
                "escapeEscapeCharacter",
                true,
            )?)
            .filter(|v| !v.is_empty()),
            None => None,
        };
        // escapeBlockStart and escapeBlockEnd are DFDL string literals decoded once at resolution.
        let eval_bs = scheme.escape_block_start.as_deref();
        let eval_be = scheme.escape_block_end.as_deref();

        let delims: Vec<(&str, bool)> = if use_active_delims {
            self.active_delimiters
                .iter()
                .filter(|(s, _, _)| !s.is_empty())
                .map(|(s, ic, _)| (s.as_str(), *ic))
                .collect()
        } else {
            Vec::new()
        };

        scheme.escape_text_with_encoding(
            text,
            eval_ec.as_deref(),
            eval_eec.as_deref(),
            eval_bs,
            eval_be,
            &delims,
            encoding,
        )
    }

    /// Checks if a branch term or any of its nested members matches the element at cursor in parent.
    pub(crate) fn write_prefix_length(
        &mut self,
        val_len: usize,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let ext_framing = self.schema.term_extended_framing(term.id);
        let owned_fallback;
        let desc = if let Some(d) = ext_framing.and_then(|e| e.prefix_length_type.as_deref()) {
            d
        } else {
            owned_fallback =
                crate::schema::semantic::PrefixLengthDescriptor::for_builtin("xs:unsignedShort");
            &owned_fallback
        };
        let parent_enc = self.eff_encoding_ref(term).clone();
        let include_prefix_len = ext_framing.is_some_and(|e| e.prefix_includes_prefix_length);
        self.write_prefix_length_desc(
            val_len,
            desc,
            term,
            include_prefix_len,
            term.framing.length_units,
            &parent_enc,
        )
    }

    /// Writes sub-byte encoded text, temporarily switching to MSBF for inherently-MSBF encodings.
    pub(crate) fn write_sub_byte_text(
        &mut self,
        text: &str,
        eff_enc: &crate::encoding::EncodingKind,
        cb: usize,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        let req_bo = eff_enc.required_bit_order();
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        let write_res = (|| -> DFDLResult<()> {
            for ch in text.chars() {
                let code = match crate::encoding::strict_sub_byte_code(ch, eff_enc) {
                    Some(c) => c,
                    None if encoding_error_policy_error => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                    None => crate::encoding::sub_byte_replacement_code(eff_enc),
                };
                self.writer.write_bits(code, cb)?;
            }
            Ok(())
        })();
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Encodes a prefix-length text segment (handling sub-byte encodings and `encodingErrorPolicy="error"`).
    fn write_prefix_text_segment(
        &mut self,
        s: &str,
        eff_enc: &crate::encoding::EncodingKind,
        encoding_error_policy_error: bool,
    ) -> DFDLResult<()> {
        if let Some(cb) = eff_enc.char_bits() {
            return self.write_sub_byte_text(s, eff_enc, cb, encoding_error_policy_error);
        }
        if encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(s, eff_enc) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let encoded = crate::encoding::encode_text_string(s, eff_enc);
        self.writer.write_bytes(&encoded)
    }

    /// Formats a prefix length integer into its unpadded text representation according to `desc`.
    fn format_prefix_text(
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        schema: &SemanticSchema,
        term: &SemanticTerm,
    ) -> String {
        match desc.text_standard_base {
            Some(2) => alloc::format!("{:b}", raw_val),
            Some(8) => alloc::format!("{:o}", raw_val),
            Some(16) => alloc::format!("{:x}", raw_val),
            _ => {
                if let Some(ref pat) = desc.text_number_pattern {
                    crate::kernel::shared::numbers::format_text_number(
                        &crate::infoset::value::DfdlValue::UnsignedLong(raw_val),
                        Some(pat.as_str()),
                        ".",
                        ",",
                        None,
                        crate::kernel::shared::rounding::NumberRounding::from_text_format(
                            schema.term_text_format(term.id),
                        ),
                    )
                } else {
                    alloc::format!("{}", raw_val)
                }
            }
        }
    }

    /// Measures actual encoded `(bits, chars)` emitted by formatting a non-nested text prefix value.
    fn measure_prefix_text_wire_len(
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        schema: &SemanticSchema,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> (usize, usize) {
        let s = Self::format_prefix_text(raw_val, desc, schema, term);
        let is_pad_none = desc.text_pad_kind == Some(crate::schema::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let is_sub_byte = eff_enc.char_bits().is_some();
        if desc.length_units == crate::schema::types::LengthUnits::Characters || is_sub_byte {
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars = prefix_bits.checked_div(cb).unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            if is_pad_none {
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    crate::encoding::encode_text_string(&s, eff_enc)
                        .len()
                        .saturating_mul(8)
                };
                (prefix_bits.max(written_bits), target_chars.max(s_chars))
            } else if is_sub_byte {
                let total_chars = target_chars.max(s_chars);
                (prefix_bits.max(total_chars.saturating_mul(cb)), total_chars)
            } else {
                let pad_len = target_chars.saturating_sub(s_chars);
                let mut pb = [0u8; 4];
                let pad_b = crate::encoding::encode_text_string(pad_c.encode_utf8(&mut pb), eff_enc).len();
                let total_b = crate::encoding::encode_text_string(&s, eff_enc)
                    .len()
                    .saturating_add(pad_len.saturating_mul(pad_b));
                (total_b.saturating_mul(8), target_chars.max(s_chars))
            }
        } else {
            let target_bytes = prefix_bits / 8;
            let s_bytes = crate::encoding::encode_text_string(&s, eff_enc).len();
            let actual_chars = if is_pad_none {
                s.chars().count().saturating_add(target_bytes.saturating_sub(s_bytes))
            } else {
                let mut pb = [0u8; 4];
                let pad_b = crate::encoding::encode_text_string(pad_c.encode_utf8(&mut pb), eff_enc)
                    .len()
                    .max(1);
                let rem = target_bytes.saturating_sub(s_bytes);
                let pad_slots = rem.checked_div(pad_b).unwrap_or(0);
                let fill_bytes = rem.checked_rem(pad_b).unwrap_or(0);
                s.chars()
                    .count()
                    .saturating_add(pad_slots)
                    .saturating_add(fill_bytes)
            };
            (prefix_bits, actual_chars)
        }
    }

    fn write_prefix_length_desc(
        &mut self,
        val_len: usize,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        include_prefix_len: bool,
        parent_units: crate::schema::types::LengthUnits,
        parent_enc: &crate::encoding::EncodingKind,
    ) -> DFDLResult<()> {
        let is_text = desc.is_text();
        let eff_enc = desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref(term))
            .clone();
        let eff_bo = desc.byte_order.unwrap_or_else(|| self.eff_byte_order(term));
        let prefix_bits = desc.prefix_bits_for_encoding(&eff_enc);
        let raw_val = self.resolve_prefix_raw_value_and_bounds(
            val_len,
            desc,
            term,
            include_prefix_len,
            parent_units,
            parent_enc,
            &eff_enc,
            prefix_bits,
        )?;
        let nested_text = self.emit_nested_prefix_length(raw_val, desc, term, &eff_enc, prefix_bits)?;

        if is_text && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Automatic {
            let mta_bits = crate::encoding::encoding_mandatory_alignment_bits(&eff_enc);
            if mta_bits > 1 {
                let rem = self.writer.position().0.checked_rem(mta_bits).unwrap_or(0);
                if rem > 0 {
                    let fill = self.eff_fill_byte_value(term)?;
                    write_fill_padding(self.writer, fill, mta_bits.saturating_sub(rem))?;
                }
            }
        }
        let prev_bit_order = self.writer.bit_order();
        let switched_bit_order = if let Some(pfx_bo) = desc.bit_order {
            if pfx_bo != prev_bit_order {
                self.ensure_bit_order(pfx_bo)?;
                true
            } else {
                false
            }
        } else {
            false
        };
        if is_text && term.framing.alignment_kind == crate::schema::types::AlignmentKind::Manual {
            let mta_bits = crate::encoding::encoding_mandatory_alignment_bits(&eff_enc);
            if mta_bits > 1 {
                let pos = self.writer.position().0;
                if !pos.is_multiple_of(mta_bits) {
                    if switched_bit_order && self.writer.is_byte_aligned() {
                        self.writer.set_bit_order(prev_bit_order);
                    }
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: charset not byte aligned: current bit position is {}",
                            pos.saturating_add(1)
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::NotByteAligned));
                }
            }
        }
        let write_res: DFDLResult<()> = (|| {
            if let Some(ref prefix_text) = nested_text {
                self.write_prefix_text_segment(
                    prefix_text,
                    &eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                if desc.length_units == crate::schema::types::LengthUnits::Bytes {
                    if let Some(cb) = eff_enc.char_bits() {
                        let written_bits = prefix_text.chars().count().saturating_mul(cb.max(1));
                        let rem = written_bits
                            .div_ceil(8)
                            .saturating_mul(8)
                            .saturating_sub(written_bits);
                        if rem > 0 {
                            let fill = desc
                                .fill_byte
                                .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                            write_fill_padding(self.writer, fill, rem)?;
                        }
                    }
                }
            } else if is_text {
                self.emit_prefix_text_payload(raw_val, desc, term, &eff_enc, prefix_bits)?;
            } else {
                self.emit_prefix_binary_payload(raw_val, desc, term, eff_bo, prefix_bits)?;
            }
            Ok(())
        })();
        if switched_bit_order {
            if write_res.is_ok() {
                self.ensure_bit_order(prev_bit_order)?;
            } else if self.writer.position().0.is_multiple_of(8) {
                self.writer.set_bit_order(prev_bit_order);
            }
        } else if is_text
            && eff_enc.required_bit_order().is_some()
            && self.writer.bit_order() != prev_bit_order
            && self.writer.position().0.is_multiple_of(8)
        {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_prefix_raw_value_and_bounds(
        &self,
        val_len: usize,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        include_prefix_len: bool,
        parent_units: crate::schema::types::LengthUnits,
        parent_enc: &crate::encoding::EncodingKind,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<u64> {
        let is_text = desc.is_text();
        let parent_cb = crate::encoding::encoding_char_width_bits(parent_enc);
        let parent_is_var_chars = *parent_enc == crate::encoding::EncodingKind::Utf8
            || (matches!(
                parent_enc,
                crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
            ) && term.framing.utf16_width == crate::schema::types::Utf16Width::Variable);
        let units_from_bits = |bits: usize| -> DFDLResult<usize> {
            match parent_units {
                crate::schema::types::LengthUnits::Bits => Ok(bits),
                crate::schema::types::LengthUnits::Bytes => {
                    if !bits.is_multiple_of(8) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                                bits, desc.name
                            ),
                        ));
                    }
                    Ok(bits / 8)
                }
                crate::schema::types::LengthUnits::Characters => {
                    if parent_cb == 0 || !bits.is_multiple_of(parent_cb) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                                bits, parent_cb, desc.name
                            ),
                        ));
                    }
                    Ok(bits.checked_div(parent_cb).unwrap_or(0))
                }
            }
        };
        let units_from_wire = |bits: usize, chars: Option<usize>| -> DFDLResult<usize> {
            if parent_units == crate::schema::types::LengthUnits::Characters
                && parent_is_var_chars
                && *eff_enc == *parent_enc
            {
                if let Some(ch) = chars {
                    return Ok(ch);
                }
            }
            units_from_bits(bits)
        };
        let raw_val = if include_prefix_len {
            if let Some(ref nested_desc) = desc.nested {
                let nested_enc = nested_desc.encoding.as_ref().unwrap_or(eff_enc);
                let nested_bits = nested_desc.prefix_bits_for_encoding(nested_enc);
                let cb = eff_enc
                    .char_bits()
                    .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                    .max(1);
                let mut total_val = val_len;
                for _ in 0..4 {
                    let (outer_bits, total_chars) = if is_text {
                        let outer_txt = Self::format_prefix_text(total_val as u64, desc, self.schema, term);
                        let (ob, oc) = if eff_enc.char_bits().is_some() {
                            let c = outer_txt.chars().count();
                            let raw_bits = c.saturating_mul(cb);
                            let ob = if desc.length_units == crate::schema::types::LengthUnits::Bytes {
                                raw_bits.div_ceil(8).saturating_mul(8)
                            } else {
                                raw_bits
                            };
                            (ob, c)
                        } else {
                            (
                                crate::encoding::encode_text_string(&outer_txt, eff_enc)
                                    .len()
                                    .saturating_mul(8),
                                outer_txt.chars().count(),
                            )
                        };
                        let n_chars = if nested_desc.is_text()
                            && *nested_enc == *parent_enc
                            && *eff_enc == *parent_enc
                        {
                            Some(
                                nested_bits
                                    .checked_div(parent_cb.max(1))
                                    .unwrap_or(0)
                                    .saturating_add(oc),
                            )
                        } else {
                            None
                        };
                        (ob, n_chars)
                    } else {
                        (prefix_bits, None)
                    };
                    let total_outer_bits = nested_bits.saturating_add(outer_bits);
                    let self_units = units_from_wire(total_outer_bits, total_chars)?;
                    let next_total = val_len.saturating_add(self_units);
                    if next_total == total_val {
                        break;
                    }
                    total_val = next_total;
                }
                total_val as u64
            } else if is_text {
                let mut total_val = val_len;
                let mut converged = false;
                for _ in 0..6 {
                    let (actual_bits, actual_chars) = Self::measure_prefix_text_wire_len(
                        total_val as u64,
                        desc,
                        self.schema,
                        term,
                        eff_enc,
                        prefix_bits,
                    );
                    let self_units = units_from_wire(actual_bits, Some(actual_chars))?;
                    let next_total = val_len.saturating_add(self_units);
                    if next_total == total_val {
                        converged = true;
                        break;
                    }
                    total_val = next_total;
                }
                if !converged {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Non-convergent prefixIncludesPrefixLength='yes' length for prefixLengthType '{}'",
                            desc.name
                        ),
                    ));
                }
                total_val as u64
            } else {
                let prefix_units = units_from_bits(prefix_bits)?;
                (val_len as u64).saturating_add(prefix_units as u64)
            }
        } else {
            val_len as u64
        };
        if let Some(max) = desc.max_inclusive {
            if i128::from(raw_val) > i128::from(max) {
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or("element");
                let msg = alloc::format!("Unparse Error: failed check {name} ({raw_val}) facet maxInclusive ({max})");
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        if let Some(min) = desc.min_inclusive {
            if i128::from(raw_val) < i128::from(min) {
                let name = self
                    .path_stack
                    .last()
                    .map(|(seg, _, _)| *seg)
                    .or_else(|| self.current_path.last_step().map(|s| s.raw_target()))
                    .unwrap_or("element");
                let msg = alloc::format!("Unparse Error: failed check {name} ({raw_val}) facet minInclusive ({min})");
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        Ok(raw_val)
    }

    fn emit_nested_prefix_length(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<Option<String>> {
        let is_text = desc.is_text();
        let mut nested_text: Option<String> = None;
        if let Some(ref nested_desc) = desc.nested {
            if (!is_text && !nested_desc.is_text())
                || desc.length_units == crate::schema::types::LengthUnits::Bits
                || nested_desc.length_units == crate::schema::types::LengthUnits::Bits
                || term.framing.length_units == crate::schema::types::LengthUnits::Bits
            {
                let msg = alloc::format!(
                    "Unparse Error: Nested dfdl:lengthKind='prefixed' is not supported (prefixLengthType '{}')",
                    desc.name
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
            if is_text {
                let prefix_text = Self::format_prefix_text(raw_val, desc, self.schema, term);
                if term.framing.encoding_error_policy_error {
                    if eff_enc.char_bits().is_some() {
                        if let Some(ch) = prefix_text
                            .chars()
                            .find(|&c| crate::encoding::strict_sub_byte_code(c, eff_enc).is_none())
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                    ch,
                                    ch as u32,
                                    eff_enc
                                ),
                            ));
                        }
                    } else if let Some(ch) =
                        crate::encoding::find_unmappable_char(&prefix_text, eff_enc)
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                                ch,
                                ch as u32,
                                eff_enc
                            ),
                        ));
                    }
                }
                let inner_len = if let Some(cb) = eff_enc.char_bits() {
                    let cb = cb.max(1);
                    match desc.length_units {
                        crate::schema::types::LengthUnits::Characters => prefix_text.chars().count(),
                        crate::schema::types::LengthUnits::Bytes => {
                            prefix_text.chars().count().saturating_mul(cb).div_ceil(8)
                        }
                        crate::schema::types::LengthUnits::Bits => {
                            prefix_text.chars().count().saturating_mul(cb)
                        }
                    }
                } else {
                    let encoded = crate::encoding::encode_text_string(&prefix_text, eff_enc);
                    match desc.length_units {
                        crate::schema::types::LengthUnits::Characters => prefix_text.chars().count(),
                        crate::schema::types::LengthUnits::Bytes => encoded.len(),
                        crate::schema::types::LengthUnits::Bits => encoded.len().saturating_mul(8),
                    }
                };
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    desc.prefix_includes_prefix_length,
                    desc.length_units,
                    eff_enc,
                )?;
                nested_text = Some(prefix_text);
            } else {
                let inner_len = match desc.length_units {
                    crate::schema::types::LengthUnits::Bits => prefix_bits,
                    crate::schema::types::LengthUnits::Bytes => {
                        if !prefix_bits.is_multiple_of(8) {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Binary prefix length ({} bits) is not byte-aligned for dfdl:lengthUnits='bytes' (prefixLengthType '{}')",
                                    prefix_bits, desc.name
                                ),
                            ));
                        }
                        prefix_bits / 8
                    }
                    crate::schema::types::LengthUnits::Characters => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Binary prefixLengthType '{}' cannot use dfdl:lengthUnits='characters'",
                                desc.name
                            ),
                        ));
                    }
                };
                self.write_prefix_length_desc(
                    inner_len,
                    nested_desc,
                    term,
                    desc.prefix_includes_prefix_length,
                    desc.length_units,
                    eff_enc,
                )?;
            }
        }
        Ok(nested_text)
    }

    fn emit_prefix_text_payload(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &crate::encoding::EncodingKind,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        let s = Self::format_prefix_text(raw_val, desc, self.schema, term);
        let is_pad_none = desc.text_pad_kind == Some(crate::schema::types::TextPadKind::None);
        let pad_c = desc.pad_char.unwrap_or(' ');
        let just = desc
            .text_number_justification
            .unwrap_or(crate::schema::types::TextJustification::Right);
        let is_sub_byte = eff_enc.char_bits().is_some();
        if desc.length_units == crate::schema::types::LengthUnits::Characters || is_sub_byte {
            let cb = eff_enc
                .char_bits()
                .unwrap_or_else(|| crate::encoding::encoding_char_width_bits(eff_enc))
                .max(1);
            let target_chars =
                prefix_bits.checked_div(cb).unwrap_or_else(|| prefix_bits.div_ceil(8));
            let s_chars = s.chars().count();
            if s_chars > target_chars {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Prefixed length value {} ({} chars) exceeds prefixLengthType '{}' width ({} chars)",
                        raw_val, s_chars, desc.name, target_chars
                    ),
                ));
            }
            if is_pad_none {
                self.write_prefix_text_segment(
                    &s,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                let written_bits = if is_sub_byte {
                    s_chars.saturating_mul(cb)
                } else {
                    crate::encoding::encode_text_string(&s, eff_enc)
                        .len()
                        .saturating_mul(8)
                };
                if prefix_bits > written_bits {
                    let fill = desc
                        .fill_byte
                        .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                    write_fill_padding(
                        self.writer,
                        fill,
                        prefix_bits.saturating_sub(written_bits),
                    )?;
                }
            } else {
                let out = if s_chars < target_chars {
                    let pad_len = target_chars.saturating_sub(s_chars);
                    let (left_pad, right_pad) = match just {
                        crate::schema::types::TextJustification::Left => (0, pad_len),
                        crate::schema::types::TextJustification::Center => {
                            let l = pad_len.div_ceil(2);
                            (l, pad_len.saturating_sub(l))
                        }
                        crate::schema::types::TextJustification::Right
                        | crate::schema::types::TextJustification::None => (pad_len, 0),
                    };
                    let mut padded = String::with_capacity(s.len().saturating_add(pad_len));
                    for _ in 0..left_pad {
                        padded.push(pad_c);
                    }
                    padded.push_str(&s);
                    for _ in 0..right_pad {
                        padded.push(pad_c);
                    }
                    padded
                } else {
                    s
                };
                let out_chars = out.chars().count();
                self.write_prefix_text_segment(
                    &out,
                    eff_enc,
                    term.framing.encoding_error_policy_error,
                )?;
                if is_sub_byte {
                    let written_bits = out_chars.saturating_mul(cb);
                    if prefix_bits > written_bits {
                        let fill = desc
                            .fill_byte
                            .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
                        write_fill_padding(
                            self.writer,
                            fill,
                            prefix_bits.saturating_sub(written_bits),
                        )?;
                    }
                }
            }
            return Ok(());
        }

        let target_bytes = prefix_bits / 8;
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = crate::encoding::find_unmappable_char(&s, eff_enc) {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_enc
                    ),
                ));
            }
        }
        let mut encoded_s = crate::encoding::encode_text_string(&s, eff_enc);
        if encoded_s.len() > target_bytes {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Prefixed length value {} ({} bytes) exceeds prefixLengthType '{}' width ({} bytes)",
                    raw_val,
                    encoded_s.len(),
                    desc.name,
                    target_bytes
                ),
            ));
        }
        if !is_pad_none && encoded_s.len() < target_bytes {
            let mut pad_str = String::new();
            pad_str.push(pad_c);
            if term.framing.encoding_error_policy_error {
                if let Some(ch) = crate::encoding::find_unmappable_char(&pad_str, eff_enc) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_enc
                        ),
                    ));
                }
            }
            let pad_bytes = crate::encoding::encode_text_string(&pad_str, eff_enc);
            if !pad_bytes.is_empty() {
                let rem = target_bytes.saturating_sub(encoded_s.len());
                let pad_slots = rem.checked_div(pad_bytes.len()).unwrap_or(0);
                let (left_slots, right_slots) = match just {
                    crate::schema::types::TextJustification::Left => (0, pad_slots),
                    crate::schema::types::TextJustification::Center => {
                        let l = pad_slots.div_ceil(2);
                        (l, pad_slots.saturating_sub(l))
                    }
                    crate::schema::types::TextJustification::Right
                    | crate::schema::types::TextJustification::None => (pad_slots, 0),
                };
                let mut full = Vec::with_capacity(target_bytes);
                for _ in 0..left_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                full.extend_from_slice(&encoded_s);
                for _ in 0..right_slots {
                    full.extend_from_slice(&pad_bytes);
                }
                encoded_s = full;
            }
        }
        self.writer.write_bytes(&encoded_s)?;
        let written_bits = encoded_s.len().saturating_mul(8);
        if prefix_bits > written_bits {
            let fill = desc
                .fill_byte
                .map_or_else(|| self.eff_fill_byte_value(term), |b| Ok(u64::from(b)))?;
            write_fill_padding(
                self.writer,
                fill,
                prefix_bits.saturating_sub(written_bits),
            )?;
        }
        Ok(())
    }

    fn emit_prefix_binary_payload(
        &mut self,
        raw_val: u64,
        desc: &crate::schema::semantic::PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_bo: crate::io::traits::ByteOrder,
        prefix_bits: usize,
    ) -> DFDLResult<()> {
        match desc.binary_number_rep {
            crate::schema::types::BinaryNumberRep::Packed => {
                let digits = alloc::format!("{}", raw_val);
                let bytes = crate::util::encode_packed_decimal_with_signs(
                    &digits,
                    false,
                    desc.binary_packed_sign_codes.as_deref().or_else(|| {
                        self.schema
                            .term_binary_format(term.id)
                            .and_then(|b| b.binary_packed_sign_codes.as_deref())
                    }),
                    desc.is_signed,
                )?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    8,
                    0x00,
                    0x00,
                    "packed decimal",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Bcd => {
                let bytes = crate::util::encode_bcd(raw_val, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    4,
                    0x00,
                    0x00,
                    "BCD",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Ibm4690Packed => {
                let digits = alloc::format!("{}", raw_val);
                let bytes = crate::util::encode_ibm4690_packed_digits(&digits, false);
                self.write_nibble_packed_bytes(
                    &bytes,
                    Some(prefix_bits),
                    4,
                    0xFF,
                    0x0F,
                    "IBM 4690 packed decimal",
                    DFDLErrorKind::SchemaDefinition,
                )
            }
            crate::schema::types::BinaryNumberRep::Binary => {
                let max_val = if desc.is_signed {
                    if prefix_bits == 0 {
                        0
                    } else if prefix_bits == 64 {
                        i64::MAX as u64
                    } else if prefix_bits > 64 {
                        u64::MAX
                    } else {
                        (1_u64 << prefix_bits.saturating_sub(1)).saturating_sub(1)
                    }
                } else if prefix_bits == 0 {
                    0
                } else if prefix_bits >= 64 {
                    u64::MAX
                } else {
                    (1_u64 << prefix_bits).saturating_sub(1)
                };
                if raw_val > max_val {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Prefix length value {} exceeds maximum for '{}' ({} bits)",
                            raw_val, desc.name, prefix_bits
                        ),
                    ));
                }
                if prefix_bits <= 64 {
                    let prefix_val_u64 =
                        self.order_prefix_bits_with_bo(raw_val, prefix_bits, eff_bo);
                    self.writer.write_bits(prefix_val_u64, prefix_bits)
                } else {
                    let total_bytes = prefix_bits.div_ceil(8);
                    if total_bytes > 1024 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Binary prefix length bit width exceeds 8192-bit limit",
                        ));
                    }
                    let rem8 = prefix_bits % 8;
                    let full_bytes = prefix_bits / 8;
                    let zero_full_bytes = full_bytes.saturating_sub(8);
                    if eff_bo == crate::io::traits::ByteOrder::LittleEndian {
                        for b in raw_val.to_le_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                    } else {
                        if rem8 > 0 {
                            self.writer.write_bits(0, rem8)?;
                        }
                        for _ in 0..zero_full_bytes {
                            self.writer.write_bits(0, 8)?;
                        }
                        for b in raw_val.to_be_bytes() {
                            self.writer.write_bits(u64::from(b), 8)?;
                        }
                    }
                    Ok(())
                }
            }
        }
    }

    fn order_prefix_bits_with_bo(
        &mut self,
        raw_val: u64,
        prefix_bits: usize,
        byte_order: ByteOrder,
    ) -> u64 {
        if byte_order == ByteOrder::LittleEndian
            && self.writer.bit_order() != crate::io::traits::BitOrder::LeastSignificantBitFirst
        {
            crate::util::order_integer_bytes_unparse(raw_val, prefix_bits, ByteOrder::LittleEndian)
        } else {
            raw_val
        }
    }
}
