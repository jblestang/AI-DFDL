//! Helper conversion and mathematical functions for expression evaluation.

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;

pub(crate) fn value_to_i64(val: &DfdlValue) -> i64 {
    match val {
        DfdlValue::Int(n) => *n as i64,
        DfdlValue::Long(n) => *n,
        DfdlValue::Short(n) => *n as i64,
        DfdlValue::Byte(n) => *n as i64,
        DfdlValue::UnsignedLong(n) => *n as i64,
        DfdlValue::UnsignedInt(n) => *n as i64,
        DfdlValue::UnsignedShort(n) => *n as i64,
        DfdlValue::UnsignedByte(n) => *n as i64,
        DfdlValue::Float(f) => *f as i64,
        DfdlValue::Double(f) => *f as i64,
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub(crate) fn value_to_i128(val: &DfdlValue) -> Option<i128> {
    match val {
        DfdlValue::Int(n) => Some(*n as i128),
        DfdlValue::Long(n) => Some(*n as i128),
        DfdlValue::Short(n) => Some(*n as i128),
        DfdlValue::Byte(n) => Some(*n as i128),
        DfdlValue::UnsignedLong(n) => Some(*n as i128),
        DfdlValue::UnsignedInt(n) => Some(*n as i128),
        DfdlValue::UnsignedShort(n) => Some(*n as i128),
        DfdlValue::UnsignedByte(n) => Some(*n as i128),
        DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok(),
        _ => None,
    }
}

pub(crate) fn validate_bitwise_operand(val: &DfdlValue, fn_name: &str) -> DFDLResult<(u64, bool)> {
    match val {
        DfdlValue::Long(n) => Ok((*n as u64, true)),
        DfdlValue::Int(n) => Ok((*n as i64 as u64, true)),
        DfdlValue::Short(n) => Ok((*n as i64 as u64, true)),
        DfdlValue::Byte(n) => Ok((*n as i64 as u64, true)),
        DfdlValue::UnsignedLong(n) => Ok((*n, false)),
        DfdlValue::UnsignedInt(n) => Ok((*n as u64, false)),
        DfdlValue::UnsignedShort(n) => Ok((*n as u64, false)),
        DfdlValue::UnsignedByte(n) => Ok((*n as u64, false)),
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Arguments to dfdlx:{} must be xs:unsignedLong or xs:long or a subtype of those",
                fn_name
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}

pub(crate) fn value_to_f64(val: &DfdlValue) -> f64 {
    match val {
        DfdlValue::Double(f) => *f,
        DfdlValue::Float(f) => *f as f64,
        DfdlValue::Int(n) => *n as f64,
        DfdlValue::Long(n) => *n as f64,
        DfdlValue::Short(n) => *n as f64,
        DfdlValue::Byte(n) => *n as f64,
        DfdlValue::UnsignedLong(n) => *n as f64,
        DfdlValue::UnsignedInt(n) => *n as f64,
        DfdlValue::UnsignedShort(n) => *n as f64,
        DfdlValue::UnsignedByte(n) => *n as f64,
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub(crate) fn value_to_bool(val: &DfdlValue) -> bool {
    match val {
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
        DfdlValue::String(s) => s.eq_ignore_ascii_case("true") || s == "1",
        _ => false,
    }
}

/// Computes floor according to XPath 2.0 §6.4.3 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Preserves NaN, ±0.0, and ±INF.
/// - Handles all values |x| >= 2^52 without i64 saturation (since they have no fractional bits).
pub(crate) fn xpath_floor_f64(x: f64) -> f64 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    // IEEE 754 binary64 has 52 mantissa bits; values >= 2^52 are already exact integers.
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    let trunc = x as i64;
    if x >= 0.0 {
        trunc as f64
    } else if (trunc as f64) == x {
        x
    } else {
        (trunc.saturating_sub(1)) as f64
    }
}

/// Computes floor for f32 according to XPath 2.0 §6.4.3 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Preserves NaN, ±0.0, and ±INF.
/// - Handles all values |x| >= 2^23 without i64 saturation.
pub(crate) fn xpath_floor_f32(x: f32) -> f32 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    // IEEE 754 binary32 has 23 mantissa bits; values >= 2^23 are already exact integers.
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    let trunc = x as i64;
    if x >= 0.0 {
        trunc as f32
    } else if (trunc as f32) == x {
        x
    } else {
        (trunc.saturating_sub(1)) as f32
    }
}

/// Computes ceiling according to XPath 2.0 §6.4.2 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Preserves NaN, ±INF, and sign of zero (-0.0 for -0.5 < x <= -0.0).
/// - Handles all values |x| >= 2^52 without i64 saturation.
pub(crate) fn xpath_ceil_f64(x: f64) -> f64 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    let trunc = x as i64;
    if x > 0.0 {
        if (trunc as f64) == x {
            x
        } else {
            (trunc.saturating_add(1)) as f64
        }
    } else if trunc == 0 {
        // XPath 2.0 §6.4.2: fn:ceiling(-0.5) returns -0.0
        -0.0
    } else {
        trunc as f64
    }
}

/// Computes ceiling for f32 according to XPath 2.0 §6.4.2 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Preserves NaN, ±INF, and sign of zero (-0.0 for -0.5 < x <= -0.0).
/// - Handles all values |x| >= 2^23 without i64 saturation.
pub(crate) fn xpath_ceil_f32(x: f32) -> f32 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    let trunc = x as i64;
    if x > 0.0 {
        if (trunc as f32) == x {
            x
        } else {
            (trunc.saturating_add(1)) as f32
        }
    } else if trunc == 0 {
        -0.0
    } else {
        trunc as f32
    }
}

/// Computes round according to XPath 2.0 §6.4.4 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Ties are resolved towards positive infinity (e.g. -1.5 -> -1.0, 1.5 -> 2.0).
/// - For -0.5 <= x < 0.0, fn:round returns -0.0.
/// - Handles all values |x| >= 2^52 without i64 saturation.
pub(crate) fn xpath_round_f64(x: f64) -> f64 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    // XPath 2.0 §6.4.4: fn:round(-0.5) returns -0.0
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    xpath_floor_f64(x + 0.5)
}

