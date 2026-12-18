//! Arbitrary-precision decimal scaling and lexical comparison helpers.
//!
//! # Architecture Role
//!
//! Provides exact base-10 string manipulation for `dfdl-core` binary, packed,
//! BCD, and zoned decimal codecs as well as XPath/expression numeric
//! comparisons. Operating directly on ASCII decimal digit slices avoids the
//! 53-bit significand precision loss and overflow limits of IEEE 754 `f64`
//! when handling `xs:decimal` or `xs:integer` Infoset strings.
//!
//! # Key Invariants
//!
//! - Input strings accept optional surrounding whitespace (via `str::trim`)
//!   and an optional leading `+` or `-` sign, followed by fixed-point base-10
//!   digits with at most one `.` separator. Scientific notation (`e`/`E`) is
//!   rejected.
//! - Zero values (`0`, `-0`, `0.00`, `-0.0`) are canonicalized to non-negative
//!   (`is_negative == false`) by `scale_decimal_string_exact` and
//!   `parse_decimal_parts`.
//! - Scaling by `dfdl:binaryDecimalVirtualPoint` never rounds or truncates
//!   non-zero digits; any loss of significant digits fails unparsing.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) — Simple Types (`xs:decimal`, `xs:integer`)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — `dfdl:binaryDecimalVirtualPoint` scaling
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:decimal` lexical representation
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Numeric comparison semantics

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Scales a fixed-point decimal string `s` by `10^scale` exactly without IEEE
/// floating-point rounding loss.
///
/// Used during unparsing when a physical binary, packed, or zoned decimal
/// format specifies `dfdl:binaryDecimalVirtualPoint = scale`: the logical
/// Infoset value is multiplied by `10^scale` to obtain the unscaled integer
/// digit sequence stored on the wire.
///
/// # Arguments
///
/// * `s` - Fixed-point decimal lexical string (optional whitespace, optional
///   leading `+` or `-`, ASCII digits with optional `.`; no exponent).
/// * `scale` - Power-of-ten exponent (`dfdl:binaryDecimalVirtualPoint`).
///   Positive values shift digits from fraction to integer (padding with `'0'`
///   on the right if needed); negative values divide by `10^|scale|`.
///
/// # Returns
///
/// `Ok((is_negative, digits))` where `digits` is the canonical unsigned integer
/// digit string with leading zeros stripped (or `"0"` when zero), and
/// `is_negative` is `true` only when `s` had a `'-'` sign and the scaled
/// result is non-zero (`-0` canonicalizes to `(false, "0")`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if:
/// - `s` is empty, contains non-ASCII-digit characters, or has no digits.
/// - `scale >= 0` and fractional digits beyond index `scale` are non-zero.
/// - `scale < 0` and any fractional digit is non-zero, or any of the trailing
///   `|scale|` integer digits being divided out is non-zero.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
pub fn scale_decimal_string_exact(s: &str, scale: i32) -> DFDLResult<(bool, alloc::string::String)> {
    use alloc::string::String;
    // Strip surrounding whitespace before checking sign and digit grammar.
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Invalid decimal: {}", s),
        ));
    }
    // Separate optional explicit sign from the unsigned magnitude body.
    let (is_neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    // Split at the first decimal point; validate at least one side is non-empty
    // and every byte in both parts is an ASCII digit (rejecting exponents or extra dots).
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

    // Pre-size digit buffer using saturating arithmetic to avoid capacity overflow on large |scale|.
    let mut digits = String::with_capacity(
        int_part
            .len()
            .saturating_add(frac_part.len())
            .saturating_add(scale.unsigned_abs() as usize),
    );
    digits.push_str(int_part);
    if scale >= 0 {
        // Positive or zero scale: shift `scale` digits out of `frac_part`, zero-padding past its end.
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
        // Negative scale divides by 10^|scale|: any non-zero fractional digit cannot be represented.
        if frac_part.bytes().any(|b| b != b'0') {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Decimal value '{}' has fractional digits incompatible with negative binaryDecimalVirtualPoint {}",
                    s, scale
                ),
            ));
        }
        // Verify that all trailing integer digits discarded by dividing by 10^|scale| are zero.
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
        // Discard the verified-zero trailing digits from the integer buffer.
        digits.truncate(keep);
    }

    // Strip leading zeros and collapse an all-zero result to canonical positive "0".
    let norm = digits.trim_start_matches('0');
    let out = if norm.is_empty() {
        String::from("0")
    } else {
        String::from(norm)
    };
    Ok((is_neg && out != "0", out))
}

/// Splits an arbitrary-precision fixed-point decimal string (without exponent)
/// into normalized `(is_negative, trimmed_int_digits, trimmed_frac_digits)`.
///
/// Performs zero heap allocations by returning slices directly into `s`.
/// Leading `'0'` characters are stripped from the integer slice and trailing
/// `'0'` characters are stripped from the fractional slice so that both slices
/// are empty if and only if the value is zero.
///
/// # Arguments
///
/// * `s` - Input decimal string (optional whitespace, optional `+`/`-`,
///   ASCII digits with optional `.`).
///
/// # Returns
///
/// `Some((is_negative, int_digits, frac_digits))` on valid fixed-point syntax,
/// where `is_negative` is forced to `false` when both `int_digits` and
/// `frac_digits` are empty (canonicalizing `-0` / `-0.0`). Returns `None` if
/// `s` has no digits or contains non-digit characters (such as `e`/`E`).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn parse_decimal_parts(s: &str) -> Option<(bool, &str, &str)> {
    // Trim whitespace and extract optional leading sign.
    let t = s.trim();
    let (neg, unsigned) = if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = t.strip_prefix('+') {
        (false, rest)
    } else {
        (false, t)
    };
    // Split at optional decimal point and reject empty/non-ASCII-digit inputs.
    let (int_raw, frac_raw) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if (int_raw.is_empty() && frac_raw.is_empty())
        || !int_raw.bytes().all(|b| b.is_ascii_digit())
        || !frac_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // Canonicalize integer (strip leading zeros) and fraction (strip trailing zeros).
    let int_trim = int_raw.trim_start_matches('0');
    let frac_trim = frac_raw.trim_end_matches('0');
    // Force `-0` / `-0.0` to non-negative so zero compares equal regardless of sign.
    Some((
        neg && (!int_trim.is_empty() || !frac_trim.is_empty()),
        int_trim,
        frac_trim,
    ))
}

/// Compares two arbitrary-precision base-10 decimal strings (without exponent)
/// mathematically without IEEE 754 floating-point precision loss.
///
/// Delegates structural normalization to `parse_decimal_parts`, then compares
/// signs followed by unsigned integer length, integer digits, and fractional
/// digits. Because leading integer zeros and trailing fractional zeros are
/// stripped, standard byte-wise lexicographic comparison on equal-length
/// integers and arbitrary-length fractions matches exact numerical order.
///
/// # Arguments
///
/// * `left` - Left-hand fixed-point decimal string.
/// * `right` - Right-hand fixed-point decimal string.
///
/// # Returns
///
/// `Some(core::cmp::Ordering)` if both strings are valid fixed-point decimals,
/// or `None` if either operand fails `parse_decimal_parts`.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn cmp_decimal_str_arbitrary(left: &str, right: &str) -> Option<core::cmp::Ordering> {
    // Parse and zero-canonicalize both operands; bail out if either is non-decimal.
    let (l_neg, l_int, l_frac) = parse_decimal_parts(left)?;
    let (r_neg, r_int, r_frac) = parse_decimal_parts(right)?;
    // Differing signs immediately determine order (`-0` was already normalized to false).
    if l_neg != r_neg {
        return Some(if l_neg {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        });
    }
    // Compare unsigned magnitudes: integer digit count, then integer digits, then fractional digits.
    let mag_ord = l_int
        .len()
        .cmp(&r_int.len())
        .then_with(|| l_int.cmp(r_int))
        .then_with(|| l_frac.cmp(r_frac));
    // Negative numbers reverse the magnitude ordering.
    Some(if l_neg { mag_ord.reverse() } else { mag_ord })
}


/// Parses a canonical non-negative integral decimal string (for example
/// `"42"`, `"+42"`, `"42.0"`, or `".0"`) into `usize`.
///
/// Used when DFDL lengths, occurs counts, or XPath numeric results are
/// represented as `xs:decimal` strings (such as `"5.0"`) that must be checked
/// for exact integrality and non-negativity before indexing or sizing.
///
/// # Arguments
///
/// * `s` - Decimal string (optional whitespace, optional `'+'`, ASCII digits,
///   and optional `'.'` followed exclusively by `'0'` digits).
///
/// # Returns
///
/// `Some(value)` when `s` represents a non-negative integer within `usize`
/// range, or `None` for negative inputs (including `"-0"`), empty strings,
/// non-zero fractional digits, non-digit characters, or `usize` overflow.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression Language
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[must_use]
pub(crate) fn parse_non_neg_integral_decimal(s: &str) -> Option<usize> {
    // Reject any negative sign immediately (including "-0").
    let trimmed = s.trim();
    if trimmed.starts_with('-') {
        return None;
    }
    // Strip optional '+' prefix and reject empty body.
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if unsigned.is_empty() {
        return None;
    }
    if let Some((int_part, frac_part)) = unsigned.split_once('.') {
        // Reject bare "." or any non-zero digit after the decimal point.
        if (int_part.is_empty() && frac_part.is_empty())
            || !frac_part.bytes().all(|b| b == b'0')
        {
            return None;
        }
        // Treat ".0" / ".00" (empty integer part with zero fraction) as 0.
        if int_part.is_empty() {
            return Some(0);
        }
        int_part.parse::<usize>().ok()
    } else {
        // Integer-only representation: delegate ASCII digit validation and bounds check to usize::parse.
        unsigned.parse::<usize>().ok()
    }
}

