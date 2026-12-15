//! Arbitrary-precision decimal scaling and lexical comparison helpers.
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169).

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Scales a decimal string `s` by `10^scale` exactly without IEEE floating-point rounding loss.
///
/// Returns `(is_negative, scaled_integer_digits_string)` and rejects non-zero discarded fractional digits.
pub fn scale_decimal_string_exact(s: &str, scale: i32) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Invalid decimal: {}", s),
        ));
    }
    let (is_neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_part, frac_part) = body.split_once('.').unwrap_or((body, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Invalid decimal: {}", s),
        ));
    }

    let mut digits = String::with_capacity(
        int_part
            .len()
            .saturating_add(frac_part.len())
            .saturating_add(scale.unsigned_abs() as usize),
    );
    digits.push_str(int_part);
    if scale >= 0 {
        let shift = scale as usize;
        let mut frac_chars = frac_part.chars();
        for _ in 0..shift {
            if let Some(ch) = frac_chars.next() {
                digits.push(ch);
            } else {
                digits.push('0');
            }
        }
        // Reject leftover non-zero fractional digits beyond binaryDecimalVirtualPoint.
        if frac_chars.any(|c| c != '0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' has fractional digits beyond binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
    } else {
        if frac_part.bytes().any(|b| b != b'0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' has fractional digits incompatible with negative binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
        let drop_cnt = scale.unsigned_abs() as usize;
        let keep = int_part.len().saturating_sub(drop_cnt);
        let dropped = int_part.get(keep..).unwrap_or(int_part);
        if dropped.bytes().any(|b| b != b'0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' loses non-zero integer digits under negative binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
        digits.truncate(keep);
    }

    let norm = digits.trim_start_matches('0');
    let out = if norm.is_empty() {
        String::from("0")
    } else {
        String::from(norm)
    };
    Ok((is_neg && out != "0", out))
}

/// Splits an arbitrary-precision decimal string (without exponent) into normalized
/// `(is_negative, trimmed_int_digits, trimmed_frac_digits)`.
pub(crate) fn parse_decimal_parts(s: &str) -> Option<(bool, &str, &str)> {
    let t = s.trim();
    let (neg, unsigned) = if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = t.strip_prefix('+') {
        (false, rest)
    } else {
        (false, t)
    };
    let (int_raw, frac_raw) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (int_raw.is_empty() && frac_raw.is_empty())
        || !int_raw.bytes().all(|b| b.is_ascii_digit())
        || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int_trim = int_raw.trim_start_matches('0');
    let frac_trim = frac_raw.trim_end_matches('0');
    Some((
        neg && (!int_trim.is_empty() || !frac_trim.is_empty()),
        int_trim,
        frac_trim,
    ))
}

/// Compares two arbitrary-precision base-10 decimal strings (without exponent) without floating-point loss.
pub(crate) fn cmp_decimal_str_arbitrary(left: &str, right: &str) -> Option<core::cmp::Ordering> {
    let (l_neg, l_int, l_frac) = parse_decimal_parts(left)?;
    let (r_neg, r_int, r_frac) = parse_decimal_parts(right)?;
    if l_neg != r_neg {
        return Some(if l_neg {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        });
    }
    let mag_ord = l_int
        .len()
        .cmp(&r_int.len())
        .then_with(|| l_int.cmp(r_int))
        .then_with(|| l_frac.cmp(r_frac));
    Some(if l_neg { mag_ord.reverse() } else { mag_ord })
}


/// Parses a canonical non-negative integral decimal string (e.g. `"42"`, `"42.0"`)
/// into `usize`. Returns `None` for negative, empty, or non-integral fractional values.
#[must_use]
pub(crate) fn parse_non_neg_integral_decimal(s: &str) -> Option<usize> {
    let trimmed = s.trim();
    if trimmed.starts_with('-') {
        return None;
    }
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if unsigned.is_empty() {
        return None;
    }
    if let Some((int_part, frac_part)) = unsigned.split_once('.') {
        if (int_part.is_empty() && frac_part.is_empty())
            || !frac_part.bytes().all(|b| b == b'0')
        {
            return None;
        }
        if int_part.is_empty() {
            return Some(0);
        }
        int_part.parse::<usize>().ok()
    } else {
        unsigned.parse::<usize>().ok()
    }
}

