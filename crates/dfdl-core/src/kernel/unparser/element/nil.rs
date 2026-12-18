//! Nil payload serialization for simple and complex elements (`DFDL §13.15`).
//!
//! Normative reference: [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109), [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::schema::semantic::{PhysicalCodecPlan, SemanticTerm, TextFormatPlan};
use crate::schema::types::{LengthKind, LengthUnits, NilKind, Representation, TextPadKind, TextTrimKind};

use super::UnparserEngine;
use crate::kernel::unparser::{element, framing, write_fill_padding};

impl<'a> UnparserEngine<'a> {
    /// Serializes nil representation content according to `dfdl:nilKind` using the
    /// precomputed [`PhysicalCodecPlan`] and SIR [`SemanticTerm`] metadata (DFDL §13.15).
    pub(crate) fn unparse_nil_payload_for_term(
        &mut self,
        term: &SemanticTerm,
        nil_val: &str,
    ) -> DFDLResult<()> {
        let simple_type_opt = term.simple_type();
        let is_complex = term.complex_child_id().is_some();
        let dummy_val = match simple_type_opt {
            Some(st) => {
                if st.is_numeric() {
                    DfdlValue::Int(0)
                } else if st == crate::infoset::DfdlSimpleType::Boolean {
                    DfdlValue::Boolean(false)
                } else if matches!(
                    st,
                    crate::infoset::DfdlSimpleType::Date
                        | crate::infoset::DfdlSimpleType::Time
                        | crate::infoset::DfdlSimpleType::DateTime
                ) {
                    DfdlValue::Date(crate::infoset::CalendarDate::from(""))
                } else if st == crate::infoset::DfdlSimpleType::HexBinary {
                    DfdlValue::HexBinary(Vec::new())
                } else {
                    DfdlValue::String(String::new())
                }
            }
            None => DfdlValue::String(String::new()),
        };

        let nil_kind = term
            .nil_plan(self.schema)
            .map_or(NilKind::LiteralValue, |n| n.nil_kind);
        let eff_len_kind = self.eff_length_kind(term);

        match nil_kind {
            NilKind::LiteralCharacter => {
                crate::expr::properties::resolution::nil::validate_literal_character_nil_value(
                    nil_val,
                )?;
                let eff_rep = crate::kernel::shared::coercion::effective_nil_representation_term(
                    simple_type_opt,
                    term.framing.representation,
                );
                if eff_rep == Representation::Text {
                    self.align_for_delimiter(term)?;
                }
                let explicit_len = self.resolve_explicit_length(term)?;
                let eff_enc = self.eff_encoding(term);
                let expected_bits = explicit_len
                    .map(|len| match term.framing.length_units {
                        LengthUnits::Bits => len,
                        LengthUnits::Bytes => len.saturating_mul(8),
                        LengthUnits::Characters => {
                            len.saturating_mul(crate::encoding::encoding_char_width_bits(eff_enc))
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
                                                crate::encoding::encoding_char_width_bits(eff_enc),
                                            ),
                                        }
                                    })
                                } else {
                                    simple_type_opt.and_then(|st| {
                                        crate::kernel::shared::coercion::implicit_binary_nil_bytes_term(
                                            st, term, self.schema,
                                        )
                                        .map(|b| b.saturating_mul(8))
                                    })
                                }
                            })
                            .flatten()
                    });
                let target_len = crate::kernel::shared::coercion::literal_character_repeat_count_term(
                    explicit_len,
                    simple_type_opt,
                    term,
                    self.schema,
                    &eff_enc,
                    nil_val,
                    eff_len_kind,
                );
                let start_bit = self.writer.position().0;
                for _ in 0..target_len {
                    self.write_evaluated_delimiter(nil_val, term)?;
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
            NilKind::LogicalValue => {
                // DFDL §13.15: nilKind="logicalValue" serializes the first nilValue item
                // using the element's normal physical representation (simple elements only).
                crate::expr::properties::resolution::nil::validate_logical_value_nil_value(
                    nil_val,
                )?;
                let alts =
                    crate::kernel::shared::delimiters::split_delimiter_alternatives(nil_val);
                let first_alt = alts.first().map(String::as_str).unwrap_or(nil_val);
                let decoded = crate::expr::properties::decode_dfdl_character_entities(first_alt);
                if is_complex {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                    ));
                }
                let Some(st) = simple_type_opt else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' requires a simple element",
                    ));
                };
                let Some(typed_val) =
                    crate::kernel::shared::coercion::parse_typed_literal_token_with_positive(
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
                let eff_plan = self.schema.codec_plan(term.id).map(|p| match p {
                    PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
                    other => other,
                });
                self.unparse_simple_payload_with_plan(eff_plan, &typed_val, term, Some(st), false)
            }
            NilKind::LiteralValue => {
                let first_alt =
                    crate::kernel::shared::delimiters::first_delimiter_alternative(nil_val);
                let eff_rep = crate::kernel::shared::coercion::effective_nil_representation_term(
                    simple_type_opt,
                    term.framing.representation,
                );
                if framing::delimiter_has_raw_byte_entity(first_alt) {
                    let raw_bytes = self.encode_unparse_delimiter_bytes(first_alt, term)?;
                    return self.unparse_bounded_nil_bytes(
                        &raw_bytes,
                        &dummy_val,
                        eff_rep,
                        term,
                        None,
                    );
                }
                if eff_rep == Representation::Binary
                    && self.eff_encoding_char_bits(term).is_none()
                {
                    let bytes = self.encode_unparse_delimiter_bytes(first_alt, term)?;
                    return self.unparse_bounded_nil_bytes(
                        &bytes,
                        &dummy_val,
                        eff_rep,
                        term,
                        None,
                    );
                }
                let decoded = self.resolve_delimiter_string(nil_val, term)?.into_owned();
                let enc_err_policy = term.framing.encoding_error_policy_error;
                element::check_unmappable_text(
                    &decoded,
                    self.eff_encoding_ref(term),
                    enc_err_policy,
                )?;
                if is_complex {
                    if let Some(cb) = self.eff_encoding_char_bits(term) {
                        if eff_rep == Representation::Text {
                            self.align_for_delimiter(term)?;
                        }
                        let eff_enc = self.eff_encoding(term);
                        let nil_bits = decoded.chars().count().saturating_mul(cb);
                        let explicit_bits =
                            if eff_len_kind == LengthKind::Explicit {
                                self.resolve_explicit_length(term)?.map(|len| {
                                    match term.framing.length_units {
                                        LengthUnits::Bits => len,
                                        LengthUnits::Bytes => len.saturating_mul(8),
                                        LengthUnits::Characters => len.saturating_mul(cb),
                                    }
                                })
                            } else {
                                None
                            };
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
                        let req_bo = crate::encoding::encoding_required_bit_order(eff_enc);
                        let prev_bo = self.writer.bit_order();
                        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
                        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
                            self.ensure_bit_order(bo)?;
                        }
                        let write_res = (|| -> DFDLResult<()> {
                            self.write_sub_byte_text(
                                &decoded,
                                &eff_enc,
                                cb,
                                enc_err_policy,
                            )?;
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
                        if switched_bo && self.writer.position().0.is_multiple_of(8) {
                            self.writer.set_bit_order(prev_bo);
                        }
                        return write_res;
                    }
                    let encoded =
                        crate::encoding::encode_text_string(&decoded, self.eff_encoding_ref(term));
                    return self.unparse_bounded_nil_bytes(
                        &encoded,
                        &dummy_val,
                        eff_rep,
                        term,
                        None,
                    );
                }
                self.write_padded_text_with_trunc(
                    alloc::borrow::Cow::Owned(decoded),
                    &dummy_val,
                    term,
                    false,
                    false,
                )
            }
        }
    }

    /// Writes literal/raw-byte nil `bytes` while enforcing length limits and emitting required padding.
    pub(crate) fn unparse_bounded_nil_bytes(
        &mut self,
        raw_bytes: &[u8],
        dummy_val: &DfdlValue,
        eff_rep: Representation,
        term: &SemanticTerm,
        is_complex_override: Option<bool>,
    ) -> DFDLResult<()> {
        let simple_type_opt = term.simple_type();
        let is_complex = is_complex_override.unwrap_or_else(|| term.complex_child_id().is_some());
        if eff_rep == Representation::Text {
            self.align_for_delimiter(term)?;
        }
        let eff_enc = self.eff_encoding(term);
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let char_width = crate::encoding::encoding_unit_bits(eff_enc)
            .div_ceil(8)
            .max(1);
        let (target_bytes_opt, trailing_unused_bits) =
            if eff_len_kind == LengthKind::Explicit {
                match self.resolve_explicit_length(term)? {
                    Some(len) => match term.framing.length_units {
                        LengthUnits::Bits => (Some(len / 8), len % 8),
                        LengthUnits::Bytes => (Some(len), 0),
                        LengthUnits::Characters => {
                            let mult = if eff_rep == Representation::Text {
                                char_width
                            } else {
                                1
                            };
                            (Some(len.saturating_mul(mult)), 0)
                        }
                    },
                    None => (None, 0),
                }
            } else if eff_len_kind == LengthKind::Implicit {
                if eff_rep == Representation::Text {
                    match term.implicit_string_length() {
                        Some(len) => match term.framing.length_units {
                            LengthUnits::Bits => (Some(len / 8), len % 8),
                            LengthUnits::Bytes => (Some(len), 0),
                            LengthUnits::Characters => {
                                (Some(len.saturating_mul(char_width)), 0)
                            }
                        },
                        None => (None, 0),
                    }
                } else {
                    (
                        simple_type_opt.and_then(|st| {
                            crate::kernel::shared::coercion::implicit_binary_nil_bytes_term(
                                st, term, self.schema,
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
                let min_len = if is_complex {
                    0
                } else if eff_rep == Representation::Text {
                    if eff_pad_kind == TextPadKind::PadChar {
                        if matches!(dummy_val, DfdlValue::String(_) | DfdlValue::HexBinary(_)) {
                            self.eff_facets_min_length(term)
                                .or_else(|| self.eff_facets_length(term))
                                .unwrap_or(0)
                        } else {
                            term.framing.text_output_min_length
                        }
                    } else {
                        0
                    }
                } else if matches!(dummy_val, DfdlValue::HexBinary(_)) {
                    self.eff_facets_min_length(term)
                        .or_else(|| self.eff_facets_length(term))
                        .unwrap_or(0)
                } else {
                    0
                };
                if min_len > 0 {
                    let min_len_in_chars = eff_rep == Representation::Text
                        && !matches!(dummy_val, DfdlValue::HexBinary(_))
                        && matches!(
                            eff_len_kind,
                            LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                        );
                    let b = if min_len_in_chars {
                        min_len.saturating_mul(char_width)
                    } else {
                        match term.framing.length_units {
                            LengthUnits::Bits => min_len.div_ceil(8),
                            LengthUnits::Bytes => min_len,
                            LengthUnits::Characters => min_len.saturating_mul(char_width),
                        }
                    };
                    (Some(b), 0)
                } else {
                    (None, 0)
                }
            } else {
                (None, 0)
            };

        let is_exact_target = matches!(
            eff_len_kind,
            LengthKind::Explicit | LengthKind::Implicit
        );
        if let Some(target_bytes) = target_bytes_opt {
            if is_exact_target {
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
                if eff_rep == Representation::Binary
                    && !is_complex
                    && matches!(
                        eff_len_kind,
                        LengthKind::Explicit | LengthKind::Implicit
                    )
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
                let pad_len = target_bytes.saturating_sub(raw_bytes.len());
                if !is_complex
                    && eff_rep == Representation::Text
                    && eff_pad_kind == TextPadKind::PadChar
                {
                    let pad_ch_str = element::pad_char_for_value(self.schema, term, dummy_val);
                    let enc_err_policy = term.framing.encoding_error_policy_error;
                    let pad_bytes = element::encode_pad_bytes_for_unparse(
                        pad_ch_str,
                        &eff_enc,
                        enc_err_policy,
                    )?;
                    let tf_opt = term.text_format(self.schema);
                    let cal_opt = term.calendar_plan(self.schema);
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
                    self.writer.write_bytes(raw_bytes)?;
                    let fill = self.eff_fill_byte_value(term)? as u8;
                    for _ in 0..pad_len {
                        self.writer.write_bytes(&[fill])?;
                    }
                }
            } else {
                self.writer.write_bytes(raw_bytes)?;
            }
        } else {
            self.writer.write_bytes(raw_bytes)?;
        }
        if trailing_unused_bits > 0 {
            let fill = self.eff_fill_byte_value(term)?;
            framing::write_fill_padding(self.writer, fill, trailing_unused_bits)?;
        }
        Ok(())
    }

}
