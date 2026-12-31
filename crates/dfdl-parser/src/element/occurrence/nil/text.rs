//! Text and logical-value nil matching helpers on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Validates static and runtime schema constraints on `dfdl:nilKind` and `dfdl:nilValue`
    /// for a nillable `term`.
    ///
    /// Enforces that complex nillable elements only use `nilKind="literalValue"` with
    /// `nilValue="%ES;"`, and validates single-character constraints when
    /// `nilKind="literalCharacter"`.
    ///
    /// # Arguments
    ///
    /// - `term`: The compiled `SemanticTerm` representing the nillable element.
    /// - `nil_plan`: The pre-resolved `NilPlan` attached to `term`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the nil configuration satisfies DFDL schema definition rules.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if a complex element uses a `nilKind`
    /// other than `LiteralValue` or a `nilValue` other than `"%ES;"`, or if a
    /// `LiteralCharacter` `nilValue` fails single-character entity validation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Properties and Complex Element Restrictions)
    pub(super) fn validate_nil_config(term: &SemanticTerm, nil_plan: &NilPlan) -> DFDLResult<()> {
        // Surface any deferred lowering-time nil validation error (`SIR-03`).
        if let CompiledNilSpec::DeferredError(ref err) = nil_plan.spec {
            return Err(err.to_dfdl_error());
        }
        // Complex nillable elements with omitted `nilValue` still require `nilKind="literalValue"`.
        if term.complex_child_id().is_some() && nil_plan.nil_kind != NilKind::LiteralValue {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    term.name.local_name
                ),
            ));
        }
        Ok(())
    }

    /// Matches `dfdl:nilKind="logicalValue"` by decoding the element with its normal
    /// simple-type parser and comparing logically against coerced `nilValue` targets.
    ///
    /// Unlike `LiteralValue` and `LiteralCharacter`, `LogicalValue` parses the element's
    /// physical representation into a typed `DfdlValue` (respecting numeric formats,
    /// calendars, and booleans) and compares value equality rather than raw byte/string
    /// equality.
    ///
    /// # Arguments
    ///
    /// - `term`: The nillable simple `SemanticTerm` being parsed.
    /// - `builder`: Active `InfosetBuilder` used for dynamic expression evaluation and
    ///   value parsing context.
    /// - `spec`: `LogicalNilSpec` containing raw/split `nilValue`s, effective nil
    ///   representation, and terminator policy.
    /// - `nil_bit_span`: Output `(start_bit, end_bit)` updated with the 0-based bit offsets
    ///   of the matched simple payload on success.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if the parsed simple value is logically equal to any target in
    /// `spec.alternatives`, or `Ok(false)` if parsing fails non-fatally or no target matches.
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::SchemaDefinition` if `nil_raw` contains disallowed entities
    ///   (`%WSP*;`, `%NL;`, `%#rXX;`), if `term` is complex, or if a `nilValue` alternative
    ///   cannot be converted to `term`'s simple type.
    /// - Propagates any fatal parse/runtime error (`e.is_fatal()`) from value parsing or
    ///   terminator evaluation.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Empty `%ES;` alternatives are accepted only for `xs:string` and `xs:hexBinary`;
    ///   numeric, boolean, and calendar types reject `%ES;` with `SchemaDefinition`.
    /// - `xs:positiveInteger` (`minExclusive="0"`) is passed explicitly to
    ///   `parse_typed_literal_token_with_positive` so invalid non-positive literals fail
    ///   schema-level coercion.
    /// - Temporary delimiter stack entries (`in_scope_terminators` and
    ///   `in_scope_delimiters`) and `suppress_own_terminator` are unconditionally restored
    ///   immediately after `parse_simple_value_with_plan` returns, before examining `Ok`/`Err`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Logical Nil Value Matching)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`dfdl:nilKind="logicalValue"`)
    pub(super) fn try_match_nil_logical_value(
        &mut self,
        term: &SemanticTerm,
        builder: &mut dyn ParseInfosetSink,
        spec: LogicalNilSpec<'_>,
        nil_bit_span: &mut (usize, usize),
    ) -> DFDLResult<bool> {
        let LogicalNilSpec {
            alternatives,
            eff_nil_rep,
            expect_terminator,
        } = spec;
        let mut nil_matched = false;
        // Logical nil comparison requires an XSD simple type; complex types have no typed value.
        let Some(st) = term.simple_type() else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
            ));
        };
        // Collect pre-coerced `DfdlValue` targets from SIR, surfacing SDE if any alternative failed coercion.
        let mut logical_nil_targets: Vec<DfdlValue> = Vec::with_capacity(alternatives.len());
        for alt in alternatives {
            let Some(ref nil_typed) = alt.typed_value else {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: nilValue '{}' cannot be converted to element type for nilKind='logicalValue'",
                        alt.token
                    ),
                ));
            };
            logical_nil_targets.push(nil_typed.clone());
        }
        // Enforce mandatory text alignment before parsing text unless length is prefixed or
        // backed by `dfdl:repType` (which delegates alignment/representation to the repType).
        let has_rep_type = term.has_rep_type();
        if eff_nil_rep == Representation::Text
            && term.framing.length_kind != LengthKind::Prefixed
            && !has_rep_type
        {
            let enc = self.eff_encoding_sir(term);
            self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
        }
        // Evaluate and validate the element's terminator if `nilValueDelimiterPolicy` expects it.
        let nil_term = if expect_terminator && !term.framing.terminator.is_none() {
            let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
            if let Some(t) = self.evaluate_delim_sir_at(
                term,
                dfdl_sir::semantic::DynamicPropertyKey::Terminator,
                static_term,
                builder,
                Some(&term.name.local_name),
            )? {
                // Delimited elements cannot have an empty-matching terminator.
                Self::validate_delimited_terminator(term.framing.length_kind, &t)?;
                Some(t)
            } else {
                // Terminator property evaluated to absent/none; no nil terminator will be pushed.
                None
            }
        } else {
            None
        };
        // Push the nil terminator onto both in-scope delimiter stacks so delimited simple-value
        // scanning stops before the element's own terminator.
        if let Some(ref t) = nil_term {
            let eff_enc = self.eff_encoding_sir(term);
            self.push_in_scope_terminator_and_delimiter(
                t.clone(),
                term.framing.ignore_case,
                eff_enc,
            )?;
        }
        // When `nvdp` does not expect a terminator (`None` or `Initiator`), suppress the element's
        // own terminator inside `parse_simple_value_with_plan` so `try_parse_nil` leaves any
        // trailing bytes untouched for enclosing constructs.
        let prev_suppress = self.frame_flags.suppress_own_terminator;
        if !expect_terminator {
            self.frame_flags.suppress_own_terminator = true;
        }
        // Parse the simple value using the element's normal simple-type plan without emitting
        // an infoset value event yet. For `dfdlx:repType` elements, map the wire value to its
        // logical enumeration value before comparing against `logical_nil_targets` (`AUD-13`).
        let parse_attempt = if let Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        }) = self.core.schema.codec_plan(term.id)
        {
            self.parse_rep_type_logical_value(
                term,
                st,
                *rep_simple_type,
                wire_plan,
                Some(&term.name.local_name),
                builder,
            )
        } else {
            self.parse_simple_value_with_plan(term, st, Some(&term.name.local_name), builder)
        };
        // Always restore terminator suppression and pop temporary delimiter entries before
        // inspecting `parse_attempt` so error paths never corrupt the delimiter stacks.
        self.frame_flags.suppress_own_terminator = prev_suppress;
        if nil_term.is_some() {
            let _ = self.delim_scope.in_scope_terminators.pop();
            let _ = self.delim_scope.in_scope_delimiters.pop();
        }
        match parse_attempt {
            Ok((parsed_val, val_start_bit)) => {
                // Capture end bit right after the parsed simple payload (before own terminator).
                let val_end_bit = self.reader.position().0;
                // Compare logically (handling numeric/calendar equivalence and `ignoreCase`).
                for nil_typed in &logical_nil_targets {
                    if crate::element::coercion::dfdl_values_logically_equal(
                        &parsed_val,
                        nil_typed,
                        st,
                        term.framing.ignore_case,
                    ) {
                        nil_bit_span.0 = val_start_bit;
                        nil_bit_span.1 = val_end_bit;
                        nil_matched = true;
                        break;
                    }
                }
            }
            // Fatal errors (e.g., schema definition or OOM) abort immediately; non-fatal parse
            // errors simply mean the stream did not contain a valid logical nil value.
            Err(e) if e.is_fatal() => return Err(e),
            Err(_) => {}
        }

        Ok(nil_matched)
    }

    /// Matches `dfdl:nilKind="literalValue"` or `"literalCharacter"` under effective `Text`
    /// representation.
    ///
    /// Reads the candidate nil payload using the appropriate text reader (sub-byte character
    /// stream, delimited scan, or bounded length), checks raw-byte `%#rXX;` alternatives
    /// first, and falls back to decoded character matching with pad-trimming and DFDL
    /// string-literal entity support.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` whose text payload is being probed.
    /// - `nil_kind`: Resolved `NilKind` (`LiteralValue` or `LiteralCharacter`).
    /// - `builder`: Active `InfosetBuilder` for evaluating dynamic length/terminator expressions.
    /// - `alternatives`: Whitespace-split `dfdl:nilValue` alternatives.
    /// - `expect_terminator`: `true` when `nilValueDelimiterPolicy` is `Terminator` or `Both`.
    /// - `nil_content_start_bit`: Updated with the 0-based bit offset where the nil content
    ///   begins (adjusted after length-prefix consumption for `lengthKind="prefixed"`).
    ///
    /// # Returns
    ///
    /// `Ok(true)` if the consumed text payload matches any alternative; `Ok(false)` (with
    /// `self.reader` rolled back to `text_start_cp`) if truncated or unmatched.
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::SchemaDefinition` if `xs:string` uses `lengthKind="implicit"`
    ///   without an XSD `length` or `maxLength` facet (DFDL-12-054R), or if terminator
    ///   validation fails.
    /// - Returns `DFDLErrorKind::Parse` if `encodingErrorPolicy="error"` detects malformed
    ///   character data.
    ///
    /// # Backtracking & Prefix Invariants
    ///
    /// - Under `lengthKind="prefixed"`, `read_nil_text_sub_byte` and `read_nil_text_bounded`
    ///   update `text_start_cp` and `nil_content_start_bit` *after* consuming the length
    ///   prefix so that a subsequent nil-value mismatch rolls back to the start of the
    ///   content rather than re-reading the length prefix.
    /// - On `nil_truncated == true` or `!nil_matched`, `self.reader` is rolled back to
    ///   `text_start_cp`; on `Ok(true)`, the cursor remains at the end of the nil content
    ///   so `try_parse_nil` can consume any trailing terminator.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Raw Byte Entities `%#rXX;`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Literal Text Nil Matching)
    pub(super) fn try_match_nil_text(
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
        // Align to mandatory text character boundary unless a length prefix or `repType`
        // precedes the text content (prefixed alignment runs after the prefix is read).
        let has_rep_type = term.has_rep_type();
        if term.framing.length_kind != LengthKind::Prefixed && !has_rep_type {
            let enc = self.eff_encoding_sir(term);
            self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
        }
        let mut text_start_cp = self.reader.checkpoint();
        *nil_content_start_bit = text_start_cp.bit_position.0;
        let implicit_str_len = term.implicit_string_length();
        // DFDL-12-054R: `xs:string` with `lengthKind="implicit"` is invalid unless constrained
        // by an XSD `xs:length` or `xs:maxLength` facet.
        if term.simple_type() == Some(DfdlSimpleType::String)
            && term.framing.length_kind == LengthKind::Implicit
            && implicit_str_len.is_none()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidFacetRestriction,
                "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
            ));
        }
        // Treat `lengthKind="implicit"` without an implicit string length (e.g., complex
        // elements) as delimited for nil-content boundary scanning.
        let is_delimited = term.framing.length_kind == LengthKind::Delimited
            || (term.framing.length_kind == LengthKind::Implicit && implicit_str_len.is_none());
        let mut nil_truncated = false;
        let mut sub_byte_malformed = false;
        // Sub-byte encodings return `Some(cb)` where `cb < 8` bits per character.
        let char_bits = self.eff_encoding_char_bits_sir(term);
        // Dispatch to sub-byte reader (`< 8` bits/char), delimited reader, or bounded reader.
        let text_bytes = if let Some(cb) = char_bits {
            self.read_nil_text_sub_byte(
                term,
                builder,
                NilSubByteSpec {
                    expect_terminator,
                    char_bits: cb,
                },
                (&mut text_start_cp, nil_content_start_bit),
                (&mut nil_truncated, &mut sub_byte_malformed),
            )?
        } else if is_delimited {
            // Unbounded delimited text: scan until own terminator, enclosing delimiter, or EOF.
            self.read_nil_text_delimited(term, builder, expect_terminator)?
        } else if matches!(
            term.framing.length_kind,
            LengthKind::Explicit
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
                | LengthKind::Implicit
        ) {
            // Bounded text (`Explicit`, `Prefixed`, `Pattern`, `EndOfParent`, or facet `Implicit`).
            self.read_nil_text_bounded(
                term,
                builder,
                &mut text_start_cp,
                nil_content_start_bit,
                &mut nil_truncated,
            )?
        } else {
            // Fallback for unexpected non-represented length kinds (yields empty byte slice).
            Vec::new()
        };

        // Insufficient bits for the bounded nil length means this occurrence cannot be nil;
        // roll back to `text_start_cp` and let normal parsing fail or recover.
        if nil_truncated {
            self.rollback_reader_bounded(text_start_cp)?;
            return Ok(false);
        }

        // P0-14 / DFDL §6.3.1.3 & §13.15: Match raw-byte `%#rXX;` nilValue
        // alternatives at byte level before text decoding / malformed checks.
        // Skipped for sub-byte encodings because `read_nil_text_sub_byte` emits UTF-8 bytes.
        let mut nil_matched = char_bits.is_none()
            && self.match_nil_raw_byte_alternatives(term, nil_kind, alternatives, &text_bytes)?;

        // If no raw-byte alternative matched, decode `text_bytes` and evaluate text/entity
        // alternatives (also checking `encodingErrorPolicy="error"` for malformed sequences).
        if !nil_matched {
            nil_matched = self.match_nil_decoded_text_alternatives(
                term,
                nil_kind,
                alternatives,
                NilDecodedMatchOpts {
                    expect_terminator,
                    is_delimited,
                    sub_byte_malformed,
                },
                &text_bytes,
            )?;
        }

        // Roll back the consumed payload if no alternative matched; keep cursor at end of
        // nil content on match so `try_parse_nil` can proceed to terminator consumption.
        if !nil_matched {
            self.rollback_reader_bounded(text_start_cp)?;
        }

        Ok(nil_matched)
    }

    /// Evaluates and validates the element's own `dfdl:terminator` when scanning delimited
    /// nil content.
    ///
    /// # Arguments
    ///
    /// - `term`: The nillable `SemanticTerm` whose terminator expression or static literal
    ///   is evaluated.
    /// - `builder`: Active `InfosetBuilder` for runtime XPath expression evaluation.
    /// - `expect_terminator`: `true` if `nilValueDelimiterPolicy` requires the element's
    ///   terminator (`Terminator` or `Both`).
    ///
    /// # Returns
    ///
    /// `Ok(Some(terminator))` when `expect_terminator` is `true` and `term` defines a
    /// non-empty-evaluating terminator; `Ok(None)` otherwise.
    ///
    /// # Errors
    ///
    /// Propagates errors from expression evaluation or `validate_delimited_terminator`
    /// (for example, when a delimited element's terminator can match `%ES;` or empty).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimited Length and Terminator Rules)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`dfdl:nilValueDelimiterPolicy`)
    fn eval_nil_delimited_terminator(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        expect_terminator: bool,
    ) -> DFDLResult<Option<String>> {
        // Skip evaluation when terminator is suppressed by policy or absent on the term.
        if !expect_terminator || term.framing.terminator.is_none() {
            return Ok(None);
        }
        // Fetch optional static raw delimiter string for diagnostic / evaluation reuse.
        let static_term = self.core.schema.static_delim_raw(term.framing.terminator);
        // Evaluate static or XPath-dynamic terminator expression; `None` means no terminator.
        let Some(t) = self.evaluate_delim_sir_at(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::Terminator,
            static_term,
            builder,
            Some(&term.name.local_name),
        )?
        else {
            return Ok(None);
        };
        // Reject terminators that can match empty string under `lengthKind="delimited"`.
        Self::validate_delimited_terminator(term.framing.length_kind, &t)?;
        Ok(Some(t))
    }

    /// Reads nil text content encoded in a sub-byte character encoding (`char_bits < 8`)
    /// and returns its UTF-8 byte representation.
    ///
    /// Handles both bounded (`Explicit`, `Prefixed`, `Pattern`, `EndOfParent`, `Implicit`)
    /// and delimited sub-byte fields, temporarily switching `BitReader` bit order if the
    /// encoding mandates a specific bit order and restoring it when exiting byte-aligned.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` using a sub-byte encoding.
    /// - `builder`: Active `InfosetBuilder` for length/terminator expression evaluation.
    /// - `spec`: `NilSubByteSpec` giving `char_bits` and whether to stop at own terminator.
    /// - `start_refs`: `(text_start_cp, nil_content_start_bit)` updated after consuming a
    ///   `lengthKind="prefixed"` prefix.
    /// - `flags`: `(nil_truncated, sub_byte_malformed)` out-flags set on EOF truncation or
    ///   strict decoding failure under `encodingErrorPolicy="error"`.
    ///
    /// # Returns
    ///
    /// UTF-8 encoded bytes of the decoded sub-byte characters (ready for UTF-8 decoding in
    /// `match_nil_decoded_text_alternatives`).
    ///
    /// # Errors
    ///
    /// Propagates errors from length evaluation, bit-order switching, or terminator
    /// evaluation.
    ///
    /// # Sub-Byte Unit Conversion & Bit-Order Rules
    ///
    /// - `LengthKind::Pattern` and `LengthKind::EndOfParent` always interpret bounded
    ///   lengths in `LengthUnits::Bits`.
    /// - Bounded character count is computed as `len / cb` (`Bits`), `len` (`Characters`),
    ///   or `(len * 8) / cb` (`Bytes`); any trailing `len % cb` or `(len * 8) % cb` slack
    ///   bits are skipped after reading `num_chars`.
    /// - If the encoding mandates a specific `BitOrder`, it is applied prior to reading and
    ///   restored on exit only if the final bit position is byte-aligned (`pos % 8 == 0`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character Encoding and Sub-Byte Encodings)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Element Length Calculation)
    fn read_nil_text_sub_byte(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        spec: NilSubByteSpec,
        start_refs: (&mut dfdl_core::io::Checkpoint, &mut usize),
        flags: (&mut bool, &mut bool),
    ) -> DFDLResult<Vec<u8>> {
        let NilSubByteSpec {
            expect_terminator,
            char_bits: cb,
        } = spec;
        let (text_start_cp, nil_content_start_bit) = start_refs;
        let (nil_truncated, sub_byte_malformed) = flags;
        // Resolve bounded length in `lengthUnits` (or `None` when unbounded/delimited).
        let sub_bounded_len = if term.framing.length_kind == LengthKind::Implicit {
            term.implicit_string_length()
        } else {
            self.evaluate_length_property_for_term(term, Some(&term.name.local_name), builder)?
        };
        // For `lengthKind="prefixed"`, `evaluate_length_property_for_term` consumed the prefix;
        // anchor the content checkpoint and start bit after the prefix.
        if term.framing.length_kind == LengthKind::Prefixed {
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding_sir(term);
        // Switch `BitReader` bit order temporarily if the sub-byte encoding requires a
        // specific bit order (e.g., LSB-first vs MSB-first).
        let req_bo = dfdl_core::encoding::encoding_required_bit_order(eff_enc);
        let prev_bo = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            self.ensure_bit_order(bo)?;
        }
        let mut sub_s = String::new();
        if let Some(len) = sub_bounded_len {
            // `Pattern` and `EndOfParent` always measure bounded sub-byte lengths in bits.
            let effective_units = if matches!(
                term.framing.length_kind,
                LengthKind::Pattern | LengthKind::EndOfParent
            ) {
                LengthUnits::Bits
            } else {
                term.framing.length_units
            };
            // Convert total length to whole `cb`-bit character slots (truncating remainder bits).
            let num_chars = match effective_units {
                // Bit length divided by `cb` bits per character.
                LengthUnits::Bits => len.checked_div(cb).unwrap_or(0),
                // Character length directly specifies character count.
                LengthUnits::Characters => len,
                // Byte length scaled to bits (`len * 8`) then divided by `cb`.
                LengthUnits::Bytes => (len.saturating_mul(8)).checked_div(cb).unwrap_or(0),
            };
            // Read `num_chars` fixed-width `cb`-bit codes sequentially from the bitstream.
            for _ in 0..num_chars {
                if let Ok(code) = self.reader.read_bits(cb) {
                    if let Some(ch) =
                        dfdl_core::encoding::decode_sub_byte_char_strict(code, eff_enc)
                    {
                        sub_s.push(ch);
                    } else {
                        // Record malformed code point when `encodingErrorPolicy="error"`, while
                        // pushing the replacement character to keep stream alignment intact.
                        if term.framing.encoding_error_policy_error {
                            *sub_byte_malformed = true;
                        }
                        sub_s.push(dfdl_core::encoding::decode_sub_byte_char(code, eff_enc));
                    }
                } else {
                    // Stream ended mid-field; mark truncated so caller rolls back.
                    *nil_truncated = true;
                    break;
                }
            }
            // Skip any trailing sub-character slack bits inside the bounded bit/byte length.
            if !*nil_truncated {
                // Remainder bits (`< cb`) cannot form another character, so advance past them
                // to land on the exact declared bit boundary.
                let unused_bits = match effective_units {
                    LengthUnits::Bits => len.checked_rem(cb).unwrap_or(0),
                    LengthUnits::Bytes => (len.saturating_mul(8)).checked_rem(cb).unwrap_or(0),
                    LengthUnits::Characters => 0,
                };
                if unused_bits > 0 && self.reader.skip_bits(unused_bits).is_err() {
                    *nil_truncated = true;
                }
            }
        } else {
            // Delimited sub-byte scan: peek own terminator and enclosing delimiters before
            // each `cb`-bit character read.
            let sub_nil_term =
                self.eval_nil_delimited_terminator(term, builder, expect_terminator)?;
            while !self.reader.is_eof() {
                // Check element's own terminator first so inner terminator wins over outer delimiters.
                if let Some(ref term_str) = sub_nil_term {
                    if self.peek_literal_delimiter(term_str) {
                        break;
                    }
                }
                // Stop before any enclosing separator or parent terminator without consuming it.
                if self.peek_any_in_scope_delimiter() {
                    break;
                }
                if let Ok(code) = self.reader.read_bits(cb) {
                    if let Some(ch) =
                        dfdl_core::encoding::decode_sub_byte_char_strict(code, eff_enc)
                    {
                        sub_s.push(ch);
                    } else {
                        // Flag strict decoding errors while preserving character count via fallback.
                        if term.framing.encoding_error_policy_error {
                            *sub_byte_malformed = true;
                        }
                        sub_s.push(dfdl_core::encoding::decode_sub_byte_char(code, eff_enc));
                    }
                } else {
                    // Fewer than `cb` bits remain before EOF: stop scanning cleanly.
                    break;
                }
            }
        }
        // Only restore the previous bit order when ending on an 8-bit byte boundary;
        // mid-byte bit positions preserve the active sub-byte bit order.
        if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
            self.reader.set_bit_order(prev_bo);
        }
        // Return UTF-8 bytes so downstream decoded matching can reuse the UTF-8 path.
        Ok(sub_s.into_bytes())
    }

    /// Scans delimited nil text bytes up to the element's own terminator, any in-scope
    /// enclosing delimiter, or end-of-stream.
    ///
    /// Advances by encoding code-unit width (`2` bytes for UTF-16, `4` bytes for UTF-32,
    /// `1` byte otherwise) so multi-byte delimiters are only peeked on valid code-unit
    /// boundaries, while draining any trailing sub-unit octets near EOF.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` using delimited text length.
    /// - `builder`: Active `InfosetBuilder` for terminator expression evaluation.
    /// - `expect_terminator`: `true` when `nilValueDelimiterPolicy` expects `term`'s own
    ///   terminator.
    ///
    /// # Returns
    ///
    /// Raw encoded bytes up to (but excluding) the matched delimiter or EOF.
    ///
    /// # Errors
    ///
    /// Propagates terminator evaluation/validation errors or OOM allocation failures from
    /// `try_push`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="delimited"`)
    fn read_nil_text_delimited(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        expect_terminator: bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        let eff_enc_kind = self.eff_encoding_sir(term);
        // Step by fixed code-unit width so delimiter peeking aligns with UTF-16/UCS-2/UTF-32 units.
        let unit_bytes: usize = eff_enc_kind.code_unit_bytes().unwrap_or(1);
        // Convert byte-level code-unit size to bits for EOF availability comparison.
        let unit_bits = unit_bytes.saturating_mul(8);
        let delim_nil_term =
            self.eval_nil_delimited_terminator(term, builder, expect_terminator)?;
        while !self.reader.is_eof() {
            // Stop before consuming the element's own terminator (if expected) or any outer
            // enclosing delimiter (separator/parent terminator).
            if let Some(ref term_str) = delim_nil_term {
                if self.peek_literal_delimiter(term_str) {
                    break;
                }
            }
            if self.peek_any_in_scope_delimiter() {
                break;
            }
            // If fewer bits than a full code unit remain before EOF, collect any remaining
            // whole bytes so trailing malformed bytes can still be reported or matched.
            if self.reader.available_bits() < unit_bits {
                let tail_bytes = self.reader.available_bits() / 8;
                for _ in 0..tail_bytes {
                    if let Ok(b) = self.reader.read_bits(8) {
                        try_push(&mut text_bytes, b as u8)?;
                    }
                }
                break;
            }
            // Consume one full encoding code unit (`1`, `2`, or `4` bytes) before re-peeking
            // delimiters so multi-byte encodings never split mid-code-unit.
            for _ in 0..unit_bytes {
                if let Ok(b) = self.reader.read_bits(8) {
                    try_push(&mut text_bytes, b as u8)?;
                } else {
                    break;
                }
            }
        }
        Ok(text_bytes)
    }

    /// Reads bounded nil text bytes for `Explicit`, `Prefixed`, `Pattern`, `EndOfParent`,
    /// or facet-bounded `Implicit` lengths.
    ///
    /// Supports `LengthUnits::Characters` (variable-width UTF-8, fixed/variable-width
    /// UTF-16 including surrogate pairs, and fixed-width encodings), `LengthUnits::Bits`
    /// (with sub-byte remainder skipping), and `LengthUnits::Bytes`.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` with bounded text length.
    /// - `builder`: Active `InfosetBuilder` for length expression evaluation.
    /// - `text_start_cp`: Checkpoint updated after consuming a `lengthKind="prefixed"` length
    ///   prefix so rollback restores to content start rather than re-reading the prefix.
    /// - `nil_content_start_bit`: Updated with the 0-based bit offset of content start after
    ///   any prefix consumption.
    /// - `nil_truncated`: Set to `true` if the stream ends before the bounded length is read.
    ///
    /// # Returns
    ///
    /// Raw encoded bytes read for the bounded nil payload (may be partial if `nil_truncated`
    /// was set).
    ///
    /// # Errors
    ///
    /// Propagates length evaluation errors, mandatory text alignment errors (for
    /// `lengthKind="prefixed"`), bitstream read errors, or OOM errors from `try_push`.
    ///
    /// # Encoding Width & Alignment Details
    ///
    /// - `LengthUnits::Characters`: UTF-8 reads `len` variable-length code points via
    ///   `read_utf8_char_bytes`; UTF-16BE/LE reads 2 bytes per unit and checks for surrogate
    ///   pairs (`0xD800..=0xDBFF` followed by `0xDC00..=0xDFFF`) under `Utf16Width::Variable`;
    ///   other encodings read `(len * char_width_bits).div_ceil(8)` octets.
    /// - `LengthUnits::Bits`: requires `len <= available_bits()`, reads `len / 8` whole
    ///   octets, and skips the trailing `len % 8` bits.
    /// - `LengthUnits::Bytes`: reads `len` octets, setting `nil_truncated = true` on early EOF.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit, Prefixed, Pattern, EndOfParent, and Implicit Lengths)
    fn read_nil_text_bounded(
        &mut self,
        term: &SemanticTerm,
        builder: &dyn ParseInfosetSink,
        text_start_cp: &mut dfdl_core::io::Checkpoint,
        nil_content_start_bit: &mut usize,
        nil_truncated: &mut bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        // Resolve bounded length from XSD facets (for `Implicit`) or DFDL length/prefix.
        let bounded_len = if term.framing.length_kind == LengthKind::Implicit {
            // Facet-driven length (`xs:length` / `xs:maxLength`) for implicit-length strings.
            term.implicit_string_length()
        } else {
            // Explicit/Prefixed/Pattern/EndOfParent length evaluation (may consume prefix).
            self.evaluate_length_property_for_term(term, Some(&term.name.local_name), builder)?
        };
        // No bounded length available (e.g., open `EndOfParent` with no limit): return empty.
        let Some(len) = bounded_len else {
            return Ok(text_bytes);
        };
        // For `lengthKind="prefixed"`, enforce mandatory text alignment after consuming the
        // length prefix and re-anchor the rollback checkpoint to the aligned content start.
        if term.framing.length_kind == LengthKind::Prefixed {
            let enc = self.eff_encoding_sir(term);
            self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding_sir(term);
        // `EndOfParent` (and sub-byte `Pattern`) express remaining scope length in bits.
        let eff_nil_text_units = if term.framing.length_kind == LengthKind::EndOfParent
            || (term.framing.length_kind == LengthKind::Pattern
                && self.eff_encoding_char_bits_sir(term).is_some())
        {
            LengthUnits::Bits
        } else {
            term.framing.length_units
        };
        match eff_nil_text_units {
            LengthUnits::Characters => {
                if eff_enc == dfdl_core::encoding::EncodingKind::Utf8 {
                    // UTF-8 characters vary from 1 to 4 bytes; read one code point per count.
                    for _ in 0..len {
                        match self.read_utf8_char_bytes(&mut text_bytes, Some(len)) {
                            Ok(()) => {}
                            // Propagate fatal errors (e.g., `ImplementationLimit` on `try_push`)
                            // instead of collapsing them into silent nil truncation (`AUD-F08`).
                            Err(e) if e.is_fatal() => return Err(e),
                            Err(_) => {
                                *nil_truncated = true;
                                break;
                            }
                        }
                    }
                } else if eff_enc.is_utf16() {
                    // UTF-16 consumes 2 bytes per code unit, or 4 bytes for surrogate pairs
                    // when `utf16Width="variable"`.
                    let is_be = eff_enc.is_big_endian_multibyte();
                    let is_var = term.framing.utf16_width == Utf16Width::Variable;
                    for _ in 0..len {
                        let (Ok(b0), Ok(b1)) = (self.reader.read_bits(8), self.reader.read_bits(8))
                        else {
                            *nil_truncated = true;
                            break;
                        };
                        let p = [b0 as u8, b1 as u8];
                        try_push(&mut text_bytes, p[0])?;
                        try_push(&mut text_bytes, p[1])?;
                        // Under `utf16Width="variable"`, a high surrogate (`0xD800..=0xDBFF`)
                        // followed by a low surrogate (`0xDC00..=0xDFFF`) counts as one character.
                        if is_var {
                            // Decode the first 16-bit unit using the term's UTF-16 endianness.
                            let u1 = if is_be {
                                u16::from_be_bytes(p)
                            } else {
                                u16::from_le_bytes(p)
                            };
                            if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16
                            {
                                // Speculatively read the next 16-bit code unit to check for a low surrogate.
                                let cp = self.reader.checkpoint();
                                let b2 = self.reader.read_bits(8)? as u8;
                                let b3 = self.reader.read_bits(8)? as u8;
                                let u2 = if is_be {
                                    u16::from_be_bytes([b2, b3])
                                } else {
                                    u16::from_le_bytes([b2, b3])
                                };
                                if (0xDC00..=0xDFFF).contains(&u2) {
                                    // Valid surrogate pair: emit trailing unit as part of this character.
                                    try_push(&mut text_bytes, b2)?;
                                    try_push(&mut text_bytes, b3)?;
                                } else {
                                    // Unpaired surrogate: leave trailing code unit for next step.
                                    let _ = self.reader.rollback(cp);
                                }
                            }
                        }
                    }
                } else {
                    // Fixed-width encodings (ASCII, ISO-8859-1, EBCDIC, UTF-32): multiply
                    // character count by fixed bit width and round up to whole bytes.
                    let bit_len =
                        len.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc));
                    let byte_len = bit_len.div_ceil(8);
                    for _ in 0..byte_len {
                        if let Ok(b) = self.reader.read_bits(8) {
                            try_push(&mut text_bytes, b as u8)?;
                        } else {
                            *nil_truncated = true;
                            break;
                        }
                    }
                }
            }
            LengthUnits::Bits => {
                // Verify full bit availability upfront; skip trailing sub-byte slack bits.
                if len > self.reader.available_bits() {
                    *nil_truncated = true;
                } else {
                    let full_bytes = len / 8;
                    let rem_bits = len % 8;
                    for _ in 0..full_bytes {
                        let b = self.reader.read_bits(8)? as u8;
                        try_push(&mut text_bytes, b)?;
                    }
                    // Consume remaining `< 8` bits so the stream ends at the exact bit bound.
                    if rem_bits > 0 {
                        self.reader.skip_bits(rem_bits)?;
                    }
                }
            }
            LengthUnits::Bytes => {
                // Read exactly `len` octets, flagging `nil_truncated` if EOF is hit early.
                for _ in 0..len {
                    if let Ok(b) = self.reader.read_bits(8) {
                        try_push(&mut text_bytes, b as u8)?;
                    } else {
                        *nil_truncated = true;
                        break;
                    }
                }
            }
        }
        Ok(text_bytes)
    }

    /// Resolves the type-specific text pad character string and effective `TextTrimKind`
    /// for nil text trimming.
    ///
    /// Numeric, calendar (`Date`/`Time`/`DateTime`), and boolean simple types override the
    /// generic `dfdl:textPadChar` with `textNumberPadCharacter`,
    /// `textCalendarPadCharacter`, or `textBooleanPadCharacter` when specified.
    ///
    /// # Arguments
    ///
    /// - `term`: The nillable `SemanticTerm` whose `TextFormatPlan` and `CalendarPlan` are
    ///   consulted.
    ///
    /// # Returns
    ///
    /// A tuple `(pad_char_str, trim_kind)` where `pad_char_str` defaults to `" "` if no
    /// text format plan exists, and `trim_kind` defaults to `TextTrimKind::None` for
    /// complex elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Trimming and Pad Characters)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Value Matching with Text Trimming)
    pub(super) fn nil_pad_char_and_trim<'p>(
        &'p self,
        term: &SemanticTerm,
    ) -> (&'p str, TextTrimKind) {
        let tf = term.text_format(self.core.schema);
        let cal = term.calendar_plan(self.core.schema);
        let default_pad = tf.map_or(" ", |t| t.text_pad_char.as_str());
        // Select the category-specific pad character property matching `term`'s simple type.
        let pad_char_str = if let Some(st) = term.simple_type() {
            if st.is_numeric() {
                // Numeric elements prefer `dfdl:textNumberPadCharacter` over `textPadChar`.
                tf.and_then(|t| t.text_number_pad_character.as_deref())
                    .unwrap_or(default_pad)
            } else if matches!(
                st,
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
            ) {
                // Calendar elements prefer `dfdl:textCalendarPadCharacter` over `textPadChar`.
                cal.and_then(|c| c.text_calendar_pad_character.as_deref())
                    .unwrap_or(default_pad)
            } else if st == DfdlSimpleType::Boolean {
                // Boolean elements prefer `dfdl:textBooleanPadCharacter` over `textPadChar`.
                tf.and_then(|t| t.text_boolean_pad_character.as_deref())
                    .unwrap_or(default_pad)
            } else {
                // Strings and remaining simple types use `dfdl:textPadChar`.
                default_pad
            }
        } else {
            default_pad
        };
        // Complex elements have no simple-type trim policy; simple elements compute the
        // effective trim kind across text, numeric, calendar, and boolean format plans.
        let trim_kind = match term.simple_type() {
            Some(_) if !self.core.fused_telemetry.force_general_exec => term.effective_trim_kind(),
            Some(st) => {
                TextFormatPlan::effective_trim_kind(term.framing.text_trim_kind, tf, cal, st)
            }
            None => TextTrimKind::None,
        };
        (pad_char_str, trim_kind)
    }

    /// Attempts byte-level nil matching for `alternatives` containing raw-byte entities
    /// (`%#rXX;`).
    ///
    /// Executed before character decoding so non-UTF-8 or unmappable raw byte sequences can
    /// match `%#rXX;` nil values even when `encodingErrorPolicy="error"` would otherwise
    /// reject the bytes as malformed text.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` providing encoding, pad/trim, and `ignoreCase`
    ///   settings.
    /// - `nil_kind`: Either `LiteralCharacter` (requires `text_bytes` to be non-empty and
    ///   composed solely of the single raw byte) or `LiteralValue` (trims encoded pad bytes
    ///   then matches tokenized DFDL delimiters across the entire slice).
    /// - `alternatives`: Whitespace-split `dfdl:nilValue` alternatives.
    /// - `text_bytes`: Raw encoded bytes read from the bitstream.
    ///
    /// # Returns
    ///
    /// `true` if any raw-byte-containing alternative matches `text_bytes`; `false` otherwise.
    ///
    /// # Matching Semantics
    ///
    /// - Only alternatives whose parsed `DelimToken` list includes at least one
    ///   `DelimToken::RawByte(_)` are considered here; purely textual alternatives are
    ///   deferred to `match_nil_decoded_text_alternatives`.
    /// - For `NilKind::LiteralCharacter`, `text_bytes` must be non-empty and consist solely
    ///   of the single raw byte specified by `[DelimToken::RawByte(raw_b)]` (no pad trim).
    /// - For `NilKind::LiteralValue`, `raw_pad_bytes` is repeatedly stripped from head/tail
    ///   according to `raw_trim_kind`, and `match_single_delim_tokens_on` must consume the
    ///   entire trimmed slice (`tmp_reader.is_eof()`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Raw Byte Entities `%#rXX;`)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Literal Nil Matching)
    fn match_nil_raw_byte_alternatives(
        &self,
        term: &SemanticTerm,
        nil_kind: NilKind,
        alternatives: &[NilLiteralAlt],
        text_bytes: &[u8],
    ) -> DFDLResult<bool> {
        let raw_eff_enc = self.eff_encoding_sir(term);
        let raw_trim_kind = match term.simple_type() {
            Some(_) if !self.core.fused_telemetry.force_general_exec => term.effective_trim_kind(),
            Some(st) => TextFormatPlan::effective_trim_kind(
                term.framing.text_trim_kind,
                term.text_format(self.core.schema),
                term.calendar_plan(self.core.schema),
                st,
            ),
            None => TextTrimKind::None,
        };
        // Convert the active pre-parsed pad spec (`Char` or `RawByte`, `R10`) to bytes in `raw_eff_enc`.
        let raw_pad_bytes = match term.simple_type() {
            Some(st) => match term.effective_pad_spec(self.core.schema, st) {
                dfdl_sir::semantic::CompiledPadSpec::RawByte(rb) => alloc::vec![rb],
                dfdl_sir::semantic::CompiledPadSpec::Char(ch) => {
                    let mut buf = [0u8; 4];
                    dfdl_core::encoding::try_encode_text_string(
                        ch.encode_utf8(&mut buf),
                        raw_eff_enc,
                    )?
                }
            },
            None => {
                let (raw_pad_str, _) = self.nil_pad_char_and_trim(term);
                if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw_pad_str) {
                    alloc::vec![rb]
                } else {
                    dfdl_core::encoding::try_encode_text_string(raw_pad_str, raw_eff_enc)?
                }
            }
        };
        for alt in alternatives {
            // Alternatives without `%#rXX;` are handled by `match_nil_decoded_text_alternatives`.
            if !alt.has_raw_byte {
                continue;
            }
            // Tokenize each raw-byte nil alternative; skip unparseable delimiter tokens.
            let Ok(tokens) = parse_single_delim_tokens(alt.token.as_ref()) else {
                continue;
            };
            if !tokens.iter().any(|t| matches!(t, DelimToken::RawByte(_))) {
                continue;
            }
            let matched_raw = if nil_kind == NilKind::LiteralCharacter {
                // `LiteralCharacter` matches when `text_bytes` is non-empty and every byte
                // equals the single `%#rXX;` byte (without prior pad trimming).
                matches!(
                    tokens.as_slice(),
                    [DelimToken::RawByte(raw_b)]
                        if !text_bytes.is_empty() && text_bytes.iter().all(|&b| b == *raw_b)
                )
            } else {
                // Strip leading/trailing pad byte sequences according to `raw_trim_kind`.
                let mut trimmed_bytes = text_bytes;
                if !raw_pad_bytes.is_empty() {
                    if matches!(
                        raw_trim_kind,
                        TextTrimKind::Head | TextTrimKind::Both | TextTrimKind::PadChar
                    ) {
                        // Trim repeated leading pad-byte sequences (e.g., multi-byte UTF-16 pad).
                        while let Some(rest) = trimmed_bytes.strip_prefix(raw_pad_bytes.as_slice())
                        {
                            trimmed_bytes = rest;
                        }
                    }
                    if matches!(
                        raw_trim_kind,
                        TextTrimKind::Tail | TextTrimKind::Both | TextTrimKind::PadChar
                    ) {
                        // Trim repeated trailing pad-byte sequences.
                        while let Some(rest) = trimmed_bytes.strip_suffix(raw_pad_bytes.as_slice())
                        {
                            trimmed_bytes = rest;
                        }
                    }
                }
                // Match the token sequence over a temporary `BitReader` and require EOF so
                // trailing unconsumed bytes prevent a false partial match.
                let mut tmp_reader = dfdl_core::io::bitstream::BitReader::new(
                    dfdl_core::io::SliceByteSource::new(trimmed_bytes),
                    dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
                    dfdl_core::io::traits::ByteOrder::BigEndian,
                );
                ParserEngine::match_single_delim_tokens_on(
                    &mut tmp_reader,
                    &raw_eff_enc,
                    &tokens,
                    term.framing.ignore_case,
                )
                .is_ok()
                    && tmp_reader.is_eof()
            };
            // Return immediately on first matching alternative.
            if matched_raw {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Decodes `text_bytes` into Unicode text and evaluates all `alternatives` under
    /// `LiteralValue` or `LiteralCharacter` rules.
    ///
    /// Applies raw-byte pad stripping (when `pad_char_str` is `%#rXX;`) or decoded
    /// character pad trimming, enforces `encodingErrorPolicy="error"` malformed-input
    /// checks, and handles `%WSP;`, `%WSP+;`, `%WSP*;`, `%NL;`, `%ES;`, and general DFDL
    /// string literals.
    ///
    /// # Arguments
    ///
    /// - `term`: Nillable `SemanticTerm` providing encoding, trim, and `ignoreCase` rules.
    /// - `nil_kind`: `LiteralValue` or `LiteralCharacter`.
    /// - `alternatives`: Whitespace-split `dfdl:nilValue` candidate strings.
    /// - `opts`: `NilDecodedMatchOpts` carrying `expect_terminator`, `is_delimited`, and
    ///   `sub_byte_malformed`.
    /// - `text_bytes`: Raw encoded bytes (or pre-decoded UTF-8 bytes when `term` uses a
    ///   sub-byte encoding).
    ///
    /// # Returns
    ///
    /// `Ok(true)` if any alternative matches, or `Ok(false)` if decoding fails under
    /// `encodingErrorPolicy="replace"` or no alternative matches.
    ///
    /// # Errors
    ///
    /// - Propagates raw-byte pad encoding validation errors from
    ///   `check_raw_byte_pad_encoding`.
    /// - Returns `DFDLErrorKind::Parse` when `encodingErrorPolicy="error"` and malformed
    ///   character bytes were encountered.
    ///
    /// # Edge Cases & Trimming Rules
    ///
    /// - **Multi-byte unit truncation**: Under `NilKind::LiteralCharacter`, UTF-16/UTF-32
    ///   byte slices are truncated down to a multiple of `unit_bytes` (`2` or `4`) before
    ///   decoding so stray trailing octets do not cause spurious decode failures.
    /// - **Numeric `'0'` pad preservation**: When stripping a raw-byte pad matching `'0'` on
    ///   a numeric simple type collapses a non-empty slice to empty (`start >= end`), one
    ///   `'0'` octet is preserved so `nilValue="0"` remains distinguishable from `%ES;`.
    /// - **Whitespace nil tokens**: When `pad_char_str` contains whitespace, `%WSP;`, `%WSP+;`,
    ///   `%WSP*;`, and composite `%WSP` literals match against the untrimmed `raw_str` so pad
    ///   trimming never erases whitespace nil payloads.
    /// - **Complex delimited `%ES;`**: On complex elements with `is_delimited == true`,
    ///   `%ES;` requires an expected terminator, EOF, or an enclosing in-scope delimiter.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Whitespace/Newline Entities)
    /// - [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138) (`dfdl:encodingErrorPolicy`)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Literal Text Nil Matching)
    fn match_nil_decoded_text_alternatives(
        &mut self,
        term: &SemanticTerm,
        nil_kind: NilKind,
        alternatives: &[NilLiteralAlt],
        opts: NilDecodedMatchOpts,
        text_bytes: &[u8],
    ) -> DFDLResult<bool> {
        let NilDecodedMatchOpts {
            expect_terminator,
            is_delimited,
            sub_byte_malformed,
        } = opts;
        let mut pad_buf = [0u8; 4];
        let (pad_char_str, pad_raw_byte, eff_nil_trim) = match term.simple_type() {
            Some(st) => {
                let trim = if !self.core.fused_telemetry.force_general_exec {
                    term.effective_trim_kind()
                } else {
                    TextFormatPlan::effective_trim_kind(
                        term.framing.text_trim_kind,
                        term.text_format(self.core.schema),
                        term.calendar_plan(self.core.schema),
                        st,
                    )
                };
                match term.effective_pad_spec(self.core.schema, st) {
                    dfdl_sir::semantic::CompiledPadSpec::RawByte(rb) => ("", Some(rb), trim),
                    dfdl_sir::semantic::CompiledPadSpec::Char(ch) => {
                        (&*ch.encode_utf8(&mut pad_buf), None, trim)
                    }
                }
            }
            None => {
                let (s, trim) = self.nil_pad_char_and_trim(term);
                (s, dfdl_core::properties::parse_raw_byte_entity(s), trim)
            }
        };
        // Sub-byte encodings were already decoded to UTF-8 in `read_nil_text_sub_byte`.
        let (raw_dec_res, raw_malformed) = if self.eff_encoding_char_bits_sir(term).is_some() {
            (
                dfdl_core::encoding::decode_text_bytes(
                    text_bytes,
                    dfdl_core::encoding::EncodingKind::Utf8,
                ),
                sub_byte_malformed,
            )
        } else {
            let eff_enc = self.eff_encoding_ref_sir(term);
            // Under `LiteralCharacter` with multi-byte fixed units (UTF-16/UTF-32), drop
            // trailing partial code-unit bytes before decoding so unit alignment holds.
            let mut dec_slice: &[u8] = if nil_kind == NilKind::LiteralCharacter {
                let unit_bytes = eff_enc.code_unit_bytes().unwrap_or(1);
                if unit_bytes > 1 {
                    let aligned_len = text_bytes
                        .len()
                        .saturating_sub(text_bytes.len().checked_rem(unit_bytes).unwrap_or(0));
                    text_bytes.get(..aligned_len).unwrap_or(&[])
                } else {
                    text_bytes
                }
            } else {
                text_bytes
            };
            // When the pad character is a raw byte entity (`%#rXX;`), strip it at the byte
            // level prior to text decoding (except for `LiteralCharacter`, which forbids trim).
            if nil_kind != NilKind::LiteralCharacter {
                if let Some(rb) = pad_raw_byte {
                    // Reject raw-byte pad entities incompatible with multi-byte encodings.
                    dfdl_kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
                    let trim_l = matches!(
                        eff_nil_trim,
                        TextTrimKind::Head | TextTrimKind::Both | TextTrimKind::PadChar
                    );
                    let trim_r = matches!(
                        eff_nil_trim,
                        TextTrimKind::Tail | TextTrimKind::Both | TextTrimKind::PadChar
                    );
                    let orig_non_empty = !dec_slice.is_empty();
                    // Locate first non-pad byte index when left-trimming is active.
                    let start = if trim_l {
                        dec_slice
                            .iter()
                            .position(|&b| b != rb)
                            .unwrap_or(dec_slice.len())
                    } else {
                        0
                    };
                    // Locate exclusive end byte index past the last non-pad byte in `dec_slice[start..]`.
                    let end = if trim_r {
                        dec_slice
                            .get(start..)
                            .and_then(|s| {
                                s.iter()
                                    .rposition(|&b| b != rb)
                                    .map(|i| start.saturating_add(i).saturating_add(1))
                            })
                            .unwrap_or(start)
                    } else {
                        dec_slice.len()
                    };
                    // If a numeric element was padded entirely with `'0'`, retain one `'0'`
                    // so `nilValue="0"` remains distinguishable from `%ES;`.
                    let is_numeric_zero = term.simple_type().is_some_and(|st| st.is_numeric());
                    dec_slice = if is_numeric_zero
                        && orig_non_empty
                        && dfdl_core::encoding::decode_text_bytes(&[rb], eff_enc)
                            .is_ok_and(|d| d == "0")
                        && start >= end
                    {
                        dec_slice.get(..1).unwrap_or(&[])
                    } else {
                        dec_slice.get(start..end).unwrap_or(&[])
                    };
                }
            }
            // Check for malformed byte sequences before decoding when `encodingErrorPolicy="error"`.
            let malformed = term.framing.encoding_error_policy_error
                && dfdl_core::encoding::has_malformed_input_with_utf16_width(
                    dec_slice,
                    eff_enc,
                    term.framing.utf16_width == Utf16Width::Variable,
                );
            (
                dfdl_core::encoding::decode_text_bytes(dec_slice, eff_enc),
                malformed,
            )
        };
        if raw_malformed {
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::EncodingError,
                "Parse Error: Malformed character data in nil value under encodingErrorPolicy='error'",
            ));
        }
        // Under `encodingErrorPolicy="replace"`, decoding errors yield non-match (`Ok(false)`).
        let Ok(raw_str) = raw_dec_res else {
            return Ok(false);
        };
        // Apply character-level pad trimming when pad was not already stripped as a raw byte.
        let trimmed_str = if pad_raw_byte.is_some() {
            raw_str.as_str()
        } else {
            match eff_nil_trim {
                // No pad trimming configured: compare raw decoded text verbatim.
                TextTrimKind::None => raw_str.as_str(),
                // Trim leading pad characters only (left-justified / numeric head padding).
                TextTrimKind::Head => {
                    raw_str.trim_start_matches(|c: char| pad_char_str.contains(c))
                }
                // Trim trailing pad characters only (right padding).
                TextTrimKind::Tail => raw_str.trim_end_matches(|c: char| pad_char_str.contains(c)),
                // Trim pad characters from both ends (`Both` or `PadChar`).
                TextTrimKind::Both | TextTrimKind::PadChar => {
                    raw_str.trim_matches(|c: char| pad_char_str.contains(c))
                }
            }
        };

        // Compare two decoded strings respecting `dfdl:ignoreCase` Unicode case folding.
        let matches_target = |s: &str, target: &str| -> bool {
            if term.framing.ignore_case {
                crate::delimiters::eq_unicode_ignore_case(s, target)
            } else {
                s == target
            }
        };

        // Preserve whitespace characters for `%WSP...;` matching if the pad char itself is
        // whitespace, preventing pad trimming from erasing whitespace nil tokens.
        let wsp_str = if pad_char_str.chars().any(char::is_whitespace) {
            raw_str.as_str()
        } else {
            trimmed_str
        };

        for alt in alternatives {
            let nil_str = alt.token.as_ref();
            let is_matched = match nil_str {
                // Single DFDL whitespace character (`%WSP;`).
                "%WSP;" => {
                    wsp_str.chars().count() == 1
                        && wsp_str.chars().all(crate::delimiters::is_dfdl_whitespace)
                }
                // One or more DFDL whitespace characters (`%WSP+;`).
                "%WSP+;" => {
                    !wsp_str.is_empty()
                        && wsp_str.chars().all(crate::delimiters::is_dfdl_whitespace)
                }
                // Zero or more DFDL whitespace characters (`%WSP*;`).
                "%WSP*;" => wsp_str.chars().all(crate::delimiters::is_dfdl_whitespace),
                // Line break matching CRLF, LF, CR, NEL (`U+0085`), or LS (`U+2028`).
                "%NL;" => matches!(trimmed_str, "\r\n" | "\n" | "\r" | "\u{0085}" | "\u{2028}"),
                _ if alt.is_es => {
                    // On delimited complex elements, an empty nil `%ES;` must be backed by
                    // an expected terminator, EOF, or an enclosing delimiter to avoid matching
                    // arbitrary unframed input.
                    if term.complex_child_id().is_some() {
                        let has_terminator = !term.framing.terminator.is_none();
                        trimmed_str.is_empty()
                            && (!is_delimited
                                || (expect_terminator && has_terminator)
                                || self.reader.is_eof()
                                || self.peek_any_in_scope_delimiter())
                    } else {
                        trimmed_str.is_empty()
                    }
                }
                _ => {
                    if nil_kind == NilKind::LiteralCharacter {
                        // DFDL §13.15: literalCharacter applies before padding removal so
                        // space nil characters are not stripped by text pad trimming.
                        // Reuse pre-decoded text when available; fall back to `nil_str` if empty.
                        let target = alt
                            .decoded_text
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(nil_str);
                        // Under `LiteralCharacter`, every character in the untrimmed `raw_str` must
                        // match `target` (empty payload cannot satisfy `LiteralCharacter`).
                        !raw_str.is_empty()
                            && raw_str.chars().all(|c| {
                                // Encode `c` into a stack UTF-8 buffer to avoid heap allocation per char.
                                let mut buf = [0u8; 4];
                                let c_str = c.encode_utf8(&mut buf);
                                matches_target(c_str, target)
                            })
                    } else if let Some(decoded) = alt.decoded_text.as_deref() {
                        // Fast path: pure pre-decoded literal alternative without WSP/NL/raw-byte entities.
                        matches_target(trimmed_str, decoded)
                    } else {
                        // Route composite `%WSP` literals against `wsp_str` and all other
                        // DFDL string literals against `trimmed_str`.
                        let match_haystack = if alt.has_wsp_class {
                            wsp_str
                        } else {
                            trimmed_str
                        };
                        crate::delimiters::try_match_dfdl_string_literal(
                            nil_str,
                            match_haystack,
                            term.framing.ignore_case,
                        )?
                    }
                }
            };
            // Short-circuit alternative iteration as soon as one alternative matches.
            if is_matched {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
