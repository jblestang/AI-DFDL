//! Binary representation and binary calendar unparsing methods.
//!
//! Normative reference: [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177), [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178).

extern crate alloc;
use alloc::vec::Vec;

use super::super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::ResolvedProperties;

/// Returns `true` when an already-coerced scalar value fits cleanly inside a fixed `bits` binary slot
/// without triggering range-overflow or 1-bit signed integer errors.
pub(crate) fn binary_value_fits_exact_bits(
    val: &DfdlValue,
    simple_type: crate::infoset::DfdlSimpleType,
    bits: usize,
    props: &ResolvedProperties,
    disallow_1bit_signed: bool,
) -> bool {
    use crate::infoset::DfdlSimpleType;
    match simple_type {
        DfdlSimpleType::Float => matches!(val, DfdlValue::Float(_)) && bits == 32,
        DfdlSimpleType::Double => matches!(val, DfdlValue::Double(_)) && bits == 64,
        DfdlSimpleType::Boolean => matches!(val, DfdlValue::Boolean(_)) && (1..=32).contains(&bits),
        DfdlSimpleType::Byte
        | DfdlSimpleType::Short
        | DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::UnsignedByte
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedLong => check_binary_int_fits_bits(
            val,
            bits,
            !disallow_1bit_signed,
            props.output_value_calc_prop.is_some(),
        )
        .is_ok(),
        _ => false,
    }
}

