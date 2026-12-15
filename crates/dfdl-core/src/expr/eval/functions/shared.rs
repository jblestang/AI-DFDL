//! Shared implementation helpers reused across multiple built-in function namespaces.
//!
//! Normative reference: [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223), [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224), [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::expr::eval::helpers::*;
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// Resolves the 0-argument context element's string value for `fn:string()` / `fn:string-length()`.
pub(super) fn resolve_zero_arg_context_str(ctx: &ExprContext<'_>) -> DFDLResult<String> {
    if let Some(el) = ctx.find_element_with_context(ctx.current_path, ctx.occurs_index) {
        return Ok(match &el.state {
            crate::infoset::state::ElementState::Value(v) => format!("{}", v),
            _ => String::new(),
        });
    }
    Err(DFDLError::new_static(
        DFDLErrorKind::ExpressionError,
        "Expression Evaluation Error: 0-argument string function has no context item",
    ))
}

macro_rules! cast_to_int {
    ($arg:expr, $type_name:expr, $target_type:ty, $variant:ident, $proc_kind:expr, $proc_pfx:expr, $is_dfdl_ns:expr) => {{
        let err = |v: &DfdlValue| {
            DFDLError::new(
                $proc_kind,
                &alloc::format!(
                    "{}: Cannot convert '{}' to xs:{} (value {} out of range for {})",
                    $proc_pfx, v, $type_name, v, $type_name
                ),
            )
            .with_code(crate::error::DFDLErrorCode::ValueOutOfRange)
        };
        let err_type = |v: &DfdlValue| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Cannot convert '{}' to xs:{}",
                    v, $type_name
                ),
            )
            .with_code(crate::error::DFDLErrorCode::ConversionFailed)
        };
        let err_str = |s: &str| {
            DFDLError::new(
                $proc_kind,
                &alloc::format!(
                    "{}: expression evaluation error: Cannot convert '{}' from String to Long (not a valid xs:long, out of range, cannot convert to xs:{})",
                    $proc_pfx, s, $type_name
                ),
            )
            .with_code(crate::error::DFDLErrorCode::ConversionFailed)
        };
        let res: $target_type = match $arg {
            DfdlValue::Int(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Long(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Short(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Byte(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedLong(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedInt(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedShort(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::UnsignedByte(n) => (*n).try_into().map_err(|_| err($arg))?,
            DfdlValue::Float(f) => {
                if !f.is_finite() {
                    return Err(DFDLError::new(
                        $proc_kind,
                        &alloc::format!(
                            "{}: Cannot convert '{}' from float to xs:{} (out of range)",
                            $proc_pfx, f, $type_name
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ValueOutOfRange));
                }
                let f64_val = *f as f64;
                let trunc = if f64_val >= 0.0 {
                    xpath_floor_f64(f64_val)
                } else {
                    xpath_ceil_f64(f64_val)
                };
                let max_limit = <$target_type>::MAX as f64;
                let out_of_upper = if core::mem::size_of::<$target_type>() == 8 {
                    trunc >= max_limit
                } else {
                    trunc > max_limit
                };
                if trunc < (<$target_type>::MIN as f64) || out_of_upper {
                    return Err(err($arg));
                }
                trunc as $target_type
            }
            DfdlValue::Double(f) => {
                if !f.is_finite() {
                    return Err(DFDLError::new(
                        $proc_kind,
                        &alloc::format!(
                            "{}: Cannot convert '{}' from double to xs:{} (out of range)",
                            $proc_pfx, f, $type_name
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ValueOutOfRange));
                }
                let trunc = if *f >= 0.0 {
                    xpath_floor_f64(*f)
                } else {
                    xpath_ceil_f64(*f)
                };
                let max_limit = <$target_type>::MAX as f64;
                let out_of_upper = if core::mem::size_of::<$target_type>() == 8 {
                    trunc >= max_limit
                } else {
                    trunc > max_limit
                };
                if trunc < (<$target_type>::MIN as f64) || out_of_upper {
                    return Err(err($arg));
                }
                trunc as $target_type
            }
            DfdlValue::Boolean(b) => {
                let v: i32 = if *b { 1 } else { 0 };
                v.try_into().map_err(|_| err($arg))?
            }
            DfdlValue::String(s) => {
                let trimmed = s.trim();
                if $is_dfdl_ns {
                    if let Some(hex) = trimmed.strip_prefix('x') {
                        let max_hex = core::mem::size_of::<$target_type>().saturating_mul(2);
                        let err_type_str = if $type_name == "unsignedLong" {
                            "unsignedLong"
                        } else {
                            "long"
                        };
                        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(DFDLError::new(
                                $proc_kind,
                                &alloc::format!(
                                    "{}: Cannot convert to type {}: For input string: \"{}\"",
                                    $proc_pfx, err_type_str, hex
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed));
                        }
                        if hex.len() > max_hex {
                            return Err(DFDLError::new(
                                $proc_kind,
                                &alloc::format!(
                                    "{}: dfdl:{}: '{}' violates maximum hex digits ({})",
                                    $proc_pfx, $type_name, trimmed, max_hex
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::MaxHexDigitsExceeded));
                        }
                        let uval = u64::from_str_radix(hex, 16).map_err(|_| {
                            DFDLError::new(
                                $proc_kind,
                                &alloc::format!(
                                    "{}: Cannot convert to type {}: For input string: \"{}\"",
                                    $proc_pfx, err_type_str, hex
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        uval.try_into().map_err(|_| {
                            DFDLError::new(
                                $proc_kind,
                                &alloc::format!(
                                    "{}: Value {} is out of range for {} (Cannot convert to type {}: For input string: \"{}\")",
                                    $proc_pfx, uval, $type_name, err_type_str, hex
                                ),
                            )
                            .with_code(crate::error::DFDLErrorCode::ValueOutOfRange)
                        })?
                    } else {
                        trimmed.parse::<$target_type>().map_err(|_| err_str(s))?
                    }
                } else {
                    trimmed.parse::<$target_type>().map_err(|_| err_str(s))?
                }
            }
            DfdlValue::Decimal(s) => {
                let trimmed = s.trim();
                let out_of_range = || {
                    DFDLError::new(
                        $proc_kind,
                        &alloc::format!(
                            "{}: Value '{}' is out of range for type {}",
                            $proc_pfx,
                            trimmed,
                            $type_name
                        ),
                    )
                    .with_code(crate::error::DFDLErrorCode::ValueOutOfRange)
                };
                if !trimmed.contains(['e', 'E']) {
                    if let Some((neg, int_part, _frac_part)) = parse_decimal_lexical(trimmed) {
                        let digits = int_part.trim_start_matches('0');
                        let norm = if digits.is_empty() {
                            String::from("0")
                        } else if neg {
                            alloc::format!("-{}", digits)
                        } else {
                            String::from(digits)
                        };
                        if let Ok(v) = norm.parse::<$target_type>() {
                            v
                        } else {
                            return Err(out_of_range());
                        }
                    } else {
                        return Err(err_str(s));
                    }
                } else if let Ok(f) = trimmed.parse::<f64>() {
                    let trunc = if f >= 0.0 {
                        xpath_floor_f64(f)
                    } else {
                        xpath_ceil_f64(f)
                    };
                    let max_limit = <$target_type>::MAX as f64;
                    let within_upper = if core::mem::size_of::<$target_type>() == 8 {
                        trunc < max_limit
                    } else {
                        trunc <= max_limit
                    };
                    if f.is_finite()
                        && trunc >= (<$target_type>::MIN as f64)
                        && within_upper
                    {
                        trunc as $target_type
                    } else {
                        return Err(out_of_range());
                    }
                } else {
                    return Err(err_str(s));
                }
            }
            DfdlValue::HexBinary(bytes) if $is_dfdl_ns => {
                let hex_str: alloc::string::String = bytes
                    .iter()
                    .map(|b| alloc::format!("{:02X}", b))
                    .collect();
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:{} received an unrecognized type! 0x{} cannot be cast to dfdl:{}",
                        $type_name, hex_str, $type_name
                    ),
                ));
            }
            _ => return Err(err_type($arg)),
        };
        Ok(DfdlValue::$variant(res))
    }};
}

pub(super) use cast_to_int;

/// Evaluates `xs:hexBinary` (`is_xsd = true`) and `dfdl:hexBinary` (`is_xsd = false`) casts.
pub(super) fn eval_hex_binary_cast(
    arg: &DfdlValue,
    is_xsd: bool,
    proc_kind: DFDLErrorKind,
    proc_pfx: &'static str,
) -> DFDLResult<DfdlValue> {
    if is_xsd && !matches!(arg, DfdlValue::HexBinary(_) | DfdlValue::String(_)) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &format!(
                "Schema Definition Error: xs:hexBinary cannot convert {} to xs:hexBinary",
                arg.simple_type().display_name()
            ),
        ));
    }
    match arg {
        DfdlValue::HexBinary(b) => Ok(DfdlValue::HexBinary(b.clone())),
        DfdlValue::Byte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b as u8])),
        DfdlValue::UnsignedByte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b])),
        DfdlValue::Short(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
        DfdlValue::UnsignedShort(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
        DfdlValue::UnsignedInt(n) => Ok(DfdlValue::HexBinary(n.to_be_bytes().to_vec())),
        DfdlValue::UnsignedLong(n) => Ok(DfdlValue::HexBinary(n.to_be_bytes().to_vec())),
        DfdlValue::Int(_) | DfdlValue::Long(_) => {
            // Signed-width minimal buckets preserve test_wave4_constructors_rounding_and_ebv
            // and TDML parity (Functions.tdml::dfdlHexBinary_constructor_03).
            let v = arg.as_i128().unwrap_or(0);
            let bytes = if (-128..=127).contains(&v) {
                alloc::vec![v as i8 as u8]
            } else if (-32768..=32767).contains(&v) {
                (v as i16).to_be_bytes().to_vec()
            } else if (-2147483648..=2147483647).contains(&v) {
                (v as i32).to_be_bytes().to_vec()
            } else {
                (v as i64).to_be_bytes().to_vec()
            };
            Ok(DfdlValue::HexBinary(bytes))
        }
        DfdlValue::Decimal(s) => {
            if let Ok(n) = s.trim().parse::<i128>() {
                let bytes = if (-128..=127).contains(&n) {
                    alloc::vec![n as i8 as u8]
                } else if (-32768..=32767).contains(&n) {
                    (n as i16).to_be_bytes().to_vec()
                } else if (-2147483648..=2147483647).contains(&n) {
                    (n as i32).to_be_bytes().to_vec()
                } else if (i64::MIN as i128..=i64::MAX as i128).contains(&n) {
                    (n as i64).to_be_bytes().to_vec()
                } else {
                    decimal_int_to_twos_comp_be_bytes(s).ok_or_else(|| {
                        DFDLError::new(
                            proc_kind,
                            &format!("{}: Cannot convert '{}' to hexBinary", proc_pfx, s),
                        )
                        .with_code(crate::error::DFDLErrorCode::ConversionFailed)
                    })?
                };
                return Ok(DfdlValue::HexBinary(bytes));
            }
            let bytes = decimal_int_to_twos_comp_be_bytes(s).ok_or_else(|| {
                DFDLError::new(
                    proc_kind,
                    &format!("{}: Cannot convert '{}' to hexBinary", proc_pfx, s),
                )
                .with_code(crate::error::DFDLErrorCode::ConversionFailed)
            })?;
            Ok(DfdlValue::HexBinary(bytes))
        }
        _ => {
            let s = format!("{}", arg);
            let clean = s.trim();
            if clean.len() % 2 != 0 {
                return Err(DFDLError::new(
                    proc_kind,
                    &format!(
                        "{}: xs:hexBinary string must have an even number of characters: '{}'",
                        proc_pfx, clean
                    ),
                ));
            }
            for ch in clean.chars() {
                if !ch.is_ascii_hexdigit() {
                    return Err(DFDLError::new(
                        proc_kind,
                        &format!(
                            "{}: Hex character must be [0-9a-fA-F], found '{}'",
                            proc_pfx, ch
                        ),
                    ));
                }
            }
            let mut bytes = Vec::new();
            for i in (0..clean.len()).step_by(2) {
                let end = i.saturating_add(2).min(clean.len());
                if let Some(sub) = clean.get(i..end) {
                    let b = u8::from_str_radix(sub, 16).map_err(|_| {
                        DFDLError::new(
                            proc_kind,
                            &format!("{}: Invalid hex byte '{}'", proc_pfx, sub),
                        )
                    })?;
                    bytes.push(b);
                }
            }
            Ok(DfdlValue::HexBinary(bytes))
        }
    }
}

/// Rounds an exact `i128` using XPath `fn:round-half-to-even` at `precision`.
fn round_i128_half_to_even(val: i128, precision: i32) -> i128 {
    if precision >= 0 {
        return val;
    }
    let scale_pow = precision.unsigned_abs();
    if scale_pow >= 39 {
        return 0;
    }
    let factor = 10i128.pow(scale_pow);
    let q = val.checked_div(factor).unwrap_or(0);
    let rem = val.checked_rem(factor).unwrap_or(0);
    let abs_rem = rem.unsigned_abs();
    let half = (factor / 2) as u128;
    let rounded_q = if abs_rem > half || (abs_rem == half && q % 2 != 0) {
        if val >= 0 {
            q.saturating_add(1)
        } else {
            q.saturating_sub(1)
        }
    } else {
        q
    };
    rounded_q.saturating_mul(factor)
}

/// Shared implementation for `fn:round-half-to-even` and `dfdlx:roundHalfToEven`.
pub(super) fn eval_round_half_to_even(args: &[DfdlValue]) -> DFDLResult<DfdlValue> {
    let arg0 = get_checked(args, 0)?;
    if !arg0.simple_type().is_numeric() {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &format!(
                "Schema Definition Error: First argument must be of numeric type but was {}",
                arg0.simple_type().display_name()
            ),
        ));
    }
    let precision: i32 = match args.get(1) {
        None => 0,
        Some(DfdlValue::Byte(n)) => i32::from(*n),
        Some(DfdlValue::Short(n)) => i32::from(*n),
        Some(DfdlValue::Int(n)) => *n,
        Some(DfdlValue::Long(n)) => (*n).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        Some(DfdlValue::UnsignedByte(n)) => i32::from(*n),
        Some(DfdlValue::UnsignedShort(n)) => i32::from(*n),
        Some(DfdlValue::UnsignedInt(n)) => (*n).min(i32::MAX as u32) as i32,
        Some(DfdlValue::UnsignedLong(n)) => (*n).min(i32::MAX as u64) as i32,
        Some(DfdlValue::Decimal(s)) => {
            let trimmed = s.trim();
            let Some((neg, int_part, frac_part)) = parse_decimal_lexical(trimmed) else {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got '{}'",
                        s
                    ),
                ));
            };
            if frac_part.bytes().any(|b| b != b'0') {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got '{}'",
                        s
                    ),
                ));
            }
            let signed = if neg {
                format!("-{}", int_part)
            } else {
                int_part.to_string()
            };
            signed.parse::<i64>().map_or_else(
                |_| if neg { i32::MIN } else { i32::MAX },
                |v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            )
        }
        Some(other) => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &format!(
                    "Schema Definition Error: Precision argument to fn:round-half-to-even must be an integer, got {}",
                    other.simple_type().display_name()
                ),
            ));
        }
    };
    let widen_int = |r: i128| -> DfdlValue {
        if let Ok(v) = i64::try_from(r) {
            DfdlValue::Long(v)
        } else {
            DfdlValue::Decimal(format!("{}", r))
        }
    };
    match arg0 {
        DfdlValue::Float(f) => Ok(DfdlValue::Float(xpath_round_half_to_even_f32(*f, precision))),
        DfdlValue::Decimal(s) => {
            Ok(DfdlValue::Decimal(round_decimal_str_half_to_even_ex(s, precision, false)))
        }
        DfdlValue::Double(f) => {
            Ok(DfdlValue::Double(xpath_round_half_to_even_f64(*f, precision)))
        }
        DfdlValue::Byte(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i8::try_from(r).map_or_else(
                |_| i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int),
                DfdlValue::Byte,
            ))
        }
        DfdlValue::Short(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i16::try_from(r).map_or_else(
                |_| i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int),
                DfdlValue::Short,
            ))
        }
        DfdlValue::Int(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(i32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::Int))
        }
        DfdlValue::Long(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(widen_int(r))
        }
        DfdlValue::UnsignedByte(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u8::try_from(r).map_or_else(
                |_| u32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedInt),
                DfdlValue::UnsignedByte,
            ))
        }
        DfdlValue::UnsignedShort(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u16::try_from(r).map_or_else(
                |_| u32::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedInt),
                DfdlValue::UnsignedShort,
            ))
        }
        DfdlValue::UnsignedInt(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u32::try_from(r).map_or_else(
                |_| u64::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedLong),
                DfdlValue::UnsignedInt,
            ))
        }
        DfdlValue::UnsignedLong(n) => {
            let r = round_i128_half_to_even(i128::from(*n), precision);
            Ok(u64::try_from(r).map_or_else(|_| widen_int(r), DfdlValue::UnsignedLong))
        }
        _ => {
            let num = value_to_f64(arg0);
            Ok(DfdlValue::Double(xpath_round_half_to_even_f64(num, precision)))
        }
    }
}
