//! Escape scheme scanning and unescaping (`escapeBlock` / `escapeCharacter`) for text parsing.
//!
//! Normative reference: [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161), [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136), [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::io::bitstream::BitReader;
use crate::io::traits::ByteSource;
use crate::schema::semantic::SemanticTerm;
use crate::schema::types::EscapeKind;
use crate::util::{try_extend_from_slice, try_push};

use super::super::ParserEngine;

/// Outcome from scanning byte-aligned delimited text with an escape scheme.
pub(super) struct ByteDelimitedEscapeResult {
    pub(super) already_trimmed: bool,
    pub(super) ec_opt: Option<String>,
    pub(super) eec_opt: Option<String>,
    pub(super) escape_char_delims: Option<Vec<EscapeDelimSpec>>,
}

/// Options for trimming and decoding sub-byte character codes.
pub(super) struct SubByteDecodeOpts<'a> {
    pub(super) encoding: &'a crate::encoding::EncodingKind,
    pub(super) char_bits: usize,
    pub(super) pad_raw_byte: Option<u8>,
    pub(super) trim_leading: bool,
    pub(super) trim_trailing: bool,
    pub(super) simple_type: crate::infoset::DfdlSimpleType,
    pub(super) encoding_error_policy_error: bool,
}

/// Request parameters for reading sub-byte delimited text with an escape scheme.
pub(super) struct SubByteEscapedDelimReq<'a> {
    pub(super) cb: usize,
    pub(super) sub_byte_encoding: &'a crate::encoding::EncodingKind,
    pub(super) scheme: &'a crate::schema::semantic::CompiledEscapeScheme,
    pub(super) term: &'a SemanticTerm,
    pub(super) pad_decoded: &'a str,
    pub(super) pad_raw_byte: Option<u8>,
    pub(super) trim_leading: bool,
    pub(super) trim_trailing: bool,
    pub(super) simple_type: crate::infoset::DfdlSimpleType,
    pub(super) builder: &'a InfosetBuilder,
    pub(super) elem_name: Option<&'a str>,
    pub(super) sep_str: Option<&'a str>,
    pub(super) term_str: Option<&'a str>,
}

/// Request parameters for reading byte-aligned delimited text with an escape scheme.
pub(super) struct ByteEscapedDelimReq<'a> {
    pub(super) scheme: &'a crate::schema::semantic::CompiledEscapeScheme,
    pub(super) term: &'a SemanticTerm,
    pub(super) pad_decoded: &'a str,
    pub(super) pad_raw_byte: Option<u8>,
    pub(super) trim_leading: bool,
    pub(super) trim_trailing: bool,
    pub(super) builder: &'a InfosetBuilder,
    pub(super) elem_name: Option<&'a str>,
    pub(super) sep_str: Option<&'a str>,
    pub(super) term_str: Option<&'a str>,
    pub(super) is_utf8: bool,
    pub(super) utf16_var: bool,
    pub(super) is_utf16_be: bool,
    pub(super) unit_bytes: usize,
    pub(super) unit_bits: usize,
}

/// Request parameters for unescaping a bounded payload string.
pub(super) struct BoundedUnescapeReq<'a> {
    pub(super) scheme: &'a crate::schema::semantic::CompiledEscapeScheme,
    pub(super) term: &'a SemanticTerm,
    pub(super) pad_decoded: &'a str,
    pub(super) trim_leading: bool,
    pub(super) trim_trailing: bool,
    pub(super) builder: &'a InfosetBuilder,
    pub(super) elem_name: Option<&'a str>,
}

/// Options for unescaping `escapeCharacter`-encoded text payloads.
pub(super) struct EscapeCharTextOpts<'a> {
    pub(super) ec: Option<&'a str>,
    pub(super) eec: Option<&'a str>,
    pub(super) extra_escaped: &'a [char],
    pub(super) policy: crate::schema::types::EscapeCharacterPolicy,
    pub(super) delimiters: &'a [EscapeDelimSpec],
    pub(super) pad_decoded: &'a str,
    pub(super) trim_leading: bool,
    pub(super) trim_trailing: bool,
    pub(super) encoding: Option<&'a crate::encoding::EncodingKind>,
}

/// Trims optional raw-byte pad codes (`%#rXX;` masked to `cb` bits) from sub-byte codes
/// and decodes the remaining code units according to `opts.encoding`.
pub(super) fn decode_trimmed_sub_byte_codes(
    codes: &[u64],
    opts: &SubByteDecodeOpts<'_>,
) -> DFDLResult<(String, bool)> {
    let cb = opts.char_bits;
    let sub_byte_encoding = opts.encoding;
    let pad_raw_byte = opts.pad_raw_byte;
    let trim_leading = opts.trim_leading;
    let trim_trailing = opts.trim_trailing;
    let simple_type = opts.simple_type;
    let encoding_error_policy_error = opts.encoding_error_policy_error;
    let slice = if let Some(rb) = pad_raw_byte {
        let mask = (1u64 << cb).saturating_sub(1);
        let pad_code = u64::from(rb) & mask;
        let start = if trim_leading {
            codes
                .iter()
                .position(|&c| c != pad_code)
                .unwrap_or(codes.len())
        } else {
            0
        };
        let end = if trim_trailing {
            codes
                .get(start..)
                .and_then(|s| {
                    s.iter()
                        .rposition(|&c| c != pad_code)
                        .map(|i| start.saturating_add(i).saturating_add(1))
                })
                .unwrap_or(start)
        } else {
            codes.len()
        };
        if simple_type.is_numeric()
            && !codes.is_empty()
            && crate::encoding::decode_sub_byte_char_strict(pad_code, sub_byte_encoding) == Some('0')
            && start >= end
        {
            codes.get(..1).unwrap_or(&[])
        } else {
            codes.get(start..end).unwrap_or(&[])
        }
    } else {
        codes
    };
    let mut out = String::with_capacity(slice.len());
    for &code in slice {
        out.push(decode_sub_byte_with_policy(
            code,
            sub_byte_encoding,
            encoding_error_policy_error,
        )?);
    }
    Ok((out, pad_raw_byte.is_some()))
}

