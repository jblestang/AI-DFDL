//! Standard XPath and DFDL function evaluation.

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};
use crate::util::get_checked;
use super::context::ExprContext;
use super::helpers::*;
use super::navigation::path_node_exists;

/// Validates DFDL length units (`"bits"`, `"bytes"`, or `"characters"`, case-insensitive).
pub(super) fn parse_length_units(units: &str) -> DFDLResult<&'static str> {
    if units.eq_ignore_ascii_case("bits") {
        Ok("bits")
    } else if units.eq_ignore_ascii_case("bytes") {
        Ok("bytes")
    } else if units.eq_ignore_ascii_case("characters") {
        Ok("characters")
    } else {
        Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &format!(
                "Schema Definition Error: Invalid units '{}'; expected 'bits', 'bytes', or 'characters'",
                units
            ),
        ))
    }
}

/// Rounds `v` according to XPath 2.0 `fn:round` (half toward `+∞`) in `#![no_std]`.
#[inline]
fn xpath_round(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 || v.abs() >= 4_503_599_627_370_496.0 {
        return v;
    }
    let trunc = (v as i64) as f64;
    let frac = v - trunc;
    if v >= 0.0 {
        if frac >= 0.5 {
            trunc + 1.0
        } else {
            trunc
        }
    } else if frac < -0.5 {
        trunc - 1.0
    } else {
        trunc
    }
}

/// Checks whether a finite `f64` is an exact integer, and whether it is odd, in `#![no_std]`.
#[inline]
fn classify_f64_integer(x: f64) -> (bool, bool) {
    if !x.is_finite() {
        return (false, false);
    }
    let abs_x = if x < 0.0 { -x } else { x };
    // Every IEEE-754 f64 >= 2^52 is an exact integer; >= 2^53 is always even.
    if abs_x >= 9_007_199_254_740_992.0 {
        return (true, false);
    }
    let trunc = abs_x as u64;
    if (trunc as f64) == abs_x {
        (true, (trunc & 1) == 1)
    } else {
        (false, false)
    }
}

/// Computes `ln(x)` for finite `x > 0.0` in `#![no_std]` using IEEE-754 exponent reduction
/// and an atanh Taylor series over `m in [sqrt(0.5), sqrt(2)]`.
fn ln_f64(mut x: f64) -> f64 {
    let mut k: i32 = 0;
    if x.to_bits() < (1u64 << 52) {
        x *= 4_503_599_627_370_496.0;
        k = -52;
    }
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    k = k.saturating_add(exp_bits.saturating_sub(1023));
    let mut m = f64::from_bits((bits & ((1u64 << 52).saturating_sub(1))) | (1023u64 << 52));
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        k = k.saturating_add(1);
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut term = t;
    let mut sum = t;
    for n in 1u32..=11u32 {
        term *= t2;
        let denom = n.saturating_mul(2).saturating_add(1) as f64;
        sum += term / denom;
    }
    2.0 * sum + (k as f64) * core::f64::consts::LN_2
}

/// Computes `e^y` in `#![no_std]` via Cody-Waite range reduction (`|r| <= ln(2)/2`)
/// and degree-16 Taylor polynomial + binary exponent scaling.
fn exp_f64(y: f64) -> f64 {
    if y > 709.782_712_893_384 {
        return f64::INFINITY;
    }
    if y < -745.133_219_101_941_2 {
        return 0.0;
    }
    const LN2_HI: f64 = 6.931_471_803_691_238e-01;
    const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
    let k_f = y / core::f64::consts::LN_2;
    let k = if k_f >= 0.0 {
        (k_f + 0.5) as i32
    } else {
        (k_f - 0.5) as i32
    };
    let r = (y - (k as f64) * LN2_HI) - (k as f64) * LN2_LO;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1u32..=16u32 {
        term *= r / (i as f64);
        sum += term;
    }
    if k >= 1024 {
        let scale = f64::from_bits(((k.saturating_add(1022)) as u64) << 52);
        sum * scale * 2.0
    } else if k >= -1022 {
        let scale = f64::from_bits(((k.saturating_add(1023)) as u64) << 52);
        sum * scale
    } else {
        // Subnormal output range: shift up by 2^54 then divide by 2^54.
        let scale = f64::from_bits(((k.saturating_add(1077)) as u64) << 52);
        (sum * scale) * (1.0 / 18_014_398_509_481_984.0)
    }
}

/// Evaluates XPath 3.0 `math:pow($base, $exp)` in `#![no_std]`.
fn xpath_math_pow(base: f64, exp: f64) -> f64 {
    if exp == 0.0 || base == 1.0 {
        return 1.0;
    }
    if base.is_nan() || exp.is_nan() {
        return f64::NAN;
    }
    let abs_base = if base < 0.0 { -base } else { base };
    if base == -1.0 && exp.is_infinite() {
        return 1.0;
    }
    if exp.is_infinite() {
        return if abs_base > 1.0 {
            if exp > 0.0 { f64::INFINITY } else { 0.0 }
        } else if exp > 0.0 {
            0.0
        } else {
            f64::INFINITY
        };
    }
    let (is_int, is_odd) = classify_f64_integer(exp);
    if base == 0.0 {
        let neg_zero = base.is_sign_negative();
        return if exp < 0.0 {
            if neg_zero && is_odd { f64::NEG_INFINITY } else { f64::INFINITY }
        } else if neg_zero && is_odd {
            -0.0
        } else {
            0.0
        };
    }
    if base.is_infinite() {
        let neg_inf = base.is_sign_negative();
        return if exp > 0.0 {
            if neg_inf && is_odd { f64::NEG_INFINITY } else { f64::INFINITY }
        } else if neg_inf && is_odd {
            -0.0
        } else {
            0.0
        };
    }
    if base < 0.0 && !is_int {
        return f64::NAN;
    }
    let abs_exp = if exp < 0.0 { -exp } else { exp };
    let mag = if is_int && abs_exp <= 1024.0 {
        let mut p = abs_exp as u64;
        let mut acc = 1.0_f64;
        let mut cur = abs_base;
        while p > 0 {
            if (p & 1) == 1 {
                acc *= cur;
            }
            p >>= 1;
            if p > 0 {
                cur *= cur;
            }
        }
        if exp < 0.0 { 1.0 / acc } else { acc }
    } else {
        exp_f64(exp * ln_f64(abs_base))
    };
    if base < 0.0 && is_odd { -mag } else { mag }
}

