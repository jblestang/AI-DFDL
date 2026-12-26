//! Delimiter resolution, encoding, active-stack tracking, and emission for unparsing.

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use super::{decode_unparse_delimiter, delimiter_has_raw_byte_entity};
use crate::{value_into_string, UnparserEngine};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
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
        // Helper matching `raw_delim` against a term's compiled static literal or dynamic expression string.
        let match_raw_or_dyn = |kind: DelimiterKind, dyn_raw: Option<&str>| -> bool {
            self.schema.static_delim_raw(kind) == Some(raw_delim) || dyn_raw == Some(raw_delim)
        };
        // Only query property introspection when the caller did not supply a property name hint.
        let pi = if prop_hint.is_empty() {
            self.schema.term_property_introspection(term.id)
        } else {
            None
        };

        let ep = self.schema.expr_plan(term.id);
        // Determine property name, whether it is dynamic, and any precompiled AST.
        // When `prop_hint` is empty, match `raw_delim` against separator, initiator, then terminator
        // in priority order so dynamic AST lookup uses the corresponding `ExprPlan` slot.
        let (matched_known, prop_name, is_dyn, ast_id) = match prop_hint {
            // Fast path when caller knows the delimiter property is `separator`.
            "separator" => (
                true,
                "separator",
                term.framing.separator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.separator_expr),
            ),
            // Fast path when caller knows the delimiter property is `initiator`.
            "initiator" => (
                true,
                "initiator",
                term.framing.initiator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.initiator_expr),
            ),
            // Fast path when caller knows the delimiter property is `terminator`.
            "terminator" => (
                true,
                "terminator",
                term.framing.terminator == DelimiterKind::Dynamic,
                ep.and_then(|p| p.terminator_expr),
            ),
            // Auto-detect `separator` via static raw string or dynamic introspection raw text.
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
            // Auto-detect `initiator` via static raw string or dynamic introspection raw text.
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
            // Auto-detect `terminator` via static raw string or dynamic introspection raw text.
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
            // Unknown/unmatched delimiter literal or ad-hoc expression (e.g., `nilValue` or custom test input).
            _ => (false, "delimiter", false, None),
        };

        let (eval_str, was_expr): (Cow<'d, str>, bool) = if is_dyn {
            // Prefer precompiled entry (`BoundExprOp` + AST) from the schema expression plan;
            // fall back to parsing `raw_delim` when an ad-hoc expression string is supplied.
            let val = if let Some(entry) = ast_id.and_then(|eid| self.schema.expr_entry(eid)) {
                let needs_full = entry
                    .ast
                    .as_ref()
                    .is_none_or(|a| a.needs_full_current_path());
                let mut ctx = self.try_make_expr_context_opt(needs_full)?;
                dfdl_expression::eval_compiled_expr(entry, &mut ctx, false)?
            } else {
                // Dynamic expression fallback when no compiled entry exists in `ExprPlan`.
                let inner = match dfdl_core::expr::PropertySyntax::parse(raw_delim) {
                    dfdl_core::expr::PropertySyntax::Expression(body) => body,
                    dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                        return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                    }
                    // Guard against mismatched dynamic metadata when `raw_delim` is actually a literal.
                    dfdl_core::expr::PropertySyntax::Literal(lit) => {
                        return Ok((Cow::Borrowed(lit), prop_name));
                    }
                };
                let parsed = dfdl_core::expr::parse_expr(inner)?;
                // Only materialize full current infoset path when the expression references `.` / `..`.
                let mut ctx = self.try_make_expr_context_opt(parsed.needs_full_current_path())?;
                let val = dfdl_expression::eval_expr(&parsed, &mut ctx)?;
                let s = value_into_string(val);
                // Runtime-evaluated delimiter strings must still satisfy DFDL entity syntax rules.
                dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    prop_name, &s,
                )?;
                return Ok((Cow::Owned(s), prop_name));
            };
            (Cow::Owned(value_into_string(val)), true)
        } else if matched_known {
            // Static delimiter property known to be literal: return without reparsing `{...}`.
            (Cow::Borrowed(raw_delim), false)
        } else {
            // Unrecognized/ad-hoc raw delimiter string: inspect `PropertySyntax` in case it is an expression.
            match dfdl_core::expr::PropertySyntax::parse(raw_delim) {
                dfdl_core::expr::PropertySyntax::Expression(body) => {
                    let ast = dfdl_core::expr::parse_expr(body).map_err(|e| {
                        // Preserve explicit SDEs and retryable suspensions; wrap other parse errors as SDE.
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
                    // Ad-hoc delimiter expression: construct full expression context before evaluating.
                    let mut ctx = self.try_make_expr_context()?;
                    let val = dfdl_expression::eval_expr(&ast, &mut ctx)?;
                    (Cow::Owned(value_into_string(val)), true)
                }
                // Non-expression literal: return the unescaped literal directly.
                dfdl_core::expr::PropertySyntax::Literal(lit) => (Cow::Borrowed(lit), false),
                // Missing closing `}` in `{...}` expression syntax is a Schema Definition Error.
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                        unterminated,
                    ));
                }
            }
        };
        // Validate any DFDL entities produced dynamically by an expression.
        if was_expr {
            dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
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
            .schema
            .term_nil_plan(term.id)
            .and_then(|n| n.nil_value.as_deref())
            == Some(raw_delim)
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
    fn contains_unescaped_nl_entity(s: &str) -> bool {
        // Scan raw UTF-8 bytes; `%` (0x25) cannot appear as a continuation byte in multi-byte UTF-8.
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes.get(i) == Some(&b'%') {
                // Skip `%%` so `%%NL;` is recognized as literal `%NL;` text rather than a newline entity.
                if bytes.get(i.saturating_add(1)) == Some(&b'%') {
                    i = i.saturating_add(2);
                    continue;
                }
                // Match exact `%NL;` token starting at byte offset `i`.
                if s.get(i..).is_some_and(|rest| rest.starts_with("%NL;")) {
                    return true;
                }
            }
            i = i.saturating_add(1);
        }
        false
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
        if self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
            .is_some()
        {
            return self.resolve_output_new_line(term).map(Cow::Owned);
        }
        // Fast path: reuse pre-validated SIR `OutputNewLine` when static and valid.
        let ext = self.schema.term_extended_framing(term.id);
        if let Some(onl) = ext.and_then(|e| e.static_output_new_line) {
            return Ok(Cow::Borrowed(onl.as_str()));
        }
        // Unspecified `outputNewLine` defaults to Unix LF (U+000A).
        if ext.and_then(|e| e.output_new_line.as_deref()).is_none() {
            return Ok(Cow::Borrowed("\n"));
        }
        // Delegate invalid static literals to `resolve_output_new_line` for SDE reporting.
        self.resolve_output_new_line(term).map(Cow::Owned)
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
        let eval_str: Cow<'_, str> = if let Some(ast) = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::DynamicProperty("outputNewLine"))
        {
            // Dynamic `outputNewLine` expression: evaluate against the current infoset context.
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            Cow::Owned(value_into_string(val))
        } else if let Some(ext) = self.schema.term_extended_framing(term.id) {
            // Fast path: reuse pre-validated SIR `OutputNewLine` without entity decoding.
            if let Some(onl) = ext.static_output_new_line {
                return Ok(String::from(onl.as_str()));
            }
            if let Some(raw) = ext.output_new_line.as_deref() {
                Cow::Borrowed(raw)
            } else {
                return Ok(String::from("\n"));
            }
        } else {
            // DFDL §12.2 default when `outputNewLine` is unspecified: LF (`\n`).
            return Ok(String::from("\n"));
        };

        let decoded =
            dfdl_core::expr::properties::decode_dfdl_character_entities(eval_str.as_ref());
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
            Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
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
        // UTF-8 and ASCII-only text on ASCII-superset encodings map 1:1 to `text.as_bytes()`.
        if eff_encoding.is_utf8() || (text.is_ascii() && eff_encoding.is_ascii_superset()) {
            Ok(text.as_bytes().to_vec())
        } else {
            // Non-ASCII or non-ASCII-superset (e.g., UTF-16, EBCDIC, ISO-8859-1) uses the full encoder.
            Ok(dfdl_core::encoding::encode_text_string(text, eff_encoding))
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
                    let _ = dfdl_core::util::try_push(&mut out, b);
                }
                UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    // Encode non-empty text runs in the term's effective charset (with error policy).
                    let enc_bytes = self.encode_delimiter_text_bytes(&t, term)?;
                    let _ = dfdl_core::util::try_extend_from_slice(&mut out, &enc_bytes);
                }
                UnparseDelimPiece::Text(_) => {}
            }
        }
        Ok(out)
    }

    /// Evaluates a delimiter specification and emits its first alternative without Mandatory Text Alignment.
    ///
    /// Empty specifications and empty first alternatives (e.g., `%ES;`) are no-ops.
    ///
    /// # Arguments
    /// - `raw_delim`: Raw DFDL delimiter specification or expression.
    /// - `term`: `SemanticTerm` providing expression, encoding, and newline context.
    ///
    /// # Returns
    /// `Ok(())` on success or when the delimiter resolves to empty.
    ///
    /// # Errors
    /// Propagates expression evaluation, entity validation, and writer errors.
    pub(crate) fn write_evaluated_delimiter(
        &mut self,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Empty property string cannot produce any delimiter bytes.
        if raw_delim.is_empty() {
            return Ok(());
        }
        // Evaluate expression (if dynamic) and extract the first alternative per DFDL §12.3.
        let first_alt = self.eval_first_delimiter_alt(raw_delim, term)?.into_owned();
        // Skip emission if the first delimiter alternative is `%ES;` / empty.
        if first_alt.is_empty() {
            return Ok(());
        }
        self.write_delimiter_first_alt(&first_alt, term)
    }

    /// Encodes and writes a single already-resolved delimiter alternative without applying MTA.
    ///
    /// Used for delimiters/nil literals where Mandatory Text Alignment has already been applied by
    /// the caller or is intentionally omitted.
    ///
    /// # Arguments
    /// - `first_alt`: First whitespace-separated delimiter alternative (entity-encoded).
    /// - `term`: `SemanticTerm` providing encoding and `outputNewLine` context.
    ///
    /// # Returns
    /// `Ok(())` once written (or immediately if `first_alt` decodes to empty).
    ///
    /// # Errors
    /// Propagates encoding, `outputNewLine`, and writer errors.
    pub(super) fn write_delimiter_first_alt(
        &mut self,
        first_alt: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // Delegate with `apply_mta = false` so callers control alignment timing explicitly.
        self.write_delimiter_first_alt_with_mta(first_alt, term, false)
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
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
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
                // Pre-tokenized static `%#rXX;` delimiter (no `%NL;`): emit directly with MTA,
                // avoiding runtime `decode_unparse_delimiter_pieces` allocation.
                if let Some(pieces) = sd.unparse_pieces.as_deref() {
                    if pieces.is_empty() {
                        return Ok(());
                    }
                    self.align_for_delimiter(term)?;
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let eff_char_bits = self.eff_encoding_char_bits(term);
                    for piece in pieces {
                        match piece {
                            UnparseDelimPiece::RawByte(b) => {
                                self.writer.write_bits(u64::from(*b), 8)?;
                            }
                            UnparseDelimPiece::Text(t) if !t.is_empty() => {
                                self.write_delimiter_text_bytes(t, term, eff_char_bits)?;
                            }
                            UnparseDelimPiece::Text(_) => {}
                        }
                    }
                    return Ok(());
                }
                // Static delimiter contains `%NL;`: resolve runtime `outputNewLine` with MTA.
                self.write_delimiter_first_alt_with_mta(&sd.unparse_first_alt, term, true)
            }
            DelimiterKind::Dynamic => {
                let origin = ExprOrigin::DynamicProperty(prop_name);
                // Evaluate precompiled dynamic AST when available; otherwise fall back to `eval_delimiter_spec`.
                let evaluated = if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
                    let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
                    let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
                    let s = value_into_string(val);
                    // Validate DFDL entity syntax on the dynamically evaluated delimiter string.
                    dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                        prop_name, &s,
                    )?;
                    s
                } else {
                    // Fall back to raw dynamic property string from introspection if AST was not cached.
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
                let Some(sd) = self.schema.static_delim(sd_id) else {
                    return Ok(());
                };
                if !sd.non_es_alternatives.is_empty() {
                    let ic = term.framing.ignore_case;
                    for alt in sd.non_es_alternatives.iter() {
                        // Tag static entries with `false` (non-dynamic); `%ES;` was filtered at lowering time.
                        self.active_delimiters.push((
                            alloc::string::String::from(alt.as_ref()),
                            ic,
                            false,
                        ));
                    }
                }
                Ok(())
            }
            DelimiterKind::Dynamic => {
                // Retrieve raw dynamic expression text from property introspection for fallback parsing.
                let pi = self.schema.term_property_introspection(term.id);
                let raw = match prop_name {
                    "separator" => pi.and_then(|p| p.separator_dyn_raw.as_deref()),
                    "terminator" => pi.and_then(|p| p.terminator_dyn_raw.as_deref()),
                    "initiator" => pi.and_then(|p| p.initiator_dyn_raw.as_deref()),
                    _ => None,
                };
                // Use `"{}"` placeholder when raw introspection is absent so `eval_delimiter_spec`
                // still locates and evaluates the compiled `expr_plan` AST.
                let raw_or_placeholder = raw.unwrap_or("{}");
                match self.extract_delimiter_tokens(prop_name, raw_or_placeholder, term) {
                    Ok(tokens) => {
                        // Tag dynamically evaluated alternatives with `true`.
                        self.active_delimiters
                            .extend(tokens.into_iter().map(|(tok, ic)| (tok, ic, true)));
                        Ok(())
                    }
                    // Allow callers (e.g. sequences with forward-referenced delimiters) to proceed
                    // when evaluation must suspend for an as-yet-unwritten infoset node.
                    Err(e) if allow_defer && e.is_suspension_retryable() => Ok(()),
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// Evaluates a delimiter property and returns non-empty alternatives paired with `ignore_case`.
    ///
    /// Splits whitespace-separated alternatives after evaluating any dynamic expression and excludes
    /// empty tokens and `%ES;`.
    ///
    /// # Arguments
    /// - `prop_name`: Delimiter property name (`"separator"`, `"terminator"`, `"initiator"`, or `""`).
    /// - `raw_delim`: Raw property string or expression.
    /// - `term`: `SemanticTerm` owning the delimiter property.
    ///
    /// # Returns
    /// `Vec<(String, bool)>` of `(delimiter_alternative, ignore_case)` pairs.
    ///
    /// # Errors
    /// Propagates errors from `eval_delimiter_spec`.
    pub(crate) fn extract_delimiter_tokens(
        &mut self,
        prop_name: &str,
        raw_delim: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<(String, bool)>> {
        if raw_delim.is_empty() {
            return Ok(Vec::new());
        }
        // Evaluate any dynamic delimiter expression before splitting alternatives.
        let (eval_str, _) = self.eval_delimiter_spec(prop_name, raw_delim, term)?;

        let alts = dfdl_kernel::shared::delimiters::split_delimiter_alternatives(eval_str.as_ref());
        let mut tokens = Vec::with_capacity(alts.len());
        // Retain every non-empty, non-`%ES;` alternative paired with the term's `ignoreCase` flag.
        for alt in alts {
            if !alt.is_empty() && alt != "%ES;" {
                tokens.push((alt, term.framing.ignore_case));
            }
        }
        Ok(tokens)
    }
}
