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

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{
    CompiledNilSpec, NilPlan, PhysicalCodecPlan, SemanticTerm, TextFormatPlan,
};
use dfdl_sir::types::{LengthKind, LengthUnits, Representation, TextPadKind, TextTrimKind};

use super::UnparserEngine;
use crate::{element, framing, write_fill_padding};

impl<'a> UnparserEngine<'a> {
    /// Serializes nil representation content according to `dfdl:nilKind` using
    /// lowered SIR `SemanticTerm` metadata and optional `PhysicalCodecPlan`.
    ///
    /// Inspects `term.nil_plan(self.core.schema)` (defaulting to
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
        nil_plan: &NilPlan,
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

        // Resolve effective `dfdl:lengthKind` once for all nilKind branches.
        let eff_len_kind = self.eff_length_kind(term);

        match &nil_plan.spec {
            CompiledNilSpec::Absent => Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::NilMismatch,
                "Element in Nil state but nilValue property is not defined in schema",
            )),
            CompiledNilSpec::DeferredError(err) => Err(err.to_dfdl_error()),
            CompiledNilSpec::LiteralCharacter(char_spec) => {
                let nil_val = char_spec.token.as_ref();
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
                let expected_bits = explicit_len
                    .map(|len| match term.framing.length_units {
                        LengthUnits::Bits => len,
                        LengthUnits::Bytes => len.saturating_mul(8),
                        LengthUnits::Characters => {
                            len.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc))
                        }
                    })
                    .or_else(|| {
                        (eff_len_kind == LengthKind::Implicit)
                            .then(|| {
                                if eff_rep == Representation::Text {
                                    term.implicit_string_length().map(|len| {
                                        match term.framing.length_units {
                                            LengthUnits::Bits => len,
                                            LengthUnits::Bytes => len.saturating_mul(8),
                                            LengthUnits::Characters => len.saturating_mul(
                                                dfdl_core::encoding::encoding_char_width_bits(eff_enc),
                                            ),
                                        }
                                    })
                                } else {
                                    simple_type_opt.and_then(|st| {
                                        dfdl_kernel::shared::coercion::implicit_binary_nil_bytes_term(
                                            st, term, self.core.schema,
                                        )
                                        .map(|b| b.saturating_mul(8))
                                    })
                                }
                            })
                            .flatten()
                    });
                let target_len = if !self.core.fused_telemetry.force_general_exec
                    && !term
                        .framing
                        .dynamic_props
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
                    && !term.framing.has_dynamic_length
                {
                    if let Some(rep) = nil_plan
                        .encoded_extras
                        .as_deref()
                        .and_then(|e| e.literal_char_static_repeat)
                    {
                        rep
                    } else {
                        dfdl_kernel::shared::coercion::literal_character_repeat_count_term(
                            explicit_len,
                            simple_type_opt,
                            term,
                            self.core.schema,
                            &eff_enc,
                            nil_val,
                            eff_len_kind,
                        )
                    }
                } else {
                    dfdl_kernel::shared::coercion::literal_character_repeat_count_term(
                        explicit_len,
                        simple_type_opt,
                        term,
                        self.core.schema,
                        &eff_enc,
                        nil_val,
                        eff_len_kind,
                    )
                };
                let start_bit = self.writer.position().0;
                // Lot S3 fast path: write pre-encoded literalCharacter bytes directly.
                let pre_char_bytes = (!self.core.fused_telemetry.force_general_exec
                    && !term
                        .framing
                        .dynamic_props
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding))
                .then(|| {
                    nil_plan
                        .encoded_extras
                        .as_deref()
                        .and_then(|e| e.literal_char_bytes.as_ref())
                })
                .flatten();
                if let Some(unit_bytes) = pre_char_bytes {
                    if !unit_bytes.is_empty() {
                        for _ in 0..target_len {
                            self.align_for_delimiter(term)?;
                            self.ensure_bit_order(term.framing.bit_order)?;
                            self.writer.write_bytes(unit_bytes)?;
                        }
                    }
                } else {
                    // Emit the pre-validated single literal character/raw-byte without expression parsing (`SIR-03`).
                    for _ in 0..target_len {
                        self.write_delimiter_first_alt_with_mta(nil_val, term, true)?;
                    }
                }
                if let Some(exp_bits) = expected_bits {
                    let written_bits = self.writer.position().0.saturating_sub(start_bit);
                    if exp_bits > written_bits {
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
            CompiledNilSpec::LogicalValue(alts) => {
                // Reject complex elements: `logicalValue` compares against a typed scalar.
                if is_complex {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::InvalidAnnotationPlacement,
                        "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                    ));
                }
                let Some(st) = simple_type_opt else {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::InvalidAnnotationPlacement,
                        "Schema Definition Error: nilKind='logicalValue' requires a simple element",
                    ));
                };
                let Some(first_alt) = alts.first() else {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        "Schema Definition Error: nilValue '' cannot be converted to element type for nilKind='logicalValue'",
                    ));
                };
                let Some(typed_val) = first_alt.typed_value.as_ref() else {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &alloc::format!(
                            "Schema Definition Error: nilValue '{}' cannot be converted to element type for nilKind='logicalValue'",
                            first_alt.token
                        ),
                    ));
                };
                if let Some(PhysicalCodecPlan::RepType {
                    rep_simple_type,
                    wire_plan,
                    ..
                }) = self.core.schema.codec_plan(term.id)
                {
                    let rep_st = rep_simple_type.unwrap_or(st);
                    let has_rep_values = term.facets().is_some_and(|f| !f.rep_values.is_empty());
                    let wire_val = if has_rep_values {
                        Self::map_logical_to_rep_value(
                            term,
                            typed_val,
                            rep_st,
                            term.is_positive_integer(),
                        )?
                    } else {
                        typed_val.clone()
                    };
                    return self.unparse_simple_payload_with_plan(
                        Some(wire_plan.as_ref()),
                        &wire_val,
                        term,
                        Some(rep_st),
                        false,
                    );
                }
                let eff_plan = self.core.schema.codec_plan(term.id);
                self.unparse_simple_payload_with_plan(eff_plan, typed_val, term, Some(st), false)
            }
            CompiledNilSpec::LiteralValue(alts) => {
                // DFDL §13.15: `nilKind="literalValue"` emits only the first alternative on unparse.
                let first_alt_opt = alts.first();
                let first_tok = first_alt_opt.map_or("", |a| a.token.as_ref());
                let eff_rep = dfdl_kernel::shared::coercion::effective_nil_representation_term(
                    simple_type_opt,
                    term.framing.representation,
                );
                let pre_lit_bytes = (!self.core.fused_telemetry.force_general_exec
                    && !term
                        .framing
                        .dynamic_props
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding))
                .then(|| {
                    nil_plan
                        .encoded_extras
                        .as_deref()
                        .and_then(|e| e.unparse_literal_bytes.as_ref())
                })
                .flatten();
                if first_alt_opt.is_some_and(|a| a.has_raw_byte) {
                    let raw_bytes = match pre_lit_bytes {
                        Some(b) => alloc::borrow::Cow::Borrowed(b.as_ref()),
                        None => alloc::borrow::Cow::Owned(
                            self.encode_unparse_delimiter_bytes(first_tok, term)?,
                        ),
                    };
                    return self
                        .unparse_bounded_nil_bytes(&raw_bytes, &dummy_val, eff_rep, term, None);
                }
                if eff_rep == Representation::Binary && self.eff_encoding_char_bits(term).is_none()
                {
                    let bytes = match pre_lit_bytes {
                        Some(b) => alloc::borrow::Cow::Borrowed(b.as_ref()),
                        None => alloc::borrow::Cow::Owned(
                            self.encode_unparse_delimiter_bytes(first_tok, term)?,
                        ),
                    };
                    return self.unparse_bounded_nil_bytes(&bytes, &dummy_val, eff_rep, term, None);
                }
                // Reuse pre-decoded text directly; expand runtime `outputNewLine` only when `%NL;` is present (`SIR-03`).
                let decoded_owned: String;
                let decoded: &str = match first_alt_opt.and_then(|a| a.decoded_text.as_deref()) {
                    Some(pre) => pre,
                    None if first_alt_opt.is_some_and(|a| a.has_nl) => {
                        let nl = self.resolve_output_new_line(term)?;
                        let mut buf = String::new();
                        for piece in framing::decode_unparse_delimiter_pieces(first_tok, &nl) {
                            if let framing::UnparseDelimPiece::Text(t) = piece {
                                buf.push_str(&t);
                            }
                        }
                        decoded_owned = buf;
                        &decoded_owned
                    }
                    None => {
                        let mut buf = String::new();
                        for piece in framing::decode_unparse_delimiter_pieces(first_tok, "\n") {
                            if let framing::UnparseDelimPiece::Text(t) = piece {
                                buf.push_str(&t);
                            }
                        }
                        decoded_owned = buf;
                        &decoded_owned
                    }
                };
                let enc_err_policy = term.framing.encoding_error_policy_error;
                // Enforce `dfdl:encodingErrorPolicy="error"` before emitting any bytes or bits.
                element::check_unmappable_text(
                    decoded,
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
                                return Err(DFDLError::unparse(dfdl_core::UnparseKind::NilMismatch,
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
                            self.write_sub_byte_text(decoded, &eff_enc, cb, enc_err_policy)?;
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
                    let encoded = dfdl_core::encoding::try_encode_text_string(
                        decoded,
                        self.eff_encoding_ref(term),
                    )?;
                    return self
                        .unparse_bounded_nil_bytes(&encoded, &dummy_val, eff_rep, term, None);
                }
                // Byte-aligned simple element: delegate to text padding/justification helper with
                // truncation (`allow_truncate = false`) and escaping (`is_escaped = false`) disabled
                // so oversized nil literals raise an unparse error rather than truncating.
                self.write_padded_text_with_trunc(
                    alloc::borrow::Cow::Borrowed(decoded),
                    &dummy_val,
                    term,
                    false,
                    false,
                )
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
                // Missing explicit length on nillable element is an SDE (`SF-12`).
                None => {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::MissingRequiredProperty,
                        "Schema Definition Error: lengthKind='explicit' on nillable element requires dfdl:length",
                    ));
                }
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
                            self.core.schema,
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
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::NilMismatch,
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
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::NilMismatch,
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
                    let pad_ch_str = element::pad_char_for_value(self.core.schema, term, dummy_val);
                    let enc_err_policy = term.framing.encoding_error_policy_error;
                    let pad_bytes = element::encode_pad_bytes_for_unparse(
                        pad_ch_str,
                        &eff_enc,
                        enc_err_policy,
                    )?;
                    let tf_opt = term.text_format(self.core.schema);
                    let cal_opt = term.calendar_plan(self.core.schema);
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
