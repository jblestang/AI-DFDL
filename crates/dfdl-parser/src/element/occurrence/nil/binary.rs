//! Binary literal nil matching helpers on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Matches `dfdl:nilKind="literalValue"` or `"literalCharacter"` under effective `Binary`
    /// representation.
    ///
    /// Evaluates any bounded length (`Explicit`, `Prefixed`, `Pattern`, `EndOfParent`, or
    /// `Implicit` simple-type byte width) once upfront so prefixed length descriptors are
    /// never consumed twice, then probes each `nilValue` alternative directly against the
    /// `BitReader` with checkpoint rollback between misses.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` using binary nil representation.
    /// - `nil_kind`: `LiteralValue` (or `LogicalValue` fallback) vs `LiteralCharacter`.
    /// - `builder`: Active `InfosetBuilder` for length/terminator expression evaluation.
    /// - `alternatives`: Whitespace-split `dfdl:nilValue` candidate strings.
    /// - `expect_terminator`: `true` when `nilValueDelimiterPolicy` expects `term`'s own
    ///   terminator (used for `%ES;` and delimited boundary checks).
    /// - `nil_content_start_bit`: Updated with the 0-based bit offset immediately after any
    ///   `lengthKind="prefixed"` prefix consumption.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if an alternative matched and consumed its exact bounded bit width (or
    /// ended at an expected delimited boundary), or `Ok(false)` otherwise.
    ///
    /// # Errors
    ///
    /// Propagates errors from length property evaluation, terminator expression evaluation,
    /// or delimited terminator validation.
    ///
    /// # Binary Length & Boundary Rules
    ///
    /// - **Bounded bit width**: `Explicit`, `Prefixed`, `Pattern`, and `EndOfParent` lengths
    ///   are converted to bits (`Bits`, `Bytes * 8`, or `Characters * char_width_bits`), with
    ///   `EndOfParent` and sub-byte `Pattern` forced to `LengthUnits::Bits`. `Implicit`
    ///   simple binary elements resolve fixed widths via `implicit_binary_nil_bytes_term`.
    /// - **`LiteralCharacter`**: Computes `rep_count` via
    ///   `literal_character_repeat_count_term`, matches `expected_nil`, and skips any
    ///   remaining slack bits up to `bounded_bits_opt`.
    /// - **`%ES;` / empty alternative**: Matches immediately when `bounded_bits_opt == Some(0)`,
    ///   rejects non-zero bounded fields, and for unbounded delimited/complex fields requires
    ///   an expected terminator (or allowed document-final omission), EOF, or an enclosing
    ///   non-empty in-scope delimiter scanned in reverse scope order.
    /// - **Non-empty literal**: Requires `consumed == b` when `bounded_bits_opt == Some(b)`
    ///   and a valid delimited boundary when unbounded.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Binary Element Length Calculation)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Binary Nil Matching)
    pub(super) fn try_match_nil_binary(
        &mut self,
        ctx: &NilMatchCtx<'_>,
        builder: &mut dyn ParseInfosetSink,
        nil_content_start_bit: &mut usize,
    ) -> DFDLResult<bool> {
        let NilMatchCtx {
            term,
            nil_kind,
            alternatives,
            expect_terminator,
        } = *ctx;
        let mut nil_matched = false;
        // Evaluate explicit/prefixed length once before testing alternatives
        // so a lengthKind="prefixed" stream prefix is never consumed twice.
        let non_text_explicit_len = if matches!(
            term.framing.length_kind,
            LengthKind::Explicit
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) {
            self.evaluate_length_property_for_term(term, Some(&term.name.local_name), builder)?
        } else {
            None
        };
        // Anchor nil content start after any consumed length prefix.
        *nil_content_start_bit = self.reader.position().0;
        // `EndOfParent` (and sub-byte `Pattern`) always measure length in bits.
        let eff_nil_units = if term.framing.length_kind == LengthKind::EndOfParent
            || (term.framing.length_kind == LengthKind::Pattern
                && self.eff_encoding_char_bits_sir(term).is_some())
        {
            LengthUnits::Bits
        } else {
            term.framing.length_units
        };
        // Convert explicit/implicit binary length to an exact bit count (`bounded_bits_opt`),
        // returning `None` for delimited or unbounded complex elements.
        let bounded_bits_opt = non_text_explicit_len
            .map(|l| match eff_nil_units {
                // Bit-measured explicit/pattern/endOfParent length needs no scaling.
                LengthUnits::Bits => l,
                // Byte-measured binary lengths convert to bits via `* 8`.
                LengthUnits::Bytes => l.saturating_mul(8),
                // Character-measured binary nil lengths scale by effective encoding width.
                LengthUnits::Characters => {
                    l.saturating_mul(self.eff_encoding_char_width_bits_sir(term))
                }
            })
            .or_else(|| {
                // Simple binary elements with `lengthKind="implicit"` derive fixed byte widths
                // from their XSD type (e.g., 4 bytes for `xs:int`, 8 for `xs:double`).
                (term.framing.length_kind == LengthKind::Implicit)
                    .then(|| {
                        term.simple_type().and_then(|st| {
                            crate::element::coercion::implicit_binary_nil_bytes_term(
                                st,
                                term,
                                self.core.schema,
                            )
                            .map(|b| b.saturating_mul(8))
                        })
                    })
                    .flatten()
            });
        let eff_enc_for_nil = self.eff_encoding_sir(term);
        // Delimited binary elements and `lengthKind="implicit"` complex elements rely on
        // delimiter/EOF boundaries when matching unbounded nil alternatives.
        let is_delim_or_implicit_complex = term.framing.length_kind == LengthKind::Delimited
            || (term.framing.length_kind == LengthKind::Implicit
                && term.complex_child_id().is_some());
        // Pre-evaluate own terminator once when matching unbounded delimited/complex binary nil.
        let eval_delim_term_opt = if bounded_bits_opt.is_none()
            && is_delim_or_implicit_complex
            && expect_terminator
            && !term.framing.terminator.is_none()
        {
            let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
            if let Some(t) = self.evaluate_delim_sir_at(
                term,
                dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                static_term,
                builder,
                Some(&term.name.local_name),
            )? {
                // Reject terminators that can match empty string under delimited framing.
                Self::validate_delimited_terminator(term.framing.length_kind, &t)?;
                // Filter out `%ES;` since `%ES;` provides no physical terminator token to peek.
                (t != "%ES;").then_some(t)
            } else {
                None
            }
        } else {
            None
        };
        for alt in alternatives {
            let nil_str = alt.token.as_ref();
            match nil_kind {
                NilKind::LiteralCharacter => {
                    if !nil_str.is_empty() {
                        // Repeat the single character/byte `rep_count` times to cover the
                        // element's bounded binary length, then skip any trailing slack bits.
                        let rep_count =
                            crate::element::coercion::literal_character_repeat_count_term(
                                non_text_explicit_len,
                                term.simple_type(),
                                term,
                                self.core.schema,
                                &eff_enc_for_nil,
                                nil_str,
                                term.framing.length_kind,
                            );
                        if rep_count > 0 {
                            // Save per-alternative checkpoint so partial match rolls back cleanly.
                            let alt_cp = self.reader.checkpoint();
                            let before_bits = self.reader.position().0;
                            // Reject upfront when remaining input cannot hold even 1 bit per repeat
                            // (prevents huge wire-driven lengths from spinning or allocating).
                            let avail_bits = self.reader.available_bits();
                            let bounded_ok = bounded_bits_opt.is_none_or(|b| b <= avail_bits);
                            let mut all_matched = bounded_ok && avail_bits >= rep_count;
                            if all_matched {
                                // Match `nil_str` iteratively with zero heap allocation (`AUD-C01`).
                                for _ in 0..rep_count {
                                    let iter_before = self.reader.position().0;
                                    match self.match_literal_delimiter(nil_str) {
                                        Ok(()) => {
                                            // Guarantee progress: a zero-bit match would loop uselessly.
                                            if self.reader.position().0 == iter_before {
                                                all_matched = false;
                                                break;
                                            }
                                        }
                                        Err(e) if e.is_fatal() => {
                                            let _ = self.reader.rollback(alt_cp);
                                            return Err(e);
                                        }
                                        Err(_) => {
                                            all_matched = false;
                                            break;
                                        }
                                    }
                                }
                            }
                            if all_matched {
                                let consumed = self.reader.position().0.saturating_sub(before_bits);
                                // Skip remaining sub-character slack bits when `consumed < exp_bits`.
                                let trailing_ok = match bounded_bits_opt {
                                    Some(exp_bits) if consumed < exp_bits => self
                                        .reader
                                        .skip_bits(exp_bits.saturating_sub(consumed))
                                        .is_ok(),
                                    _ => true,
                                };
                                if trailing_ok {
                                    nil_matched = true;
                                    break;
                                }
                            }
                            // Restore bit cursor before trying the next `nilValue` alternative.
                            self.rollback_reader_bounded(alt_cp)?;
                        }
                    }
                }
                NilKind::LiteralValue | NilKind::LogicalValue => {
                    if nil_str.is_empty() || nil_str == "%ES;" {
                        // Zero-length bounded element matches `%ES;` immediately.
                        if bounded_bits_opt == Some(0) {
                            nil_matched = true;
                            break;
                        }
                        // Non-zero bounded elements or non-delimited elements cannot match `%ES;`.
                        if bounded_bits_opt.is_some_and(|b| b != 0) || !is_delim_or_implicit_complex
                        {
                            continue;
                        }
                        // Unbounded delimited/complex `%ES;`: require own terminator (or allowed
                        // document-final omission), EOF, or an enclosing delimiter immediately ahead.
                        if let Some(ref term_eval) = eval_delim_term_opt {
                            if self.peek_literal_delimiter(term_eval)
                                || self.can_omit_document_final_terminator_sir(term)
                            {
                                nil_matched = true;
                                break;
                            }
                        } else {
                            // Without an own terminator, `%ES;` is valid at EOF or right before
                            // any non-empty in-scope enclosing delimiter.
                            if self.reader.is_at_eof() {
                                nil_matched = true;
                                break;
                            }
                            let is_delim =
                                self.delim_scope
                                    .in_scope_delimiters
                                    .iter()
                                    .rev()
                                    .any(|delim| {
                                        !delim.text.is_empty()
                                            && delim.text != "%ES;"
                                            && match delim.compiled {
                                                // Use precompiled delimiter matcher when available,
                                                // otherwise fall back to literal bit-level peeking.
                                                Some(ref compiled) => {
                                                    Self::peek_compiled_delimiter_bits_on(
                                                        self.reader,
                                                        &delim.encoding,
                                                        delim.ignore_case,
                                                        compiled,
                                                    )
                                                    .is_some()
                                                }
                                                None => Self::peek_literal_delimiter_bits_on(
                                                    self.reader,
                                                    &delim.encoding,
                                                    delim.ignore_case,
                                                    &delim.text,
                                                )
                                                .is_some(),
                                            }
                                    });
                            if is_delim {
                                nil_matched = true;
                                break;
                            }
                        }
                    } else {
                        // Non-empty literal alternative: match delimiter tokens directly and verify
                        // exact bit-width equality (when bounded) or delimited boundary (when unbounded).
                        let alt_cp = self.reader.checkpoint();
                        let before_bits = alt_cp.bit_position.0;
                        let matched_lit = match self.match_literal_delimiter(nil_str) {
                            Ok(()) => true,
                            Err(e) if e.is_fatal() => {
                                let _ = self.reader.rollback(alt_cp);
                                return Err(e);
                            }
                            Err(_) => false,
                        };
                        if matched_lit {
                            let consumed = self.reader.position().0.saturating_sub(before_bits);
                            // Unbounded delimited/complex binary elements must end on their own
                            // terminator (or document-final omission), EOF, or an enclosing delimiter.
                            let delim_boundary_ok =
                                if bounded_bits_opt.is_some() || !is_delim_or_implicit_complex {
                                    true
                                } else if let Some(ref term_eval) = eval_delim_term_opt {
                                    self.peek_literal_delimiter(term_eval)
                                        || self.can_omit_document_final_terminator_sir(term)
                                } else {
                                    self.reader.is_at_eof() || self.peek_any_in_scope_delimiter()
                                };
                            // Require exact consumption of `bounded_bits_opt` so partial prefix
                            // matches inside fixed-length binary fields are rejected.
                            if bounded_bits_opt.is_none_or(|b| consumed == b) && delim_boundary_ok {
                                nil_matched = true;
                                break;
                            }
                        }
                        // Roll back failed literal probe before testing subsequent alternatives.
                        self.rollback_reader_bounded(alt_cp)?;
                    }
                }
            }
        }

        Ok(nil_matched)
    }
}