/// Verifies that a binary integer `val` fits in an explicit `bits`-bit two's-complement or
/// unsigned field when `bits < 64` (DFDL §12.3.7 / §13.7.1).
fn check_binary_int_fits_bits(
    val: &DfdlValue,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
) -> DFDLResult<()> {
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    match val {
        DfdlValue::UnsignedByte(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedShort(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedInt(v) => check_unsigned_range(*v as u64, bits, val),
        DfdlValue::UnsignedLong(v) => check_unsigned_range(*v, bits, val),
        DfdlValue::Byte(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Short(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Int(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        DfdlValue::Long(v) => {
            check_signed_range(*v as i128, bits, allow_1bit_signed, allow_unsigned_ovc, val)
        }
        _ => Ok(()),
    }
}

fn check_unsigned_range(v: u64, bits: usize, val: &DfdlValue) -> DFDLResult<()> {
    let max = 1_u64.checked_shl(bits as u32).map_or(u64::MAX, |p| p.saturating_sub(1));
    if v > max {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                val, bits
            ),
        ));
    }
    Ok(())
}

fn check_signed_range(
    v: i128,
    bits: usize,
    allow_1bit_signed: bool,
    allow_unsigned_ovc: bool,
    val: &DfdlValue,
) -> DFDLResult<()> {
    if bits == 1 && allow_1bit_signed {
        if (-1..=1).contains(&v) {
            return Ok(());
        }
    } else {
        let half = 1_i128.checked_shl((bits.saturating_sub(1)) as u32).unwrap_or(i128::MAX);
        let min = 0_i128.saturating_sub(half);
        let max = if allow_unsigned_ovc {
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            half.saturating_sub(1)
        };
        if v >= min && v <= max {
            return Ok(());
        }
    }
    Err(DFDLError::new(
        DFDLErrorKind::Unparse,
        &alloc::format!(
            "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
            val, bits
        ),
    ))
}

impl<'a> UnparserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn unparse_binary_value(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        self.unparse_binary_value_with_plan(None, val, props, None)
    }

    fn resolve_binary_float_rep(
        &mut self,
        props: &ResolvedProperties,
    ) -> DFDLResult<crate::schema::ir::BinaryFloatRep> {
        if let Some(crate::schema::ir::DfdlProp::Expression(expr)) = props.binary_float_rep_prop() {
            let mut ctx = self.try_make_expr_context()?;
            ctx.in_scope_namespaces = &props.in_scope_namespaces;
            let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
            let s = alloc::format!("{}", val);
            crate::expr::properties::parse_binary_float_rep(&s)
        } else {
            Ok(props.binary_float_rep())
        }
    }

    /// Test-only helper classifying binary representation from `(val, props, simple_type)` without a SIR plan.
    #[cfg(test)]
    pub(crate) fn unparse_binary_value_for_type(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        let owned = simple_type.map(|st| {
            crate::schema::semantic::PhysicalCodecPlan::from_binary_simple_type(st, props)
        });
        self.unparse_binary_value_with_plan(owned.as_ref(), val, props, simple_type)
    }

    /// Validates constraints and dispatches binary unparsing guided by [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan)
    /// when a simple type or precomputed plan is available.
    pub(crate) fn unparse_binary_value_with_plan(
        &mut self,
        precomputed_plan: Option<&crate::schema::semantic::PhysicalCodecPlan>,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
    ) -> DFDLResult<()> {
        use crate::schema::semantic::PhysicalCodecPlan;

        let is_string_type = simple_type == Some(crate::infoset::DfdlSimpleType::String)
            || (simple_type.is_none() && matches!(val, DfdlValue::String(_)));
        let requested_bits_opt = self.resolve_explicit_length(props)?.map(|len| match props.length_units {
            crate::schema::ir::LengthUnits::Bits => len,
            crate::schema::ir::LengthUnits::Bytes | crate::schema::ir::LengthUnits::Characters => {
                len.saturating_mul(8)
            }
        });
        let eff_signed = match simple_type {
            Some(st) => crate::util::effective_binary_signed(st, props.decimal_signed),
            None => match val {
                DfdlValue::UnsignedByte(_)
                | DfdlValue::UnsignedShort(_)
                | DfdlValue::UnsignedInt(_)
                | DfdlValue::UnsignedLong(_) => false,
                DfdlValue::Byte(_)
                | DfdlValue::Short(_)
                | DfdlValue::Int(_)
                | DfdlValue::Long(_) => true,
                _ => props.decimal_signed,
            },
        };
        let eff_vp = match simple_type {
            Some(st) => {
                crate::util::effective_virtual_point(st, props.binary_decimal_virtual_point)
            }
            None => props.binary_decimal_virtual_point,
        };
        let runtime_or_prefixed_len = props.length_kind == crate::schema::ir::LengthKind::Prefixed
            || props.length_prop.as_ref().is_some_and(|p| p.is_expression());
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Unparse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let rt_len_prefix = if runtime_or_prefixed_len {
            "Unparse Error"
        } else {
            "Schema Definition Error"
        };

        self.validate_binary_value_constraints(
            val,
            props,
            simple_type,
            is_string_type,
            requested_bits_opt,
            eff_signed,
            rt_len_err_kind,
            rt_len_prefix,
        )?;

        if let Some(plan) = precomputed_plan {
            if matches!(
                plan,
                PhysicalCodecPlan::BinaryPacked { .. } | PhysicalCodecPlan::BinaryBcd { .. }
            ) {
                let _ = self.try_unparse_binary_nibble_packed(
                    val,
                    props,
                    requested_bits_opt,
                    eff_vp,
                    eff_signed,
                    rt_len_err_kind,
                )?;
                return Ok(());
            }
        } else if matches!(
            val,
            DfdlValue::Byte(_)
                | DfdlValue::Short(_)
                | DfdlValue::Int(_)
                | DfdlValue::Long(_)
                | DfdlValue::UnsignedByte(_)
                | DfdlValue::UnsignedShort(_)
                | DfdlValue::UnsignedInt(_)
                | DfdlValue::UnsignedLong(_)
                | DfdlValue::Decimal(_)
        ) && self.try_unparse_binary_nibble_packed(
            val,
            props,
            requested_bits_opt,
            eff_vp,
            eff_signed,
            rt_len_err_kind,
        )? {
            return Ok(());
        }

        let eff_byte_order = self.eff_byte_order(props);
        let needs_byte_swap = crate::kernel::shared::binary_scalar::needs_byte_swap_unparse(
            eff_byte_order,
            props.bit_order,
        );

        match val {
            DfdlValue::Int(v) => {
                let bits = requested_bits_opt.unwrap_or(32);
                self.write_ordered_binary_int((*v as u32) as u64, bits, needs_byte_swap)
            }
            DfdlValue::Long(v) => {
                let bits = requested_bits_opt.unwrap_or(64);
                let raw_u64 = *v as u64;
                let val_u64 = if needs_byte_swap {
                    crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
                } else if bits == 32 {
                    raw_u64 & 0xFFFF_FFFF
                } else {
                    raw_u64
                };
                self.writer.write_bits(val_u64, bits)
            }
            DfdlValue::Short(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                self.write_ordered_binary_int((*v as u16) as u64, bits, needs_byte_swap)
            }
            DfdlValue::Byte(v) => self
                .writer
                .write_bits((*v as u8) as u64, requested_bits_opt.unwrap_or(8)),
            DfdlValue::UnsignedInt(v) => {
                let bits = requested_bits_opt.unwrap_or(32);
                self.write_ordered_binary_int(*v as u64, bits, needs_byte_swap)
            }
            DfdlValue::UnsignedLong(v) => {
                let bits = requested_bits_opt.unwrap_or(64);
                self.write_ordered_binary_int(*v, bits, needs_byte_swap)
            }
            DfdlValue::UnsignedShort(v) => {
                let bits = requested_bits_opt.unwrap_or(16);
                self.write_ordered_binary_int(*v as u64, bits, needs_byte_swap)
            }
            DfdlValue::UnsignedByte(v) => self
                .writer
                .write_bits(*v as u64, requested_bits_opt.unwrap_or(8)),
            DfdlValue::Boolean(b) => self.unparse_binary_boolean(
                *b,
                props,
                requested_bits_opt.unwrap_or(32),
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            DfdlValue::Float(f) => self.unparse_binary_float32(
                *f,
                props,
                requested_bits_opt,
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            DfdlValue::Double(d) => self.unparse_binary_float64(
                *d,
                props,
                requested_bits_opt,
                needs_byte_swap,
                rt_len_err_kind,
                rt_len_prefix,
            ),
            DfdlValue::HexBinary(b) => {
                self.unparse_binary_hex_binary(b, props, requested_bits_opt)
            }
            DfdlValue::String(s) => {
                self.unparse_binary_string(s, requested_bits_opt, needs_byte_swap)
            }
            DfdlValue::Decimal(s) => self.unparse_binary_decimal(
                s,
                props,
                requested_bits_opt,
                eff_vp,
                eff_signed,
                eff_byte_order,
                needs_byte_swap,
            ),
            DfdlValue::DateTime(s) | DfdlValue::Date(s) | DfdlValue::Time(s) => {
                self.unparse_binary_calendar_val(val, s, props)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_binary_value_constraints(
        &self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
        is_string_type: bool,
        requested_bits_opt: Option<usize>,
        eff_signed: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        if !is_string_type
            && props.length_units == crate::schema::ir::LengthUnits::Characters
            && matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Prefixed
            )
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with non-string binary representation",
            ));
        }
        if matches!(
            props.length_kind,
            crate::schema::ir::LengthKind::Delimited | crate::schema::ir::LengthKind::EndOfParent
        ) {
            let is_bin_num = simple_type.is_some_and(crate::util::is_binary_number_type)
                || matches!(
                    val,
                    DfdlValue::Byte(_)
                        | DfdlValue::Short(_)
                        | DfdlValue::Int(_)
                        | DfdlValue::Long(_)
                        | DfdlValue::UnsignedByte(_)
                        | DfdlValue::UnsignedShort(_)
                        | DfdlValue::UnsignedInt(_)
                        | DfdlValue::UnsignedLong(_)
                        | DfdlValue::Decimal(_)
                );
            let disallow = matches!(
                val,
                DfdlValue::Float(_) | DfdlValue::Double(_) | DfdlValue::Boolean(_)
            ) || (is_bin_num
                && props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Binary);
            if disallow {
                let lk_name = match props.length_kind {
                    crate::schema::ir::LengthKind::Delimited => "delimited",
                    _ => "endOfParent",
                };
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"{}\" is not allowed for binary number/float/boolean",
                        lk_name
                    ),
                ));
            }
        }
        if props.length_kind == crate::schema::ir::LengthKind::Pattern
            && !is_string_type
            && !matches!(val, DfdlValue::HexBinary(_))
            && simple_type != Some(crate::infoset::DfdlSimpleType::HexBinary)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"pattern\" is not allowed for non-string/hexBinary binary representation",
            ));
        }
        if props.binary_number_rep == crate::schema::ir::BinaryNumberRep::Binary {
            if let Some(bits) = requested_bits_opt {
                let is_unsigned_int = !eff_signed
                    && matches!(
                        val,
                        DfdlValue::UnsignedByte(_)
                            | DfdlValue::UnsignedShort(_)
                            | DfdlValue::UnsignedInt(_)
                            | DfdlValue::UnsignedLong(_)
                            | DfdlValue::Decimal(_)
                    );
                let is_signed_int = eff_signed
                    && matches!(
                        val,
                        DfdlValue::Byte(_)
                            | DfdlValue::Short(_)
                            | DfdlValue::Int(_)
                            | DfdlValue::Long(_)
                            | DfdlValue::Decimal(_)
                    );

                if is_unsigned_int && bits == 0 {
                    let msg = alloc::format!(
                        "{}: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                        rt_len_prefix, bits
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                if is_signed_int
                    && bits < 2
                    && (bits == 0 || self.schema.disallow_signed_integer_length_1bit())
                {
                    let msg = alloc::format!(
                        "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        rt_len_prefix, bits
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                let (min_bits, max_bits, type_name) = match val {
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => (1, 8, "Byte"),
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => (1, 16, "Short"),
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => (1, 32, "Int"),
                    DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) => (1, 64, "Long"),
                    _ => (0, 0, ""),
                };
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "{}: Length in bits {} out of range. Expected between {} and {} for {}",
                        rt_len_prefix, bits, min_bits, max_bits, type_name
                    );
                    return Err(DFDLError::new(rt_len_err_kind, &msg));
                }

                // TDML parity (P0-13 preserved): outputValueCalc2.tdml::ovcIgnoreOVCElem and
                // ovcAllowMissingOVCElem require signed OVC bit-fields to accept unsigned fit range.
                check_binary_int_fits_bits(
                    val,
                    bits,
                    !self.schema.disallow_signed_integer_length_1bit(),
                    props.output_value_calc_prop.is_some(),
                )?;
            }
        }
        Ok(())
    }

    pub(in crate::kernel::unparser) fn write_ordered_binary_int(
        &mut self,
        raw_u64: u64,
        bits: usize,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let val_u64 = if needs_byte_swap {
            crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
        } else {
            raw_u64
        };
        self.writer.write_bits(val_u64, bits)
    }

    fn try_unparse_binary_nibble_packed(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        eff_vp: i32,
        eff_signed: bool,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<bool> {
        let rep = props.binary_number_rep;
        let rep_name = match rep {
            crate::schema::ir::BinaryNumberRep::Packed => "packed",
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => "ibm4690Packed",
            crate::schema::ir::BinaryNumberRep::Bcd => "bcd",
            _ => return Ok(false),
        };
        let scale_label = match rep {
            crate::schema::ir::BinaryNumberRep::Packed => "packed decimal",
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => "ibm4690 packed decimal",
            _ => "bcd",
        };
        let (is_neg, digits) = val_to_scaled_decimal_parts(val, eff_vp, scale_label)?;
        if props.length_kind == crate::schema::ir::LengthKind::Implicit
            && requested_bits_opt.is_none()
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryNumberRep=\"{}\"",
                    rep_name
                ),
            ));
        }
        match rep {
            crate::schema::ir::BinaryNumberRep::Packed => {
                let bytes = crate::util::encode_packed_decimal_with_signs(
                    &digits,
                    is_neg,
                    props.binary_packed_sign_codes(),
                    eff_signed,
                )?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    8,
                    0x00,
                    0x00,
                    "packed decimal",
                    rt_len_err_kind,
                )?;
            }
            crate::schema::ir::BinaryNumberRep::Ibm4690Packed => {
                if is_neg && digits != "0" && !eff_signed {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Negative value cannot be unparsed when dfdl:decimalSigned is 'no'",
                    ));
                }
                let bytes = crate::util::encode_ibm4690_packed_digits(&digits, is_neg);
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    4,
                    0xFF,
                    0x0F,
                    "IBM 4690 packed decimal",
                    rt_len_err_kind,
                )?;
            }
            crate::schema::ir::BinaryNumberRep::Bcd => {
                if is_neg && digits != "0" {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: bcd only positive, cannot be negative: -{}",
                            digits
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::BcdNegativeValue));
                }
                let bytes = crate::util::encode_bcd_digits(&digits, None)?;
                self.write_nibble_packed_bytes(
                    &bytes,
                    requested_bits_opt,
                    4,
                    0x00,
                    0x00,
                    "BCD",
                    rt_len_err_kind,
                )?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn unparse_binary_boolean(
        &mut self,
        b: bool,
        props: &ResolvedProperties,
        bits: usize,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        if bits == 0 || bits > 32 {
            return Err(DFDLError::new(
                rt_len_err_kind,
                &alloc::format!(
                    "{}: binary xs:boolean length in bits must be 1..=32, got {}",
                    rt_len_prefix, bits
                ),
            ));
        }
        let true_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            props.binary_boolean_true_rep(),
            bits,
        )?;
        let false_rep = crate::kernel::shared::binary_scalar::validate_binary_boolean_rep(
            props.binary_boolean_false_rep(),
            bits,
        )?;
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
                ));
            }
        }
        let raw_val = crate::kernel::shared::binary_scalar::encode_binary_boolean_bits(
            b, bits, true_rep, false_rep,
        );
        self.write_ordered_binary_int(raw_val, bits, needs_byte_swap)
    }

    fn unparse_binary_float32(
        &mut self,
        f: f32,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        if let Some(bits) = requested_bits_opt {
            if bits != 32 {
                let msg = alloc::format!(
                    "{}: binary xs:float must be 32 bits, got {} bits",
                    rt_len_prefix, bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        let bfr = self.resolve_binary_float_rep(props)?;
        let bits = match bfr {
            crate::schema::ir::BinaryFloatRep::Ibm390Hex => {
                let raw = crate::util::encode_ibm390_f32(f)?;
                if needs_byte_swap { raw.swap_bytes() } else { raw }
            }
            crate::schema::ir::BinaryFloatRep::Ieee => {
                crate::kernel::shared::binary_scalar::encode_ieee_float32_bits(f, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits as u64, 32)
    }

    fn unparse_binary_float64(
        &mut self,
        d: f64,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
        rt_len_err_kind: DFDLErrorKind,
        rt_len_prefix: &str,
    ) -> DFDLResult<()> {
        if let Some(bits) = requested_bits_opt {
            if bits != 64 {
                let msg = alloc::format!(
                    "{}: binary xs:double must be 64 bits, got {} bits",
                    rt_len_prefix, bits
                );
                return Err(DFDLError::new(rt_len_err_kind, &msg));
            }
        }
        let bfr = self.resolve_binary_float_rep(props)?;
        let bits = match bfr {
            crate::schema::ir::BinaryFloatRep::Ibm390Hex => {
                let raw = crate::util::encode_ibm390_f64(d)?;
                if needs_byte_swap { raw.swap_bytes() } else { raw }
            }
            crate::schema::ir::BinaryFloatRep::Ieee => {
                crate::kernel::shared::binary_scalar::encode_ieee_float64_bits(d, needs_byte_swap)
            }
        };
        self.writer.write_bits(bits, 64)
    }

    fn unparse_binary_hex_binary(
        &mut self,
        b: &[u8],
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
    ) -> DFDLResult<()> {
        if props.length_kind == crate::schema::ir::LengthKind::Explicit
            && props.length_units == crate::schema::ir::LengthUnits::Bits
        {
            if let Some(target_bits) = requested_bits_opt {
                let max_bytes = target_bits.div_ceil(8);
                if b.len() > max_bytes {
                    let actual_bits = b.len().saturating_mul(8);
                    let msg = alloc::format!(
                        "Unparse Error: Blob length {} bits exceeds {} bits",
                        actual_bits, target_bits
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                let full_bytes = target_bits.checked_div(8).unwrap_or(0);
                let rem_bits = target_bits.checked_rem(8).unwrap_or(0);
                let need_fill = b.len() < full_bytes || (rem_bits > 0 && b.len() <= full_bytes);
                let fill = if need_fill {
                    self.eff_fill_byte_value(props)?
                } else {
                    0
                };
                for i in 0..full_bytes {
                    let byte_val = b.get(i).copied().map_or(fill, u64::from);
                    self.writer.write_bits(byte_val, 8)?;
                }
                if rem_bits > 0 {
                    if let Some(&tail_byte) = b.get(full_bytes) {
                        let unused_bits_nonzero =
                            if props.bit_order == BitOrder::MostSignificantBitFirst {
                                let unused_mask = 1u8
                                    .checked_shl(8u32.saturating_sub(rem_bits as u32))
                                    .unwrap_or(0)
                                    .wrapping_sub(1);
                                (tail_byte & unused_mask) != 0
                            } else {
                                tail_byte.checked_shr(rem_bits as u32).unwrap_or(0) != 0
                            };
                        if unused_bits_nonzero {
                            let actual_bits = full_bytes.saturating_mul(8).saturating_add(8);
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Blob length {} bits has non-zero excess bits beyond {} bits",
                                    actual_bits, target_bits
                                ),
                            ));
                        }
                    }
                    let raw_tail = b.get(full_bytes).copied().unwrap_or(fill as u8);
                    let tail_bits = if props.bit_order == BitOrder::MostSignificantBitFirst {
                        let shift = 8usize.saturating_sub(rem_bits);
                        u64::from(raw_tail >> shift)
                    } else {
                        let mask = 1u8
                            .checked_shl(rem_bits as u32)
                            .unwrap_or(0)
                            .wrapping_sub(1);
                        u64::from(raw_tail & mask)
                    };
                    self.writer.write_bits(tail_bits, rem_bits)?;
                }
                return Ok(());
            }
        }
        if props.length_units == crate::schema::ir::LengthUnits::Characters
            && matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Prefixed
            )
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthUnits 'characters' is not allowed for xs:hexBinary",
            ));
        }
        let (max_target, pad_target) =
            if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                let resolved = self.resolve_explicit_length(props)?.map(|target_len| {
                    match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => target_len.div_ceil(8),
                        _ => target_len,
                    }
                });
                (resolved, resolved)
            } else if props.length_kind == crate::schema::ir::LengthKind::Implicit {
                let max_t = props.facets.length.or(props.facets.max_length);
                if max_t.is_none() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:hexBinary with lengthKind='implicit' requires xs:length or xs:maxLength facet",
                    ));
                }
                let pad_t = max_t.or(props.facets.min_length);
                (max_t, pad_t)
            } else if matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Delimited
                    | crate::schema::ir::LengthKind::Prefixed
                    | crate::schema::ir::LengthKind::Pattern
                    | crate::schema::ir::LengthKind::EndOfParent
            ) {
                (None, props.facets.min_length.or(props.facets.length))
            } else {
                (None, None)
            };
        if let Some(max_t) = max_target {
            if b.len() > max_t {
                let actual_bits = b.len().saturating_mul(8);
                let target_bits = match (props.length_kind, props.length_units) {
                    (
                        crate::schema::ir::LengthKind::Explicit,
                        crate::schema::ir::LengthUnits::Bits,
                    ) => self
                        .resolve_explicit_length(props)?
                        .unwrap_or(max_t.saturating_mul(8)),
                    _ => max_t.saturating_mul(8),
                };
                let msg = alloc::format!(
                    "Unparse Error: Blob length {} bits exceeds {} bits",
                    actual_bits, target_bits
                );
                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
            }
        }
        for &byte in b {
            self.writer.write_bits(byte as u64, 8)?;
        }
        if let Some(pad_t) = pad_target {
            if b.len() < pad_t {
                let fill = self.eff_fill_byte_value(props)?;
                for _ in 0..(pad_t.saturating_sub(b.len())) {
                    self.writer.write_bits(fill, 8)?;
                }
            }
        }
        Ok(())
    }

    fn unparse_binary_string(
        &mut self,
        s: &str,
        requested_bits_opt: Option<usize>,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let clean = s.trim();
        if clean.len().is_multiple_of(2)
            && !clean.is_empty()
            && clean.chars().all(|c| c.is_ascii_hexdigit())
        {
            let b_arr = clean.as_bytes();
            for i in (0..b_arr.len()).step_by(2) {
                if let (Some(&b1), Some(&b2)) = (b_arr.get(i), b_arr.get(i.saturating_add(1))) {
                    if let (Some(h1), Some(h2)) =
                        ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
                    {
                        self.writer.write_bits(((h1 << 4) | h2) as u64, 8)?;
                    }
                }
            }
            Ok(())
        } else if let Ok(val_i64) = clean.parse::<i64>() {
            let bits = requested_bits_opt.unwrap_or(32);
            let mask = if bits >= 64 {
                u64::MAX
            } else {
                1u64.checked_shl(bits as u32).unwrap_or(0).saturating_sub(1)
            };
            let raw_u64 = (val_i64 as u64) & mask;
            self.write_ordered_binary_int(raw_u64, bits, needs_byte_swap)
        } else {
            for &byte in s.as_bytes() {
                self.writer.write_bits(byte as u64, 8)?;
            }
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn unparse_binary_decimal(
        &mut self,
        s: &str,
        props: &ResolvedProperties,
        requested_bits_opt: Option<usize>,
        eff_vp: i32,
        eff_signed: bool,
        eff_byte_order: ByteOrder,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        if props.length_kind == crate::schema::ir::LengthKind::Implicit
            && requested_bits_opt.is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"implicit\" is not supported for binary xs:decimal/xs:integer",
            ));
        }
        let is_prefixed_unbounded =
            props.length_kind == crate::schema::ir::LengthKind::Prefixed && requested_bits_opt.is_none();
        let target_bits = requested_bits_opt.unwrap_or(32);
        let (is_neg, scaled_digits) = crate::util::scale_decimal_string_exact(s, eff_vp)?;
        let is_large_or_exact = target_bits > 64
            || is_prefixed_unbounded
            || (target_bits.is_multiple_of(8) && scaled_digits.len() > 15);
        if is_large_or_exact {
            let is_be = eff_byte_order == ByteOrder::BigEndian;
            if is_prefixed_unbounded {
                let bytes = decimal_digits_to_twos_complement_bytes(
                    is_neg,
                    &scaled_digits,
                    None,
                    eff_signed,
                    is_be,
                )?;
                for byte in bytes {
                    self.writer.write_bits(byte as u64, 8)?;
                }
                return Ok(());
            }
            let num_bytes = target_bits.div_ceil(8);
            let bytes = decimal_digits_to_twos_complement_bytes(
                is_neg,
                &scaled_digits,
                Some(num_bytes),
                eff_signed,
                true,
            )?;
            let rem8 = target_bits.checked_rem(8).unwrap_or(0);
            if rem8 == 0 {
                if is_be {
                    for &byte in &bytes {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    for &byte in bytes.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                }
            } else if let Some((&first, rest)) = bytes.split_first() {
                let mask = 1u8.checked_shl(rem8 as u32).unwrap_or(0).wrapping_sub(1);
                let top_mask = !mask;
                let sign_bit = 1u8.checked_shl(rem8.saturating_sub(1) as u32).unwrap_or(0);
                let overflows = if eff_signed {
                    if is_neg {
                        (first & top_mask) != top_mask || (first & sign_bit) == 0
                    } else {
                        (first & top_mask) != 0 || (first & sign_bit) != 0
                    }
                } else {
                    (first & top_mask) != 0
                };
                if overflows {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                            s, target_bits
                        ),
                    ));
                }
                if is_be {
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                    for &byte in rest {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                } else {
                    for &byte in rest.iter().rev() {
                        self.writer.write_bits(byte as u64, 8)?;
                    }
                    self.writer.write_bits((first & mask) as u64, rem8)?;
                }
            }
            return Ok(());
        }
        let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s, target_bits
                ),
            )
        })?;
        if !eff_signed && is_neg && abs_u128 > 0 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: Negative value cannot be unparsed as unsigned binary decimal",
            ));
        }
        let val_i128 = i128::try_from(abs_u128)
            .ok()
            .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
            .ok_or_else(|| {
                DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                        s, target_bits
                    ),
                )
            })?;
        let fits = if eff_signed {
            if target_bits == 1 {
                // DFDL §13.7.1 / Daffodil ExplicitTests.tdml (outOfRangeLengthBinaryDecimal5/6):
                // 1-bit signed fields permit 0, 1, or -1 unless 1-bit signed ints are disallowed.
                val_i128 == -1 || val_i128 == 0 || val_i128 == 1
            } else {
                let shift = target_bits.saturating_sub(1);
                let limit = 1i128.checked_shl(shift as u32).unwrap_or(i128::MAX);
                let min = limit.saturating_neg();
                let max = limit.saturating_sub(1);
                val_i128 >= min && val_i128 <= max
            }
        } else {
            let max = if target_bits >= 64 {
                u64::MAX as i128
            } else {
                (1i128 << target_bits).saturating_sub(1)
            };
            val_i128 >= 0 && val_i128 <= max
        };
        if !fits {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' overflows {}-bit binary field",
                    s, target_bits
                ),
            ));
        }
        let raw_u64 = if target_bits >= 64 {
            val_i128 as u64
        } else {
            (val_i128 as u64) & ((1u64 << target_bits).wrapping_sub(1))
        };
        self.write_ordered_binary_int(raw_u64, target_bits, needs_byte_swap)
    }

    #[allow(dead_code)]
    pub(crate) fn unparse_binary_calendar(
        &mut self,
        s_val: &str,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let inferred = if s_val.contains('T') {
            DfdlValue::DateTime(alloc::string::String::from(s_val))
        } else if s_val.contains(':') {
            DfdlValue::Time(alloc::string::String::from(s_val))
        } else {
            DfdlValue::Date(alloc::string::String::from(s_val))
        };
        self.unparse_binary_calendar_val(&inferred, s_val, props)
    }

    fn eval_calendar_prop_opt(
        &mut self,
        prop: Option<&crate::schema::ir::DfdlProp<alloc::string::String>>,
        ns: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<Option<alloc::string::String>> {
        prop.map(|p| {
            self.eval_runtime_dfdl_prop(p, ns)
                .map(alloc::borrow::Cow::into_owned)
        })
        .transpose()
    }

    fn write_calendar_nibbles(
        &mut self,
        pad_count: usize,
        pad_nibble: u8,
        digits: &[u8],
    ) -> DFDLResult<()> {
        let total = pad_count.saturating_add(digits.len());
        let get_digit = |i: usize| -> u8 {
            if i < pad_count {
                pad_nibble
            } else {
                digits.get(i.saturating_sub(pad_count)).copied().unwrap_or(0)
            }
        };
        let mut idx = 0usize;
        if !total.is_multiple_of(2) {
            self.writer.write_bits(u64::from(get_digit(0) & 0x0F), 4)?;
            idx = 1;
        }
        while idx < total {
            let high = get_digit(idx);
            let low = get_digit(idx.saturating_add(1));
            let byte = (high << 4) | (low & 0x0F);
            self.writer.write_bits(u64::from(byte), 8)?;
            idx = idx.saturating_add(2);
        }
        Ok(())
    }
}

