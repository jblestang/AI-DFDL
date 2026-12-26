//! Nil payload serialization for simple and complex elements (`DFDL §13.15`).
//!
//! # Purpose
//!
//! Implements the physical content emission phase for nilled elements during
//! DFDL unparsing (`xsi:nil="true"` in the infoset). Callers
//! (`UnparserEngine::unparse_nilled_element_content` and length-measurement
//! helpers) handle surrounding framing—alignment, initiators, terminators, and
//! length prefixes—before and after delegating content serialization here.
//!
//! # Architecture Role
//!
//! Dispatches across all three `dfdl:nilKind` strategies defined by DFDL 1.0:
//! - `NilKind::LiteralCharacter`: validates single-character tokens, repeats
//!   the nil character across explicit or implicit length bounds, and appends
//!   `dfdl:fillByte` padding for any sub-character remainder bits.
//! - `NilKind::LogicalValue`: coerces the first `dfdl:nilValue` alternative
//!   into a typed `DfdlValue` (simple elements only) and serializes it via
//!   `unparse_simple_payload_with_plan`.
//! - `NilKind::LiteralValue`: emits raw-byte entities (`%#rXX;`), byte-aligned
//!   binary nil literals, sub-byte encoded complex nil strings, or padded
//!   byte-aligned text nil literals.
//!
//! Also exposes `unparse_bounded_nil_bytes`, which enforces explicit, implicit,
//! and minimum-length bounds with `TextPadKind::PadChar` justification or
//! `dfdl:fillByte` padding; `unparse_simple_payload_with_plan` reuses this
//! helper for raw-byte `dfdl:occursStopValue` emission.
//!
//! # Key Invariants
//!
//! - Nil payloads are never truncated (`allow_truncate = false`); exceeding an
//!   explicit or implicit length raises an unparse error.
//! - Sub-byte complex nil text temporarily switches the writer bit order when
//!   required by the encoding and restores it only if the writer finishes on a
//!   byte boundary (`bit_pos % 8 == 0`).
//! - Exact-length binary simple elements reject undersized `nilValue` byte
//!   sequences rather than silently fill-padding them.
//!
//! # Dispatch Matrix
//!
//! ```text
//! nilKind           | element / encoding              | physical emission path
//! ------------------+---------------------------------+--------------------------------------------
//! LiteralCharacter  | any                             | repeat 1st char target_len times + fill bits
//! LogicalValue      | simple only (complex rejected)  | coerce 1st alt -> unparse_simple_payload_with_plan
//! LiteralValue      | %#rXX; raw-byte entity          | encode_unparse_delimiter_bytes -> unparse_bounded_nil_bytes
//! LiteralValue      | binary & byte-aligned           | encode_unparse_delimiter_bytes -> unparse_bounded_nil_bytes
//! LiteralValue      | complex & sub-byte char bits    | write_sub_byte_text + fill bits (bit-order guarded)
//! LiteralValue      | complex & byte-aligned          | encode_text_string -> unparse_bounded_nil_bytes
//! LiteralValue      | simple & text / sub-byte        | write_padded_text_with_trunc (no truncation)
//! ```
//!
//! # Length Units and Sub-Byte Remainder Handling
//!
//! In `unparse_bounded_nil_bytes`, explicit and implicit lengths in
//! `LengthUnits::Bits` are decomposed into `(target_bytes_opt,
//! trailing_unused_bits)` where `target_bytes_opt = Some(len / 8)` and
//! `trailing_unused_bits = len % 8`. Whole-byte payload and padding logic runs
//! against `target_bytes_opt`, and any remaining `1..=7` bits are filled at the
//! end with `dfdl:fillByte` via `framing::write_fill_padding`.
//!
//! # Representation & Dummy Value Semantics
//!
//! Per [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179),
//! `xs:string` forces text nil representation and `xs:hexBinary` forces binary
//! nil representation regardless of `dfdl:representation` (`effective_nil_representation_term`).
//! Because a nilled infoset node has no typed payload value, `unparse_nil_payload_for_term`
//! synthesizes a representative `dummy_val` matching the element's XSD simple type
//! so shared padding helpers select the right pad character, justification
//! alignment, and minimum-length property (`textOutputMinLength` vs. XSD facets).
//!
//! # Encoding Error Policy & Complex vs. Simple Routing
//!
//! Raw-byte entities (`%#rXX;`) and byte-aligned binary `nilValue` tokens emit
//! raw octets without character-mapping checks. Text `LiteralValue` payloads
//! validate character mappability against `dfdl:encodingErrorPolicy` up front:
//! simple elements then use `write_padded_text_with_trunc` (with `PadChar`
//! justification), whereas complex elements have no simple-type text padding
//! properties and instead pad with `dfdl:fillByte` via `unparse_bounded_nil_bytes`
//! or sub-byte bit-level fill padding.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) — Nillable Elements
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:lengthUnits`
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — Nil Representation

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{PhysicalCodecPlan, SemanticTerm, TextFormatPlan};
use dfdl_sir::types::{
    LengthKind, LengthUnits, NilKind, Representation, TextPadKind, TextTrimKind,
};

use super::UnparserEngine;
use crate::{element, framing, write_fill_padding};

impl<'a> UnparserEngine<'a> {
    /// Serializes nil representation content according to `dfdl:nilKind` using
    /// lowered SIR `SemanticTerm` metadata and optional `PhysicalCodecPlan`.
    ///
    /// Inspects `term.nil_plan(self.schema)` (defaulting to
    /// `NilKind::LiteralValue` when absent) and emits the physical content for
    /// `LiteralCharacter`, `LogicalValue`, or `LiteralValue` without writing
    /// surrounding delimiters or length prefixes.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered SIR `SemanticTerm` describing the nillable element's
    ///   simple/complex classification, framing, encoding, nil plan, and facets.
    /// - `nil_val`: Raw `dfdl:nilValue` property string (possibly
    ///   whitespace-separated alternatives containing DFDL character or raw-byte
    ///   entities). Unparsing always selects the first alternative when emitting.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the nil payload (and any required padding or trailing fill
    /// bits) has been written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `nil_val` violates the
    /// active `dfdl:nilKind` entity rules, if `NilKind::LogicalValue` is used on
    /// a complex or untyped element, or if the first `nilValue` token cannot be
    /// coerced to the element's simple type. Returns `DFDLErrorKind::Unparse` on
    /// unmappable characters (when `dfdl:encodingErrorPolicy="error"`), length
    /// overflow against explicit/implicit targets, undersized binary exact-length
    /// nil bytes, or underlying writer failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL String Literals
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) — Nillable Elements
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character Encoding and Bit Order
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — Nil Representation
    pub(crate) fn unparse_nil_payload_for_term(
        &mut self,
        term: &SemanticTerm,
        nil_val: &str,
    ) -> DFDLResult<()> {
        // Classify simple vs. complex element so nil validation and padding rules dispatch accurately.
        let simple_type_opt = term.simple_type();
        let is_complex = term.complex_child_id().is_some();
        // Synthesize a representative `DfdlValue` matching the element's XSD type.
        // Nilled elements carry no infoset value, yet padding helpers still inspect
        // the value variant to pick numeric (`0`) vs. string (` `) pad characters,
        // right vs. left justification, and `textOutputMinLength` vs. XSD facets.
        let dummy_val = match simple_type_opt {
            Some(st) => {
                if st.is_numeric() {
                    // Any numeric variant selects numeric pad-char and right-justification rules.
                    DfdlValue::Int(0)
                } else if st == dfdl_core::infoset::DfdlSimpleType::Boolean {
                    // Booleans use text/pad rules distinct from strings and numbers.
                    DfdlValue::Boolean(false)
                } else if matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                        | dfdl_core::infoset::DfdlSimpleType::DateTime
                ) {
                    // Calendar variants select calendar text-format justification plans.
                    DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(""))
                } else if st == dfdl_core::infoset::DfdlSimpleType::HexBinary {
                    // HexBinary uses XSD length/minLength facets rather than `textOutputMinLength`.
                    DfdlValue::HexBinary(Vec::new())
                } else {
                    // Strings and remaining string-derived types use facet length bounds.
                    DfdlValue::String(String::new())
                }
            }
            // Complex or untyped terms fall back to string-like dummy metadata.
            None => DfdlValue::String(String::new()),
        };

        // Resolve `dfdl:nilKind` from the compiled NilPlan, defaulting to `LiteralValue`.
        let nil_plan_opt = term.nil_plan(self.schema);
        let nil_kind = nil_plan_opt.map_or(NilKind::LiteralValue, |n| n.nil_kind);
        // Resolve effective `dfdl:lengthKind` once for all nilKind branches.
        let eff_len_kind = self.eff_length_kind(term);

        match nil_kind {
            NilKind::LiteralCharacter => {
                // DFDL §13.15: `literalCharacter` requires single-character tokens and disallows `%ES;`.
                dfdl_core::expr::properties::validate_literal_character_nil_value(nil_val)?;
                // `xs:string` forces text nil representation and `xs:hexBinary` forces binary.
                let eff_rep = dfdl_kernel::shared::coercion::effective_nil_representation_term(
                    simple_type_opt,
                    term.framing.representation,
                );
                // Text nil payloads must begin on a character-aligned stream boundary.
                if eff_rep == Representation::Text {
                    self.align_for_delimiter(term)?;
                }
                // Evaluate dynamic or static `dfdl:length` when `lengthKind="explicit"`.
                let explicit_len = self.resolve_explicit_length(term)?;
                let eff_enc = self.eff_encoding(term);
                // Compute exact target bit width (if fixed/implicit) so sub-character remainder
                // bits can be padded with `dfdl:fillByte` after writing whole nil characters.
                // `literal_character_repeat_count_term` rounds down to whole characters, so
                // any `expected_bits - written_bits` remainder must be filled explicitly.
                let expected_bits = explicit_len
                    .map(|len| match term.framing.length_units {
                        // Explicit bit length maps 1:1 without scaling.
                        LengthUnits::Bits => len,
                        // Explicit byte length scales to 8 bits per octet.
                        LengthUnits::Bytes => len.saturating_mul(8),
                        // Explicit character count scales by the encoding's fixed character bit width.
                        LengthUnits::Characters => {
                            len.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                        }
                    })
                    .or_else(|| {
                        // Fall back to implicit type/facet lengths only when `lengthKind="implicit"`.
                        (eff_len_kind == LengthKind::Implicit)
                            .then(|| {
                                if eff_rep == Representation::Text {
                                    // Implicit text length derives from XSD `maxLength` / `length` facets.
                                    term.implicit_string_length().map(|len| {
                                        match term.framing.length_units {
                                            // Convert implicit facet length according to `dfdl:lengthUnits`.
                                            LengthUnits::Bits => len,
                                            LengthUnits::Bytes => len.saturating_mul(8),
                                            LengthUnits::Characters => len.saturating_mul(
                                                dfdl_core::encoding::encoding_char_width_bits(eff_enc),
                                            ),
                                        }
                                    })
                                } else {
                                    // Implicit binary length derives from the simple type's byte width.
                                    simple_type_opt.and_then(|st| {
                                        dfdl_kernel::shared::coercion::implicit_binary_nil_bytes_term(
                                            st, term, self.schema,
                                        )
                                        .map(|b| b.saturating_mul(8))
                                    })
                                }
                            })
                            .flatten()
                    });
                // Determine how many whole copies of the first `nilValue` character to emit.
                // Evaluates to `0` when explicit length is `0`, `1` for unbounded text, or
                // `floor(target_width / char_width)` for fixed/implicit text and binary elements.
                let target_len = dfdl_kernel::shared::coercion::literal_character_repeat_count_term(
                    explicit_len,
                    simple_type_opt,
                    term,
                    self.schema,
                    &eff_enc,
                    nil_val,
                    eff_len_kind,
                );
                // Track 0-based bit offset before emitting repeated characters to measure bits written.
                let start_bit = self.writer.position().0;
                // Each iteration resolves and writes the first nil character in `eff_enc`
                // (including sub-byte character widths when configured on the term).
                for _ in 0..target_len {
                    self.write_evaluated_delimiter(nil_val, term)?;
                }
                // Pad any leftover bits (e.g., when explicit `lengthUnits="bits"` is `10` for an
                // 8-bit encoding: `target_len = 1` emits 8 bits and `2` trailing bits are filled).
                if let Some(exp_bits) = expected_bits {
                    let written_bits = self.writer.position().0.saturating_sub(start_bit);
                    if exp_bits > written_bits {
                        // Fetch the resolved `dfdl:fillByte` octet and emit the delta bit count.
                        let fill = self.eff_fill_byte_value(term)?;
                        framing::write_fill_padding(
                            self.writer,
                            fill,
                            exp_bits.saturating_sub(written_bits),
                        )?;
                    }
                }
                Ok(())
            }
            NilKind::LogicalValue => {
                // DFDL §13.15: `nilKind="logicalValue"` serializes the first `nilValue`
                // alternative as a typed value using the element's normal physical
                // representation (valid for simple elements only).
                // Reject physical-only entities (`%WSP;`, `%NL;`, `%#rXX;`) and empty literals.
                dfdl_core::expr::properties::validate_logical_value_nil_value(nil_val)?;
                // Select the first whitespace-delimited `nilValue` alternative using SIR's
                // pre-tokenized slice when static, falling back to splitting for dynamic values.
                let first_alt_owned;
                let first_alt = if let Some(np) = nil_plan_opt.filter(|np| {
                    !np.static_nil_alternatives.is_empty()
                        && np.nil_value.as_deref() == Some(nil_val)
                }) {
                    np.static_nil_alternatives
                        .first()
                        .map(String::as_str)
                        .unwrap_or(nil_val)
                } else {
                    first_alt_owned =
                        dfdl_kernel::shared::delimiters::split_delimiter_alternatives(nil_val);
                    first_alt_owned
                        .first()
                        .map(String::as_str)
                        .unwrap_or(nil_val)
                };
                // Decode character entities (`%ES;` -> `""`, `%SP;` -> `" "`, etc.) before
                // lexical-to-typed coercion into `DfdlValue`.
                let decoded =
                    dfdl_core::expr::properties::decode_dfdl_character_entities(first_alt);
                // Reject complex elements: `logicalValue` compares against a typed scalar.
                if is_complex {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                    ));
                }
                // Guard against untyped elements lacking an XSD `DfdlSimpleType`.
                let Some(st) = simple_type_opt else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' requires a simple element",
                    ));
                };
                // Parse the decoded literal into a `DfdlValue` matching `st` (preserving
                // `xs:positiveInteger` sign/range constraints when applicable).
                // If parsing fails, the schema's `nilValue` is incompatible with the type.
                let Some(typed_val) =
                    dfdl_kernel::shared::coercion::parse_typed_literal_token_with_positive(
                        &decoded,
                        st,
                        term.is_positive_integer(),
                    )
                else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: nilValue '{}' cannot be converted to element type for nilKind='logicalValue'",
                            first_alt
                        ),
                    ));
                };
                // For `dfdlx:repType` elements, map the logical nil value through `repValues`
                // to its physical wire representation before unparsing via `wire_plan` (`AUD-13`).
                if let Some(PhysicalCodecPlan::RepType {
                    rep_simple_type,
                    wire_plan,
                    ..
                }) = self.schema.codec_plan(term.id)
                {
                    let rep_st = rep_simple_type.unwrap_or(st);
                    let has_rep_values = term.facets().is_some_and(|f| !f.rep_values.is_empty());
                    let wire_val = if has_rep_values {
                        Self::map_logical_to_rep_value(
                            term,
                            &typed_val,
                            rep_st,
                            term.is_positive_integer(),
                        )?
                    } else {
                        typed_val
                    };
                    return self.unparse_simple_payload_with_plan(
                        Some(wire_plan.as_ref()),
                        &wire_val,
                        term,
                        Some(rep_st),
                        false,
                    );
                }
                // Direct physical codec plan: serialize the coerced logical nil value directly.
                let eff_plan = self.schema.codec_plan(term.id);
                self.unparse_simple_payload_with_plan(eff_plan, &typed_val, term, Some(st), false)
            }
            NilKind::LiteralValue => {
                // DFDL §13.15: `nilKind="literalValue"` emits only the first whitespace-separated
                // `nilValue` alternative when unparsing (multiple alternatives apply to parsing).
                // Reuse pre-decoded SIR unparse cache when static and matching `nil_val`.
                let nil_cache = nil_plan_opt
                    .filter(|np| np.nil_value.as_deref() == Some(nil_val))
                    .and_then(|np| np.unparse_cache.as_deref());
                let first_alt = nil_cache.map_or_else(
                    || dfdl_kernel::shared::delimiters::first_delimiter_alternative(nil_val),
                    |c| c.first_alt.as_ref(),
                );
                // `xs:string` uses text representation and `xs:hexBinary` uses binary.
                let eff_rep = dfdl_kernel::shared::coercion::effective_nil_representation_term(
                    simple_type_opt,
                    term.framing.representation,
                );
                // Fast path for raw-byte entities (`%#rXX;`): emit exact bytes via bounded
                // byte writer, bypassing text encoding and unmappable-character validation
                // because raw-byte entities represent literal wire octets rather than Unicode.
                let has_raw_byte = nil_cache.map_or_else(
                    || framing::delimiter_has_raw_byte_entity(first_alt),
                    |c| c.has_raw_byte,
                );
                if has_raw_byte {
                    let raw_bytes = self.encode_unparse_delimiter_bytes(first_alt, term)?;
                    return self
                        .unparse_bounded_nil_bytes(&raw_bytes, &dummy_val, eff_rep, term, None);
                }
                // Byte-aligned binary nil literals (no sub-byte character width): encode
                // delimiter tokens directly to bytes and enforce binary length bounds.
                // Sub-byte character encodings (e.g. packed 5/6/7-bit or BCD text) intentionally
                // skip this branch and use the bit-level character encoder below.
                if eff_rep == Representation::Binary && self.eff_encoding_char_bits(term).is_none()
                {
                    let bytes = self.encode_unparse_delimiter_bytes(first_alt, term)?;
                    return self.unparse_bounded_nil_bytes(&bytes, &dummy_val, eff_rep, term, None);
                }
                // Reuse pre-decoded static nil text when free of `%NL;` and `%#rXX;` entities.
                let decoded = if let Some(text) = nil_cache.and_then(|c| c.decoded_text.as_deref())
                {
                    alloc::borrow::Cow::Borrowed(text)
                } else {
                    alloc::borrow::Cow::Owned(
                        self.resolve_delimiter_string(nil_val, term)?.into_owned(),
                    )
                };
                let enc_err_policy = term.framing.encoding_error_policy_error;
                // Enforce `dfdl:encodingErrorPolicy="error"` before emitting any bytes or bits.
                element::check_unmappable_text(
                    &decoded,
                    self.eff_encoding_ref(term),
                    enc_err_policy,
                )?;
                if is_complex {
                    // Sub-byte character encodings on complex elements write packed bit widths
                    // directly rather than delegating to byte-oriented padding helpers.
                    if let Some(cb) = self.eff_encoding_char_bits(term) {
                        // Align stream for text representation before writing sub-byte characters.
                        if eff_rep == Representation::Text {
                            self.align_for_delimiter(term)?;
                        }
                        let eff_enc = self.eff_encoding(term);
                        // Compute exact bit length of the decoded literal (`chars * char_bits`).
                        let nil_bits = decoded.chars().count().saturating_mul(cb);
                        // Convert explicit `dfdl:length` to bits for upper-bound and fill checks.
                        // Non-explicit length kinds leave `explicit_bits` as `None` (no fill padding).
                        let explicit_bits = if eff_len_kind == LengthKind::Explicit {
                            self.resolve_explicit_length(term)?.map(|len| {
                                match term.framing.length_units {
                                    // Bit length is already in bit units.
                                    LengthUnits::Bits => len,
                                    // Byte length scales to 8 bits per byte.
                                    LengthUnits::Bytes => len.saturating_mul(8),
                                    // Character length scales by the sub-byte character bit width `cb`.
                                    LengthUnits::Characters => len.saturating_mul(cb),
                                }
                            })
                        } else {
                            None
                        };
                        // Reject oversized nil literals: nil values cannot be truncated.
                        if let Some(limit_bits) = explicit_bits {
                            if nil_bits > limit_bits {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Unparse,
                                    &alloc::format!(
                                        "Unparse Error: Nil literal length ({nil_bits} bits) exceeds explicit length ({limit_bits} bits)"
                                    ),
                                ));
                            }
                        }
                        // Temporarily switch writer bit order if the sub-byte encoding mandates one
                        // (e.g., LSBFirst vs MSBFirst), saving the previous order for restoration.
                        let req_bo = dfdl_core::encoding::encoding_required_bit_order(eff_enc);
                        let prev_bo = self.writer.bit_order();
                        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
                        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                            self.ensure_bit_order(bo)?;
                        }
                        // Write sub-byte characters and optional trailing fill bits inside a closure
                        // so bit-order restoration runs even if writing returns an error.
                        let write_res = (|| -> DFDLResult<()> {
                            self.write_sub_byte_text(&decoded, &eff_enc, cb, enc_err_policy)?;
                            // Fill remaining bits up to `explicit_bits` with `dfdl:fillByte`.
                            if let Some(limit_bits) = explicit_bits {
                                if limit_bits > nil_bits {
                                    let fill = self.eff_fill_byte_value(term)?;
                                    write_fill_padding(
                                        self.writer,
                                        fill,
                                        limit_bits.saturating_sub(nil_bits),
                                    )?;
                                }
                            }
                            Ok(())
                        })();
                        // Restore prior bit order only if we switched and ended on an octet boundary;
                        // mid-byte positions keep the active bit order so partial-byte packing stays consistent.
                        if switched_bo && self.writer.position().0.is_multiple_of(8) {
                            self.writer.set_bit_order(prev_bo);
                        }
                        return write_res;
                    }
                    // Byte-aligned complex nil literal: complex elements lack simple-type
                    // `textPadKind` / justification rules, so encode text bytes and pad with `fillByte`.
                    let encoded = dfdl_core::encoding::encode_text_string(
                        &decoded,
                        self.eff_encoding_ref(term),
                    );
                    return self
                        .unparse_bounded_nil_bytes(&encoded, &dummy_val, eff_rep, term, None);
                }
                // Byte-aligned simple element: delegate to text padding/justification helper with
                // truncation (`allow_truncate = false`) and escaping (`is_escaped = false`) disabled
                // so oversized nil literals raise an unparse error rather than truncating.
                self.write_padded_text_with_trunc(decoded, &dummy_val, term, false, false)
            }
        }
    }

    /// Writes pre-encoded literal or raw-byte `raw_bytes` while enforcing DFDL
    /// length limits and emitting required character or fill-byte padding.
    ///
    /// Handles both nil payloads (from `unparse_nil_payload_for_term`) and
    /// raw-byte `dfdl:occursStopValue` overrides (from
    /// `unparse_simple_payload_with_plan`). Resolves target byte and trailing
    /// sub-byte bit counts across `Explicit`, `Implicit`, and variable-length
    /// (`Delimited`, `Prefixed`, `Pattern`, `EndOfParent`) length kinds.
    ///
    /// # Arguments
    ///
    /// - `raw_bytes`: Pre-encoded payload bytes to emit (raw-byte entity bytes,
    ///   binary nil bytes, or encoded complex nil text bytes).
    /// - `dummy_val`: Representative `DfdlValue` used to select type-specific
    ///   pad characters, facet-length vs. `textOutputMinLength` bounds, and
    ///   text justification direction.
    /// - `eff_rep`: Effective `Representation` (`Text` or `Binary`) for
    ///   alignment, length-unit scaling, and padding rules.
    /// - `term`: Lowered SIR `SemanticTerm` providing framing, encoding, pad,
    ///   trim, and XSD facet metadata.
    /// - `is_complex_override`: Optional override for complex-element detection;
    ///   pass `Some(false)` for simple `occursStopValue` overrides or `None` to
    ///   infer from `term.complex_child_id().is_some()`.
    ///
    /// # Returns
    ///
    /// `Ok(())` once `raw_bytes`, any required pad/fill bytes, and any
    /// `trailing_unused_bits` have been written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if `raw_bytes` exceeds an exact
    /// `Explicit` or `Implicit` bit target, or if an exact-length `Binary`
    /// simple element's `raw_bytes` is shorter than `target_bytes`. Also
    /// propagates expression, encoding, and writer I/O errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and Fill Byte
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:lengthUnits`
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Text Justification, Padding, and `textOutputMinLength`
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
    pub(crate) fn unparse_bounded_nil_bytes(
        &mut self,
        raw_bytes: &[u8],
        dummy_val: &DfdlValue,
        eff_rep: Representation,
        term: &SemanticTerm,
        is_complex_override: Option<bool>,
    ) -> DFDLResult<()> {
        // Classify simple vs. complex element; `is_complex_override` lets `occursStopValue`
        // force simple-element text padding even when called without a complex/simple check.
        let simple_type_opt = term.simple_type();
        let is_complex = is_complex_override.unwrap_or_else(|| term.complex_child_id().is_some());
        // Text payloads must start on a character-aligned bit/byte boundary.
        if eff_rep == Representation::Text {
            self.align_for_delimiter(term)?;
        }
        let eff_enc = self.eff_encoding(term);
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        // Minimum encoding unit rounded up to whole bytes (1 for UTF-8/ASCII/EBCDIC, 2 for UTF-16, 4 for UTF-32).
        let char_width = dfdl_core::encoding::encoding_unit_bits(eff_enc)
            .div_ceil(8)
            .max(1);
        // Resolve `(target_bytes_opt, trailing_unused_bits)` from `lengthKind` and `lengthUnits`.
        // `trailing_unused_bits` captures non-octet-aligned bit remainders (`len % 8`) for `Bits` units.
        let (target_bytes_opt, trailing_unused_bits) = if eff_len_kind == LengthKind::Explicit {
            match self.resolve_explicit_length(term)? {
                Some(len) => match term.framing.length_units {
                    // Split explicit bit lengths into whole target octets plus `0..=7` fill bits.
                    LengthUnits::Bits => (Some(len / 8), len % 8),
                    // Byte units map directly with no trailing bit remainder.
                    LengthUnits::Bytes => (Some(len), 0),
                    LengthUnits::Characters => {
                        // Character units scale by `char_width` in text representation; binary keeps 1:1 byte scale.
                        let mult = if eff_rep == Representation::Text {
                            char_width
                        } else {
                            1
                        };
                        (Some(len.saturating_mul(mult)), 0)
                    }
                },
                // Dynamic/unresolved explicit length absent: fall back to unbounded emission.
                None => (None, 0),
            }
        } else if eff_len_kind == LengthKind::Implicit {
            if eff_rep == Representation::Text {
                // Implicit text length derives from XSD `maxLength` / `length` facets.
                match term.implicit_string_length() {
                    Some(len) => match term.framing.length_units {
                        // Split bit-measured implicit lengths into whole bytes + trailing bits.
                        LengthUnits::Bits => (Some(len / 8), len % 8),
                        // Byte-measured implicit lengths map 1:1.
                        LengthUnits::Bytes => (Some(len), 0),
                        // Character-measured implicit lengths scale by encoding character width.
                        LengthUnits::Characters => (Some(len.saturating_mul(char_width)), 0),
                    },
                    // Unconstrained implicit string (no `length`/`maxLength` facet).
                    None => (None, 0),
                }
            } else {
                // Implicit binary length comes from fixed-width numeric/boolean/calendar storage size.
                (
                    simple_type_opt.and_then(|st| {
                        dfdl_kernel::shared::coercion::implicit_binary_nil_bytes_term(
                            st,
                            term,
                            self.schema,
                        )
                    }),
                    0,
                )
            }
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) {
            // Variable-length kinds apply minimum output padding only on simple elements:
            // - Text with `padChar`: XSD facets for `String`/`HexBinary`, `textOutputMinLength` otherwise.
            // - Binary `HexBinary`: XSD `minLength` / `length` facets.
            let min_len = if is_complex {
                // Complex elements do not inherit simple-type minimum output padding.
                0
            } else if eff_rep == Representation::Text {
                if eff_pad_kind == TextPadKind::PadChar {
                    if matches!(dummy_val, DfdlValue::String(_) | DfdlValue::HexBinary(_)) {
                        // Strings and hexBinary use XSD `minLength` or `length` facets when padding is enabled.
                        self.eff_facets_min_length(term)
                            .or_else(|| self.eff_facets_length(term))
                            .unwrap_or(0)
                    } else {
                        // Numeric, boolean, and calendar simple types use `dfdl:textOutputMinLength`.
                        term.framing.text_output_min_length
                    }
                } else {
                    // `TextPadKind::None` disables minimum output padding.
                    0
                }
            } else if matches!(dummy_val, DfdlValue::HexBinary(_)) {
                // Binary `xs:hexBinary` may specify XSD `minLength` / `length` facets.
                self.eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .unwrap_or(0)
            } else {
                // Other binary simple types with variable length kinds have no minimum padding target.
                0
            };
            if min_len > 0 {
                // DFDL §13.2.1: `textOutputMinLength` / string minimum lengths for delimited,
                // pattern, and endOfParent non-hexBinary text elements are measured in characters.
                let min_len_in_chars = eff_rep == Representation::Text
                    && !matches!(dummy_val, DfdlValue::HexBinary(_))
                    && matches!(
                        eff_len_kind,
                        LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                    );
                let b = if min_len_in_chars {
                    // Multiply character-based minimum length by encoding byte width.
                    min_len.saturating_mul(char_width)
                } else {
                    // Otherwise convert `min_len` according to the term's `dfdl:lengthUnits`.
                    match term.framing.length_units {
                        // Round odd bit counts up to cover whole bytes before fill-padding.
                        LengthUnits::Bits => min_len.div_ceil(8),
                        LengthUnits::Bytes => min_len,
                        LengthUnits::Characters => min_len.saturating_mul(char_width),
                    }
                };
                (Some(b), 0)
            } else {
                // Zero minimum length imposes no target byte floor.
                (None, 0)
            }
        } else {
            // Unsupported or non-bounded length kinds emit bytes without a target bound.
            (None, 0)
        };

        // Exact-target length kinds (`Explicit` and `Implicit`) forbid overflowing the target width.
        let is_exact_target = matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Implicit);
        if let Some(target_bytes) = target_bytes_opt {
            if is_exact_target {
                // Compare total bits so sub-byte `trailing_unused_bits` still count toward capacity
                // (e.g., 12 explicit bits => `target_bytes = 1`, `trailing_unused_bits = 4`, `max_bits = 12`).
                // Any byte slice larger than `max_bits` overflows the fixed/implicit field width.
                let max_bits = target_bytes
                    .saturating_mul(8)
                    .saturating_add(trailing_unused_bits);
                if raw_bytes.len().saturating_mul(8) > max_bits {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: nilValue byte length ({}) exceeds target length ({})",
                            raw_bytes.len(),
                            target_bytes
                        ),
                    ));
                }
            }
            if raw_bytes.len() < target_bytes {
                // Binary simple elements with exact length cannot be padded with fill bytes
                // to satisfy a larger fixed/implicit byte width.
                if eff_rep == Representation::Binary
                    && !is_complex
                    && matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Implicit)
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Binary nilValue byte length ({}) is shorter than target length ({})",
                            raw_bytes.len(),
                            target_bytes
                        ),
                    ));
                }
                // Number of whole pad/fill bytes needed to reach `target_bytes`.
                let pad_len = target_bytes.saturating_sub(raw_bytes.len());
                if !is_complex
                    && eff_rep == Representation::Text
                    && eff_pad_kind == TextPadKind::PadChar
                {
                    // Simple text element with `padChar`: resolve type-appropriate pad char,
                    // encode it under `eff_enc` (respecting `encodingErrorPolicy`), and apply
                    // DFDL justification (`Left`/`Right`/`Center`) via `build_justified_bytes`.
                    let pad_ch_str = element::pad_char_for_value(self.schema, term, dummy_val);
                    let tf_opt = term.text_format(self.schema);
                    let cal_opt = term.calendar_plan(self.schema);
                    let pad_decoded =
                        TextFormatPlan::decoded_pad_char_for_value(tf_opt, cal_opt, dummy_val);
                    let enc_err_policy = term.framing.encoding_error_policy_error;
                    let pad_bytes = element::encode_pad_bytes_for_unparse(
                        pad_ch_str,
                        pad_decoded,
                        &eff_enc,
                        enc_err_policy,
                    )?;
                    // Build justified byte slice honoring `textTrimKind="head"` vs trailing padding,
                    // then emit the combined padded payload in a single write.
                    let padded = self.build_justified_bytes(
                        raw_bytes,
                        &pad_bytes,
                        pad_len,
                        TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, dummy_val),
                        term.framing.text_trim_kind == TextTrimKind::Head,
                        term,
                    )?;
                    self.writer.write_bytes(&padded)?;
                } else {
                    // Complex elements, binary variable-length elements, or `PadNone`:
                    // write payload bytes followed by `pad_len` copies of `dfdl:fillByte`.
                    self.writer.write_bytes(raw_bytes)?;
                    let fill = self.eff_fill_byte_value(term)? as u8;
                    for _ in 0..pad_len {
                        self.writer.write_bytes(&[fill])?;
                    }
                }
            } else {
                // Payload already meets or exceeds `target_bytes` (valid for variable-length targets
                // where `target_bytes` is a minimum floor; exact targets passed the `max_bits` check above).
                self.writer.write_bytes(raw_bytes)?;
            }
        } else {
            // Unbounded length (no explicit, implicit, or minimum byte target): emit verbatim.
            self.writer.write_bytes(raw_bytes)?;
        }
        // Emit any leftover sub-byte fill bits (`1..=7`) from `LengthUnits::Bits` so the
        // stream advances to the exact declared bit boundary.
        if trailing_unused_bits > 0 {
            let fill = self.eff_fill_byte_value(term)?;
            framing::write_fill_padding(self.writer, fill, trailing_unused_bits)?;
        }
        Ok(())
    }
}