/// Escaped delimiter specification preserving text and case sensitivity for conflict checks.
pub(super) struct EscapeDelimSpec {
    text: String,
    ignore_case: bool,
}


impl<'a> ParserEngine<'a> {
    fn eval_escape_char_prop_at(
        &mut self,
        scheme: &crate::schema::semantic::CompiledEscapeScheme,
        is_escape_escape: bool,
        term: &SemanticTerm,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<Option<String>> {
        let (raw_opt, key, allow_empty) = if is_escape_escape {
            (
                scheme.escape_escape_character.as_ref(),
                "escapeEscapeCharacter",
                true,
            )
        } else {
            (
                scheme.escape_character.as_ref(),
                "escapeCharacter",
                false,
            )
        };
        let Some(raw) = raw_opt else {
            return Ok(None);
        };
        if !crate::expr::is_expression(raw) {
            let lit = match crate::expr::PropertySyntax::parse(raw) {
                crate::expr::PropertySyntax::Literal(l) => l,
                _ => raw.as_str(),
            };
            return Ok((!allow_empty || !lit.is_empty()).then(|| String::from(lit)));
        }
        let origin = crate::schema::semantic::ExprOrigin::EscapeScheme(key);
        let ns = self.schema.term_origin_namespaces(term.id, origin);
        let precompiled = self.schema.term_expr_ast(term.id, origin).or(match key {
            "escapeCharacter" => scheme.escape_character_ast.as_deref(),
            "escapeEscapeCharacter" => scheme.escape_escape_character_ast.as_deref(),
            _ => None,
        });
        let evaluated = if let Some(ast) = precompiled {
            self.evaluate_ast_at(ast, builder, elem_name, Some(ns))?
        } else {
            self.evaluate_property_str_at_with_namespaces(raw, builder, elem_name, Some(ns))?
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
        Ok((!allow_empty || !decoded.is_empty()).then_some(decoded))
    }

    fn collect_escape_delimiters(
        &self,
        sep_str: Option<&str>,
        term_str: Option<&str>,
    ) -> Vec<EscapeDelimSpec> {
        let mut delims: Vec<EscapeDelimSpec> = Vec::new();
        let mut push_unique = |spec: EscapeDelimSpec| {
            if !spec.text.is_empty()
                && !delims
                    .iter()
                    .any(|e| e.text == spec.text && e.ignore_case == spec.ignore_case)
            {
                let _ = try_push(&mut delims, spec);
            }
        };
        if let Some(t) = term_str {
            push_unique(EscapeDelimSpec {
                text: String::from(t),
                ignore_case: self.delim_ignore_case,
            });
        }
        if let Some(s) = sep_str {
            push_unique(EscapeDelimSpec {
                text: String::from(s),
                ignore_case: self.delim_ignore_case,
            });
        }
        for d in self
            .in_scope_delimiters
            .iter()
            .rev()
            .chain(self.in_scope_terminators.iter().rev())
        {
            push_unique(EscapeDelimSpec {
                text: d.text.clone(),
                ignore_case: d.ignore_case,
            });
        }
        delims
    }

    /// Scans delimited text in sub-byte encodings while honoring `dfdl:escapeScheme`, returning `true` if padding was already trimmed.
    pub(super) fn read_sub_byte_delimited_escaped(
        &mut self,
        out: &mut String,
        req: &SubByteEscapedDelimReq<'_>,
    ) -> DFDLResult<bool> {
        let cb = req.cb;
        let sub_byte_encoding = req.sub_byte_encoding;
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let pad_raw_byte = req.pad_raw_byte;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let simple_type = req.simple_type;
        let builder = req.builder;
        let elem_name = req.elem_name;
        let sep_str = req.sep_str;
        let term_str = req.term_str;
        let ec = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        let bs = scheme.escape_block_start.as_deref();
        let be = scheme.escape_block_end.as_deref();

        let peek_sub_str = |engine: &mut Self, target: &str| -> bool {
            if target.is_empty() {
                return false;
            }
            let cp = engine.reader.checkpoint();
            let mut matched = true;
            for expected in target.chars() {
                match engine.reader.read_bits(cb) {
                    Ok(code)
                        if crate::encoding::decode_sub_byte_char(code, sub_byte_encoding) == expected => {}
                    _ => {
                        matched = false;
                        break;
                    }
                }
            }
            let _ = engine.reader.rollback(cp);
            matched
        };

        let consume_sub_chars = |engine: &mut Self, count: usize| -> DFDLResult<()> {
            for _ in 0..count {
                let _ = engine.reader.read_bits(cb)?;
            }
            Ok(())
        };

        let consume_sub_codes = |engine: &mut Self, count: usize, codes: &mut Vec<u64>| -> DFDLResult<()> {
            for _ in 0..count {
                let code = engine.reader.read_bits(cb)?;
                try_push(codes, code)?;
            }
            Ok(())
        };

        let pad_raw_code: Option<u64> = pad_raw_byte.map(|rb| {
            let mask = (1u64 << cb).saturating_sub(1);
            u64::from(rb) & mask
        });
        let peek_sub_pad = |engine: &mut Self| -> bool {
            if let Some(pad_code) = pad_raw_code {
                let cp = engine.reader.checkpoint();
                let matched = engine.reader.read_bits(cb).is_ok_and(|c| c == pad_code);
                let _ = engine.reader.rollback(cp);
                matched
            } else {
                peek_sub_str(engine, pad_decoded)
            }
        };
        let consume_sub_pad = |engine: &mut Self| -> DFDLResult<()> {
            if pad_raw_code.is_some() {
                consume_sub_chars(engine, 1)
            } else {
                consume_sub_chars(engine, pad_decoded.chars().count())
            }
        };

        match scheme.escape_kind {
            crate::schema::types::EscapeKind::EscapeBlock => {
                let bs_str = bs.unwrap_or("");
                let be_str = be.unwrap_or("");
                let mut is_block = !bs_str.is_empty() && peek_sub_str(self, bs_str);
                if !is_block
                    && !bs_str.is_empty()
                    && trim_leading
                    && (pad_raw_code.is_some()
                        || (!pad_decoded.is_empty() && pad_decoded != bs_str))
                {
                    let cp = self.reader.checkpoint();
                    let mut skipped = false;
                    while !peek_sub_str(self, bs_str) && peek_sub_pad(self) {
                        consume_sub_pad(self)?;
                        skipped = true;
                    }
                    if skipped && peek_sub_str(self, bs_str) {
                        is_block = true;
                    } else {
                        let _ = self.reader.rollback(cp);
                    }
                }

                if is_block {
                    consume_sub_chars(self, bs_str.chars().count())?;
                    loop {
                        if self.reader.available_bits() < cb {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }
                        if let Some(ref eec_s) = eec {
                            if !eec_s.is_empty() && peek_sub_str(self, eec_s) {
                                if !be_str.is_empty() && !be_str.starts_with(eec_s.as_str()) {
                                    let mut run_len: usize = 0;
                                    while peek_sub_str(self, eec_s) {
                                        consume_sub_chars(self, eec_s.chars().count())?;
                                        run_len = run_len.saturating_add(1);
                                    }
                                    if peek_sub_str(self, be_str) {
                                        for _ in 0..(run_len / 2) {
                                            out.push_str(eec_s);
                                        }
                                        if (run_len & 1) == 1 {
                                            consume_sub_chars(self, be_str.chars().count())?;
                                            out.push_str(be_str);
                                            continue;
                                        }
                                        let cp_close = self.reader.checkpoint();
                                        consume_sub_chars(self, be_str.chars().count())?;
                                        if trim_trailing
                                            && (pad_raw_code.is_some() || !pad_decoded.is_empty())
                                        {
                                            while !self.is_at_any_active_delimiter(sep_str, term_str)
                                                && peek_sub_pad(self)
                                            {
                                                consume_sub_pad(self)?;
                                            }
                                        }
                                        let closes = self.reader.available_bits() < cb
                                            || self.is_at_any_active_delimiter(sep_str, term_str);
                                        let _ = self.reader.rollback(cp_close);
                                        if !closes {
                                            consume_sub_chars(self, be_str.chars().count())?;
                                            out.push_str(be_str);
                                            continue;
                                        }
                                    } else {
                                        for _ in 0..run_len {
                                            out.push_str(eec_s);
                                        }
                                        continue;
                                    }
                                } else {
                                    let cp = self.reader.checkpoint();
                                    consume_sub_chars(self, eec_s.chars().count())?;
                                    let is_trailing_eec =
                                        if !be_str.is_empty() && peek_sub_str(self, eec_s) {
                                            let cp2 = self.reader.checkpoint();
                                            consume_sub_chars(self, eec_s.chars().count())?;
                                            let ok = if peek_sub_str(self, be_str) {
                                                consume_sub_chars(self, be_str.chars().count())?;
                                                if trim_trailing
                                                    && (pad_raw_code.is_some()
                                                        || !pad_decoded.is_empty())
                                                {
                                                    while !self
                                                        .is_at_any_active_delimiter(sep_str, term_str)
                                                        && peek_sub_pad(self)
                                                    {
                                                        consume_sub_pad(self)?;
                                                    }
                                                }
                                                self.reader.available_bits() < cb
                                                    || self.is_at_any_active_delimiter(sep_str, term_str)
                                            } else {
                                                false
                                            };
                                            let _ = self.reader.rollback(cp2);
                                            ok
                                        } else {
                                            false
                                        };
                                    if is_trailing_eec {
                                        consume_sub_chars(self, eec_s.chars().count())?;
                                        out.push_str(eec_s);
                                        continue;
                                    } else if !be_str.is_empty() && peek_sub_str(self, be_str) {
                                        consume_sub_chars(self, be_str.chars().count())?;
                                        out.push_str(be_str);
                                        continue;
                                    } else if be_str.starts_with(eec_s.as_str()) {
                                        let _ = self.reader.rollback(cp);
                                    } else {
                                        out.push_str(eec_s);
                                        continue;
                                    }
                                }
                            }
                        }
                        if !be_str.is_empty() && peek_sub_str(self, be_str) {
                            consume_sub_chars(self, be_str.chars().count())?;
                            if trim_trailing
                                && (pad_raw_code.is_some() || !pad_decoded.is_empty())
                            {
                                while !self.is_at_any_active_delimiter(sep_str, term_str)
                                    && peek_sub_pad(self)
                                {
                                    consume_sub_pad(self)?;
                                }
                            }
                            if self.reader.available_bits() >= cb
                                && !self.is_at_any_active_delimiter(sep_str, term_str)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                                ));
                            }
                            break;
                        }
                        let code = self.reader.read_bits(cb)?;
                        out.push(decode_sub_byte_with_policy(
                            code,
                            sub_byte_encoding,
                            term.framing.encoding_error_policy_error,
                        )?);
                    }
                    return Ok(true);
                }
            }
            EscapeKind::EscapeCharacter => {
                let ec_str = ec.as_deref().unwrap_or("");
                let delims = self.collect_escape_delimiters(sep_str, term_str);
                validate_escape_delim_conflicts(ec.as_deref(), eec.as_deref(), &delims, sub_byte_encoding)?;
                let mut codes: Vec<u64> = Vec::new();
                while self.reader.available_bits() >= cb {
                    if let Some(ref eec_s) = eec {
                        if !eec_s.is_empty() && peek_sub_str(self, eec_s) {
                            let cp = self.reader.checkpoint();
                            let codes_cp = codes.len();
                            consume_sub_codes(self, eec_s.chars().count(), &mut codes)?;
                            if !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                                consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                                continue;
                            } else if eec_s.as_str() == ec_str {
                                let _ = self.reader.rollback(cp);
                                codes.truncate(codes_cp);
                            } else {
                                continue;
                            }
                        }
                    }
                    if !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                        consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                        if let Some(&extra_ch) = scheme.extra_escaped_characters.iter().find(|&&c| {
                            let mut buf = [0u8; 4];
                            peek_sub_str(self, c.encode_utf8(&mut buf))
                        }) {
                            let _ = extra_ch;
                            consume_sub_codes(self, 1, &mut codes)?;
                            continue;
                        }
                        if scheme.escape_character_policy
                            == crate::schema::types::EscapeCharacterPolicy::Delimiters
                        {
                            if let Some(delim_bits) =
                                self.peek_active_delim_bits(sep_str, term_str)
                            {
                                let delim_chars = delim_bits.checked_div(cb).unwrap_or(0);
                                for _ in 0..delim_chars {
                                    if self.reader.available_bits() < cb {
                                        break;
                                    }
                                    consume_sub_codes(self, 1, &mut codes)?;
                                }
                            } else if let Some(ref eec_s) = eec {
                                if !eec_s.is_empty()
                                    && eec_s.as_str() != ec_str
                                    && peek_sub_str(self, eec_s)
                                {
                                    let cp = self.reader.checkpoint();
                                    consume_sub_chars(self, eec_s.chars().count())?;
                                    let mut probe_cp = self.reader.checkpoint();
                                    while !ec_str.is_empty() && peek_sub_str(self, ec_str) {
                                        consume_sub_chars(self, ec_str.chars().count())?;
                                        if peek_sub_str(self, eec_s) {
                                            consume_sub_chars(self, eec_s.chars().count())?;
                                            probe_cp = self.reader.checkpoint();
                                        } else {
                                            let _ = self.reader.rollback(probe_cp);
                                            break;
                                        }
                                    }
                                    let followed_by_ec =
                                        !ec_str.is_empty() && peek_sub_str(self, ec_str);
                                    let _ = self.reader.rollback(cp);
                                    if followed_by_ec {
                                        consume_sub_codes(self, eec_s.chars().count(), &mut codes)?;
                                    }
                                }
                            }
                            continue;
                        }
                        if eec.is_none() && peek_sub_str(self, ec_str) {
                            consume_sub_codes(self, ec_str.chars().count(), &mut codes)?;
                            continue;
                        }
                        // P1-27: ec escapes ONLY the single following character.
                        if self.reader.available_bits() >= cb {
                            consume_sub_codes(self, 1, &mut codes)?;
                        }
                        continue;
                    }
                    if self.is_at_any_active_delimiter(sep_str, term_str) {
                        break;
                    }
                    consume_sub_codes(self, 1, &mut codes)?;
                }
                let (decoded_raw, raw_trimmed) = decode_trimmed_sub_byte_codes(
                    &codes,
                    &SubByteDecodeOpts {
                        encoding: sub_byte_encoding,
                        char_bits: cb,
                        pad_raw_byte,
                        trim_leading,
                        trim_trailing,
                        simple_type,
                        encoding_error_policy_error: term.framing.encoding_error_policy_error,
                    },
                )?;
                let eff_pad = if raw_trimmed { "" } else { pad_decoded };
                *out = unescape_escape_character_text(
                    &decoded_raw,
                    &EscapeCharTextOpts {
                        ec: ec.as_deref(),
                        eec: eec.as_deref(),
                        extra_escaped: &scheme.extra_escaped_characters,
                        policy: scheme.escape_character_policy,
                        delimiters: &delims,
                        pad_decoded: eff_pad,
                        trim_leading,
                        trim_trailing,
                        encoding: Some(sub_byte_encoding),
                    },
                );
                return Ok(true);
            }
        }

        let mut codes: Vec<u64> = Vec::new();
        while !self.reader.is_eof() {
            if self.is_at_any_active_delimiter(sep_str, term_str) {
                break;
            }
            if self.reader.available_bits() < cb {
                break;
            }
            consume_sub_codes(self, 1, &mut codes)?;
        }
        let (decoded_s, raw_trimmed) = decode_trimmed_sub_byte_codes(
            &codes,
            &SubByteDecodeOpts {
                encoding: sub_byte_encoding,
                char_bits: cb,
                pad_raw_byte,
                trim_leading,
                trim_trailing,
                simple_type,
                encoding_error_policy_error: term.framing.encoding_error_policy_error,
            },
        )?;
        *out = decoded_s;
        Ok(raw_trimmed)
    }

    /// Scans delimited byte-aligned text while honoring `dfdl:escapeScheme` (`EscapeBlock` or `EscapeCharacter`).
    pub(super) fn read_byte_delimited_escaped(
        &mut self,
        req: &ByteEscapedDelimReq<'_>,
        bytes: &mut Vec<u8>,
    ) -> DFDLResult<ByteDelimitedEscapeResult> {
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let pad_raw_byte = req.pad_raw_byte;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let builder = req.builder;
        let elem_name = req.elem_name;
        let sep_str = req.sep_str;
        let term_str = req.term_str;
        let is_utf8 = req.is_utf8;
        let utf16_var = req.utf16_var;
        let is_utf16_be = req.is_utf16_be;
        let unit_bytes = req.unit_bytes;
        let unit_bits = req.unit_bits;

        let peek_bytes = |reader: &mut BitReader<dyn ByteSource + '_>, target: &[u8]| -> bool {
            if target.is_empty() {
                return false;
            }
            let cp = reader.checkpoint();
            for &expected in target {
                match reader.read_bits(8) {
                    Ok(b) if (b as u8) == expected => {}
                    _ => {
                        let _ = reader.rollback(cp);
                        return false;
                    }
                }
            }
            let _ = reader.rollback(cp);
            true
        };

        let consume_bytes = |reader: &mut BitReader<dyn ByteSource + '_>, count: usize| -> DFDLResult<()> {
            for _ in 0..count {
                let _ = reader.read_bits(8)?;
            }
            Ok(())
        };

        let ec_str_opt = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec_str_opt = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        let (ec_bytes_opt, eec_bytes_opt, bs_bytes_opt, be_bytes_opt, extra_escaped_bytes) = {
            let eff_enc = self.eff_encoding_ref_sir(term);
            let encode_if_mappable = |s: &str| -> Option<Vec<u8>> {
                if crate::encoding::traits::Encoding::find_unmappable_char(eff_enc, s).is_some() {
                    None
                } else {
                    Some(crate::encoding::encode_text_string(s, eff_enc))
                }
            };
            (
                ec_str_opt.as_deref().and_then(encode_if_mappable),
                eec_str_opt.as_deref().and_then(encode_if_mappable),
                scheme.escape_block_start.as_deref().and_then(encode_if_mappable),
                scheme.escape_block_end.as_deref().and_then(encode_if_mappable),
                scheme
                    .extra_escaped_characters
                    .iter()
                    .filter_map(|&ch| {
                        let mut buf = [0u8; 4];
                        encode_if_mappable(ch.encode_utf8(&mut buf))
                    })
                    .collect::<Vec<Vec<u8>>>(),
            )
        };

        let all_delimiters = if scheme.escape_kind == EscapeKind::EscapeCharacter {
            let delims = self.collect_escape_delimiters(sep_str, term_str);
            validate_escape_delim_conflicts(
                ec_str_opt.as_deref(),
                eec_str_opt.as_deref(),
                &delims,
                self.eff_encoding_ref_sir(term),
            )?;
            delims
        } else {
            Vec::new()
        };

        let pad_bytes = if let Some(rb) = pad_raw_byte {
            alloc::vec![rb]
        } else {
            crate::encoding::encode_text_string(pad_decoded, self.eff_encoding_ref_sir(term))
        };

        let mut already_trimmed = false;
        let mut escape_char_state: Option<(Option<String>, Option<String>, Vec<EscapeDelimSpec>)> =
            None;
        match scheme.escape_kind {
            crate::schema::types::EscapeKind::EscapeBlock => {
                let bs_bytes = bs_bytes_opt.as_deref().unwrap_or(&[]);
                let be_bytes = be_bytes_opt.as_deref().unwrap_or(&[]);
                let mut is_block = !bs_bytes.is_empty() && peek_bytes(self.reader, bs_bytes);
                if !is_block
                    && !bs_bytes.is_empty()
                    && trim_leading
                    && !pad_bytes.is_empty()
                    && pad_bytes != bs_bytes
                {
                    let pad_cp = self.reader.checkpoint();
                    let mut skipped_pad = false;
                    while !peek_bytes(self.reader, bs_bytes) && peek_bytes(self.reader, &pad_bytes) {
                        consume_bytes(self.reader, pad_bytes.len())?;
                        skipped_pad = true;
                    }
                    if skipped_pad && peek_bytes(self.reader, bs_bytes) {
                        is_block = true;
                    } else {
                        let _ = self.reader.rollback(pad_cp);
                    }
                }

                if is_block {
                    already_trimmed = true;
                    consume_bytes(self.reader, bs_bytes.len())?;
                    loop {
                        if self.reader.is_eof() {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }

                        if let Some(ref eec_bytes) = eec_bytes_opt {
                            if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                                if !be_bytes.is_empty() && !be_bytes.starts_with(eec_bytes) {
                                    let mut run_len: usize = 0;
                                    while peek_bytes(self.reader, eec_bytes) {
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        run_len = run_len.saturating_add(1);
                                    }
                                    if peek_bytes(self.reader, be_bytes) {
                                        for _ in 0..(run_len / 2) {
                                            for b in eec_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                        }
                                        if (run_len & 1) == 1 {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            for b in be_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                            continue;
                                        }
                                        let cp_close = self.reader.checkpoint();
                                        consume_bytes(self.reader, be_bytes.len())?;
                                        if trim_trailing && !pad_bytes.is_empty() {
                                            while !self.is_at_any_active_delimiter(sep_str, term_str)
                                                && peek_bytes(self.reader, &pad_bytes)
                                            {
                                                consume_bytes(self.reader, pad_bytes.len())?;
                                            }
                                        }
                                        let closes = self.reader.is_eof()
                                            || self.is_at_any_active_delimiter(sep_str, term_str);
                                        let _ = self.reader.rollback(cp_close);
                                        if !closes {
                                            consume_bytes(self.reader, be_bytes.len())?;
                                            for b in be_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                            continue;
                                        }
                                    } else {
                                        for _ in 0..run_len {
                                            for b in eec_bytes {
                                                try_push(bytes, *b)?;
                                            }
                                        }
                                        continue;
                                    }
                                } else {
                                    let cp = self.reader.checkpoint();
                                    consume_bytes(self.reader, eec_bytes.len())?;
                                    let is_trailing_eec =
                                        if !be_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                                            let cp2 = self.reader.checkpoint();
                                            consume_bytes(self.reader, eec_bytes.len())?;
                                            let ok = if peek_bytes(self.reader, be_bytes) {
                                                consume_bytes(self.reader, be_bytes.len())?;
                                                if trim_trailing && !pad_bytes.is_empty() {
                                                    while !self
                                                        .is_at_any_active_delimiter(sep_str, term_str)
                                                        && peek_bytes(self.reader, &pad_bytes)
                                                    {
                                                        consume_bytes(self.reader, pad_bytes.len())?;
                                                    }
                                                }
                                                self.reader.is_eof()
                                                    || self.is_at_any_active_delimiter(sep_str, term_str)
                                            } else {
                                                false
                                            };
                                            let _ = self.reader.rollback(cp2);
                                            ok
                                        } else {
                                            false
                                        };
                                    if is_trailing_eec {
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        for b in eec_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    } else if !be_bytes.is_empty() && peek_bytes(self.reader, be_bytes) {
                                        consume_bytes(self.reader, be_bytes.len())?;
                                        for b in be_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    } else if be_bytes.starts_with(eec_bytes) {
                                        let _ = self.reader.rollback(cp);
                                    } else {
                                        for b in eec_bytes {
                                            try_push(bytes, *b)?;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }

                        if !be_bytes.is_empty() && peek_bytes(self.reader, be_bytes) {
                            consume_bytes(self.reader, be_bytes.len())?;
                            if trim_trailing && !pad_bytes.is_empty() {
                                while !self.is_at_any_active_delimiter(sep_str, term_str)
                                    && peek_bytes(self.reader, &pad_bytes)
                                {
                                    consume_bytes(self.reader, pad_bytes.len())?;
                                }
                            }
                            if !self.reader.is_eof()
                                && !self.is_at_any_active_delimiter(sep_str, term_str)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                                ));
                            }
                            break;
                        }

                        if self.reader.available_bits() < unit_bits {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                            ));
                        }
                        for _ in 0..unit_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                    }
                } else {
                    while !self.reader.is_eof() {
                        if self.is_at_any_active_delimiter(sep_str, term_str) {
                            break;
                        }
                        if self.reader.available_bits() < unit_bits {
                            let tail_bytes = self.reader.available_bits() / 8;
                            for _ in 0..tail_bytes {
                                let b = self.reader.read_bits(8)? as u8;
                                try_push(bytes, b)?;
                            }
                            break;
                        }
                        self.read_one_delimited_char_unit(
                            is_utf8,
                            utf16_var,
                            is_utf16_be,
                            unit_bytes,
                            bytes,
                        )?;
                    }
                }
            }
            crate::schema::types::EscapeKind::EscapeCharacter => {
                let ec_bytes = ec_bytes_opt.as_deref().unwrap_or(&[]);
                let eec_bytes_opt = eec_bytes_opt.as_deref();
                let mut ec_stop_table = if unit_bytes == 1 {
                    self.build_ascii_stop_table(sep_str, term_str)
                } else {
                    None
                };
                if let Some(ref mut tbl) = ec_stop_table {
                    if let Some(&b0) = ec_bytes.first() {
                        if let Some(slot) = tbl.get_mut(b0 as usize) {
                            *slot = true;
                        }
                    }
                    if let Some(eec_bytes) = eec_bytes_opt {
                        if let Some(&b0) = eec_bytes.first() {
                            if let Some(slot) = tbl.get_mut(b0 as usize) {
                                *slot = true;
                            }
                        }
                    }
                }

                while !self.reader.is_eof() {
                    if let Some(ref tbl) = ec_stop_table {
                        let rem = self.reader.remaining_bytes();
                        if rem > 0 {
                            if let Some(slice) = self.reader.peek_bytes(rem.min(4096)) {
                                let run_len = slice
                                    .iter()
                                    .position(|&b| tbl.get(b as usize).copied().unwrap_or(false))
                                    .unwrap_or(slice.len());
                                if run_len > 0 {
                                    if let Some(prefix) = slice.get(..run_len) {
                                        try_extend_from_slice(bytes, prefix)?;
                                        self.reader.skip_bits(prefix.len().saturating_mul(8))?;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(eec_bytes) = eec_bytes_opt {
                        if !eec_bytes.is_empty() && peek_bytes(self.reader, eec_bytes) {
                            let cp = self.reader.checkpoint();
                            consume_bytes(self.reader, eec_bytes.len())?;
                            if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                                consume_bytes(self.reader, ec_bytes.len())?;
                                try_extend_from_slice(bytes, eec_bytes)?;
                                try_extend_from_slice(bytes, ec_bytes)?;
                                continue;
                            } else if eec_bytes == ec_bytes {
                                let _ = self.reader.rollback(cp);
                            } else {
                                try_extend_from_slice(bytes, eec_bytes)?;
                                continue;
                            }
                        }
                    }

                    let _ = &all_delimiters;
                    if !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                        consume_bytes(self.reader, ec_bytes.len())?;
                        try_extend_from_slice(bytes, ec_bytes)?;

                        let mut matched_extra = None;
                        for extra_b in &extra_escaped_bytes {
                            if !extra_b.is_empty() && peek_bytes(self.reader, extra_b) {
                                matched_extra = Some(extra_b.clone());
                                break;
                            }
                        }
                        if let Some(extra_b) = matched_extra {
                            consume_bytes(self.reader, extra_b.len())?;
                            try_extend_from_slice(bytes, &extra_b)?;
                            continue;
                        }

                        if scheme.escape_character_policy
                            == crate::schema::types::EscapeCharacterPolicy::Delimiters
                        {
                            if let Some(delim_bits) = self.peek_active_delim_bits(sep_str, term_str) {
                                let delim_bytes = delim_bits / 8;
                                for _ in 0..delim_bytes {
                                    let b = self.reader.read_bits(8)? as u8;
                                    try_push(bytes, b)?;
                                }
                            } else if let Some(eec_bytes) = eec_bytes_opt {
                                if !eec_bytes.is_empty()
                                    && eec_bytes != ec_bytes
                                    && peek_bytes(self.reader, eec_bytes)
                                {
                                    let cp = self.reader.checkpoint();
                                    consume_bytes(self.reader, eec_bytes.len())?;
                                    let mut probe_cp = self.reader.checkpoint();
                                    while !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes) {
                                        consume_bytes(self.reader, ec_bytes.len())?;
                                        if peek_bytes(self.reader, eec_bytes) {
                                            consume_bytes(self.reader, eec_bytes.len())?;
                                            probe_cp = self.reader.checkpoint();
                                        } else {
                                            let _ = self.reader.rollback(probe_cp);
                                            break;
                                        }
                                    }
                                    let followed_by_ec =
                                        !ec_bytes.is_empty() && peek_bytes(self.reader, ec_bytes);
                                    let _ = self.reader.rollback(cp);
                                    if followed_by_ec {
                                        consume_bytes(self.reader, eec_bytes.len())?;
                                        try_extend_from_slice(bytes, eec_bytes)?;
                                    }
                                }
                            }
                            continue;
                        }

                        if eec_bytes_opt.is_none() && peek_bytes(self.reader, ec_bytes) {
                            consume_bytes(self.reader, ec_bytes.len())?;
                            try_extend_from_slice(bytes, ec_bytes)?;
                            continue;
                        }

                        if self.reader.available_bits() >= unit_bits {
                            if is_utf8 {
                                self.read_utf8_char_bytes(bytes, None)?;
                            } else {
                                for _ in 0..unit_bytes {
                                    let b = self.reader.read_bits(8)? as u8;
                                    try_push(bytes, b)?;
                                }
                            }
                            continue;
                        } else {
                            break;
                        }
                    }

                    if self.is_at_any_active_delimiter(sep_str, term_str) {
                        break;
                    }
                    if self.reader.available_bits() < unit_bits {
                        let tail_bytes = self.reader.available_bits() / 8;
                        for _ in 0..tail_bytes {
                            let b = self.reader.read_bits(8)? as u8;
                            try_push(bytes, b)?;
                        }
                        break;
                    }

                    self.read_one_delimited_char_unit(
                        is_utf8,
                        utf16_var,
                        is_utf16_be,
                        unit_bytes,
                        bytes,
                    )?;
                }
                escape_char_state = Some((ec_str_opt, eec_str_opt, all_delimiters));
            }
        }
        let (ec_opt, eec_opt, escape_char_delims) = match escape_char_state {
            Some((ec, eec, delims)) => (ec, eec, Some(delims)),
            None => (None, None, None),
        };
        Ok(ByteDelimitedEscapeResult {
            already_trimmed,
            ec_opt,
            eec_opt,
            escape_char_delims,
        })
    }

    /// Removes `dfdl:escapeScheme` escape markup from an already-read bounded payload string
    /// (explicit, prefixed, pattern, or `endOfParent` length kinds per DFDL §13.2.1).
    /// Returns `(unescaped_text, already_trimmed)`.
    pub(super) fn unescape_bounded_text(
        &mut self,
        raw: &str,
        req: &BoundedUnescapeReq<'_>,
    ) -> DFDLResult<(String, bool)> {
        let scheme = req.scheme;
        let term = req.term;
        let pad_decoded = req.pad_decoded;
        let trim_leading = req.trim_leading;
        let trim_trailing = req.trim_trailing;
        let builder = req.builder;
        let elem_name = req.elem_name;
        let ec = self.eval_escape_char_prop_at(scheme, false, term, builder, elem_name)?;
        let eec = self.eval_escape_char_prop_at(scheme, true, term, builder, elem_name)?;
        let bs = scheme.escape_block_start.as_deref();
        let be = scheme.escape_block_end.as_deref();

        match scheme.escape_kind {
            EscapeKind::EscapeBlock => {
                let bs_str = bs.unwrap_or("");
                let be_str = be.unwrap_or("");
                if bs_str.is_empty() {
                    return Ok((String::from(raw), false));
                }
                let mut rest = raw;
                if !rest.starts_with(bs_str)
                    && trim_leading
                    && !pad_decoded.is_empty()
                    && pad_decoded != bs_str
                {
                    let pad_cp = rest;
                    while !rest.starts_with(bs_str) {
                        if let Some(after_pad) = rest.strip_prefix(pad_decoded) {
                            rest = after_pad;
                        } else {
                            break;
                        }
                    }
                    if !rest.starts_with(bs_str) {
                        rest = pad_cp;
                    }
                }
                let Some(mut inner) = rest.strip_prefix(bs_str) else {
                    return Ok((String::from(raw), false));
                };

                let mut out = String::with_capacity(inner.len());
                let mut found_end = false;
                while !inner.is_empty() {
                    if let Some(ref eec_s) = eec {
                        if !eec_s.is_empty() && inner.starts_with(eec_s.as_str()) {
                            if !be_str.is_empty() && !be_str.starts_with(eec_s.as_str()) {
                                let mut run_len: usize = 0;
                                let mut after_run = inner;
                                while let Some(next) = after_run.strip_prefix(eec_s.as_str()) {
                                    run_len = run_len.saturating_add(1);
                                    after_run = next;
                                }
                                if let Some(after_be) = after_run.strip_prefix(be_str) {
                                    for _ in 0..(run_len / 2) {
                                        out.push_str(eec_s);
                                    }
                                    if (run_len & 1) == 1 {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                    let mut probe = after_be;
                                    if trim_trailing && !pad_decoded.is_empty() {
                                        while let Some(a) = probe.strip_prefix(pad_decoded) {
                                            probe = a;
                                        }
                                    }
                                    if probe.is_empty() {
                                        inner = after_run;
                                    } else {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                } else {
                                    for _ in 0..run_len {
                                        out.push_str(eec_s);
                                    }
                                    inner = after_run;
                                    continue;
                                }
                            } else if let Some(after_eec) = inner.strip_prefix(eec_s.as_str()) {
                                if !be_str.is_empty() {
                                    if let Some(after_eec2) = after_eec.strip_prefix(eec_s.as_str())
                                    {
                                        if let Some(mut after_close) =
                                            after_eec2.strip_prefix(be_str)
                                        {
                                            if trim_trailing && !pad_decoded.is_empty() {
                                                while let Some(a) =
                                                    after_close.strip_prefix(pad_decoded)
                                                {
                                                    after_close = a;
                                                }
                                            }
                                            if after_close.is_empty() {
                                                out.push_str(eec_s);
                                                inner = after_eec2;
                                                continue;
                                            }
                                        }
                                    }
                                    if let Some(after_be) = after_eec.strip_prefix(be_str) {
                                        out.push_str(be_str);
                                        inner = after_be;
                                        continue;
                                    }
                                }
                                if !be_str.starts_with(eec_s.as_str()) {
                                    out.push_str(eec_s);
                                    inner = after_eec;
                                    continue;
                                }
                            }
                        }
                    }
                    if !be_str.is_empty() {
                        if let Some(after_be) = inner.strip_prefix(be_str) {
                            inner = after_be;
                            found_end = true;
                            break;
                        }
                    }
                    if let Some(ch) = inner.chars().next() {
                        out.push(ch);
                        if let Some(next_slice) = inner.get(ch.len_utf8()..) {
                            inner = next_slice;
                        } else {
                            break;
                        }
                    }
                }
                if !found_end {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Unclosed escape block: end of data reached before escapeBlockEnd",
                    ));
                }
                if trim_trailing && !pad_decoded.is_empty() {
                    while let Some(after_pad) = inner.strip_prefix(pad_decoded) {
                        inner = after_pad;
                    }
                }
                if !inner.is_empty() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Unexpected trailing characters after escapeBlockEnd",
                    ));
                }
                Ok((out, true))
            }
            EscapeKind::EscapeCharacter => {
                // DFDL §13.2.1: Bounded elements are not delimited by in-scope delimiters, so only
                // ec/eec/extraEscapedCharacters apply (no terminating delimiter unescaping).
                let eff_enc = self.eff_encoding_sir(term);
                Ok((
                    unescape_escape_character_text(
                        raw,
                        &EscapeCharTextOpts {
                            ec: ec.as_deref(),
                            eec: eec.as_deref(),
                            extra_escaped: &scheme.extra_escaped_characters,
                            policy: scheme.escape_character_policy,
                            delimiters: &[],
                            pad_decoded,
                            trim_leading,
                            trim_trailing,
                            encoding: Some(&eff_enc),
                        },
                    ),
                    true,
                ))
            }
        }
    }
}