/// Stack-allocated BCD/packed calendar digit buffer avoiding heap `Vec` for common <= 32-digit widths.
enum CalendarDigits {
    Inline { buf: [u8; 32], len: usize },
    Heap(Vec<u8>),
}

impl CalendarDigits {
    fn from_inline6(digits: [u8; 6]) -> Self {
        let mut buf = [0u8; 32];
        if let Some(dst) = buf.get_mut(..6) {
            dst.copy_from_slice(&digits);
        }
        Self::Inline { buf, len: 6 }
    }

    fn try_from_ascii(digits: &str) -> DFDLResult<Self> {
        if digits.len() <= 32 {
            let mut buf = [0u8; 32];
            for (idx, b) in digits.bytes().enumerate() {
                if let Some(slot) = buf.get_mut(idx) {
                    *slot = b.saturating_sub(b'0');
                }
            }
            return Ok(Self::Inline {
                buf,
                len: digits.len(),
            });
        }
        let mut out = Vec::with_capacity(digits.len());
        for b in digits.bytes() {
            crate::util::try_push(&mut out, b.saturating_sub(b'0'))?;
        }
        Ok(Self::Heap(out))
    }

    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline { buf, len } => buf.get(..*len).unwrap_or(&[]),
            Self::Heap(v) => v.as_slice(),
        }
    }

    fn try_push(&mut self, b: u8) -> DFDLResult<()> {
        match self {
            Self::Inline { buf, len } => {
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = b;
                    *len = len.saturating_add(1);
                    return Ok(());
                }
                let mut v = Vec::with_capacity(64);
                for &sb in buf.iter() {
                    crate::util::try_push(&mut v, sb)?;
                }
                crate::util::try_push(&mut v, b)?;
                *self = Self::Heap(v);
                Ok(())
            }
            Self::Heap(v) => crate::util::try_push(v, b),
        }
    }
}

