//! Nil payload serialization for simple and complex elements (`DFDL §13.15`).
//!
//! Normative reference: [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109), [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;

use super::UnparserEngine;
use crate::kernel::unparser::{element, framing, write_fill_padding};

impl<'a> UnparserEngine<'a> {
    /// Test-only helper writing a nil representation payload without a `NodeId`.
    #[cfg(test)]
    pub(crate) fn unparse_nil_payload(
        &mut self,
        el_opt: Option<&crate::schema::ir::CompiledElement>,
        nil_val: &str,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        self.unparse_nil_payload_for_term(None, el_opt, nil_val, props)
    }

    /// Serializes nil representation content according to `dfdl:nilKind` using the
    /// precomputed [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan) when
    /// `term_id` is supplied (DFDL §13.15).
    pub(crate) fn unparse_nil_payload_for_term(
        &mut self,
        term_id: Option<crate::schema::ir::NodeId>,
        el_opt: Option<&crate::schema::ir::CompiledElement>,
        nil_val: &str,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        let dummy_val = match el_opt.map(|el| &el.type_ir) {
            Some(crate::schema::ir::CompiledType::Simple(st)) => {
                if st.is_numeric() {
                    DfdlValue::Int(0)
                } else if *st == crate::infoset::DfdlSimpleType::Boolean {
                    DfdlValue::Boolean(false)
                } else if matches!(
                    st,
                    crate::infoset::DfdlSimpleType::Date
                        | crate::infoset::DfdlSimpleType::Time
                        | crate::infoset::DfdlSimpleType::DateTime
                ) {
                    DfdlValue::Date(String::new())
                } else if *st == crate::infoset::DfdlSimpleType::HexBinary {
                    DfdlValue::HexBinary(Vec::new())
                } else {
                    DfdlValue::String(String::new())
                }
            }
            _ => DfdlValue::String(String::new()),
        };

        match props.nil_kind {
            crate::schema::ir::NilKind::LiteralCharacter => {
                crate::expr::properties::resolution::nil::validate_literal_character_nil_value(
                    nil_val,
                )?;
                let eff_rep = crate::kernel::shared::coercion::effective_nil_representation(
                    el_opt.map(|el| &el.type_ir),
                    props,
                );
                if eff_rep == crate::schema::ir::Representation::Text {
                    self.align_for_delimiter(props)?;
                }
                let explicit_len = self.resolve_explicit_length(props)?;
                let eff_enc = self.eff_encoding(props);
                let expected_bits = explicit_len
                    .map(|len| match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => len,
                        crate::schema::ir::LengthUnits::Bytes => len.saturating_mul(8),
                        crate::schema::ir::LengthUnits::Characters => {
                            len.saturating_mul(crate::encoding::encoding_char_width_bits(&eff_enc))
                        }
                    })
                    .or_else(|| {
                        (props.length_kind == crate::schema::ir::LengthKind::Implicit)
                            .then(|| {
                                if eff_rep == crate::schema::ir::Representation::Text {
                                    props.implicit_string_length().map(|len| {
                                        match props.length_units {
                                            crate::schema::ir::LengthUnits::Bits => len,
                                            crate::schema::ir::LengthUnits::Bytes => {
                                                len.saturating_mul(8)
                                            }
                                            crate::schema::ir::LengthUnits::Characters => len
                                                .saturating_mul(
                                                    crate::encoding::encoding_char_width_bits(
                                                        &eff_enc,
                                                    ),
                                                ),
                                        }
                                    })
                                } else {
                                    el_opt.and_then(|el| {
                                        crate::kernel::shared::coercion::implicit_binary_nil_bytes(
                                            &el.type_ir,
                                            props,
                                        )
                                        .map(|b| b.saturating_mul(8))
                                    })
                                }
                            })
                            .flatten()
                    });
                let target_len = crate::kernel::shared::coercion::literal_character_repeat_count(
                    explicit_len,
                    el_opt.map(|el| &el.type_ir),
                    props,
                    &eff_enc,
                    nil_val,
                );
                let start_bit = self.writer.position().0;
                for _ in 0..target_len {
                    self.write_evaluated_delimiter(nil_val, props)?;
                }
                if let Some(exp_bits) = expected_bits {
                    let written_bits = self.writer.position().0.saturating_sub(start_bit);
                    if exp_bits > written_bits {
                        let fill = self.eff_fill_byte_value(props)?;
                        framing::write_fill_padding(
                            self.writer,
                            fill,
                            exp_bits.saturating_sub(written_bits),
                        )?;
                    }
                }
                Ok(())
            }
            crate::schema::ir::NilKind::LogicalValue => {
                // DFDL §13.15: nilKind="logicalValue" serializes the first nilValue item
                // using the element's normal physical representation (simple elements only).
                crate::expr::properties::resolution::nil::validate_logical_value_nil_value(
                    nil_val,
                )?;
                let alts =
                    crate::kernel::shared::delimiters::split_delimiter_alternatives(nil_val);
                let first_alt = alts.first().map(String::as_str).unwrap_or(nil_val);
                let decoded = crate::expr::properties::decode_dfdl_character_entities(first_alt);
                let Some(el) = el_opt else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' requires a simple element",
                    ));
                };
                match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(st) => {
                        let Some(typed_val) =
                            crate::kernel::shared::coercion::parse_typed_literal_token(
                                &decoded,
                                st,
                                props,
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
                        let codec_plan = term_id
                            .and_then(|id| self.schema.codec_plan(id))
                            .map(|p| match p {
                                crate::schema::semantic::PhysicalCodecPlan::RepType {
                                    wire_plan,
                                    ..
                                } => wire_plan.as_ref(),
                                other => other,
                            });
                        #[cfg(test)]
                        let owned_test_plan = if codec_plan.is_none() {
                            Some(
                                crate::schema::semantic::PhysicalCodecPlan::from_wire_simple_type(
                                    st, props,
                                ),
                            )
                        } else {
                            None
                        };
                        #[cfg(test)]
                        let eff_plan = codec_plan.or(owned_test_plan.as_ref());
                        #[cfg(not(test))]
                        let eff_plan = codec_plan;
                        self.unparse_simple_payload_with_plan(
                            eff_plan,
                            &typed_val,
                            props,
                            Some(st),
                            false,
                        )
                    }
                    crate::schema::ir::CompiledType::Complex(_) => Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                    )),
                }
            }
            crate::schema::ir::NilKind::LiteralValue => {
                let first_alt =
                    crate::kernel::shared::delimiters::first_delimiter_alternative(nil_val);
                let eff_rep = crate::kernel::shared::coercion::effective_nil_representation(
                    el_opt.map(|el| &el.type_ir),
                    props,
                );
                if framing::delimiter_has_raw_byte_entity(first_alt) {
                    let raw_bytes = self.encode_unparse_delimiter_bytes(first_alt, props)?;
                    return self.unparse_bounded_nil_bytes(
                        &raw_bytes,
                        &dummy_val,
                        eff_rep,
                        el_opt,
                        props,
                    );
                }
                if eff_rep == crate::schema::ir::Representation::Binary
                    && self.eff_encoding_char_bits(props).is_none()
                {
                    let bytes = self.encode_unparse_delimiter_bytes(first_alt, props)?;
                    return self.unparse_bounded_nil_bytes(
                        &bytes,
                        &dummy_val,
                        eff_rep,
                        el_opt,
                        props,
                    );
                }
                let decoded = self.resolve_delimiter_string(nil_val, props)?.into_owned();
                element::check_unmappable_text(
                    &decoded,
                    self.eff_encoding_ref(props),
                    props.encoding_error_policy_error,
                )?;
                let is_complex = el_opt.is_some_and(|el| {
                    matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                });
                if is_complex {
                    if let Some(cb) = self.eff_encoding_char_bits(props) {
                        if eff_rep == crate::schema::ir::Representation::Text {
                            self.align_for_delimiter(props)?;
                        }
                        let eff_enc = self.eff_encoding(props);
                        let nil_bits = decoded.chars().count().saturating_mul(cb);
                        let explicit_bits =
                            if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                                self.resolve_explicit_length(props)?.map(|len| {
                                    match props.length_units {
                                        crate::schema::ir::LengthUnits::Bits => len,
                                        crate::schema::ir::LengthUnits::Bytes => {
                                            len.saturating_mul(8)
                                        }
                                        crate::schema::ir::LengthUnits::Characters => {
                                            len.saturating_mul(cb)
                                        }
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
                        let req_bo = eff_enc.required_bit_order();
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
                                props.encoding_error_policy_error,
                            )?;
                            if let Some(limit_bits) = explicit_bits {
                                if limit_bits > nil_bits {
                                    let fill = self.eff_fill_byte_value(props)?;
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
                        crate::encoding::encode_text_string(&decoded, self.eff_encoding_ref(props));
                    return self.unparse_bounded_nil_bytes(
                        &encoded,
                        &dummy_val,
                        eff_rep,
                        el_opt,
                        props,
                    );
                }
                self.write_padded_text_with_trunc(
                    alloc::borrow::Cow::Owned(decoded),
                    &dummy_val,
                    props,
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
        eff_rep: crate::schema::ir::Representation,
        el_opt: Option<&crate::schema::ir::CompiledElement>,
        props: &crate::schema::ir::ResolvedProperties,
    ) -> DFDLResult<()> {
        if eff_rep == crate::schema::ir::Representation::Text {
            self.align_for_delimiter(props)?;
        }
        let eff_enc = self.eff_encoding(props);
        let char_width = crate::encoding::encoding_unit_bits(&eff_enc)
            .div_ceil(8)
            .max(1);
        let (target_bytes_opt, trailing_unused_bits) =
            if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                match self.resolve_explicit_length(props)? {
                    Some(len) => match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => (Some(len / 8), len % 8),
                        crate::schema::ir::LengthUnits::Bytes => (Some(len), 0),
                        crate::schema::ir::LengthUnits::Characters => {
                            let mult = if eff_rep == crate::schema::ir::Representation::Text {
                                char_width
                            } else {
                                1
                            };
                            (Some(len.saturating_mul(mult)), 0)
                        }
                    },
                    None => (None, 0),
                }
            } else if props.length_kind == crate::schema::ir::LengthKind::Implicit {
                if eff_rep == crate::schema::ir::Representation::Text {
                    match props.implicit_string_length() {
                        Some(len) => match props.length_units {
                            crate::schema::ir::LengthUnits::Bits => (Some(len / 8), len % 8),
                            crate::schema::ir::LengthUnits::Bytes => (Some(len), 0),
                            crate::schema::ir::LengthUnits::Characters => {
                                (Some(len.saturating_mul(char_width)), 0)
                            }
                        },
                        None => (None, 0),
                    }
                } else {
                    (
                        el_opt.and_then(|el| {
                            crate::kernel::shared::coercion::implicit_binary_nil_bytes(
                                &el.type_ir,
                                props,
                            )
                        }),
                        0,
                    )
                }
            } else if matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Delimited
                    | crate::schema::ir::LengthKind::Prefixed
                    | crate::schema::ir::LengthKind::Pattern
                    | crate::schema::ir::LengthKind::EndOfParent
            ) {
                let is_complex = el_opt.is_some_and(|el| {
                    matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                });
                let min_len = if is_complex {
                    0
                } else if eff_rep == crate::schema::ir::Representation::Text {
                    if props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar {
                        if matches!(dummy_val, DfdlValue::String(_) | DfdlValue::HexBinary(_)) {
                            props.facets.min_length.or(props.facets.length).unwrap_or(0)
                        } else {
                            props.text_output_min_length
                        }
                    } else {
                        0
                    }
                } else if matches!(dummy_val, DfdlValue::HexBinary(_)) {
                    props.facets.min_length.or(props.facets.length).unwrap_or(0)
                } else {
                    0
                };
                if min_len > 0 {
                    let min_len_in_chars = eff_rep == crate::schema::ir::Representation::Text
                        && !matches!(dummy_val, DfdlValue::HexBinary(_))
                        && matches!(
                            props.length_kind,
                            crate::schema::ir::LengthKind::Delimited
                                | crate::schema::ir::LengthKind::Pattern
                                | crate::schema::ir::LengthKind::EndOfParent
                        );
                    let b = if min_len_in_chars {
                        min_len.saturating_mul(char_width)
                    } else {
                        match props.length_units {
                            crate::schema::ir::LengthUnits::Bits => min_len.div_ceil(8),
                            crate::schema::ir::LengthUnits::Bytes => min_len,
                            crate::schema::ir::LengthUnits::Characters => {
                                min_len.saturating_mul(char_width)
                            }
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
            props.length_kind,
            crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Implicit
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
                let is_complex = el_opt.is_some_and(|el| {
                    matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                });
                if eff_rep == crate::schema::ir::Representation::Binary
                    && !is_complex
                    && matches!(
                        props.length_kind,
                        crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Implicit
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
                    && eff_rep == crate::schema::ir::Representation::Text
                    && props.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                {
                    let pad_ch_str = element::pad_char_for_value(dummy_val, props);
                    let pad_bytes = element::encode_pad_bytes_for_unparse(
                        pad_ch_str,
                        &eff_enc,
                        props.encoding_error_policy_error,
                    )?;
                    let padded = self.build_justified_bytes(
                        raw_bytes,
                        &pad_bytes,
                        pad_len,
                        props.text_justification_for_value(dummy_val),
                        props.text_trim_kind == crate::schema::ir::TextTrimKind::Head,
                        props,
                    )?;
                    self.writer.write_bytes(&padded)?;
                } else {
                    self.writer.write_bytes(raw_bytes)?;
                    let fill = self.eff_fill_byte_value(props)? as u8;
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
            let fill = self.eff_fill_byte_value(props)?;
            framing::write_fill_padding(self.writer, fill, trailing_unused_bits)?;
        }
        Ok(())
    }

}