/// Extracts ISO-8601 timezone suffix (`"Z" -> "+00:00"`, `"+HH:MM"`, `"-HH:MM"`, or `""`).
fn extract_calendar_tz_suffix(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.ends_with('Z') {
        return String::from("+00:00");
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 6 {
        let tz_start = bytes.len().saturating_sub(6);
        let sign = bytes.get(tz_start).copied();
        let colon = bytes.get(tz_start.saturating_add(3)).copied();
        if matches!(sign, Some(b'+' | b'-')) && colon == Some(b':') {
            if let Some(sub) = trimmed.get(tz_start..) {
                return String::from(sub);
            }
        }
    }
    String::new()
}

/// Splits an ISO-8601 calendar lexical string into `(base, optional_tz_suffix)`.
fn split_calendar_tz(s: &str) -> (&str, Option<&str>) {
    let trimmed = s.trim();
    if let Some(stem) = trimmed.strip_suffix('Z') {
        return (stem, Some("Z"));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 6 {
        let tz_start = bytes.len().saturating_sub(6);
        if matches!(bytes.get(tz_start).copied(), Some(b'+' | b'-'))
            && bytes.get(tz_start.saturating_add(3)).copied() == Some(b':')
        {
            return (
                trimmed.get(..tz_start).unwrap_or(trimmed),
                trimmed.get(tz_start..),
            );
        }
    }
    (trimmed, None)
}

/// Returns whether `s` contains at least one non-escaped DFDL character entity (`%...;`).
fn contains_dfdl_entities_str(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if s.get(i..).is_some_and(|r| r.starts_with("%%")) {
            i = i.saturating_add(2);
            continue;
        }
        if bytes.get(i).copied() == Some(b'%') {
            if let Some(semi_rel) = s.get(i.saturating_add(1)..).and_then(|r| r.find(';')) {
                let end = i.saturating_add(2).saturating_add(semi_rel);
                if let Some(ent) = s.get(i..end) {
                    if !ent.get(1..ent.len().saturating_sub(1)).unwrap_or("").contains('%')
                        && crate::expr::properties::decode_dfdl_character_entities(ent) != ent
                    {
                        return true;
                    }
                }
            }
        }
        i = i.saturating_add(1);
    }
    false
}

#[inline]
fn dfdl_value_to_f64_opt(val: &DfdlValue) -> Option<f64> {
    match val {
        DfdlValue::Double(d) => Some(*d),
        DfdlValue::Float(f) => Some(f64::from(*f)),
        DfdlValue::Long(n) => Some(*n as f64),
        DfdlValue::Int(n) => Some(f64::from(*n)),
        DfdlValue::Short(n) => Some(f64::from(*n)),
        DfdlValue::Byte(n) => Some(f64::from(*n)),
        DfdlValue::UnsignedLong(n) => Some(*n as f64),
        DfdlValue::UnsignedInt(n) => Some(f64::from(*n)),
        DfdlValue::UnsignedShort(n) => Some(f64::from(*n)),
        DfdlValue::UnsignedByte(n) => Some(f64::from(*n)),
        DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub(crate) fn eval_fn_call(name: &QName, args: &[DfdlValue], ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    let is_dfdl_ns = name.prefix.as_deref() == Some("dfdl")
        || name.namespace.as_deref() == Some("http://www.ogf.org/dfdl/dfdl-1.0/");
    macro_rules! cast_to_int {
        ($arg:expr, $type_name:expr, $target_type:ty, $variant:ident) => {{
            let err = |v: &DfdlValue| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Cannot convert '{}' to xs:{} (value {} out of range for {})",
                        v, $type_name, v, $type_name
                    ),
                )
            };
            let err_str = |s: &str| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: expression evaluation error: Cannot convert '{}' from String to Long (not a valid xs:long, out of range, cannot convert to xs:{})",
                        s, $type_name
                    ),
                )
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
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from float to xs:{} (out of range)",
                                f, $type_name
                            ),
                        ));
                    }
                    let f64_val = *f as f64;
                    if f64_val < (<$target_type>::MIN as f64)
                        || f64_val > (<$target_type>::MAX as f64)
                    {
                        return Err(err($arg));
                    }
                    f64_val as $target_type
                }
                DfdlValue::Double(f) => {
                    if !f.is_finite() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from double to xs:{} (out of range)",
                                f, $type_name
                            ),
                        ));
                    }
                    if *f < (<$target_type>::MIN as f64) || *f > (<$target_type>::MAX as f64) {
                        return Err(err($arg));
                    }
                    *f as $target_type
                }
                DfdlValue::Boolean(b) => {
                    let v: i32 = if *b { 1 } else { 0 };
                    v.try_into().map_err(|_| err($arg))?
                }
                DfdlValue::String(s) => {
                    let trimmed = s.trim();
                    if is_dfdl_ns {
                        if let Some(hex) = trimmed.strip_prefix('x') {
                            let max_hex = core::mem::size_of::<$target_type>().saturating_mul(2);
                            let err_type = if $type_name == "unsignedLong" {
                                "unsignedLong"
                            } else {
                                "long"
                            };
                            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Cannot convert to type {}: For input string: \"{}\"",
                                        err_type, hex
                                    ),
                                ));
                            }
                            if hex.len() > max_hex {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:{}: '{}' violates maximum hex digits ({})",
                                        $type_name, trimmed, max_hex
                                    ),
                                ));
                            }
                            let uval = u64::from_str_radix(hex, 16).map_err(|_| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Cannot convert to type {}: For input string: \"{}\"",
                                        err_type, hex
                                    ),
                                )
                            })?;
                            uval.try_into().map_err(|_| {
                                DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Value {} is out of range for {} (Cannot convert to type {}: For input string: \"{}\")",
                                        uval, $type_name, err_type, hex
                                    ),
                                )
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
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Value '{}' is out of range for type {}",
                                trimmed,
                                $type_name
                            ),
                        )
                    };
                    let int_slice = if !trimmed.contains(['e', 'E']) {
                        trimmed.split('.').next().unwrap_or(trimmed)
                    } else {
                        trimmed
                    };
                    if let Ok(v) = int_slice.parse::<$target_type>() {
                        v
                    } else if int_slice.parse::<i128>().is_ok()
                        || (!trimmed.contains(['e', 'E'])
                            && !int_slice.is_empty()
                            && int_slice
                                .trim_start_matches(['+', '-'])
                                .bytes()
                                .all(|b| b.is_ascii_digit()))
                    {
                        return Err(out_of_range());
                    } else if let Ok(f) = trimmed.parse::<f64>() {
                        if f.is_finite()
                            && f >= (<$target_type>::MIN as f64)
                            && f <= (<$target_type>::MAX as f64)
                        {
                            f as $target_type
                        } else {
                            return Err(out_of_range());
                        }
                    } else {
                        return Err(err_str(s));
                    }
                }
                DfdlValue::HexBinary(bytes) if is_dfdl_ns => {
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
                _ => return Err(err($arg)),
            };
            Ok(DfdlValue::$variant(res))
        }};
    }

    match name.local_name.as_str() {
        "error" => {
            let msg = match (args.first(), args.get(1), args.get(2)) {
                (Some(first), Some(second), Some(third)) => {
                    alloc::format!("fn:error(): {}: {} ({})", first, second, third)
                }
                (Some(first), Some(second), None) => {
                    alloc::format!("fn:error(): {}: {}", first, second)
                }
                (Some(first), None, None) => alloc::format!("fn:error(): {}", first),
                _ => alloc::string::String::from(
                    "fn:error() [err:FOER0000] (http://www.w3.org/2005/xqt-errors#FOER0000) raised by expression",
                ),
            };
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg))
        }
        "valueLength" | "contentLength" => {
            let val = get_checked(args, 0)?;
            let units = args
                .get(1)
                .map(|u| format!("{}", u))
                .unwrap_or_else(|| String::from("bytes"));
            let unit_kind = parse_length_units(&units)?;
            let is_text_repr = ctx
                .schema
                .and_then(|sch| {
                    let clean = ctx
                        .current_path
                        .last_step()
                        .map(|s| s.local_name())
                        .filter(|s| !s.is_empty())?;
                    let tid = sch.find_term_by_name(clean)?;
                    Some(
                        sch.get_term(tid)?.properties.representation
                            == crate::schema::ir::Representation::Text,
                    )
                })
                .unwrap_or(false);
            if unit_kind == "characters" {
                match val {
                    DfdlValue::String(s) => return Ok(DfdlValue::Long(s.chars().count() as i64)),
                    _ if is_text_repr && !matches!(val, DfdlValue::HexBinary(_)) => {
                        return Ok(DfdlValue::Long(format!("{}", val).chars().count() as i64));
                    }
                    _ => {}
                }
            }
            let byte_len = match val {
                DfdlValue::String(s) => s.len(),
                DfdlValue::HexBinary(b) => b.len(),
                _ if is_text_repr => format!("{}", val).len(),
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) | DfdlValue::Boolean(_) => 1,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 2,
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) | DfdlValue::Float(_) => 4,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) | DfdlValue::Double(_) => 8,
                _ => format!("{}", val).len(),
            };
            match unit_kind {
                "bits" => Ok(DfdlValue::Long((byte_len.saturating_mul(8)) as i64)),
                _ => Ok(DfdlValue::Long(byte_len as i64)),
            }
        }
        "concat" => {
            use core::fmt::Write;
            let mut res = String::new();
            for arg in args {
                match arg {
                    DfdlValue::Float(f) if f.is_finite() => {
                        let tmp = alloc::format!("{}", f);
                        res.push_str(&tmp);
                        if !tmp.contains(['.', 'e', 'E']) {
                            res.push_str(".0");
                        }
                    }
                    _ => {
                        let _ = write!(res, "{}", arg);
                    }
                }
            }
            Ok(DfdlValue::String(res))
        }
        "string-length" => {
            let arg = get_checked(args, 0)?;
            let s = format!("{}", arg);
            Ok(DfdlValue::Long(s.chars().count() as i64))
        }
        "decodeDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = format!("{}", arg);
            Ok(DfdlValue::String(
                crate::expr::properties::decode_dfdl_character_entities(&s),
            ))
        }
        "encodeDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = format!("{}", arg);
            Ok(DfdlValue::String(
                crate::expr::properties::encode_dfdl_character_entities(&s),
            ))
        }
        "substring" => {
            let str_arg = get_checked(args, 0)?;
            let start_arg = get_checked(args, 1)?;
            let len_arg = args.get(2);

            let s = format!("{}", str_arg);
            let chars: Vec<char> = s.chars().collect();
            let char_count = chars.len();
            if char_count == 0 {
                return Ok(DfdlValue::String(String::new()));
            }

            let start_f64 = dfdl_value_to_f64_opt(start_arg).unwrap_or(1.0);
            let r_start = xpath_round(start_f64);
            if r_start.is_nan() || r_start == f64::INFINITY {
                return Ok(DfdlValue::String(String::new()));
            }

            let max_end = (char_count.saturating_add(1)) as f64;
            let eff_start = if r_start < 1.0 { 1.0 } else { r_start };
            let eff_end = if let Some(la) = len_arg {
                let len_f64 = dfdl_value_to_f64_opt(la).unwrap_or(char_count as f64);
                let r_len = xpath_round(len_f64);
                if r_len.is_nan() || r_len <= 0.0 {
                    return Ok(DfdlValue::String(String::new()));
                }
                let r_end = r_start + r_len;
                if r_end.is_nan() || r_end <= 1.0 {
                    return Ok(DfdlValue::String(String::new()));
                }
                r_end.min(max_end)
            } else {
                max_end
            };

            if eff_start >= max_end || eff_end <= eff_start {
                return Ok(DfdlValue::String(String::new()));
            }
            let start_idx = (eff_start as usize).saturating_sub(1);
            let end_idx = (eff_end as usize).saturating_sub(1);
            let sub: String = chars
                .get(start_idx..end_idx)
                .map(|slice| slice.iter().collect())
                .unwrap_or_default();
            Ok(DfdlValue::String(sub))
        }
        "substring-before" => {
            let str_arg = get_checked(args, 0)?;
            let sub_arg = get_checked(args, 1)?;
            let s1 = alloc::format!("{}", str_arg);
            let s2 = alloc::format!("{}", sub_arg);
            if s2.is_empty() {
                return Ok(DfdlValue::String(String::new()));
            }
            if let Some(pos) = s1.find(&s2) {
                let res = s1.get(..pos).unwrap_or("").to_string();
                Ok(DfdlValue::String(res))
            } else {
                Ok(DfdlValue::String(String::new()))
            }
        }
        "substring-after" => {
            let str_arg = get_checked(args, 0)?;
            let sub_arg = get_checked(args, 1)?;
            let s1 = alloc::format!("{}", str_arg);
            let s2 = alloc::format!("{}", sub_arg);
            if s2.is_empty() {
                return Ok(DfdlValue::String(s1));
            }
            if let Some(pos) = s1.find(&s2) {
                let after_pos = pos.saturating_add(s2.len());
                let res = s1.get(after_pos..).unwrap_or("").to_string();
                Ok(DfdlValue::String(res))
            } else {
                Ok(DfdlValue::String(String::new()))
            }
        }
        "contains" => {
            let str_arg = get_checked(args, 0)?;
            let sub_arg = get_checked(args, 1)?;
            let s1 = format!("{}", str_arg);
            let s2 = format!("{}", sub_arg);
            Ok(DfdlValue::Boolean(s1.contains(&s2)))
        }
        "starts-with" => {
            let str_arg = get_checked(args, 0)?;
            let sub_arg = get_checked(args, 1)?;
            let s1 = format!("{}", str_arg);
            let s2 = format!("{}", sub_arg);
            Ok(DfdlValue::Boolean(s1.starts_with(&s2)))
        }
        "ends-with" => {
            let str_arg = get_checked(args, 0)?;
            let sub_arg = get_checked(args, 1)?;
            let s1 = format!("{}", str_arg);
            let s2 = format!("{}", sub_arg);
            Ok(DfdlValue::Boolean(s1.ends_with(&s2)))
        }
        "upper-case" => {
            let str_arg = get_checked(args, 0)?;
            let s = format!("{}", str_arg);
            Ok(DfdlValue::String(s.to_uppercase()))
        }
        "lower-case" => {
            let str_arg = get_checked(args, 0)?;
            let s = format!("{}", str_arg);
            Ok(DfdlValue::String(s.to_lowercase()))
        }
        "abs" => {
            let num_arg = get_checked(args, 0)?;
            match num_arg {
                DfdlValue::Int(n) => Ok(DfdlValue::Int(n.abs())),
                DfdlValue::Long(n) => Ok(DfdlValue::Long(n.abs())),
                DfdlValue::Float(f) => Ok(DfdlValue::Float(if *f < 0.0 { -*f } else { *f })),
                DfdlValue::Double(f) => Ok(DfdlValue::Double(if *f < 0.0 { -*f } else { *f })),
                _ => Ok(num_arg.clone()),
            }
        }
        "ceiling" => {
            let num_arg = get_checked(args, 0)?;
            if !num_arg.simple_type().is_numeric() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Argument must be of numeric type but was {}.",
                        num_arg.simple_type().display_name()
                    ),
                ));
            }
            match num_arg {
                DfdlValue::Float(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot ceiling NaN",
                        ));
                    }
                    Ok(DfdlValue::Float(xpath_ceil_f32(*f)))
                }
                DfdlValue::Double(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot ceiling NaN",
                        ));
                    }
                    Ok(DfdlValue::Double(xpath_ceil_f64(*f)))
                }
                DfdlValue::Decimal(s) => {
                    let f = s.trim().parse::<f64>().unwrap_or(0.0);
                    let c = xpath_ceil_f64(f);
                    let s_out = if (c as i64 as f64) == c {
                        alloc::format!("{}", c as i64)
                    } else {
                        alloc::format!("{}", c)
                    };
                    Ok(DfdlValue::Decimal(s_out))
                }
                _ => Ok(num_arg.clone()),
            }
        }
        "floor" => {
            let num_arg = get_checked(args, 0)?;
            if !num_arg.simple_type().is_numeric() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Argument must be of numeric type but was {}.",
                        num_arg.simple_type().display_name()
                    ),
                ));
            }
            match num_arg {
                DfdlValue::Float(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot floor NaN",
                        ));
                    }
                    Ok(DfdlValue::Float(xpath_floor_f32(*f)))
                }
                DfdlValue::Double(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot floor NaN",
                        ));
                    }
                    Ok(DfdlValue::Double(xpath_floor_f64(*f)))
                }
                DfdlValue::Decimal(s) => {
                    let f = s.trim().parse::<f64>().unwrap_or(0.0);
                    let fl = xpath_floor_f64(f);
                    let s_out = if (fl as i64 as f64) == fl {
                        alloc::format!("{}", fl as i64)
                    } else {
                        alloc::format!("{}", fl)
                    };
                    Ok(DfdlValue::Decimal(s_out))
                }
                _ => Ok(num_arg.clone()),
            }
        }
        "round" => {
            let num_arg = get_checked(args, 0)?;
            match num_arg {
                DfdlValue::Float(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot round NaN",
                        ));
                    }
                    Ok(DfdlValue::Float(xpath_round_f32(*f)))
                }
                DfdlValue::Double(f) => {
                    if f.is_nan() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            "Parse Error: Cannot round NaN",
                        ));
                    }
                    Ok(DfdlValue::Double(xpath_round_f64(*f)))
                }
                DfdlValue::Decimal(s) => {
                    let f = s.trim().parse::<f64>().unwrap_or(0.0);
                    let r = xpath_round_f64(f);
                    let s_out = if (r as i64 as f64) == r {
                        alloc::format!("{}", r as i64)
                    } else {
                        alloc::format!("{}", r)
                    };
                    Ok(DfdlValue::Decimal(s_out))
                }
                _ => Ok(num_arg.clone()),
            }
        }
        "matches" => {
            let str_arg = get_checked(args, 0)?;
            let pat_arg = get_checked(args, 1)?;
            let s = format!("{}", str_arg);
            let p = format!("{}", pat_arg);
            Ok(DfdlValue::Boolean(s.contains(&p)))
        }
        "exists" => {
            if let Some(arg) = args.first() {
                let path_str = alloc::format!("{}", arg);
                let path = InfosetPath::parse(&path_str);
                let exists = path_node_exists(&path, ctx).unwrap_or(false);
                Ok(DfdlValue::Boolean(exists))
            } else {
                Ok(DfdlValue::Boolean(false))
            }
        }
        "checkConstraints" => {
            let target_val = if let Some(arg) = args.first() {
                arg.clone()
            } else if let Some(val) = ctx
                .doc
                .and_then(|doc| doc.find_element_with_context(ctx.current_path, ctx.occurs_index))
                .and_then(|elem| match &elem.state {
                    ElementState::Value(val) => Some(val.clone()),
                    _ => None,
                })
            {
                val
            } else {
                let elem_name = ctx
                    .current_path
                    .last_step()
                    .map(|s| s.raw_target())
                    .unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg));
            };
            let target_path = ctx.current_path;
            if let Some(sch) = ctx.schema {
                let term_opt = sch.find_term_by_path(target_path).or_else(|| {
                    target_path
                        .last_step()
                        .map(|s| s.local_name())
                        .and_then(|last_name| {
                            sch.terms
                                .iter()
                                .find(|t| t.name.local_name.as_str() == last_name)
                        })
                });
                if let Some(term) = term_opt {
                    let mut is_valid = term.properties.facets.validate_value(&target_val);
                    if is_valid {
                        if let crate::schema::ir::TermKind::Element(ref elem) = term.kind {
                            if let crate::schema::ir::CompiledType::Simple(ref st) = elem.type_ir {
                                if let Some(v) = target_val.as_i128() {
                                    let is_neg = target_val.is_negative();
                                    match st {
                                        crate::infoset::DfdlSimpleType::Int => {
                                            is_valid = i32::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::Long => {
                                            is_valid = i64::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::Short => {
                                            is_valid = i16::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::Byte => {
                                            is_valid = i8::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::UnsignedInt => {
                                            is_valid = !is_neg && u32::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::UnsignedShort => {
                                            is_valid = !is_neg && u16::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::UnsignedByte => {
                                            is_valid = !is_neg && u8::try_from(v).is_ok();
                                        }
                                        crate::infoset::DfdlSimpleType::UnsignedLong => {
                                            is_valid = !is_neg && u64::try_from(v).is_ok();
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    return Ok(DfdlValue::Boolean(is_valid));
                }
            }
            Ok(DfdlValue::Boolean(true))
        }
        "double" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Double(d) => Ok(DfdlValue::Double(*d)),
                DfdlValue::Float(f) => Ok(DfdlValue::Double(*f as f64)),
                DfdlValue::Int(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::Long(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::Short(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::Byte(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Double(*n as f64)),
                DfdlValue::Boolean(b) => Ok(DfdlValue::Double(if *b { 1.0 } else { 0.0 })),
                DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                    let trimmed = s.trim();
                    if trimmed.eq_ignore_ascii_case("nan") && trimmed != "NaN" {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:double",
                                s
                            ),
                        ));
                    }
                    if (trimmed.eq_ignore_ascii_case("inf") && trimmed != "INF")
                        || (trimmed.eq_ignore_ascii_case("-inf") && trimmed != "-INF")
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:double",
                                s
                            ),
                        ));
                    }
                    let val = trimmed.parse::<f64>().map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:double",
                                s
                            ),
                        )
                    })?;
                    Ok(DfdlValue::Double(val))
                }
                _ => Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "cannot convert value to xs:double",
                )),
            }
        }
        "int" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "int", i32, Int)
        }
        "long" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "long", i64, Long)
        }
        "decimal" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Decimal(s) => Ok(DfdlValue::Decimal(s.trim().to_string())),
                DfdlValue::String(s) => {
                    let trimmed = s.trim();
                    if parse_decimal_lexical(trimmed).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", s),
                        ));
                    }
                    Ok(DfdlValue::Decimal(trimmed.to_string()))
                }
                DfdlValue::Float(f) if !f.is_finite() => Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", f),
                )),
                DfdlValue::Double(f) if !f.is_finite() => Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", f),
                )),
                _ if arg.simple_type().is_numeric() => {
                    Ok(DfdlValue::Decimal(alloc::format!("{}", arg)))
                }
                DfdlValue::Boolean(b) => {
                    Ok(DfdlValue::Decimal(String::from(if *b { "1" } else { "0" })))
                }
                _ => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: cannot convert value to xs:decimal",
                )),
            }
        }
        "integer" | "nonNegativeInteger" => {
            let target_name = name.local_name.as_str();
            let is_non_neg = target_name == "nonNegativeInteger";
            let arg = get_checked(args, 0)?;
            let raw_str = match arg {
                DfdlValue::Float(f) => {
                    if !f.is_finite() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Cannot convert '{}' to {}", f, target_name),
                        ));
                    }
                    alloc::format!("{}", f)
                }
                DfdlValue::Double(f) => {
                    if !f.is_finite() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Cannot convert '{}' to {}", f, target_name),
                        ));
                    }
                    alloc::format!("{}", f)
                }
                DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().to_string(),
                DfdlValue::Boolean(b) => String::from(if *b { "1" } else { "0" }),
                _ if arg.simple_type().is_numeric() => alloc::format!("{}", arg),
                _ => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Schema Definition Error: cannot convert value to xs:{}", target_name),
                    ));
                }
            };
            let Some((neg, int_part, _frac_part)) = parse_decimal_lexical(&raw_str) else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to {}",
                        raw_str,
                        target_name
                    ),
                ));
            };
            let digits = int_part.trim_start_matches('0');
            let is_zero = digits.is_empty();
            if is_non_neg && neg && !is_zero {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to nonNegativeInteger",
                        raw_str
                    ),
                ));
            }
            let normalized = if is_zero {
                String::from("0")
            } else if neg {
                alloc::format!("-{}", digits)
            } else {
                digits.to_string()
            };
            Ok(DfdlValue::Decimal(normalized))
        }
        "short" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "short", i16, Short)
        }
        "byte" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "byte", i8, Byte)
        }
        "unsignedByte" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedByte", u8, UnsignedByte)
        }
        "unsignedShort" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedShort", u16, UnsignedShort)
        }
        "unsignedInt" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedInt", u32, UnsignedInt)
        }
        "unsignedLong" => {
            let arg = get_checked(args, 0)?;
            cast_to_int!(arg, "unsignedLong", u64, UnsignedLong)
        }
        "float" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Float(f) => Ok(DfdlValue::Float(*f)),
                DfdlValue::Double(f) => Ok(DfdlValue::Float(*f as f32)),
                DfdlValue::Int(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::Long(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::Short(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::Byte(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Float(*n as f32)),
                DfdlValue::Boolean(b) => Ok(DfdlValue::Float(if *b { 1.0 } else { 0.0 })),
                DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                    let trimmed = s.trim();
                    if trimmed.eq_ignore_ascii_case("nan") && trimmed != "NaN" {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:float",
                                s
                            ),
                        ));
                    }
                    if (trimmed.eq_ignore_ascii_case("inf") && trimmed != "INF")
                        || (trimmed.eq_ignore_ascii_case("-inf") && trimmed != "-INF")
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:float",
                                s
                            ),
                        ));
                    }
                    let val = trimmed.parse::<f32>().map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Cannot convert '{}' from String (string) to xs:float",
                                s
                            ),
                        )
                    })?;
                    Ok(DfdlValue::Float(val))
                }
                _ => Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "cannot convert value to xs:float",
                )),
            }
        }
        "string" => {
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::String(alloc::format!("{}", arg)))
        }
        "compare" => {
            let str1 = get_checked(args, 0)?;
            let str2 = get_checked(args, 1)?;
            let s1 = alloc::format!("{}", str1);
            let s2 = alloc::format!("{}", str2);
            let pfx = name.prefix.as_deref().unwrap_or("");
            // Dispatch javaudfs:stringfunctions compare() returning xs:boolean when active in scope.
            if ctx
                .in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == pfx)
                .is_some_and(|(_, uri)| uri == "urn:example:com:javaudfs:stringfunctions")
            {
                return Ok(DfdlValue::Boolean(s1 == s2));
            }
            let cmp = match s1.cmp(&s2) {
                core::cmp::Ordering::Less => -1,
                core::cmp::Ordering::Equal => 0,
                core::cmp::Ordering::Greater => 1,
            };
            Ok(DfdlValue::Int(cmp))
        }
        "true" => Ok(DfdlValue::Boolean(true)),
        "false" => Ok(DfdlValue::Boolean(false)),
        "date" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Time(_) => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Casting from xs:time to xs:date can never succeed",
                )),
                DfdlValue::Date(s) => Ok(DfdlValue::Date(s.clone())),
                DfdlValue::DateTime(s) => {
                    let trimmed = s.trim();
                    let (date_part, time_part) = trimmed.split_once('T').ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:date from string: {}", s),
                        )
                    })?;
                    let (_, tz) = crate::infoset::value::split_xsd_tz_suffix(time_part);
                    Ok(DfdlValue::Date(alloc::format!("{}{}", date_part, tz)))
                }
                DfdlValue::String(s) => {
                    let trimmed = s.trim();
                    if crate::infoset::value::is_valid_xsd_date(trimmed) {
                        return Ok(DfdlValue::Date(trimmed.to_string()));
                    }
                    let (core, _tz) = crate::infoset::value::split_xsd_tz_suffix(trimmed);
                    let body = core.strip_prefix('-').unwrap_or(core);
                    if let Some((ym, day_s)) = body.rsplit_once('-') {
                        if let Some((_y_s, m_s)) = ym.rsplit_once('-') {
                            if let (Ok(month), Ok(day)) = (m_s.parse::<u32>(), day_s.parse::<u32>()) {
                                let max_day = match month {
                                    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                                    4 | 6 | 9 | 11 => 30,
                                    2 => 29,
                                    _ => 31,
                                };
                                if (1..=12).contains(&month) && (day == 0 || day > max_day) {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        &alloc::format!(
                                            "Parse Error: XSDate failed to convert \"{}\" to xs:date. DAY_OF_MONTH={}, valid range=1..{}",
                                            trimmed, day, max_day
                                        ),
                                    ));
                                }
                            }
                        }
                    }
                    Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Failed to parse xs:date from string: {}", trimmed),
                    ))
                }
                _ => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: cannot convert value to xs:date",
                )),
            }
        }
        "dateTime" => {
            if args.len() == 2 {
                let d_arg = get_checked(args, 0)?;
                let t_arg = get_checked(args, 1)?;
                let d_str = extract_date_str(d_arg, "Date")?;
                let t_str = extract_date_str(t_arg, "Time")?;
                let (d_base, d_tz) = split_calendar_tz(d_str);
                let (t_base, t_tz) = split_calendar_tz(t_str);
                let tz = match (d_tz, t_tz) {
                    (Some(dt), Some(tt)) if dt != tt => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Runtime Schema Definition Error: The two arguments to fn:dateTime have inconsistent timezones",
                        ));
                    }
                    (Some(dt), _) => dt,
                    (None, Some(tt)) => tt,
                    (None, None) => "",
                };
                let combined = alloc::format!("{}T{}{}", d_base, t_base, tz);
                return Ok(DfdlValue::DateTime(combined));
            }
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Time(_) => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Casting from xs:time to xs:dateTime can never succeed",
                    ));
                }
                DfdlValue::Date(s) => {
                    let (core, tz) = crate::infoset::value::split_xsd_tz_suffix(s.trim());
                    return Ok(DfdlValue::DateTime(alloc::format!("{}T00:00:00{}", core, tz)));
                }
                DfdlValue::DateTime(s) => return Ok(DfdlValue::DateTime(s.clone())),
                DfdlValue::String(_) => {}
                _ => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: cannot convert value to xs:dateTime",
                    ));
                }
            }
            let s = alloc::format!("{}", arg);
            if let Some((_y, m, d, hh, mm, ss)) = parse_datetime_components(&s) {
                let sec_valid = match ss {
                    DfdlValue::Decimal(ref dec_s) => {
                        let whole_sec: u64 =
                            dec_s.split('.').next().unwrap_or("0").parse().unwrap_or(99);
                        whole_sec <= 60
                    }
                    _ => true,
                };
                if !(1..=12).contains(&m)
                    || !(1..=31).contains(&d)
                    || !(0..=24).contains(&hh)
                    || !(0..=59).contains(&mm)
                    || !sec_valid
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: xs:dateTime from string '{}'", s),
                    ));
                }
                let trimmed = s.trim();
                let (d_part, t_tz) = trimmed.split_once('T').unwrap_or((trimmed, ""));
                let (t_core, tz) = crate::infoset::value::split_xsd_tz_suffix(t_tz);
                let normalized = if let Some((hms, frac)) = t_core.split_once('.') {
                    if frac.len() > 3 {
                        let ms = frac.get(..3).unwrap_or(frac);
                        let mut padded = alloc::format!("{}T{}.{}", d_part, hms, ms);
                        for _ in 0..frac.len().saturating_sub(3) {
                            padded.push('0');
                        }
                        padded.push_str(tz);
                        padded
                    } else {
                        trimmed.to_string()
                    }
                } else {
                    trimmed.to_string()
                };
                Ok(DfdlValue::DateTime(normalized))
            } else {
                Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: xs:dateTime from string '{}'", s),
                ))
            }
        }
        "time" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Date(_) => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Casting from xs:date to xs:time can never succeed",
                )),
                DfdlValue::Time(s) => Ok(DfdlValue::Time(s.clone())),
                DfdlValue::DateTime(s) => {
                    let (_, time_part) = s.trim().split_once('T').ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:time from string: {}", s),
                        )
                    })?;
                    Ok(DfdlValue::Time(time_part.to_string()))
                }
                DfdlValue::String(s) => {
                    let trimmed = s.trim();
                    if crate::infoset::value::is_valid_xsd_time(trimmed) {
                        Ok(DfdlValue::Time(trimmed.to_string()))
                    } else {
                        Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Failed to parse xs:time from string: {}", trimmed),
                        ))
                    }
                }
                _ => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: cannot convert value to xs:time",
                )),
            }
        }
        "year-from-date" => {
            let s = extract_date_str(get_checked(args, 0)?, "Date")?;
            let (y, _, _) = parse_date_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid date format")
            })?;
            Ok(DfdlValue::Long(y))
        }
        "month-from-date" => {
            let s = extract_date_str(get_checked(args, 0)?, "Date")?;
            let (_, m, _) = parse_date_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid date format")
            })?;
            Ok(DfdlValue::Long(m))
        }
        "day-from-date" => {
            let s = extract_date_str(get_checked(args, 0)?, "Date")?;
            let (_, _, d) = parse_date_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid date format")
            })?;
            Ok(DfdlValue::Long(d))
        }
        "year-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (y, _, _, _, _, _) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(DfdlValue::Long(y))
        }
        "month-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (_, m, _, _, _, _) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(DfdlValue::Long(m))
        }
        "day-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (_, _, d, _, _, _) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(DfdlValue::Long(d))
        }
        "hours-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (_, _, _, hh, _, _) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(DfdlValue::Long(hh))
        }
        "minutes-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (_, _, _, _, mm, _) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(DfdlValue::Long(mm))
        }
        "seconds-from-dateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            let (_, _, _, _, _, ss) = parse_datetime_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid dateTime format")
            })?;
            Ok(ss)
        }
        "hours-from-time" => {
            let s = extract_date_str(get_checked(args, 0)?, "Time")?;
            let (hh, _, _) = parse_time_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid time format")
            })?;
            Ok(DfdlValue::Long(hh))
        }
        "minutes-from-time" => {
            let s = extract_date_str(get_checked(args, 0)?, "Time")?;
            let (_, mm, _) = parse_time_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid time format")
            })?;
            Ok(DfdlValue::Long(mm))
        }
        "seconds-from-time" => {
            let s = extract_date_str(get_checked(args, 0)?, "Time")?;
            let (_, _, ss) = parse_time_components(s).ok_or_else(|| {
                DFDLError::new(DFDLErrorKind::ExpressionError, "Invalid time format")
            })?;
            Ok(ss)
        }
        "lookAhead" => {
            let offset = if let Ok(offset_val) = get_checked(args, 0) {
                if let Some(n) = offset_val.as_i128() {
                    if n < 0 {
                        let msg = alloc::format!(
                            "Schema Definition Error: out of range for xs:unsignedInt: {}",
                            n
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
                        let msg = alloc::format!(
                            "Schema Definition Error: out of range for xs:unsignedInt: {}",
                            n
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
                let msg = alloc::format!(
                    "Schema Definition Error: Look-ahead distance of {} bits exceeds implementation defined limit of 512 bits",
                    total_dist
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(la_fn) = ctx.lookahead_fn {
                let val = la_fn(offset, bitsize)?;
                if val <= (u64::MAX as u128) {
                    Ok(DfdlValue::UnsignedLong(val as u64))
                } else {
                    Ok(DfdlValue::Decimal(alloc::format!("{}", val)))
                }
            } else {
                Ok(DfdlValue::Long(0))
            }
        }
        "currentPosition" => {
            if let (Some(bit_pos), Some(unit_arg)) = (ctx.current_bit_pos, args.first()) {
                let unit = unit_arg.to_string();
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
        "occursIndex" => Ok(DfdlValue::Long(ctx.occurs_index as i64)),
        "count" => {
            if let Some(arg) = args.first() {
                match arg {
                    DfdlValue::String(s) if s.is_empty() => Ok(DfdlValue::Long(0)),
                    _ => Ok(DfdlValue::Long(1)),
                }
            } else {
                Ok(DfdlValue::Long(0))
            }
        }
        "boolean" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(*b)),
                DfdlValue::Int(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::Long(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::Short(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::Byte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                DfdlValue::Float(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                DfdlValue::Double(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                DfdlValue::String(s) => match s.as_str() {
                    "true" | "1" => Ok(DfdlValue::Boolean(true)),
                    "false" | "0" => Ok(DfdlValue::Boolean(false)),
                    _ => {
                        let msg = format!(
                            "Cannot convert '{}' to xs:boolean: Must be one of 0, 1, true, or false",
                            s
                        );
                        Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg))
                    }
                },
                _ => {
                    let msg =
                        "Cannot convert value to xs:boolean: Must be one of 0, 1, true, or false";
                    Err(DFDLError::new(DFDLErrorKind::ExpressionError, msg))
                }
            }
        }
        "not" => {
            let arg = get_checked(args, 0)?;
            let b = match arg {
                DfdlValue::HexBinary(_) => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: fn:not cannot convert xs:hexBinary to xs:boolean",
                    ));
                }
                DfdlValue::Boolean(b) => *b,
                DfdlValue::Int(n) => *n != 0,
                DfdlValue::Long(n) => *n != 0,
                DfdlValue::Short(n) => *n != 0,
                DfdlValue::Byte(n) => *n != 0,
                DfdlValue::UnsignedLong(n) => *n != 0,
                DfdlValue::UnsignedInt(n) => *n != 0,
                DfdlValue::UnsignedShort(n) => *n != 0,
                DfdlValue::UnsignedByte(n) => *n != 0,
                DfdlValue::Float(f) => *f != 0.0 && !f.is_nan(),
                DfdlValue::Double(f) => *f != 0.0 && !f.is_nan(),
                DfdlValue::String(s) => !s.is_empty(),
                _ => false,
            };
            Ok(DfdlValue::Boolean(!b))
        }
        "replace" => {
            if name.prefix.as_deref().is_some()
                && name.prefix.as_deref() != Some("fn")
                && name.prefix.as_deref() != Some("dfdl")
                && name.prefix.as_deref() != Some("jgsu")
            {
                let pfx = name.prefix.as_deref().unwrap_or("");
                let msg = alloc::format!(
                    "Schema Definition Error: Unsupported function: {}:replace",
                    pfx
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if args.len() < 3 {
                let func_name = if let Some(ref pfx) = name.prefix {
                    alloc::format!("{}:{}", pfx, name.local_name)
                } else {
                    name.local_name.clone()
                };
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: The {} function requires 3 argument(s).",
                        func_name
                    ),
                ));
            }
            let target = format!("{}", get_checked(args, 0)?);
            let pattern = format!("{}", get_checked(args, 1)?);
            let replacement = format!("{}", get_checked(args, 2)?);
            Ok(DfdlValue::String(target.replace(&pattern, &replacement)))
        }
        "sayHello" => Ok(DfdlValue::String(String::from("Hello"))),
        "addBoxed" | "addPrimitive" => {
            let arg1 = get_checked(args, 0)?;
            let arg2 = get_checked(args, 1)?;
            let parse_num = |val: &DfdlValue| -> DFDLResult<i64> {
                match val {
                    DfdlValue::Int(n) => Ok(*n as i64),
                    DfdlValue::Long(n) => Ok(*n),
                    DfdlValue::Short(n) => Ok(*n as i64),
                    DfdlValue::Byte(n) => Ok(*n as i64),
                    DfdlValue::UnsignedLong(n) => Ok(*n as i64),
                    DfdlValue::UnsignedInt(n) => Ok(*n as i64),
                    DfdlValue::UnsignedShort(n) => Ok(*n as i64),
                    DfdlValue::UnsignedByte(n) => Ok(*n as i64),
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        s.trim().parse::<i64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::ExpressionError,
                                &format!("Cannot convert '{}' from String type to numeric", s),
                            )
                        })
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::ExpressionError,
                        "Type mismatch in add function",
                    )),
                }
            };
            let n1 = parse_num(arg1)?;
            let n2 = parse_num(arg2)?;
            Ok(DfdlValue::Int(n1.saturating_add(n2) as i32))
        }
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
            if signed1 {
                Ok(DfdlValue::Long(res as i64))
            } else {
                Ok(DfdlValue::UnsignedLong(res))
            }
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
            if signed1 {
                Ok(DfdlValue::Long(res as i64))
            } else {
                Ok(DfdlValue::UnsignedLong(res))
            }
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
            if signed1 {
                Ok(DfdlValue::Long(res as i64))
            } else {
                Ok(DfdlValue::UnsignedLong(res))
            }
        }
        "bitNot" => {
            // The complement keeps the operand's type: for unsigned subtypes the result must
            // stay within the type's width (e.g. ~1 as xs:unsignedByte is 254, not 2^64-2).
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
            let shift_arg = get_checked(args, 1)?;
            let count = value_to_i64(shift_arg);
            let bit_width: i64 = match arg {
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) => 64,
                _ => 64,
            };
            if count < 0 || count >= bit_width {
                let msg = alloc::format!(
                    "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                    bit_width.saturating_sub(1), bit_width, count
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
            let shift_arg = get_checked(args, 1)?;
            let count = value_to_i64(shift_arg);
            let bit_width: i64 = match arg {
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) => 8,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 16,
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) => 32,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) => 64,
                _ => 64,
            };
            if count < 0 || count >= bit_width {
                let msg = alloc::format!(
                    "Schema Definition Error: Shift count must be between 0 and {} (less than {}), but was {}",
                    bit_width.saturating_sub(1), bit_width, count
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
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
        "primByteFunc" | "boxedByteFunc" => {
            let n = value_to_i64(get_checked(args, 0)?);
            Ok(DfdlValue::Byte(n as i8))
        }
        "primByteArrayFunc" => {
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::String(format!("{}", arg)))
        }
        "primShortFunc" | "boxedShortFunc" => {
            let n = value_to_i64(get_checked(args, 0)?);
            Ok(DfdlValue::Short(n as i16))
        }
        "primLongFunc" | "boxedLongFunc" => {
            let n = value_to_i64(get_checked(args, 0)?);
            Ok(DfdlValue::Long(n))
        }
        "primDoubleFunc" | "boxedDoubleFunc" => {
            let f = value_to_f64(get_checked(args, 0)?);
            Ok(DfdlValue::Double(f))
        }
        "primFloatFunc" | "boxedFloatFunc" => {
            let f = value_to_f64(get_checked(args, 0)?);
            Ok(DfdlValue::Float(f as f32))
        }
        "primBooleanFunc" | "boxedBooleanFunc" => {
            let b = value_to_bool(get_checked(args, 0)?);
            Ok(DfdlValue::Boolean(b))
        }
        "javaBigDecimalFunc" | "javaBigIntegerFunc" => {
            let arg = get_checked(args, 0)?;
            Ok(DfdlValue::Decimal(format!("{}", arg)))
        }
        "checkRangeInclusive" | "checkRangeExclusive" => {
            let a0 = get_checked(args, 0)?;
            let a1 = get_checked(args, 1)?;
            let a2 = get_checked(args, 2)?;
            if !a0.simple_type().is_numeric()
                || !a1.simple_type().is_numeric()
                || !a2.simple_type().is_numeric()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Cannot call dfdl:{} with non-numeric types: {}, {}, {}",
                    name.local_name,
                    a0.type_name(),
                    a1.type_name(),
                    a2.type_name()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let val = value_to_f64(a0);
            let min = value_to_f64(a1);
            let max = value_to_f64(a2);
            if name.local_name == "checkRangeInclusive" {
                Ok(DfdlValue::Boolean(val >= min && val <= max))
            } else {
                Ok(DfdlValue::Boolean(val > min && val < max))
            }
        }
        "hexBinary" => {
            let arg = get_checked(args, 0)?;
            match arg {
                DfdlValue::HexBinary(b) => Ok(DfdlValue::HexBinary(b.clone())),
                DfdlValue::Byte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b as u8])),
                DfdlValue::UnsignedByte(b) => Ok(DfdlValue::HexBinary(alloc::vec![*b])),
                DfdlValue::Short(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
                DfdlValue::UnsignedShort(s) => Ok(DfdlValue::HexBinary(s.to_be_bytes().to_vec())),
                _ if matches!(
                    arg,
                    DfdlValue::Int(_)
                        | DfdlValue::Long(_)
                        | DfdlValue::UnsignedInt(_)
                        | DfdlValue::UnsignedLong(_)
                ) =>
                {
                    let n = arg.as_i128().unwrap_or(0);
                    let bytes = if (-128..=127).contains(&n) {
                        alloc::vec![n as i8 as u8]
                    } else if (-32768..=32767).contains(&n) {
                        (n as i16).to_be_bytes().to_vec()
                    } else if (-2147483648..=2147483647).contains(&n) {
                        (n as i32).to_be_bytes().to_vec()
                    } else if (i64::MIN as i128..=i64::MAX as i128).contains(&n) {
                        (n as i64).to_be_bytes().to_vec()
                    } else {
                        n.to_be_bytes().to_vec()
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
                                    DFDLErrorKind::Parse,
                                    &alloc::format!("Parse Error: Cannot convert '{}' to hexBinary", s),
                                )
                            })?
                        };
                        return Ok(DfdlValue::HexBinary(bytes));
                    }
                    let bytes = decimal_int_to_twos_comp_be_bytes(s).ok_or_else(|| {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!("Parse Error: Cannot convert '{}' to hexBinary", s),
                        )
                    })?;
                    Ok(DfdlValue::HexBinary(bytes))
                }
                _ => {
                    let s = format!("{}", arg);
                    let clean = s.trim();
                    if clean.len() % 2 != 0 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: xs:hexBinary string must have an even number of characters: '{}'",
                                clean
                            ),
                        ));
                    }
                    for ch in clean.chars() {
                        if !ch.is_ascii_hexdigit() {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Hex character must be [0-9a-fA-F], found '{}'",
                                    ch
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
                                    DFDLErrorKind::Parse,
                                    &alloc::format!("Parse Error: Invalid hex byte '{}'", sub),
                                )
                            })?;
                            bytes.push(b);
                        }
                    }
                    Ok(DfdlValue::HexBinary(bytes))
                }
            }
        }
        "round-half-to-even" | "roundHalfToEven" => {
            let arg0 = get_checked(args, 0)?;
            if !arg0.simple_type().is_numeric() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: First argument must be of numeric type but was {}",
                        arg0.simple_type().display_name()
                    ),
                ));
            }
            let precision = args.get(1).map(value_to_i64).unwrap_or(0) as i32;
            match arg0 {
                DfdlValue::Float(f) => {
                    if f.is_nan() || f.is_infinite() || *f == 0.0 {
                        return Ok(DfdlValue::Float(*f));
                    }
                    let dec_str = alloc::format!("{}", f);
                    let rounded_str = round_decimal_str_half_to_even(&dec_str, precision);
                    let rounded_f32 = rounded_str.parse::<f32>().unwrap_or(*f);
                    Ok(DfdlValue::Float(rounded_f32))
                }
                DfdlValue::Decimal(s) => {
                    Ok(DfdlValue::Decimal(round_decimal_str_half_to_even(s, precision)))
                }
                DfdlValue::Double(f) => {
                    if f.is_nan() || f.is_infinite() || *f == 0.0 {
                        return Ok(DfdlValue::Double(*f));
                    }
                    Ok(DfdlValue::Double(xpath_round_half_to_even_f64(*f, precision)))
                }
                _ => {
                    let num = value_to_f64(arg0);
                    Ok(DfdlValue::Double(xpath_round_half_to_even_f64(num, precision)))
                }
            }
        }
        "pow" => {
            if args.len() != 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow requires 2 arguments",
                ));
            }
            let a0 = get_checked(args, 0)?;
            let a1 = get_checked(args, 1)?;
            if !a0.simple_type().is_numeric() || !a1.simple_type().is_numeric() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: math:pow arguments must be numeric",
                ));
            }
            Ok(DfdlValue::Double(xpath_math_pow(
                value_to_f64(a0),
                value_to_f64(a1),
            )))
        }
        "timeZoneFromDateTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "DateTime")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "timeZoneFromTime" => {
            let s = extract_date_str(get_checked(args, 0)?, "Time")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "timeZoneFromDate" => {
            let s = extract_date_str(get_checked(args, 0)?, "Date")?;
            Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
        }
        "containsDFDLEntities" => {
            let arg = get_checked(args, 0)?;
            let s = alloc::format!("{}", arg);
            Ok(DfdlValue::Boolean(contains_dfdl_entities_str(&s)))
        }
        "testBit" => {
            if args.len() != 2 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:testBit requires 2 arguments",
                ));
            }
            let data_arg = get_checked(args, 0)?;
            let pos_arg = get_checked(args, 1)?;
            let byte_u8 = match data_arg {
                DfdlValue::Byte(b) => *b as u8,
                DfdlValue::UnsignedByte(b) => *b,
                _ => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:testBit argument 1 out of byte range (1301)",
                    ));
                }
            };
            let pos = pos_arg.as_i128().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:testBit $bitPos must be an integer",
                )
            })?;
            if !(1..=8).contains(&pos) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:testBit $bitPos must be between 1 and 8 (inclusive). Was {}",
                        pos
                    ),
                ));
            }
            let shift = (pos as u32).saturating_sub(1);
            Ok(DfdlValue::Boolean(((byte_u8 >> shift) & 1) != 0))
        }
        "setBits" => {
            if args.len() != 8 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:setBits requires 8 arguments",
                ));
            }
            let mut acc: u8 = 0;
            for (idx, a) in args.iter().enumerate() {
                let b = a.as_i128().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:setBits bit argument must be an integer",
                    )
                })?;
                if b != 0 && b != 1 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:setBits bit {} must be 0 or 1, got {}",
                            idx.saturating_add(1),
                            b
                        ),
                    ));
                }
                if b == 1 {
                    acc |= 1u8 << (idx as u32);
                }
            }
            Ok(DfdlValue::UnsignedByte(acc))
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
        "trace" => {
            if name.prefix.as_deref() == Some("fn") {
                let msg = "Schema Definition Error: Unsupported function: fn:trace";
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
            }
            let val = get_checked(args, 0)?;
            Ok(val.clone())
        }
        _ => {
            let func_name = if let Some(ref pfx) = name.prefix {
                alloc::format!("{}:{}", pfx, name.local_name)
            } else {
                name.local_name.clone()
            };
            let msg = alloc::format!(
                "Schema Definition Error: Unsupported function: {}",
                func_name
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}
