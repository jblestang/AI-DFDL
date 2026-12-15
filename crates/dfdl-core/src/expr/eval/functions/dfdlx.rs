//! DFDL extension functions (`http://www.ogf.org/dfdl/dfdl-1.0/extensions` and `daf:`).
//!
//! Normative reference: [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/).

extern crate alloc;
use alloc::format;

use super::shared::eval_round_half_to_even;
use super::FnCallCtx;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Returns the inclusive `(min_args, max_args)` arity bounds for `dfdlx:*` / `daf:*` functions.
#[must_use]
pub(super) fn arity(local: &str) -> Option<(usize, usize)> {
    match local {
        "currentPosition" => Some((0, 1)),
        "bitNot" | "doubleFromRawLong" | "doubleToRawLong" => Some((1, 1)),
        "trace" | "roundHalfToEven" => Some((1, 2)),
        "lookAhead" | "bitAnd" | "bitOr" | "bitXor" | "leftShift" | "rightShift" => Some((2, 2)),
        _ => None,
    }
}

/// Evaluates a function in the `dfdlx:` or legacy `daf:` extension namespace.
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "bitAnd" => {
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitAnd")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitAnd")?;
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitAnd must match in signedness",
                    ));
                }
                let res = v1 & v2;
                Ok(if signed1 {
                    DfdlValue::Long(res as i64)
                } else {
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitOr" => {
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitOr")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitOr")?;
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitOr must match in signedness",
                    ));
                }
                let res = v1 | v2;
                Ok(if signed1 {
                    DfdlValue::Long(res as i64)
                } else {
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitXor" => {
                let (v1, signed1) = validate_bitwise_operand(get_checked(args, 0)?, "bitXor")?;
                let (v2, signed2) = validate_bitwise_operand(get_checked(args, 1)?, "bitXor")?;
                if signed1 != signed2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Arguments to dfdlx:bitXor must match in signedness",
                    ));
                }
                let res = v1 ^ v2;
                Ok(if signed1 {
                    DfdlValue::Long(res as i64)
                } else {
                    DfdlValue::UnsignedLong(res)
                })
            }
            "bitNot" => {
                // Keep the operand's width so unsigned subtypes stay within range.
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "bitNot")?;
                Ok(match arg {
                    DfdlValue::Byte(n) => DfdlValue::Byte(!*n),
                    DfdlValue::Short(n) => DfdlValue::Short(!*n),
                    DfdlValue::Int(n) => DfdlValue::Int(!*n),
                    DfdlValue::Long(n) => DfdlValue::Long(!*n),
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(!*n),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(!*n),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(!*n),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(!*n),
                    other => other.clone(),
                })
            }
            "leftShift" => {
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "leftShift")?;
                let count = value_to_i64(get_checked(args, 1)?);
                let bit_width: i64 = match arg {
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                    _ => 64,
                };
                if count < 0 || count >= bit_width {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                            bit_width.saturating_sub(1),
                            bit_width,
                            count
                        ),
                    ));
                }
                let c = count as u32;
                Ok(match arg {
                    DfdlValue::Byte(n) => DfdlValue::Byte(((*n as u8).wrapping_shl(c)) as i8),
                    DfdlValue::Short(n) => DfdlValue::Short(((*n as u16).wrapping_shl(c)) as i16),
                    DfdlValue::Int(n) => DfdlValue::Int(((*n as u32).wrapping_shl(c)) as i32),
                    DfdlValue::Long(n) => DfdlValue::Long(((*n as u64).wrapping_shl(c)) as i64),
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(n.wrapping_shl(c)),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(n.wrapping_shl(c)),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(n.wrapping_shl(c)),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n.wrapping_shl(c)),
                    other => other.clone(),
                })
            }
            "rightShift" => {
                let arg = get_checked(args, 0)?;
                validate_bitwise_operand(arg, "rightShift")?;
                let count = value_to_i64(get_checked(args, 1)?);
                let bit_width: i64 = match arg {
                    DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                    DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                    DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                    _ => 64,
                };
                if count < 0 || count >= bit_width {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                            bit_width.saturating_sub(1),
                            bit_width,
                            count
                        ),
                    ));
                }
                let c = count as u32;
                Ok(match arg {
                    DfdlValue::Byte(n) => DfdlValue::Byte(n.wrapping_shr(c)),
                    DfdlValue::Short(n) => DfdlValue::Short(n.wrapping_shr(c)),
                    DfdlValue::Int(n) => DfdlValue::Int(n.wrapping_shr(c)),
                    DfdlValue::Long(n) => DfdlValue::Long(n.wrapping_shr(c)),
                    DfdlValue::UnsignedByte(n) => DfdlValue::UnsignedByte(n.wrapping_shr(c)),
                    DfdlValue::UnsignedShort(n) => DfdlValue::UnsignedShort(n.wrapping_shr(c)),
                    DfdlValue::UnsignedInt(n) => DfdlValue::UnsignedInt(n.wrapping_shr(c)),
                    DfdlValue::UnsignedLong(n) => DfdlValue::UnsignedLong(n.wrapping_shr(c)),
                    other => other.clone(),
                })
            }
            "lookAhead" => {
                let offset = if let Ok(offset_val) = get_checked(args, 0) {
                    if let Some(n) = offset_val.as_i128() {
                        if n < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &format!(
                                    "Schema Definition Error: out of range for xs:unsignedInt: {}",
                                    n
                                ),
                            ));
                        }
                        n as usize
                    } else {
                        0
                    }
                } else {
                    0
                };
                let bitsize = if let Ok(bitsize_val) = get_checked(args, 1) {
                    if let Some(n) = bitsize_val.as_i128() {
                        if n < 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &format!(
                                    "Schema Definition Error: out of range for xs:unsignedInt: {}",
                                    n
                                ),
                            ));
                        }
                        n as usize
                    } else {
                        0
                    }
                } else {
                    0
                };
                let total_dist = offset.saturating_add(bitsize);
                if total_dist > 512 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: Look-ahead distance of {} bits exceeds implementation defined limit of 512 bits",
                            total_dist
                        ),
                    ));
                }
                if let Some(la_fn) = ctx.lookahead_fn {
                    let val = la_fn(offset, bitsize)?;
                    if val <= (u64::MAX as u128) {
                        Ok(DfdlValue::UnsignedLong(val as u64))
                    } else {
                        Ok(DfdlValue::Decimal(format!("{}", val)))
                    }
                } else {
                    Ok(DfdlValue::Long(0))
                }
            }
            "currentPosition" => {
                if let (Some(bit_pos), Some(unit_arg)) = (ctx.current_bit_pos, args.first()) {
                    let unit = format!("{}", unit_arg);
                    match unit.as_str() {
                        "bits" => Ok(DfdlValue::Long(bit_pos.saturating_add(1) as i64)),
                        "bytes" => Ok(DfdlValue::Long((bit_pos >> 3).saturating_add(1) as i64)),
                        _ => Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: Invalid unit '{}' for dfdlx:currentPosition (expected 'bits' or 'bytes')",
                                unit
                            ),
                        )),
                    }
                } else {
                    Ok(DfdlValue::Long(0))
                }
            }
            "doubleFromRawLong" => {
                let arg = get_checked(args, 0)?;
                let raw = arg.as_i128().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:doubleFromRawLong requires an integer argument",
                    )
                })?;
                Ok(DfdlValue::Double(f64::from_bits((raw as i64) as u64)))
            }
            "doubleToRawLong" => {
                let arg = get_checked(args, 0)?;
                if !arg.simple_type().is_numeric() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:doubleToRawLong requires a numeric argument",
                    ));
                }
                Ok(DfdlValue::Long(value_to_f64(arg).to_bits() as i64))
            }
            "roundHalfToEven" => eval_round_half_to_even(args),
            "trace" => Ok(get_checked(args, 0)?.clone()),
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    inner().transpose()
}
