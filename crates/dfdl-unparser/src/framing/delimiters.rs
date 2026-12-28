//! Delimiter resolution, encoding, active-stack tracking, and emission for unparsing.

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use super::{decode_unparse_delimiter, delimiter_has_raw_byte_entity};
use crate::{value_into_string, UnparserEngine};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_kernel::shared::delimiters::{decode_unparse_delimiter_pieces, UnparseDelimPiece};
use dfdl_sir::semantic::{DelimiterKind, ExprOrigin, SemanticTerm};

impl<'a> UnparserEngine<'a> {
    /// Resolves a term's delimiter specification (`separator`, `initiator`, or `terminator`),
    /// evaluating precompiled or dynamically parsed DFDL expressions when required.
    ///
    /// Identifies which delimiter property `raw_delim` belongs to (using `prop_hint` when known or
    /// matching against `term`'s static/dynamic introspection metadata), evaluates any runtime
    /// expression AST, and validates DFDL character entities in evaluated expression results.
    ///
    /// # Arguments
    /// - `prop_hint`: Known property name (`"separator"`, `"initiator"`, `"terminator"`) or `""` to auto-detect.
    /// - `raw_delim`: Raw property literal or `{expr}` string from schema metadata.
    /// - `term`: `SemanticTerm` owning the delimiter property.
    ///
    /// # Returns
    /// A tuple `(evaluated_or_literal, prop_name)` where `prop_name` is `"separator"`, `"initiator"`,
    /// `"terminator"`, or `"delimiter"`.
    ///
    /// # Errors
    /// Returns `SchemaDefinition` or expression evaluation / suspension errors if parsing or
    /// evaluating a dynamic delimiter expression fails or yields invalid DFDL entities.
    ///
    /// # Implementation Notes
    /// - `prop_hint` is supplied by `emit_term_delimiter` and `push_term_active_delimiters` when the
    ///   originating property (`"initiator"`, `"separator"`, or `"terminator"`) is already known,
    ///   skipping `term_property_introspection` lookups on the hot path.
    /// - When `prop_hint` is `""` (e.g., `eval_first_delimiter_alt`), introspection metadata resolves
    ///   which property `raw_delim` belongs to before falling back to ad-hoc `PropertySyntax::parse`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression evaluation
    fn eval_delimiter_spec<'d>(
        &mut self,
        prop_hint: &str,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<(Cow<'d, str>, &'d str)> {
        // Match `prop_hint` directly (or static delimiter pool raw text) with zero
        // `term_property_introspection` reads or runtime `parse_expr()` calls (`SIR-01`/`SIR-04`).
        use dfdl_sir::semantic::DynamicPropertyKey;
        let (matched_known, prop_name, is_dyn, origin) = match prop_hint {
            "separator" => (
                true,
                "separator",
                term.framing.separator == DelimiterKind::Dynamic,
                Some(ExprOrigin::DynamicProperty(DynamicPropertyKey::Separator)),
            ),
            "initiator" => (
                true,
                "initiator",
                term.framing.initiator == DelimiterKind::Dynamic,
                Some(ExprOrigin::DynamicProperty(DynamicPropertyKey::Initiator)),
            ),
            "terminator" => (
                true,
                "terminator",
                term.framing.terminator == DelimiterKind::Dynamic,
                Some(ExprOrigin::DynamicProperty(DynamicPropertyKey::Terminator)),
            ),
            _ if self.core.schema.static_delim_raw(term.framing.separator) == Some(raw_delim) => {
                (true, "separator", false, None)
            }
            _ if self.core.schema.static_delim_raw(term.framing.initiator) == Some(raw_delim) => {
                (true, "initiator", false, None)
            }
            _ if self.core.schema.static_delim_raw(term.framing.terminator) == Some(raw_delim) => {
                (true, "terminator", false, None)
            }
            _ => (false, "delimiter", false, None),
        };

        let (eval_str, was_expr): (Cow<'d, str>, bool) = if is_dyn {
            let Some(orig) = origin else {
                return Ok((Cow::Borrowed(raw_delim), prop_name));
            };
            let Some(ast) = self
                .core
                .schema
                .resolve_term_expr(term.id, orig)?
                .and_then(|e| e.ast.as_ref())
            else {
                return Ok((Cow::Borrowed(""), prop_name));
            };
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            (Cow::Owned(value_into_string(val)), true)
        } else if matched_known {
            // Static delimiter property known to be literal: return without reparsing `{...}`.
            (Cow::Borrowed(raw_delim), false)
        } else {
            // Non-dynamic ad-hoc literal string (e.g., `nilValue`): unescape `{{`/`}}` without `parse_expr`.
            match dfdl_core::expr::PropertySyntax::parse(raw_delim) {
                dfdl_core::expr::PropertySyntax::Literal(lit) => (Cow::Borrowed(lit), false),
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                        unterminated,
                    ));
                }
                dfdl_core::expr::PropertySyntax::Expression(_) => {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR invariant error: uncompiled dynamic delimiter expression reached eval_delimiter_spec",
                    ));
                }
            }
        };
        // Validate any DFDL entities produced dynamically by an expression.
        if was_expr {
            dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name,
                eval_str.as_ref(),
            )?;
        }
        Ok((eval_str, prop_name))
    }

    /// Evaluates a delimiter expression (unless `raw_delim` matches `term`'s literal-only `nilValue`)
    /// and selects its first whitespace-separated alternative for unparsing.
    ///
    /// # Implementation Notes
    /// Preserves `Cow::Borrowed` when the delimiter comes from a static literal so callers can run
    /// fast paths without allocating a temporary `String`.
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter or `nilValue` specification string.
    /// - `term`: `SemanticTerm` providing expression and nil-plan context.
    ///
    /// # Returns
    /// The first alternative token (still containing any DFDL `%...;` entities) as a `Cow<'d, str>`.
    ///
    /// # Errors
    /// Propagates any error from evaluating a dynamic delimiter expression via `eval_delimiter_spec`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Delimiter alternatives during unparsing
    pub(crate) fn eval_first_delimiter_alt<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        // Empty delimiter property yields empty slice immediately.
        if raw_delim.is_empty() {
            return Ok(Cow::Borrowed(""));
        }
        // `dfdl:nilValue` is literal-only (not a DFDL expression) — skip expression parsing if matched.
        if self
            .core
            .schema
            .term_nil_plan(term.id)
            .is_some_and(|n| match &n.spec {
                dfdl_sir::semantic::CompiledNilSpec::LiteralCharacter(c) => {
                    c.token.as_ref() == raw_delim
                }
                dfdl_sir::semantic::CompiledNilSpec::LiteralValue(alts) => {
                    alts.first().is_some_and(|a| a.token.as_ref() == raw_delim)
                }
                _ => false,
            })
        {
            return Ok(Cow::Borrowed(
                dfdl_kernel::shared::delimiters::first_delimiter_alternative(raw_delim),
            ));
        }
        let (eval_str, _) = self.eval_delimiter_spec("", raw_delim, term)?;

        // If delimiter contains alternatives, choose the first alternative for unparsing (DFDL §12.3)
        match eval_str {
            // Borrow subslice directly when `eval_delimiter_spec` returned a static literal.
            Cow::Borrowed(borrowed_str) => Ok(Cow::Borrowed(
                dfdl_kernel::shared::delimiters::first_delimiter_alternative(borrowed_str),
            )),
            // Extract owned string when `eval_delimiter_spec` evaluated a dynamic expression.
            Cow::Owned(ref owned_str) => Ok(Cow::Owned(alloc::string::ToString::to_string(
                dfdl_kernel::shared::delimiters::first_delimiter_alternative(owned_str.as_str()),
            ))),
        }
    }

    /// Returns `true` if `s` contains an unescaped `%NL;` entity, skipping `%%` literal percent pairs.
    ///
    /// Used to avoid resolving `dfdl:outputNewLine` (which can be a runtime expression) when `%NL;`
    /// does not actually appear in a delimiter alternative.
    ///
    /// # Implementation Notes
    /// Runs in `O(n)` single pass over `s.as_bytes()`, avoiding regex or full entity-parser allocation.
    ///
    /// # Arguments
    /// - `s`: Single delimiter alternative string to scan.
    ///
    /// # Returns
    /// `true` when an unescaped `%NL;` sequence is found anywhere in `s`.
    /// Delegates to [`dfdl_sir::common::contains_unescaped_nl_entity`].
    #[inline]
    fn contains_unescaped_nl_entity(s: &str) -> bool {
        dfdl_sir::common::contains_unescaped_nl_entity(s)
    }

    /// Resolves a delimiter property to its decoded first alternative string for unparsing.
    ///
    /// Evaluates any dynamic delimiter expression, selects the first whitespace-separated
    /// alternative, resolves `dfdl:outputNewLine` if `%NL;` appears unescaped, and decodes DFDL
    /// character entities (`%SP;`, `%HT;`, etc.).
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter property string or expression.
    /// - `term`: `SemanticTerm` providing encoding/newline and expression context.
    ///
    /// # Returns
    /// Decoded delimiter text (`Cow::Borrowed` when static and entity-free).
    ///
    /// # Errors
    /// Propagates dynamic delimiter or `outputNewLine` expression evaluation and validation errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Unparse first-alternative rule
    #[cfg(test)]
    pub(crate) fn resolve_delimiter_string<'d>(
        &mut self,
        raw_delim: &'d str,
        term: &'d SemanticTerm,
    ) -> DFDLResult<Cow<'d, str>> {
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?;
        match first_alt {
            Cow::Borrowed(s) => {
                // Only resolve `dfdl:outputNewLine` when `%NL;` actually appears unescaped.
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(
                        decode_unparse_delimiter(s, &nl_replacement).into_owned(),
                    ))
                } else if s.contains('%') {
                    // Any other `%` entity (e.g. `%SP;`, `%HT;`, `%%`) decodes without needing `outputNewLine`.
                    Ok(Cow::Owned(decode_unparse_delimiter(s, "\n").into_owned()))
                } else {
                    // Pure literal without `%`: zero-copy borrow.
                    Ok(Cow::Borrowed(s))
                }
            }
            Cow::Owned(ref s) => {
                // Same `%NL;` / entity / plain-literal dispatch for dynamically evaluated delimiters.
                if Self::contains_unescaped_nl_entity(s) {
                    let nl_replacement = self.resolve_output_new_line(term)?;
                    Ok(Cow::Owned(
                        decode_unparse_delimiter(s.as_str(), &nl_replacement).into_owned(),
                    ))
                } else if s.contains('%') {
                    Ok(Cow::Owned(
                        decode_unparse_delimiter(s.as_str(), "\n").into_owned(),
                    ))
                } else {
                    Ok(Cow::Owned(s.clone()))
                }
            }
        }
    }

    /// Borrows a static UTF-8 representation for standard `dfdl:outputNewLine` values without
    /// heap allocation, falling back to `Self::resolve_output_new_line` for dynamic expressions.
    ///
    /// Defaults to `"\n"` (`%LF;`) when `dfdl:outputNewLine` is unspecified on `term`.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` whose `outputNewLine` property or dynamic AST is consulted.
    ///
    /// # Returns
    /// `Cow::Borrowed` static line-ending slice for standard literals (`%LF;`, `%CR;%LF;`, `%CR;`,
    /// `%NEL;`, `%LS;`), or `Cow::Owned` when dynamically evaluated.
    ///
    /// # Errors
    /// Propagates errors from `Self::resolve_output_new_line` on dynamic or non-standard values.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:outputNewLine`
    pub(crate) fn resolve_output_new_line_cow(
        &mut self,
        term: &SemanticTerm,
    ) -> DFDLResult<Cow<'static, str>> {
        // Dynamic `outputNewLine` expressions must be evaluated per-term at runtime.
        if term
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine)
        {
            return self.resolve_output_new_line(term).map(Cow::Owned);
        }
        // Fast path for the five DFDL-permitted static `outputNewLine` values (and default `%LF;`).
        match self
            .core
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            // `%LF;` (and unspecified default) maps to Unix LF (U+000A).
            Some("%LF;" | "\n") | None => Ok(Cow::Borrowed("\n")),
            // `%CR;%LF;` maps to Windows/Internet CRLF.
            Some("%CR;%LF;" | "\r\n") => Ok(Cow::Borrowed("\r\n")),
            // `%CR;` maps to bare Carriage Return (U+000D).
            Some("%CR;" | "\r") => Ok(Cow::Borrowed("\r")),
            // `%NEL;` maps to EBCDIC/Unicode Next Line (U+0085).
            Some("%NEL;" | "\u{0085}") => Ok(Cow::Borrowed("\u{0085}")),
            // `%LS;` maps to Unicode Line Separator (U+2028).
            Some("%LS;" | "\u{2028}") => Ok(Cow::Borrowed("\u{2028}")),
            // Delegate non-canonical or invalid static literals to `resolve_output_new_line` for SDE reporting.
            Some(_) => self.resolve_output_new_line(term).map(Cow::Owned),
        }
    }

    /// Resolves and validates the target newline string from `dfdl:outputNewLine`.
    ///
    /// Evaluates a dynamic `outputNewLine` expression when present, decodes DFDL character entities,
    /// rejects disallowed entities (`%NL;`, `%ES;`, `%#rXX;`), and enforces that the decoded string
    /// is one of `\r`, `\n`, `\r\n`, U+0085 (`%NEL;`), or U+2028 (`%LS;`).
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` owning the `outputNewLine` property.
    ///
    /// # Returns
    /// The validated line-ending string (defaults to `"\n"` if unspecified).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` when `outputNewLine` contains disallowed entities or
    /// decodes to an invalid newline sequence, or propagates expression evaluation errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:outputNewLine`
    pub(crate) fn resolve_output_new_line(&mut self, term: &SemanticTerm) -> DFDLResult<String> {
        let eval_str: Cow<'_, str> = if let Some(ast) = term
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine)
            .then(|| {
                self.core.schema.term_expr_ast(
                    term.id,
                    ExprOrigin::DynamicProperty(
                        dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine,
                    ),
                )
            })
            .flatten()
        {
            // Dynamic `outputNewLine` expression: evaluate against the current infoset context.
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            Cow::Owned(value_into_string(val))
        } else if let Some(raw) = self
            .core
            .schema
            .term_extended_framing(term.id)
            .and_then(|e| e.output_new_line.as_deref())
        {
            // Static `dfdl:outputNewLine` literal from extended framing metadata.
            Cow::Borrowed(raw)
        } else {
            // DFDL §12.2 default when `outputNewLine` is unspecified: LF (`\n`).
            return Ok(String::from("\n"));
        };

        let decoded = dfdl_core::properties::decode_dfdl_character_entities(eval_str.as_ref());
        // DFDL forbids recursive `%NL;`, empty `%ES;`, and raw-byte `%#rXX;` entities in `outputNewLine`.
        let has_disallowed =
            eval_str.contains("%NL;") || eval_str.contains("%ES;") || eval_str.contains("%#r");
        // Verify the decoded string matches one of the 5 spec-allowed line-ending sequences.
        if !has_disallowed
            && matches!(
                decoded.as_str(),
                "\r" | "\n" | "\r\n" | "\u{0085}" | "\u{2028}"
            )
        {
            Ok(decoded)
        } else {
            // Report invalid runtime or static `outputNewLine` values as a Schema Definition Error.
            Err(DFDLError::sde(dfdl_core::SdeKind::RuntimeSde,
                &alloc::format!(
                    "Runtime Schema Definition Error: Invalid value '{}' for property 'outputNewLine'. Must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;.",
                    eval_str
                ),
            ))
        }
    }

    /// Encodes a single delimiter text segment into bytes using `term`'s effective encoding.
    ///
    /// Enforces `dfdl:encodingErrorPolicy="error"` by checking `find_unmappable_char` before
    /// encoding, and avoids encoder dispatch for UTF-8 or pure-ASCII on ASCII-superset encodings.
    ///
    /// # Arguments
    /// - `text`: Decoded Unicode delimiter text segment.
    /// - `term`: `SemanticTerm` providing effective encoding and `encodingErrorPolicy`.
    ///
    /// # Returns
    /// Encoded byte vector ready to emit or append.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) when
    /// `encoding_error_policy_error` is `true` and `text` contains a character unrepresentable in
    /// `term`'s effective encoding.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) — `dfdl:encodingErrorPolicy`
    fn encode_delimiter_text_bytes(&self, text: &str, term: &SemanticTerm) -> DFDLResult<Vec<u8>> {
        let eff_encoding = self.eff_encoding_ref(term);
        // Check representability of the delimiter/digit string before encoding under strict policy.
        if term.framing.encoding_error_policy_error {
            if let Some(ch) = dfdl_core::encoding::find_unmappable_char(text, eff_encoding) {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::DelimiterConflict,
                    &alloc::format!(
                        "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                        ch,
                        ch as u32,
                        eff_encoding
                    ),
                ));
            }
        }
        // UTF-8 and ASCII-only text on ASCII-superset encodings map 1:1 to `text.as_bytes()`.
        if eff_encoding.is_utf8() || (text.is_ascii() && eff_encoding.is_ascii_superset()) {
            Ok(text.as_bytes().to_vec())
        } else {
            // Non-ASCII or non-ASCII-superset (e.g., UTF-16, EBCDIC, ISO-8859-1) uses the full encoder.
            dfdl_core::encoding::try_encode_text_string(text, eff_encoding)
        }
    }

    /// Writes `text` directly to `self.writer`, bypassing heap allocation for byte-aligned UTF-8
    /// or ASCII-compatible text and delegating sub-byte encodings to `write_sub_byte_text`.
    ///
    /// # Arguments
    /// - `text`: Decoded delimiter text segment to write.
    /// - `term`: `SemanticTerm` providing encoding and `encodingErrorPolicy`.
    /// - `eff_char_bits`: `Some(bits)` for sub-byte fixed-width encodings (e.g., 7-bit ASCII), or
    ///   `None` for byte-aligned encodings.
    ///
    /// # Returns
    /// `Ok(())` once the encoded text is written to `self.writer`.
    ///
    /// # Errors
    /// Returns unparse errors on unmappable characters (when `encodingErrorPolicy="error"`) or I/O
    /// errors from `self.writer`.
    fn write_delimiter_text_bytes(
        &mut self,
        text: &str,
        term: &SemanticTerm,
        eff_char_bits: Option<usize>,
    ) -> DFDLResult<()> {
        // Sub-byte character sets (e.g. 5/6/7-bit encodings) must emit bit-by-bit via `write_sub_byte_text`.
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
        // Zero-allocation direct write for UTF-8 or ASCII text in an ASCII-superset charset.
        if eff_encoding.is_utf8() || (text.is_ascii() && eff_encoding.is_ascii_superset()) {
            // When `encodingErrorPolicy="error"` is active, all ASCII/UTF-8 scalars are representable.
            return self.writer.write_bytes(text.as_bytes());
        }
        // Non-UTF-8 / non-ASCII text: encode (with `encodingErrorPolicy` check) then emit octets.
        let encoded = self.encode_delimiter_text_bytes(text, term)?;
        self.writer.write_bytes(&encoded)
    }

    /// Encodes a single DFDL string literal (preserving `%#rXX;` raw bytes verbatim) into wire bytes.
    ///
    /// Primarily used by nil-payload unparsing (`unparse_nil_payload`) when encoding the first
    /// `dfdl:nilValue` alternative into a standalone byte buffer.
    ///
    /// # Arguments
    /// - `first_alt`: Single delimiter/nil alternative containing DFDL character or raw-byte entities.
    /// - `term`: `SemanticTerm` supplying effective encoding, `outputNewLine`, and `encodingErrorPolicy`.
    ///
    /// # Returns
    /// Wire byte sequence combining verbatim raw bytes and character-encoded text runs.
    ///
    /// # Errors
    /// Propagates `outputNewLine` errors or `UnmappableCharacterException` unparse errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw byte entities
    pub(crate) fn encode_unparse_delimiter_bytes(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        // Resolve `outputNewLine` lazily only if `%NL;` appears unescaped in `first_alt`.
        let nl = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line(term)?
        } else {
            String::from("\n")
        };
        let mut out = Vec::new();
        // Emit each decoded piece in sequence: verbatim octets for raw bytes, encoded bytes for text.
        for piece in decode_unparse_delimiter_pieces(first_alt, &nl) {
            match piece {
                UnparseDelimPiece::RawByte(b) => {
                    // Preserve raw byte octets without running them through character encoding.
                    dfdl_core::util::try_push(&mut out, b)?;
                }
                UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    // Encode non-empty text runs in the term's effective charset (with error policy).
                    let enc_bytes = self.encode_delimiter_text_bytes(&t, term)?;
                    dfdl_core::util::try_extend_from_slice(&mut out, &enc_bytes)?;
                }
                UnparseDelimPiece::Text(_) => {}
            }
        }
        Ok(out)
    }

    /// Single-pass delimiter encoder with optional Mandatory Text Alignment (`apply_mta`).
    ///
    /// Preserves DFDL `%ES;` and `%WSP*;` semantics: an empty decoded result emits zero bits and
    /// never triggers `align_for_delimiter` or `ensure_bit_order`. Provides zero-allocation fast
    /// paths for plain literals (no `'%'`) and standalone `"%NL;"`, handles mixed `%#rXX;` raw
    /// bytes by writing 8-bit octets directly, and falls back to full entity decoding otherwise.
    ///
    /// # Arguments
    /// - `first_alt`: First whitespace-separated delimiter alternative.
    /// - `term`: `SemanticTerm` owning the delimiter and alignment/bit-order properties.
    /// - `apply_mta`: When `true`, runs `align_for_delimiter` and `ensure_bit_order` before writing
    ///   any non-empty delimiter bytes.
    ///
    /// # Returns
    /// `Ok(())` when written or skipped due to empty decoded output.
    ///
    /// # Errors
    /// Propagates alignment (`NotByteAligned`), `outputNewLine`, character encoding, or I/O errors.
    ///
    /// # Edge Cases
    /// - Empty `first_alt` or `%ES;` / `%WSP*;` returns immediately without calling `align_for_delimiter`
    ///   or `ensure_bit_order`, preventing spurious alignment fill bytes on absent delimiters.
    /// - `%#rXX;` raw-byte entities bypass character encoding and `encodingErrorPolicy` checks and write
    ///   8 raw bits directly via `BitWriter::write_bits`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw byte entities (`%#rXX;`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    pub(crate) fn write_delimiter_first_alt_with_mta(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
        apply_mta: bool,
    ) -> DFDLResult<()> {
        if first_alt.is_empty() {
            return Ok(());
        }
        // Cache whether the term's charset is sub-byte (e.g. 5/6/7-bit) vs byte-aligned.
        let eff_char_bits = self.eff_encoding_char_bits(term);

        // Zero-allocation fast path for plain literals (e.g. `,`) without `%` entities.
        if !first_alt.contains('%') {
            if apply_mta {
                // Align to mandatory text boundary and switch to term bit order before emitting bytes.
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(first_alt, term, eff_char_bits);
        }
        // Fast path for standalone `%NL;` using `resolve_output_new_line_cow`.
        if first_alt == "%NL;" {
            let nl = self.resolve_output_new_line_cow(term)?;
            // Never trigger MTA or bit-order change if `nl` resolved to empty.
            if nl.is_empty() {
                return Ok(());
            }
            if apply_mta {
                self.align_for_delimiter(term)?;
                self.ensure_bit_order(term.framing.bit_order)?;
            }
            return self.write_delimiter_text_bytes(nl.as_ref(), term, eff_char_bits);
        }

        // Mixed text + `%#rXX;` raw-byte path: emit raw bytes verbatim without charset encoding.
        if delimiter_has_raw_byte_entity(first_alt) {
            // Lazily resolve `outputNewLine` only if `%NL;` also appears alongside `%#rXX;`.
            let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
                self.resolve_output_new_line_cow(term)?
            } else {
                Cow::Borrowed("\n")
            };
            let pieces = decode_unparse_delimiter_pieces(first_alt, nl.as_ref());
            // Do not apply MTA if all pieces vanished (e.g. `%ES;` / `%WSP*;`).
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
                        // Encode adjacent text segments in the term's effective charset.
                        self.write_delimiter_text_bytes(&t, term, eff_char_bits)?;
                    }
                    UnparseDelimPiece::Text(_) => {}
                }
            }
            return Ok(());
        }

        // General entity-decoding path (no raw bytes): decode to Unicode, skip MTA if empty.
        let nl: Cow<'static, str> = if Self::contains_unescaped_nl_entity(first_alt) {
            self.resolve_output_new_line_cow(term)?
        } else {
            Cow::Borrowed("\n")
        };
        let decoded = decode_unparse_delimiter(first_alt, nl.as_ref());
        // `%ES;` and `%WSP*;` decode to `""`: emit nothing and avoid shifting alignment/bit order.
        if decoded.is_empty() {
            return Ok(());
        }
        if apply_mta {
            self.align_for_delimiter(term)?;
            self.ensure_bit_order(term.framing.bit_order)?;
        }
        self.write_delimiter_text_bytes(decoded.as_ref(), term, eff_char_bits)
    }

    /// Emits `term`'s `initiator`, `terminator`, or `separator` delimiter using precompiled static
    /// metadata when constant or runtime AST evaluation when dynamic.
    ///
    /// Applies Mandatory Text Alignment (`align_for_delimiter`) and `ensure_bit_order` whenever a
    /// non-empty delimiter is actually written.
    ///
    /// # Arguments
    /// - `term`: `SemanticTerm` owning the delimiter.
    /// - `prop_name`: Static property name (`"initiator"`, `"terminator"`, or `"separator"`).
    /// - `kind`: Precompiled `DelimiterKind` (`None`, `Static(id)`, or `Dynamic`).
    ///
    /// # Returns
    /// `Ok(())` when the delimiter is `None`, empty, or successfully written.
    ///
    /// # Errors
    /// Propagates expression evaluation, entity validation, alignment, encoding, or I/O errors.
    ///
    /// # Implementation Notes
    /// - `DelimiterKind::Static`: consults `CompiledStaticDelimiter::unparse_decoded_text` first to
    ///   skip entity decoding and `%NL;` scanning at runtime.
    /// - `DelimiterKind::Dynamic`: prefers the precompiled `ExprOrigin::DynamicProperty(prop_name)` AST
    ///   from `Schema` before falling back to `term_property_introspection` raw text.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Mandatory Text Alignment
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
    pub(crate) fn emit_term_delimiter(
        &mut self,
        term: &SemanticTerm,
        prop_name: &'static str,
        kind: DelimiterKind,
    ) -> DFDLResult<()> {
        match kind {
            // No delimiter configured on this term.
            DelimiterKind::None => Ok(()),
            DelimiterKind::Static(sd_id) => {
                // Look up the precompiled static delimiter entry; absent IDs are treated as empty.
                let Some(sd) = self.core.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                // Lot S3 fast path: write pre-encoded bytes directly for static byte-aligned encodings.
                if !self.core.fused_telemetry.force_general_exec
                    && !term
                        .framing
                        .dynamic_props
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
                {
                    let needs_nl = sd.unparse_decoded_text.is_none()
                        && Self::contains_unescaped_nl_entity(&sd.unparse_first_alt);
                    let nl_kind_opt = if !needs_nl {
                        Some(0u8)
                    } else if term
                        .framing
                        .dynamic_props
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine)
                    {
                        None
                    } else {
                        match self
                            .core
                            .schema
                            .term_extended_framing(term.id)
                            .and_then(|e| e.output_new_line.as_deref())
                        {
                            None | Some("%LF;" | "\n") => Some(0u8),
                            Some("%CR;%LF;" | "\r\n") => Some(1u8),
                            Some("%CR;" | "\r") => Some(2u8),
                            Some("%NEL;" | "\u{0085}") => Some(3u8),
                            Some("%LS;" | "\u{2028}") => Some(4u8),
                            Some(_) => None,
                        }
                    };
                    if let Some(nl_kind) = nl_kind_opt {
                        let key = dfdl_sir::semantic::EncodedUnparseDelimKey {
                            delim_id: sd_id,
                            encoding_id: term.framing.encoding_id,
                            nl_kind,
                            strict_policy: term.framing.encoding_error_policy_error,
                        };
                        if let Some(bytes) = self.core.schema.encoded_unparse_delim(key) {
                            if bytes.is_empty() {
                                return Ok(());
                            }
                            self.align_for_delimiter(term)?;
                            self.ensure_bit_order(term.framing.bit_order)?;
                            return self.writer.write_bytes(bytes);
                        }
                    }
                }
                // Fast path: static delimiter without `%NL;` or `%#rXX;` was pre-decoded at compile time.
                if let Some(decoded) = sd.unparse_decoded_text.as_deref() {
                    // Empty decoded delimiter (`%ES;` or whitespace-only) emits nothing and skips MTA.
                    if decoded.is_empty() {
                        return Ok(());
                    }
                    self.align_for_delimiter(term)?;
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let eff_char_bits = self.eff_encoding_char_bits(term);
                    return self.write_delimiter_text_bytes(decoded, term, eff_char_bits);
                }
                // Static delimiter contains `%NL;` or `%#rXX;`: decode at runtime with MTA enabled.
                self.write_delimiter_first_alt_with_mta(&sd.unparse_first_alt, term, true)
            }
            DelimiterKind::Dynamic => {
                let prop_key = dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(prop_name)
                    .ok_or_else(|| {
                        DFDLError::internal_invariant_static(
                            "Internal SIR invariant error: unknown delimiter property key",
                        )
                    })?;
                let origin = ExprOrigin::DynamicProperty(prop_key);
                // Resolve precompiled dynamic AST or surface deferred lowering-time SDE (`SIR-01`/`SIR-04`).
                let Some(ast) = self
                    .core
                    .schema
                    .resolve_term_expr(term.id, origin)?
                    .and_then(|e| e.ast.as_ref())
                else {
                    return Ok(());
                };
                let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
                let evaluated = value_into_string(val);
                // Validate DFDL entity syntax on the dynamically evaluated delimiter string.
                dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
                    prop_name, &evaluated,
                )?;
                // Empty evaluated expression emits nothing and skips Mandatory Text Alignment.
                if evaluated.is_empty() {
                    return Ok(());
                }
                // DFDL §12.3: unparsing always emits only the first whitespace-separated alternative.
                let first_alt =
                    dfdl_kernel::shared::delimiters::first_delimiter_alternative(&evaluated);
                self.write_delimiter_first_alt_with_mta(first_alt, term, true)
            }
        }
    }

    /// Evaluates `kind` for `term` and pushes its non-empty delimiter alternatives onto
    /// `self.active_delimiters` for escape-scheme awareness during child unparsing.
    ///
    /// Filters out empty tokens and `%ES;`, preserving `term.framing.ignore_case` and tagging each
    /// entry with whether it came from a dynamic expression (`true`) or static literal (`false`).
    ///
    /// # Arguments
    /// - `prop_name`: Delimiter property name (`"separator"`, `"terminator"`, or `"initiator"`).
    /// - `kind`: Precompiled `DelimiterKind` for the property.
    /// - `term`: `SemanticTerm` introducing the delimiter into scope.
    /// - `allow_defer`: When `true`, retryable suspension errors on dynamic delimiter expressions are
    ///   silently ignored so unparsing can proceed (e.g., forward-referenced separator expressions).
    ///
    /// # Returns
    /// `Ok(())` after pushing active delimiter tokens (or deferring if `allow_defer` is set).
    ///
    /// # Errors
    /// Propagates non-deferrable expression evaluation or validation errors.
    ///
    /// # Implementation Notes
    /// Callers typically snapshot `self.active_delimiters.len()` before pushing a term's delimiters and
    /// truncate back to that length upon exiting the term scope. Dynamic delimiters with forward
    /// references can be deferred (`allow_defer = true`) when a retryable suspension is raised.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes and enclosing delimiters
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
                let Some(sd) = self.core.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                let ic = term.framing.ignore_case;
                // Preserve `is_dynamic = true` for constant-folded delimiter expressions so runtime
                // escape/delimiter conflict checks still report `DFDLErrorKind::Unparse` (Lot S1).
                let is_dynamic = dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(prop_name)
                    .is_some_and(|k| {
                        self.core
                            .schema
                            .term_expr_ast(term.id, ExprOrigin::DynamicProperty(k))
                            .is_some()
                    });
                // Reuse pre-split non-empty, non-`%ES;` alternatives compiled into SIR (`SIR-05`).
                for alt in &sd.active_escape_alts {
                    self.active_delimiters
                        .push(crate::ActiveDelimiter::Resolved {
                            text: String::from(alt.as_ref()),
                            ignore_case: ic,
                            is_dynamic,
                        });
                }
                Ok(())
            }
            DelimiterKind::Dynamic => {
                // Resolve precompiled dynamic delimiter AST directly (`SIR-01`/`SIR-04`).
                let prop_key = dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(prop_name)
                    .ok_or_else(|| {
                        DFDLError::internal_invariant_static(
                            "Internal SIR invariant error: unknown delimiter property key",
                        )
                    })?;
                let origin = ExprOrigin::DynamicProperty(prop_key);
                let eval_res = (|| -> DFDLResult<Vec<(String, bool)>> {
                    let Some(ast) = self
                        .core
                        .schema
                        .resolve_term_expr(term.id, origin)?
                        .and_then(|e| e.ast.as_ref())
                    else {
                        return Ok(Vec::new());
                    };
                    let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                    let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
                    let evaluated = value_into_string(val);
                    dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
                        prop_name, &evaluated,
                    )?;
                    let alts =
                        dfdl_kernel::shared::delimiters::split_delimiter_alternatives(&evaluated);
                    let mut tokens = Vec::with_capacity(alts.len());
                    for alt in alts {
                        if !alt.is_empty() && alt != "%ES;" {
                            tokens.push((alt, term.framing.ignore_case));
                        }
                    }
                    Ok(tokens)
                })();
                match eval_res {
                    Ok(tokens) => {
                        self.active_delimiters.extend(tokens.into_iter().map(
                            |(text, ignore_case)| crate::ActiveDelimiter::Resolved {
                                text,
                                ignore_case,
                                is_dynamic: true,
                            },
                        ));
                        Ok(())
                    }
                    // Record deferred dynamic delimiters explicitly so escape-scheme children
                    // suspend instead of silently omitting the unresolved delimiter (`SF-12`).
                    Err(e) if allow_defer && e.is_suspension_retryable() => {
                        self.active_delimiters
                            .push(crate::ActiveDelimiter::Deferred { prop_name });
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}