/// Trims raw leading/trailing `pad_decoded` before unescaping `escapeCharacter`/`escapeEscapeCharacter`
/// per TDML-governed DFDL-7-089R (`SimpleTypes.tdml::padding_escape`).
pub(super) fn unescape_escape_character_text(raw: &str, opts: &EscapeCharTextOpts<'_>) -> String {
    let ec = opts.ec;
    let eec = opts.eec;
    let extra_escaped = opts.extra_escaped;
    let policy = opts.policy;
    let delimiters = opts.delimiters;
    let pad_decoded = opts.pad_decoded;
    let trim_leading = opts.trim_leading;
    let trim_trailing = opts.trim_trailing;
    let encoding = opts.encoding;
    let mut s = raw;
    if !pad_decoded.is_empty() {
        if trim_leading {
            while let Some(next) = s.strip_prefix(pad_decoded) {
                s = next;
            }
        }
        if trim_trailing {
            while let Some(next) = s.strip_suffix(pad_decoded) {
                s = next;
            }
        }
    }
    let ec_str = ec.unwrap_or("");
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(eec_s) = eec {
            if !eec_s.is_empty() {
                if let Some(after_eec) = rest.strip_prefix(eec_s) {
                    if !ec_str.is_empty() {
                        if let Some(after_ec) = after_eec.strip_prefix(ec_str) {
                            out.push_str(ec_str);
                            rest = after_ec;
                            continue;
                        }
                    }
                    if eec_s != ec_str {
                        out.push_str(eec_s);
                        rest = after_eec;
                        continue;
                    }
                }
            }
        }
        if !ec_str.is_empty() {
            if let Some(after_ec) = rest.strip_prefix(ec_str) {
                if let Some((extra_ch, after_extra)) = after_ec
                    .chars()
                    .next()
                    .filter(|c| extra_escaped.contains(c))
                    .and_then(|c| after_ec.get(c.len_utf8()..).map(|n| (c, n)))
                {
                    out.push(extra_ch);
                    rest = after_extra;
                    continue;
                }
                if policy == crate::schema::types::EscapeCharacterPolicy::Delimiters {
                    let max_delim = delimiters
                        .iter()
                        .filter_map(|d| {
                            crate::kernel::parser::delimiters::match_delim_prefix_str_with_encoding(
                                &d.text,
                                after_ec,
                                d.ignore_case,
                                encoding,
                            )
                        })
                        .max();
                    if let Some(dlen) = max_delim {
                        if dlen > 0 {
                            out.push_str(after_ec.get(..dlen).unwrap_or(""));
                            rest = after_ec.get(dlen..).unwrap_or("");
                            continue;
                        }
                    }
                    if let Some(eec_s) = eec {
                        if !eec_s.is_empty() && eec_s != ec_str {
                            if let Some(after_eec) = after_ec.strip_prefix(eec_s) {
                                let mut probe = after_eec;
                                while let Some(p_ec) = probe.strip_prefix(ec_str) {
                                    if let Some(p_eec) = p_ec.strip_prefix(eec_s) {
                                        probe = p_eec;
                                    } else {
                                        break;
                                    }
                                }
                                if probe.starts_with(ec_str) {
                                    out.push_str(eec_s);
                                    rest = after_eec;
                                    continue;
                                }
                            }
                        }
                    }
                    out.push_str(ec_str);
                    rest = after_ec;
                    continue;
                }
                if eec.is_none() {
                    if let Some(after_ec2) = after_ec.strip_prefix(ec_str) {
                        out.push_str(ec_str);
                        rest = after_ec2;
                        continue;
                    }
                }
                // P1-27: ec escapes ONLY the single following character.
                if let Some(ch) = after_ec.chars().next() {
                    out.push(ch);
                    rest = after_ec.get(ch.len_utf8()..).unwrap_or("");
                } else {
                    rest = "";
                }
                continue;
            }
        }
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = rest.get(ch.len_utf8()..).unwrap_or("");
        } else {
            break;
        }
    }
    out
}