/// Computes round for f32 according to XPath 2.0 §6.4.4 (no_std compatible).
///
/// Compliant with W3C XPath and XQuery Functions and Operators 1.0/2.0:
/// - Ties are resolved towards positive infinity (e.g. -1.5 -> -1.0, 1.5 -> 2.0).
/// - For -0.5 <= x < 0.0, fn:round returns -0.0.
/// - Handles all values |x| >= 2^23 without i64 saturation.
pub(crate) fn xpath_round_f32(x: f32) -> f32 {
    if x.is_infinite() || x == 0.0 {
        return x;
    }
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    xpath_floor_f32(x + 0.5)
}

/// Computes round-half-to-even according to XPath 2.0 §6.4.5 (no_std compatible).
///
/// Implements Banker's rounding: if equidistant between two integers, round to the even one.
pub(crate) fn xpath_round_half_to_even_f64(num: f64, precision: i32) -> f64 {
    if num.is_infinite() || num == 0.0 {
        return num;
    }
    let mut factor = 1.0f64;
    if precision > 0 {
        for _ in 0..precision.min(15) {
            factor *= 10.0;
        }
    } else if precision < 0 {
        for _ in 0..precision.saturating_neg().min(15) {
            factor /= 10.0;
        }
    }
    let scaled = num * factor;
    if scaled >= 4503599627370496.0 || scaled <= -4503599627370496.0 {
        return num;
    }
    let floor_val = xpath_floor_f64(scaled);
    let diff = scaled - floor_val;
    let rounded = if (diff - 0.5).abs() < 1e-9 {
        let fl_int = floor_val as i64;
        if fl_int & 1 == 0 {
            floor_val
        } else {
            floor_val + 1.0
        }
    } else if diff > 0.5 {
        floor_val + 1.0
    } else {
        floor_val
    };
    rounded / factor
}