impl<'a> UnparserEngine<'a> {
    fn collect_binary_calendar_digits(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        props: &ResolvedProperties,
    ) -> DFDLResult<CalendarDigits> {
        if props.calendar_pattern_kind_explicit()
            && props.calendar_pattern_str().is_none_or(str::is_empty)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        let cal_rep = props.binary_calendar_rep();
        if let Some(p) = props.calendar_pattern_str() {
            if !p.is_empty()
                && matches!(
                    cal_rep,
                    crate::schema::ir::BinaryCalendarRep::Packed
                        | crate::schema::ir::BinaryCalendarRep::Bcd
                        | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
                )
            {
                let rep_name = match cal_rep {
                    crate::schema::ir::BinaryCalendarRep::Packed => "packed",
                    crate::schema::ir::BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                    _ => "bcd",
                };
                let cal_st = match val {
                    DfdlValue::Date(_) => crate::infoset::DfdlSimpleType::Date,
                    DfdlValue::Time(_) => crate::infoset::DfdlSimpleType::Time,
                    _ => crate::infoset::DfdlSimpleType::DateTime,
                };
                // Reuse the compile-time CompiledCalendarPattern when present to avoid
                // re-parsing the pattern through Pest on every binary calendar field.
                if let Some(compiled) = props.compiled_calendar_pattern().filter(|c| c.raw == p) {
                    compiled.validate_binary_tokens(cal_st, rep_name)?;
                    compiled.validate_for_type(cal_st)?;
                } else {
                    crate::expr::properties::validate_binary_calendar_pattern(p, cal_st, rep_name)?;
                }
            }
        }
        let implicit_pat = match val {
            DfdlValue::Date(_) => "yyyyMMdd",
            DfdlValue::Time(_) => "HHmmss",
            _ => "yyyyMMddHHmmss",
        };
        let pat = match props.calendar_pattern_str() {
            Some(p) if !p.is_empty() => p,
            _ => implicit_pat,
        };
        let lang_ref = self.eval_calendar_prop_opt(
            props.calendar_language_prop(),
            &props.in_scope_namespaces,
        )?;
        if let Some(ref lang) = lang_ref {
            if lang != "en" {
                crate::kernel::shared::calendar::validate_calendar_language_syntax(lang)?;
            }
        }
        let tz_ref = self.eval_calendar_prop_opt(
            props.calendar_time_zone_prop(),
            &props.in_scope_namespaces,
        )?;
        // Fast-path: When effective pattern is standard "HHmmss" or "hhmmss" with no non-UTC timezone override,
        // extract the 6 digits of unzoned "HH:MM:SS" directly into stack storage without heap allocation.
        let s_trimmed = s_val.trim();
        if matches!(pat, "HHmmss" | "hhmmss")
            && tz_ref.as_deref().is_none_or(|t| t.is_empty() || t == "UTC")
            && !s_trimmed.starts_with("24:")
        {
            if let [h1, h2, b':', m1, m2, b':', s1, s2] = *s_trimmed.as_bytes() {
                let digits = [h1, h2, m1, m2, s1, s2];
                if !digits.iter().all(u8::is_ascii_digit) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                let hh = h1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(h2.saturating_sub(b'0'));
                let mm = m1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(m2.saturating_sub(b'0'));
                let ss = s1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(s2.saturating_sub(b'0'));
                if hh >= 24 || mm >= 60 || ss >= 60 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                let (d0, d1) = if pat == "hhmmss" {
                    let h12 = match hh.checked_rem(12) {
                        Some(0) | None => 12u8,
                        Some(v) => v,
                    };
                    (h12 / 10, h12 % 10)
                } else {
                    (h1.saturating_sub(b'0'), h2.saturating_sub(b'0'))
                };
                return Ok(CalendarDigits::from_inline6([
                    d0,
                    d1,
                    m1.saturating_sub(b'0'),
                    m2.saturating_sub(b'0'),
                    s1.saturating_sub(b'0'),
                    s2.saturating_sub(b'0'),
                ]));
            }
        }
        let compiled_pat = props
            .calendar_pattern_str()
            .filter(|p| !p.is_empty())
            .and_then(|_| props.compiled_calendar_pattern());
        let formatted = crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
            s_val,
            pat,
            compiled_pat,
            lang_ref.as_deref(),
            tz_ref.as_deref(),
            props.calendar_first_day_of_week(),
            props.calendar_days_in_first_week(),
            props.calendar_observe_dst(),
        )?;
        if formatted.is_empty() || !formatted.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Binary calendar formatted value '{}' contains non-digit characters",
                    formatted
                ),
            ));
        }
        CalendarDigits::try_from_ascii(&formatted)
    }

    pub(crate) fn unparse_binary_calendar_val(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if props.length_units == crate::schema::ir::LengthUnits::Characters
            && matches!(
                props.length_kind,
                crate::schema::ir::LengthKind::Explicit | crate::schema::ir::LengthKind::Prefixed
            )
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed for binary calendar",
            ));
        }
        let cal_rep = props.binary_calendar_rep();
        let explicit_len_opt = self.resolve_explicit_length(props)?;
        let runtime_or_prefixed_len = props.length_kind == crate::schema::ir::LengthKind::Prefixed
            || props.length_prop.as_ref().is_some_and(|p| p.is_expression());
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Unparse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let rt_len_prefix = if runtime_or_prefixed_len {
            "Unparse Error"
        } else {
            "Schema Definition Error"
        };
        if props.length_kind == crate::schema::ir::LengthKind::Pattern {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: lengthKind=\"pattern\" is not allowed for binary calendar",
            ));
        }
        if matches!(
            cal_rep,
            crate::schema::ir::BinaryCalendarRep::Packed
                | crate::schema::ir::BinaryCalendarRep::Bcd
                | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
        ) {
            if !props.calendar_pattern_kind_explicit() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: calendarPatternKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
            if props.length_kind == crate::schema::ir::LengthKind::Implicit
                && explicit_len_opt.is_none()
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: lengthKind=\"implicit\" is not supported for binaryCalendarRep=\"{:?}\"",
                        cal_rep
                    ),
                ));
            }
        }
        let requested_nibbles = if let Some(len) = explicit_len_opt {
            if matches!(
                cal_rep,
                crate::schema::ir::BinaryCalendarRep::Packed
                    | crate::schema::ir::BinaryCalendarRep::Bcd
                    | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
            ) {
                if len == 0 {
                    return Err(DFDLError::new(
                        rt_len_err_kind,
                        &alloc::format!(
                            "{}: packed/BCD calendar explicit length must be non-zero",
                            rt_len_prefix
                        ),
                    ));
                }
                match props.length_units {
                    crate::schema::ir::LengthUnits::Bits => {
                        if cal_rep == crate::schema::ir::BinaryCalendarRep::Packed && len < 8 {
                            return Err(DFDLError::new(
                                rt_len_err_kind,
                                &alloc::format!(
                                    "{}: Packed binary calendar length ({} bits) must be at least 8 bits",
                                    rt_len_prefix, len
                                ),
                            ));
                        }
                        if !len.is_multiple_of(4) {
                            return Err(DFDLError::new(
                                rt_len_err_kind,
                                &alloc::format!(
                                    "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                                    rt_len_prefix, len
                                ),
                            ));
                        }
                        Some(len / 4)
                    }
                    _ => Some(len.saturating_mul(2)),
                }
            } else {
                None
            }
        } else {
            None
        };

        match cal_rep {
            crate::schema::ir::BinaryCalendarRep::Bcd
            | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed => {
                let digits_buf = self.collect_binary_calendar_digits(val, s_val, props)?;
                let digits = digits_buf.as_slice();
                let is_ibm4690 =
                    cal_rep == crate::schema::ir::BinaryCalendarRep::Ibm4690Packed;
                let pad_nibble: u8 = if is_ibm4690 { 0x0F } else { 0x00 };
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Binary calendar digit count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, pad_nibble, digits)
            }
            crate::schema::ir::BinaryCalendarRep::Packed => {
                let (p_nib, _n_nib, _u_nib, z_nib) =
                    crate::util::parse_packed_sign_codes(props.binary_packed_sign_codes())?
                        .unwrap_or((0x0C, 0x0D, 0x0F, 0x0C));
                let mut raw_digits = self.collect_binary_calendar_digits(val, s_val, props)?;
                let sign_nibble = if raw_digits.as_slice().iter().all(|&d| d == 0) {
                    z_nib
                } else {
                    p_nib
                };
                raw_digits.try_push(sign_nibble)?;
                let digits: &[u8] = raw_digits.as_slice();
                let digits = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() == req_nibs.saturating_add(1) && digits.first() == Some(&0) {
                        digits.get(1..).unwrap_or(digits)
                    } else {
                        digits
                    }
                } else if digits.len() > 2
                    && digits.first() == Some(&0)
                    && !digits.len().is_multiple_of(2)
                {
                    digits.get(1..).unwrap_or(digits)
                } else {
                    digits
                };
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Packed calendar nibble count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, 0x00, digits)
            }
            crate::schema::ir::BinaryCalendarRep::BinarySeconds
            | crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds => {
                let is_sec =
                    cal_rep == crate::schema::ir::BinaryCalendarRep::BinarySeconds;
                if !matches!(val, DfdlValue::DateTime(_)) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: {:?} is only allowed for xs:dateTime",
                            cal_rep
                        ),
                    ));
                }
                if matches!(
                    props.length_kind,
                    crate::schema::ir::LengthKind::Delimited
                        | crate::schema::ir::LengthKind::EndOfParent
                        | crate::schema::ir::LengthKind::Pattern
                ) {
                    let lk_name = match props.length_kind {
                        crate::schema::ir::LengthKind::Delimited => "delimited",
                        crate::schema::ir::LengthKind::EndOfParent => "endOfParent",
                        _ => "pattern",
                    };
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: lengthKind=\"{}\" is not allowed with binarySeconds/binaryMilliseconds",
                            lk_name
                        ),
                    ));
                }
                let expected_bits = if is_sec { 32usize } else { 64usize };
                if let Some(len) = explicit_len_opt {
                    let bits = match props.length_units {
                        crate::schema::ir::LengthUnits::Bits => len,
                        _ => len.saturating_mul(8),
                    };
                    if bits != expected_bits {
                        return Err(DFDLError::new(
                            rt_len_err_kind,
                            &alloc::format!(
                                "{}: {:?} requires exact length of {} bits, got {} bits",
                                rt_len_prefix, cal_rep, expected_bits, bits
                            ),
                        ));
                    }
                }
                let byte_len = if is_sec { 4usize } else { 8usize };
                let epoch_str = props
                    .binary_calendar_epoch()
                    .unwrap_or("1970-01-01T00:00:00+00:00");
                let (epoch_wall_ms, epoch_tz) =
                    crate::kernel::shared::calendar::parse_xs_date_time_wall_ms(epoch_str)
                        .map_err(|e| DFDLError::new(DFDLErrorKind::SchemaDefinition, e.message.as_str()))?;
                let epoch_off = if epoch_tz.is_empty() {
                    0
                } else {
                    crate::kernel::shared::calendar::parse_tz_offset_minutes(epoch_tz).ok_or_else(
                        || {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                                    epoch_tz
                                ),
                            )
                        },
                    )?
                };
                let (val_wall_ms, val_tz) =
                    crate::kernel::shared::calendar::parse_xs_date_time_wall_ms(s_val.trim())
                        .map_err(|e| DFDLError::new(DFDLErrorKind::Unparse, e.message.as_str()))?;
                let val_off = if val_tz.is_empty() {
                    0
                } else {
                    crate::kernel::shared::calendar::parse_tz_offset_minutes(val_tz).ok_or_else(
                        || {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Invalid timezone '{}' in binary calendar value",
                                    val_tz
                                ),
                            )
                        },
                    )?
                };
                let epoch_utc_ms = if epoch_tz == val_tz {
                    epoch_wall_ms
                } else {
                    epoch_wall_ms
                        .checked_sub(i64::from(epoch_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: binary calendar epoch timestamp overflow",
                            )
                        })?
                };
                let val_utc_ms = if epoch_tz == val_tz {
                    val_wall_ms
                } else {
                    val_wall_ms
                        .checked_sub(i64::from(val_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: binary calendar timestamp overflow",
                            )
                        })?
                };
                let diff_ms = val_utc_ms.checked_sub(epoch_utc_ms).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: binary calendar difference exceeds 64-bit range",
                    )
                })?;
                let raw_val = if is_sec {
                    let secs = diff_ms.div_euclid(1000);
                    if i32::try_from(secs).is_err() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: binarySeconds value {} overflows signed 32-bit integer range",
                                secs
                            ),
                        ));
                    }
                    secs
                } else {
                    diff_ms
                };
                let eff_bo = self.eff_byte_order(props);
                let is_be = eff_bo == ByteOrder::BigEndian;
                let mut stack_buf = [0u8; 8];
                let out_len = byte_len.min(8);
                if is_be {
                    let bytes = raw_val.to_be_bytes();
                    let src_start = 8usize.saturating_sub(out_len);
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(src_start..))
                    {
                        dst.copy_from_slice(src);
                    }
                } else {
                    let bytes = raw_val.to_le_bytes();
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(..out_len))
                    {
                        dst.copy_from_slice(src);
                    }
                }
                if let Some(slice) = stack_buf.get(..out_len) {
                    if self.writer.is_byte_aligned() {
                        self.writer.write_bytes(slice)?;
                    } else {
                        for &byte in slice {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Writes packed/BCD bytes with exact 4-bit nibble or 8-bit byte framing and overflow validation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_nibble_packed_bytes(
        &mut self,
        bytes: &[u8],
        requested_bits_opt: Option<usize>,
        min_bits: usize,
        pad_byte: u8,
        high_pad_nibble: u8,
        rep_label: &str,
        len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<()> {
        let Some(bits) = requested_bits_opt else {
            return self.writer.write_bytes(bytes);
        };
        if bits < min_bits || !bits.is_multiple_of(4) {
            let err_prefix = if len_err_kind == DFDLErrorKind::Unparse {
                "Unparse Error"
            } else {
                "Schema Definition Error"
            };
            return Err(DFDLError::new(
                len_err_kind,
                &alloc::format!(
                    "{}: Length {} bits invalid for {} (minimum {} bits, multiple of 4)",
                    err_prefix, bits, rep_label, min_bits
                ),
            ));
        }
        let rem8 = bits.checked_rem(8).unwrap_or(0);
        if rem8 == 0 {
            let target_bytes = bits.checked_div(8).unwrap_or(0);
            if bytes.len() > target_bytes {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: {} byte length ({}) exceeds explicit length ({} bytes)",
                        rep_label, bytes.len(), target_bytes
                    ),
                ));
            }
            let pad = target_bytes.saturating_sub(bytes.len());
            for _ in 0..pad {
                self.writer.write_bits(u64::from(pad_byte), 8)?;
            }
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
            return Ok(());
        }

        // Odd nibble width (8k + 4 bits): compute exact active nibble slice skipping any synthetic high pad nibble.
        let target_nibbles = bits.checked_div(4).unwrap_or(0);
        let first_hi = bytes.first().copied().unwrap_or(0) >> 4;
        let has_synth_pad = !bytes.is_empty() && first_hi == (high_pad_nibble & 0x0F);
        let active_nibbles = bytes
            .len()
            .saturating_mul(2)
            .saturating_sub(usize::from(has_synth_pad));
        if active_nibbles > target_nibbles {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: {} nibble length ({}) exceeds explicit length ({} bits)",
                    rep_label, active_nibbles, bits
                ),
            ));
        }
        let pad_nibbles = target_nibbles.saturating_sub(active_nibbles);
        for _ in 0..pad_nibbles {
            self.writer.write_bits(u64::from(high_pad_nibble & 0x0F), 4)?;
        }
        if has_synth_pad {
            if let Some((&first, rest)) = bytes.split_first() {
                self.writer.write_bits(u64::from(first & 0x0F), 4)?;
                for &b in rest {
                    self.writer.write_bits(u64::from(b), 8)?;
                }
            }
        } else {
            for &b in bytes {
                self.writer.write_bits(u64::from(b), 8)?;
            }
        }
        Ok(())
    }
}