/// Validates `escapeCharacter` and `escapeEscapeCharacter` do not prefix any active delimiter (§13.2.1).
fn validate_escape_delim_conflicts(
    ec_opt: Option<&str>,
    eec_opt: Option<&str>,
    delims: &[EscapeDelimSpec],
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<()> {
    for (prop_opt, key) in [(ec_opt, "escapeCharacter"), (eec_opt, "escapeEscapeCharacter")] {
        let Some(ch_str) = prop_opt else {
            continue;
        };
        if let Some(ch) = ch_str.chars().next() {
            for d in delims {
                if crate::kernel::parser::delimiters::delim_starts_with_char(
                    &d.text,
                    ch,
                    d.ignore_case,
                    encoding,
                ) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:terminator and dfdl:separator may not begin with the dfdl:{} '{}'",
                            key, ch_str
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Decodes one sub-byte character code unit, enforcing `encodingErrorPolicy="error"`
/// when strict lookup fails on an unmapped code point (DFDL §11.2.1).
fn decode_sub_byte_with_policy(
    code: u64,
    encoding: &crate::encoding::EncodingKind,
    error_policy: bool,
) -> DFDLResult<char> {
    if let Some(ch) = crate::encoding::decode_sub_byte_char_strict(code, encoding) {
        return Ok(ch);
    }
    if error_policy {
        let msg = alloc::format!(
            "Parse Error: Unmapped sub-byte code {:#x} for encoding {} with encodingErrorPolicy 'error'",
            code, encoding
        );
        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
    }
    Ok(crate::encoding::decode_sub_byte_char(code, encoding))
}