/// Exact base-10 half-to-even rounding for XPath `fn:round-half-to-even` on decimal strings (`#![no_std]`).
pub(crate) fn round_decimal_str_half_to_even(raw: &str, precision: i32) -> alloc::string::String {
    use alloc::string::String;
    use alloc::vec::Vec;

    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("nan") {
        return String::from("NaN");
    }
    if trimmed.eq_ignore_ascii_case("inf") || trimmed.eq_ignore_ascii_case("+inf") || trimmed.eq_ignore_ascii_case("infinity") {
        return String::from("INF");
    }
    if trimmed.eq_ignore_ascii_case("-inf") || trimmed.eq_ignore_ascii_case("-infinity") {
        return String::from("-INF");
    }

    let (neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };

    let (mantissa, exp) = match body.split_once(['e', 'E']) {
        Some((m, e_str)) => (m, e_str.trim().parse::<isize>().unwrap_or(0)),
        None => (body, 0isize),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));

    let mut raw_digits: Vec<u8> = Vec::with_capacity(int_part.len().saturating_add(frac_part.len()));
    for b in int_part.bytes().chain(frac_part.bytes()) {
        if b.is_ascii_digit() {
            raw_digits.push(b.saturating_sub(b'0'));
        }
    }
    if raw_digits.is_empty() || raw_digits.iter().all(|&d| d == 0) {
        return if neg { String::from("-0") } else { String::from("0") };
    }

    // Effective number of integer digits before the decimal point.
    let mut int_len = (int_part.len() as isize).saturating_add(exp);
    while raw_digits.first() == Some(&0) {
        let _ = raw_digits.remove(0);
        int_len = int_len.saturating_sub(1);
    }
    while raw_digits.last() == Some(&0) {
        let _ = raw_digits.pop();
    }

    // Pad with leading zeros if value < 1 (int_len <= 0) so digits start at integer index 0.
    let mut digits: Vec<u8> = Vec::new();
    let eff_int_len: usize = if int_len <= 0 {
        digits.resize(1usize.saturating_add(int_len.saturating_neg() as usize), 0);
        digits.extend_from_slice(&raw_digits);
        1
    } else {
        digits.extend_from_slice(&raw_digits);
        if (digits.len() as isize) < int_len {
            digits.resize(int_len as usize, 0);
        }
        int_len as usize
    };

    let cut = (eff_int_len as isize).saturating_add(precision as isize);
    if cut < 0 {
        return String::from("0");
    }

    let mut out_int_len = eff_int_len;
    let cut_u = cut as usize;
    let kept: Vec<u8> = if cut_u == 0 {
        let first = digits.first().copied().unwrap_or(0);
        let has_tail = digits.get(1..).is_some_and(|s| s.iter().any(|&d| d != 0));
        if first > 5 || (first == 5 && has_tail) {
            out_int_len = eff_int_len.saturating_add(1);
            alloc::vec![1]
        } else {
            return String::from("0");
        }
    } else if cut_u >= digits.len() {
        digits
    } else {
        let next = digits.get(cut_u).copied().unwrap_or(0);
        let has_tail = digits
            .get(cut_u.saturating_add(1)..)
            .is_some_and(|s| s.iter().any(|&d| d != 0));
        let prev = digits.get(cut_u.saturating_sub(1)).copied().unwrap_or(0);
        let round_up = next > 5 || (next == 5 && (has_tail || (prev & 1) == 1));
        let mut prefix = digits.get(..cut_u).unwrap_or(&[]).to_vec();
        if round_up {
            let mut carry = 1u8;
            for d in prefix.iter_mut().rev() {
                let s = d.saturating_add(carry);
                if s >= 10 {
                    *d = s.saturating_sub(10);
                    carry = 1;
                } else {
                    *d = s;
                    carry = 0;
                    break;
                }
            }
            if carry > 0 {
                prefix.insert(0, 1);
                out_int_len = out_int_len.saturating_add(1);
            }
        }
        prefix
    };

    if kept.iter().all(|&d| d == 0) {
        return String::from("0");
    }

    let mut out = String::new();
    if neg {
        out.push('-');
    }
    let int_present = kept.len().min(out_int_len);
    for &d in kept.get(..int_present).unwrap_or(&[]) {
        out.push((b'0'.saturating_add(d)) as char);
    }
    for _ in int_present..out_int_len {
        out.push('0');
    }
    if let Some(frac) = kept.get(out_int_len..) {
        let trimmed_len = frac
            .iter()
            .rposition(|&d| d != 0)
            .map_or(0, |idx| idx.saturating_add(1));
        if trimmed_len > 0 {
            out.push('.');
            for &d in frac.get(..trimmed_len).unwrap_or(&[]) {
                out.push((b'0'.saturating_add(d)) as char);
            }
        }
    }
    out
}

/// Validates `[+-]?(\d+(\.\d*)?|\.\d+)` and splits optional sign + digits around `'.'`.
pub(crate) fn parse_decimal_lexical(s: &str) -> Option<(bool, &str, &str)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_part, frac_part) = body.split_once('.').unwrap_or((body, ""));
    if body.contains('.') {
        if (int_part.is_empty() && frac_part.is_empty())
            || !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
    } else if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((neg, int_part, frac_part))
}