/// Extracts `(is_negative, scaled_digits)` for Packed, IBM4690, and BCD unparsing without `f64`.
fn val_to_scaled_decimal_parts(
    val: &DfdlValue,
    virtual_point: i32,
    rep_label: &str,
) -> DFDLResult<(bool, alloc::string::String)> {
    match val {
        DfdlValue::Int(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Long(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Short(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::Byte(v) => Ok((*v < 0, alloc::format!("{}", v.unsigned_abs()))),
        DfdlValue::UnsignedInt(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedLong(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedShort(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::UnsignedByte(v) => Ok((false, alloc::format!("{}", v))),
        DfdlValue::Decimal(s) | DfdlValue::String(s) => {
            crate::util::scale_decimal_string_exact(s, virtual_point)
        }
        _ => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Cannot unparse {:?} as {}", val, rep_label),
        )),
    }
}

/// Converts scaled integer digits `(is_neg, digits)` into two's-complement bytes, checking overflow.
pub(crate) fn decimal_digits_to_twos_complement_bytes(
    is_neg: bool,
    digits: &str,
    num_bytes: Option<usize>,
    signed: bool,
    is_be: bool,
) -> DFDLResult<Vec<u8>> {
    if !signed && is_neg && digits != "0" {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Negative xs:decimal cannot be unparsed when decimalSigned='no'",
        ));
    }
    let mut scaled_digits = Vec::<u8>::with_capacity(digits.len());
    for b in digits.bytes() {
        scaled_digits.push(b.saturating_sub(b'0'));
    }

    // Repeatedly divide decimal digit array by 256 to collect little-endian base-256 bytes.
    let mut le_bytes = Vec::<u8>::new();
    let mut work = scaled_digits;
    while work.iter().any(|&d| d != 0) {
        let mut rem: u16 = 0;
        let mut next = Vec::with_capacity(work.len());
        let mut started = false;
        for d in work {
            let cur = rem.saturating_mul(10).saturating_add(u16::from(d));
            let q = (cur / 256) as u8;
            rem = cur % 256;
            if q != 0 || started {
                started = true;
                next.push(q);
            }
        }
        le_bytes.push(rem as u8);
        work = next;
    }
    if le_bytes.is_empty() {
        le_bytes.push(0);
    }

    let mut be_bytes = le_bytes;
    be_bytes.reverse();

    if is_neg && be_bytes.iter().any(|&b| b != 0) {
        if (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0 {
            let is_min_pow2 = be_bytes.first().copied() == Some(0x80)
                && be_bytes.iter().skip(1).all(|&b| b == 0);
            if !is_min_pow2 {
                be_bytes.insert(0, 0);
            }
        }
        for b in &mut be_bytes {
            *b = !*b;
        }
        let mut carry = 1u16;
        for b in be_bytes.iter_mut().rev() {
            let sum = u16::from(*b).saturating_add(carry);
            *b = sum as u8;
            carry = sum >> 8;
        }
    } else if !is_neg
        && signed
        && (be_bytes.first().copied().unwrap_or(0) & 0x80) != 0
    {
        be_bytes.insert(0, 0);
    }

    if let Some(target_len) = num_bytes {
        let fill_byte = if is_neg { 0xFF } else { 0x00 };
        if be_bytes.len() < target_len {
            let pad = target_len.saturating_sub(be_bytes.len());
            let mut out = alloc::vec![fill_byte; pad];
            out.extend_from_slice(&be_bytes);
            be_bytes = out;
        } else if be_bytes.len() > target_len {
            let drop = be_bytes.len().saturating_sub(target_len);
            let dropped = be_bytes.get(..drop).unwrap_or(&[]);
            let kept_msb = be_bytes.get(drop).copied().unwrap_or(0);
            let fits = if signed && is_neg {
                dropped.iter().all(|&b| b == 0xFF) && (kept_msb & 0x80) != 0
            } else if signed {
                dropped.iter().all(|&b| b == 0x00) && (kept_msb & 0x80) == 0
            } else {
                dropped.iter().all(|&b| b == 0x00)
            };
            if !fits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Decimal value '{}' overflows {} bytes",
                        digits, target_len
                    ),
                ));
            }
            be_bytes = be_bytes.get(drop..).unwrap_or(&[]).to_vec();
        }
    }

    if !is_be {
        be_bytes.reverse();
    }
    Ok(be_bytes)
}