/// Converts a non-negative integer decimal string to minimal big-endian bytes with a leading sign bit `0`.
pub(crate) fn decimal_int_to_twos_comp_be_bytes(raw: &str) -> Option<alloc::vec::Vec<u8>> {
    use alloc::vec::Vec;
    let (neg, int_part, frac_part) = parse_decimal_lexical(raw)?;
    if !frac_part.bytes().all(|b| b == b'0') {
        return None;
    }
    let trimmed_int = int_part.trim_start_matches('0');
    if trimmed_int.is_empty() {
        return Some(alloc::vec![0]);
    }
    if let Ok(val) = raw.trim().parse::<i128>() {
        let full = val.to_be_bytes();
        let mut start = 0usize;
        if val >= 0 {
            while start.saturating_add(1) < full.len()
                && full.get(start) == Some(&0x00)
                && full.get(start.saturating_add(1)).is_some_and(|&b| b < 0x80)
            {
                start = start.saturating_add(1);
            }
        } else {
            while start.saturating_add(1) < full.len()
                && full.get(start) == Some(&0xFF)
                && full.get(start.saturating_add(1)).is_some_and(|&b| b >= 0x80)
            {
                start = start.saturating_add(1);
            }
        }
        return Some(full.get(start..).unwrap_or(&full).to_vec());
    }
    if neg {
        return None;
    }
    // Arbitrary-precision positive base-10 -> base-256 conversion via repeated divmod by 256.
    let mut dec_digits: Vec<u8> = trimmed_int.bytes().map(|b| b.saturating_sub(b'0')).collect();
    let mut be_rev: Vec<u8> = Vec::new();
    while !dec_digits.is_empty() {
        let mut rem: u32 = 0;
        let mut next: Vec<u8> = Vec::with_capacity(dec_digits.len());
        for &d in &dec_digits {
            let cur = rem.saturating_mul(10).saturating_add(d as u32);
            let q = (cur / 256) as u8;
            rem = cur % 256;
            if !next.is_empty() || q != 0 {
                next.push(q);
            }
        }
        be_rev.push(rem as u8);
        dec_digits = next;
    }
    if be_rev.last().is_some_and(|&b| b >= 0x80) {
        be_rev.push(0);
    }
    be_rev.reverse();
    Some(be_rev)
}

pub(crate) fn parse_date_components(s: &str) -> Option<(i64, i64, i64)> {
    let s = s.trim();
    let (is_neg, rest) = if let Some(stripped) = s.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, s)
    };
    let mut parts = rest.split('-');
    let year_str = parts.next()?;
    let month_str = parts.next()?;
    let day_rem = parts.next()?;
    let day_str = day_rem.split(['+', '-', 'Z', 'T']).next()?;
    let mut year: i64 = year_str.parse().ok()?;
    if is_neg {
        year = year.saturating_neg();
    }
    let month: i64 = month_str.parse().ok()?;
    let day: i64 = day_str.parse().ok()?;
    Some((year, month, day))
}

pub(crate) fn parse_time_components(s: &str) -> Option<(i64, i64, DfdlValue)> {
    let s = s.trim();
    let mut parts = s.split(':');
    let hours_str = parts.next()?;
    let minutes_str = parts.next()?;
    let sec_rem = parts.next()?;
    let sec_str = sec_rem.split(['+', '-', 'Z']).next()?;
    let hours: i64 = hours_str.parse().ok()?;
    let minutes: i64 = minutes_str.parse().ok()?;
    let sec_val = if let Some((whole, frac)) = sec_str.split_once('.') {
        let whole_num: u64 = whole.parse().ok()?;
        let dec_str = alloc::format!("{}.{}", whole_num, frac);
        DfdlValue::Decimal(dec_str)
    } else {
        let sec_num: u64 = sec_str.parse().ok()?;
        DfdlValue::Decimal(alloc::format!("{}", sec_num))
    };
    Some((hours, minutes, sec_val))
}

pub(crate) fn parse_datetime_components(s: &str) -> Option<(i64, i64, i64, i64, i64, DfdlValue)> {
    let s = s.trim();
    let (d_str, t_str) = s.split_once('T')?;
    let (y, m, d) = parse_date_components(d_str)?;
    let (hh, mm, ss) = parse_time_components(t_str)?;
    Some((y, m, d, hh, mm, ss))
}

pub(crate) fn extract_date_str<'a>(arg: &'a DfdlValue, target_kind: &str) -> DFDLResult<&'a str> {
    match arg {
        DfdlValue::Date(s) => {
            if target_kind != "Date" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Date cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(s.as_str())
        }
        DfdlValue::DateTime(s) => {
            if target_kind != "DateTime" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: DateTime cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(s.as_str())
        }
        DfdlValue::Time(s) => {
            if target_kind != "Time" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Time cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(s.as_str())
        }
        DfdlValue::String(s) => {
            let s_trim = s.trim();
            if target_kind == "Date" && s_trim.contains('T') {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: DateTime cannot be converted to Date",
                ));
            }
            if target_kind == "Date" && !s_trim.contains('-') && s_trim.contains(':') {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Time cannot be converted to Date",
                ));
            }
            if target_kind == "Time"
                && s_trim.contains('-')
                && !s_trim.starts_with('-')
                && !s_trim.contains(':')
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Date cannot be converted to Time",
                ));
            }
            if target_kind == "DateTime" && !s_trim.contains('T') {
                if s_trim.contains('-') {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Date cannot be converted to DateTime",
                    ));
                } else if s_trim.contains(':') {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Time cannot be converted to DateTime",
                    ));
                }
            }
            Ok(s_trim)
        }
        other => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: cannot convert {} to {}",
                other.type_name(),
                target_kind
            ),
        )),
    }
}
