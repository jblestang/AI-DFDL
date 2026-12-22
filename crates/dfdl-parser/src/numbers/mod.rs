//! Numeric and boolean text-parsing utilities for the DFDL parser kernel.
//!
//! This module implements both lax (`dfdl:textNumberCheckPolicy="lax"`) and
//! strict (`dfdl:textNumberCheckPolicy="strict"`) lexical decoding for integer,
//! floating-point, and boolean text representations, together with arbitrary-radix
//! unsigned integer conversion for binary/octal/hex/base-N text numbers.
//!
//! # Architecture
//!
//! - Direction-agnostic pattern compilation, affix/sign extraction, grouping
//!   validation, and virtual-decimal (`V`) / scaling (`P`) normalization live in
//!   `dfdl_core::kernel::shared::numbers` and are re-exported here for sibling parser
//!   submodules.
//! - This module adapts those shared primitives into concrete Rust targets
//!   (`i64`, `u64`, `f32`, `f64`, `bool`, and normalized `ParsedFloat` values).
//!
//! # Key Invariants
//!
//! - **Exact `i64::MIN` boundary handling**: signed integer parsers decode an
//!   unsigned `u64` magnitude paired with a sign boolean so `-9223372036854775808`
//!   (`i64::MIN`) is accepted without intermediate signed overflow.
//! - **Single-rounding float conversion**: `ParsedFloat::Finite` retains a
//!   normalized ASCII decimal/scientific representation until `into_f32` or
//!   `into_f64` parses directly into the final IEEE-754 width.
//! - **Separator disambiguation**: when both `decimal_sep` and `grouping_sep`
//!   are `"."`, `effective_decimal_sep` disables the decimal separator so `.`
//!   unambiguously serves as the grouping separator.
//! - **Bounded exponent expansion**: integer parsers cap scientific-notation
//!   expansion at 20 decimal digits via `expand_exponent_checked` to prevent
//!   unbounded allocations on inputs such as `1E999999999`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (text padding and trimming)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (boolean text representation)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (number text representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (text number patterns)
//! - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (special values and checking policies)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (virtual decimal point and scaling)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (numeric and boolean lexical spaces)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::schema::types::TextTrimKind;

/// Strips outer whitespace, commas, and a single leading currency/prefix symbol for
/// flexible test-only numeric parsing.
///
/// # Arguments
///
/// * `s` - Raw input slice that may carry outer whitespace, ASCII commas `,`, and
///   at most one leading `$`, `#`, `€`, or `£` symbol.
///
/// # Returns
///
/// An owned `String` normalized for downstream flexible integer helpers.
///
/// # Edge Cases
///
/// * All `,` characters anywhere in the trimmed string are removed unconditionally.
/// * Only the first leading `$`, `#`, `€`, or `£` is stripped, followed by
///   `trim_start` to drop any space between the prefix symbol and digits.
#[cfg(test)]
pub(crate) fn sanitize_numeric_string(s: &str) -> String {
    use alloc::string::ToString;
    // Trim leading/trailing whitespace before stripping commas and prefix symbols.
    let mut clean = s.trim().to_string();
    if clean.contains(',') {
        clean = clean.replace(',', "");
    }
    // Strip at most one leading currency or hash prefix, then any intervening space.
    if clean.starts_with('$')
        || clean.starts_with('#')
        || clean.starts_with('€')
        || clean.starts_with('£')
    {
        // Safe to remove byte index 0 because `starts_with` matched a single-scalar prefix.
        clean.remove(0);
        clean = clean.trim_start().to_string();
    }
    clean
}

/// Parses a flexible signed 64-bit integer from decimal, hexadecimal, or
/// zero-fractional decimal text (test-only helper).
///
/// # Arguments
///
/// * `s` - Input string sanitized via `sanitize_numeric_string`.
///
/// # Returns
///
/// `Some(i64)` when `s` represents a valid signed 64-bit integer, or `None` if
/// empty, non-integer, or out of `i64` range.
///
/// # Edge Cases
///
/// * Recognizes `"0x"` / `"0X"` and `"-0x"` / `"-0X"` hexadecimal prefixes; note
///   that `"-0x8000000000000000"` yields `None` because positive parsing precedes
///   `checked_neg`.
/// * Accepts a trailing `'.'` followed exclusively by zero or more `'0'` digits.
#[cfg(test)]
pub(crate) fn parse_flexible_int_i64(s: &str) -> Option<i64> {
    let clean = sanitize_numeric_string(s);
    if clean.is_empty() {
        return None;
    }
    // Handle positive hexadecimal literals.
    if clean.starts_with("0x") || clean.starts_with("0X") {
        return i64::from_str_radix(&clean[2..], 16).ok();
    }
    // Handle negative hexadecimal literals without signed overflow on negation.
    if clean.starts_with("-0x") || clean.starts_with("-0X") {
        return i64::from_str_radix(&clean[3..], 16).ok().and_then(|v| v.checked_neg());
    }
    // Accept decimal notation only when every fractional character is `'0'`.
    if let Some((int_part, dec_part)) = clean.split_once('.') {
        if dec_part.chars().all(|c| c == '0') {
            return int_part.parse::<i64>().ok();
        }
        return None;
    }
    clean.parse::<i64>().ok()
}

/// Parses a flexible unsigned 64-bit integer from decimal, hexadecimal, or
/// zero-fractional decimal text (test-only helper).
///
/// # Arguments
///
/// * `s` - Input string sanitized via `sanitize_numeric_string`.
///
/// # Returns
///
/// `Some(u64)` when `s` represents a valid unsigned 64-bit integer, or `None`
/// for negative values, non-zero fractional parts, or `u64` overflow.
///
/// # Edge Cases
///
/// * Strips an optional leading `'+'` sign before checking `"0x"` / `"0X"`.
/// * Accepts a decimal point `'.'` only when all trailing characters are `'0'`.
#[cfg(test)]
pub(crate) fn parse_flexible_uint_u64(s: &str) -> Option<u64> {
    let clean = sanitize_numeric_string(s);
    // Allow a single optional leading '+' on unsigned inputs.
    let s_ref = clean.strip_prefix('+').unwrap_or(&clean);
    if s_ref.is_empty() {
        return None;
    }
    // Handle unsigned hexadecimal literals.
    if s_ref.starts_with("0x") || s_ref.starts_with("0X") {
        return u64::from_str_radix(&s_ref[2..], 16).ok();
    }
    // Allow trailing `.0*` only when no non-zero fractional digits exist.
    if let Some((int_part, dec_part)) = s_ref.split_once('.') {
        if dec_part.chars().all(|c| c == '0') {
            return int_part.parse::<u64>().ok();
        }
        return None;
    }
    s_ref.parse::<u64>().ok()
}

/// Parses a base-10 signed integer under DFDL lax checking policy without exponent
/// support (test-only convenience wrapper).
///
/// Unlike `parse_flexible_int_i64`, this rejects `"0x"` hex prefixes and currency
/// symbols while allowing grouping separators and `.0*` decimal tails.
///
/// # Arguments
///
/// * `s` - Raw text representation to parse.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator` token (or `""`).
///
/// # Returns
///
/// `Some(i64)` on valid lax base-10 integer syntax within `i64` bounds; `None`
/// otherwise.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="lax"`)
#[cfg(test)]
pub(crate) fn parse_lax_decimal_int_i64(s: &str, grouping_sep: &str) -> Option<i64> {
    parse_lax_decimal_int_i64_with_exp(s, ".", grouping_sep, None, false)
}

/// Parses a lax decimal integer (with optional scientific exponent) into `(is_neg, abs_u64)`.
///
/// Returning the sign flag separately from the unsigned `u64` magnitude lets
/// signed callers accept `i64::MIN` without intermediate signed overflow while
/// allowing unsigned callers to accept `"-0"` and reject negative non-zero values.
///
/// # Arguments
///
/// * `s` - Raw text representation; leading and trailing whitespace is trimmed.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator` (may be space-separated alternatives).
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator` (stripped from integer part without group-size checks).
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`; `None` defaults to `'E'`/`'e'`, and `Some("")` matches sign-introduced exponents.
/// * `ignore_case` - Whether exponent matching ignores ASCII/Unicode case.
///
/// # Returns
///
/// `Some((is_neg, abs_val))` when the scaled value is an exact integer fitting in
/// `u64`, or `None` on malformed syntax, non-zero fractional remainder, or overflow.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (lax number parsing and separator properties)
fn parse_lax_decimal_abs_u64(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, u64)> {
    // Lax mode allows arbitrary outer whitespace around the numeric token.
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Extract a single optional leading sign (`-` or `+`).
    let (is_neg, unsigned) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    // Suppress `.` as decimal separator when grouping_sep is also `.` to avoid ambiguity.
    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    // Lax mode allows both `E` and `e` (`strict_default_e_case = false`).
    let (mant, exp_tail_opt) =
        split_exponent_parts(unsigned, exp_rep, eff_dec_sep, ignore_case, false)?;
    // Split mantissa into integer and optional fractional slices around the decimal separator.
    let (int_part, dec_part_opt) =
        if let Some((idx, sep_len)) = find_decimal_sep_in(mant, eff_dec_sep) {
            (
                mant.get(..idx).unwrap_or(""),
                Some(mant.get(idx.saturating_add(sep_len)..).unwrap_or("")),
            )
        } else {
            (mant, None)
        };
    // Strip all occurrences of grouping_sep from the integer part (lax ignores group lengths).
    let clean_int = if !grouping_sep.is_empty() && int_part.contains(grouping_sep) {
        int_part.replace(grouping_sep, "")
    } else {
        alloc::string::String::from(int_part)
    };
    if !clean_int.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let final_int_owned;
    let int_slice: &str = if let Some(exp_tail) = exp_tail_opt {
        // Validate that the exponent tail contains at least one ASCII digit after optional sign.
        let exp_digs = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digs.is_empty() || !exp_digs.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // Build canonical `<int>[.<dec>]E<exp>` string so `expand_exponent_checked` can shift the decimal point.
        let combined = if let Some(dec) = dec_part_opt {
            if (clean_int.is_empty() && dec.is_empty())
                || !dec.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            alloc::format!("{}.{}E{}", clean_int, dec, exp_tail)
        } else {
            if clean_int.is_empty() {
                return None;
            }
            alloc::format!("{}E{}", clean_int, exp_tail)
        };
        // Bound expanded length to 20 digits (max `u64` width) to prevent memory exhaustion.
        let expanded = super::rounding::expand_exponent_checked(&combined, 20)?;
        // Reject values that retain non-zero fractional digits after exponent scaling.
        if expanded.contains('.') {
            return None;
        }
        final_int_owned = expanded;
        &final_int_owned
    } else if let Some(dec_part) = dec_part_opt {
        // Without an exponent, fractional digits are valid for integers only if all are `'0'`.
        if clean_int.is_empty() || !dec_part.bytes().all(|b| b == b'0') {
            return None;
        }
        &clean_int
    } else if clean_int.is_empty() {
        return None;
    } else {
        &clean_int
    };
    // Parse the final integral digit string as an unsigned 64-bit magnitude.
    let abs_val = int_slice.parse::<u64>().ok()?;
    Some((is_neg, abs_val))
}

/// Parses a signed 64-bit integer under DFDL lax checking policy with optional
/// scientific notation support.
///
/// # Arguments
///
/// * `s` - Raw text representation to parse.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching is case-insensitive.
///
/// # Returns
///
/// `Some(i64)` when `s` parses to an exact integer within `[i64::MIN..=i64::MAX]`,
/// including `i64::MIN`, or `None` on invalid syntax, fractional remainder, or overflow.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (lax number checking and exponent representation)
pub(crate) fn parse_lax_decimal_int_i64_with_exp(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    let (is_neg, abs_val) =
        parse_lax_decimal_abs_u64(s, decimal_sep, grouping_sep, exp_rep, ignore_case)?;
    if is_neg {
        // `|i64::MIN|` equals `i64::MAX as u64 + 1`; handle it explicitly before casting.
        let max_neg = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg {
            None
        } else if abs_val == max_neg {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        None
    } else {
        Some(abs_val as i64)
    }
}

/// Parses an unsigned 64-bit integer under DFDL lax checking policy with optional
/// scientific notation support.
///
/// # Arguments
///
/// * `s` - Raw text representation to parse.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching is case-insensitive.
///
/// # Returns
///
/// `Some(u64)` when `s` parses to a non-negative integer within `[0..=u64::MAX]`,
/// or `None` on invalid syntax, non-zero negative values, fractional remainder, or overflow.
///
/// # Edge Cases
///
/// * Negative zero (`"-0"`, `"-0.0"`) yields `Some(0)` because `abs_val == 0`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (lax number checking and exponent representation)
pub(crate) fn parse_lax_decimal_uint_u64_with_exp(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    let (is_neg, abs_val) =
        parse_lax_decimal_abs_u64(s, decimal_sep, grouping_sep, exp_rep, ignore_case)?;
    // Allow `-0` (`abs_val == 0`) while rejecting strictly negative integers.
    if is_neg && abs_val > 0 {
        None
    } else {
        Some(abs_val)
    }
}

/// Parses a flexible boolean token for test helpers using common truthy/falsy literals.
///
/// # Arguments
///
/// * `s` - Raw text token; outer whitespace is trimmed and comparison is case-insensitive.
///
/// # Returns
///
/// * `Some(true)` for `"true"`, `"1"`, `"yes"`, `"y"`, `"t"`, `"on"`.
/// * `Some(false)` for `"false"`, `"0"`, `"no"`, `"n"`, `"f"`, `"off"`.
/// * `None` for empty or unrecognized tokens.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (boolean text representation context)
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:boolean` lexical values `"true"`, `"false"`, `"1"`, `"0"`)
#[cfg(test)]
pub(crate) fn parse_flexible_bool(s: &str) -> Option<bool> {
    let clean = s.trim();
    if clean.is_empty() {
        return None;
    }
    // Normalize case so `"TRUE"`, `"Yes"`, `"Off"`, etc. match uniformly.
    let lower = clean.to_lowercase();
    match lower.as_str() {
        "true" | "1" | "yes" | "y" | "t" | "on" => Some(true),
        "false" | "0" | "no" | "n" | "f" | "off" => Some(false),
        _ => None,
    }
}

/// Intermediate decoded floating-point value preserved prior to target IEEE-754 rounding.
///
/// Storing finite values as normalized ASCII decimal/scientific strings avoids
/// double rounding that would otherwise occur if text were first parsed into `f64`
/// and subsequently narrowed to `f32`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (text floating-point representation)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedFloat {
    /// IEEE-754 quiet Not-a-Number (`dfdl:textStandardNaNRep` or `"NaN"`).
    NaN,
    /// Positive infinity (`+INF`, `+Infinity`, or configured `dfdl:textStandardInfinityRep`).
    PosInf,
    /// Negative infinity (`-INF`, `-Infinity`, or negative-affixed infinity rep).
    NegInf,
    /// Normalized unsigned finite value paired with its sign flag.
    ///
    /// * `is_neg`: whether the parsed value carries a negative sign (including `-0.0`).
    /// * `repr`: unsigned ASCII decimal or `E`-notation string using `.` as decimal separator.
    Finite { is_neg: bool, repr: String },
}

impl ParsedFloat {
    /// Converts this decoded float directly into an IEEE-754 single-precision `f32`.
    ///
    /// Parsing directly from `repr` prevents double rounding via `f64`.
    ///
    /// # Returns
    ///
    /// `Some(f32)` on valid special values or finite values representable in `f32`
    /// (including subnormals and signed zero `-0.0`), or `None` if `repr` overflows
    /// `f32::MAX` to infinity or fails to parse.
    pub(crate) fn into_f32(self) -> Option<f32> {
        match self {
            Self::NaN => Some(f32::NAN),
            Self::PosInf => Some(f32::INFINITY),
            Self::NegInf => Some(f32::NEG_INFINITY),
            Self::Finite { is_neg, repr } => {
                let v = repr.parse::<f32>().ok()?;
                // Reject finite strings whose magnitude overflows `f32` to infinity.
                if !v.is_finite() {
                    return None;
                }
                Some(if is_neg { -v } else { v })
            }
        }
    }

    /// Converts this decoded float directly into an IEEE-754 double-precision `f64`.
    ///
    /// # Returns
    ///
    /// `Some(f64)` on valid special values or finite values representable in `f64`
    /// (including subnormals and signed zero `-0.0`), or `None` if `repr` overflows
    /// `f64::MAX` to infinity or fails to parse.
    pub(crate) fn into_f64(self) -> Option<f64> {
        match self {
            Self::NaN => Some(f64::NAN),
            Self::PosInf => Some(f64::INFINITY),
            Self::NegInf => Some(f64::NEG_INFINITY),
            Self::Finite { is_neg, repr } => {
                let v = repr.parse::<f64>().ok()?;
                // Reject finite strings whose magnitude overflows `f64` to infinity.
                if !v.is_finite() {
                    return None;
                }
                Some(if is_neg { -v } else { v })
            }
        }
    }
}

/// Parses a flexible `f64` using default separators (`"."` decimal, `""` grouping)
/// and standard special-value spellings (test-only helper).
///
/// # Arguments
///
/// * `s` - Raw input string; outer whitespace is trimmed.
///
/// # Returns
///
/// `Some(f64)` for standard `NaN`/`INF`/`Infinity` variants or valid decimal/scientific
/// floats within `f64` range; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_flexible_f64(s: &str) -> Option<f64> {
    let clean = s.trim();
    // Fast-path common XML/IEEE special tokens before delegating to property-aware parsing.
    match clean {
        "NaN" | "nan" | "NAN" => return Some(f64::NAN),
        "INF" | "inf" | "Infinity" | "infinity" | "+INF" | "+inf" | "+Infinity" | "+infinity" => {
            return Some(f64::INFINITY)
        }
        "-INF" | "-inf" | "-Infinity" | "-infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    parse_flexible_f64_with_props(s, ".", "", None, None, None, false)
}

/// Parses a floating-point number under DFDL lax checking policy with explicit
/// separator and special-token properties, returning a width-neutral `ParsedFloat`.
///
/// # Arguments
///
/// * `s` - Raw text representation; outer whitespace is trimmed.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator` (stripped from integer part only).
/// * `nan_rep` - Optional `dfdl:textStandardNaNRep` (defaults to `"NaN"`).
/// * `inf_rep` - Optional `dfdl:textStandardInfinityRep` (defaults to `"Infinity"` / `"INF"` / `"Inf"`).
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep` (defaults to `'E'`/`'e'`).
/// * `ignore_case` - Whether special tokens and exponent separators match case-insensitively.
///
/// # Returns
///
/// `Some(ParsedFloat)` for valid special values or finite decimal/scientific strings,
/// or `None` on malformed mantissa/exponent syntax or unconfigured `.` characters.
///
/// # Edge Cases
///
/// * When `decimal_sep == "."` and `grouping_sep == "."`, `effective_decimal_sep`
///   disables the decimal separator so `.` is stripped strictly as a grouping token.
/// * Grouping separators are stripped only from the integer portion before the
///   effective decimal separator so malformed separators in fractional digits fail.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (text number separators and special reps)
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="lax"`)
pub(crate) fn parse_flexible_float_with_props(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<ParsedFloat> {
    use alloc::string::ToString;
    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    let clean = s.trim();
    // Recognize bare or signed NaN / Infinity tokens prior to numeric decomposition.
    if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, true, true) {
        return Some(special);
    }
    // Strip an optional leading `+`, then record an optional leading `-`.
    let s_ref = clean.strip_prefix('+').unwrap_or(clean);
    if s_ref.is_empty() {
        return None;
    }
    let (is_neg, core) = if let Some(stripped) = s_ref.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, s_ref)
    };
    // Lax float parsing allows both `E` and `e` when `exp_rep` is default.
    let (mant_raw, exp_tail_opt) =
        split_exponent_parts(core, exp_rep, eff_dec_sep, ignore_case, false)?;
    // Separate integer digits from any decimal-separator tail so grouping_sep is only stripped from the integer part.
    let (int_slice, dec_tail) = if let Some((idx, _)) = find_decimal_sep_in(mant_raw, eff_dec_sep) {
        (mant_raw.get(..idx)?, Some(mant_raw.get(idx..)?))
    } else {
        (mant_raw, None)
    };
    let without_grp = if !grouping_sep.is_empty() && int_slice.contains(grouping_sep) {
        let clean_int = int_slice.replace(grouping_sep, "");
        if let Some(tail) = dec_tail {
            alloc::format!("{}{}", clean_int, tail)
        } else {
            clean_int
        }
    } else {
        mant_raw.to_string()
    };
    // Reject stray ASCII '.' when custom separators do not use '.' as decimal or grouping separator.
    if !eff_dec_sep.is_empty()
        && !decimal_sep_contains(eff_dec_sep, ".")
        && grouping_sep != "."
        && without_grp.contains('.')
    {
        return None;
    }
    // Normalize any non-`.` decimal separator (e.g. `,`) to `.` for Rust's float parser.
    let norm_dec = if let Some((idx, sep_len)) = find_decimal_sep_in(&without_grp, eff_dec_sep) {
        let matched = without_grp.get(idx..idx.saturating_add(sep_len)).unwrap_or("");
        if matched != "." && !matched.is_empty() {
            let mut out = String::with_capacity(without_grp.len());
            out.push_str(without_grp.get(..idx).unwrap_or(""));
            out.push('.');
            out.push_str(without_grp.get(idx.saturating_add(sep_len)..).unwrap_or(""));
            out
        } else {
            without_grp
        }
    } else {
        without_grp
    };
    // Validate that the mantissa has >= 1 ASCII digit overall and no non-digit characters.
    let (dec_i, dec_f_opt) = match norm_dec.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (norm_dec.as_str(), None),
    };
    let mant_ok = (!dec_i.is_empty() || dec_f_opt.is_some_and(|f| !f.is_empty()))
        && dec_i.bytes().all(|b| b.is_ascii_digit())
        && dec_f_opt.is_none_or(|f| f.bytes().all(|b| b.is_ascii_digit()));
    if !mant_ok {
        return None;
    }
    // Validate exponent digits when an exponent suffix is present.
    if let Some(exp_tail) = exp_tail_opt {
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let norm_exp = if let Some(exp_tail) = exp_tail_opt {
        alloc::format!("{}E{}", norm_dec, exp_tail)
    } else {
        norm_dec
    };
    // Guard against residual sign characters or empty normalized mantissas before returning.
    if !norm_exp
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    Some(ParsedFloat::Finite {
        is_neg,
        repr: norm_exp,
    })
}

/// Parses a lax floating-point string directly into `f64` using explicit DFDL
/// separator and special-value properties (test-only helper).
///
/// # Arguments
///
/// * `s` - Raw text representation to parse.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `nan_rep` - Optional `dfdl:textStandardNaNRep`.
/// * `inf_rep` - Optional `dfdl:textStandardInfinityRep`.
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether special tokens and exponent separators match case-insensitively.
///
/// # Returns
///
/// `Some(f64)` on valid finite or special float values within `f64` range; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_flexible_f64_with_props(
    s: &str,
    decimal_sep: &str,
    grouping_sep: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<f64> {
    parse_flexible_float_with_props(s, decimal_sep, grouping_sep, nan_rep, inf_rep, exp_rep, ignore_case)
        .and_then(ParsedFloat::into_f64)
}



/// Re-exports direction-agnostic pattern compilation, separator matching,
/// grouping validation, and virtual-decimal (`V`) / scaling (`P`) helpers
/// from `dfdl_core::kernel::shared::numbers`.
pub(crate) use dfdl_core::kernel::shared::numbers::*;

/// Validates strict DFDL integer syntax (including padding, pattern affixes,
/// grouping rules, virtual decimal `V`/`P` scaling, and optional scientific
/// notation) and returns `(is_neg, abs_val_u64)`.
///
/// Returning the sign separately from `u64` allows signed callers to handle
/// `i64::MIN` exactly and unsigned callers to accept `"-0"` while rejecting
/// strictly negative values.
///
/// # Arguments
///
/// * `s` - Raw text field slice before pad trimming.
/// * `pattern` - Optional uncompiled `dfdl:textNumberPattern` string (used when `compiled_pattern` is `None`).
/// * `compiled_pattern` - Optional precompiled pattern to avoid reparsing on hot paths.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter` stripped per `trim_kind`.
/// * `trim_kind` - Directional trimming policy (`dfdl:textTrimKind`).
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching is case-insensitive.
///
/// # Returns
///
/// `Some((is_neg, abs_val))` when the input conforms strictly to the pattern
/// and evaluates to an integer within `[0..=u64::MAX]`, or `None` otherwise.
///
/// # Edge Cases
///
/// * Rejects `"0x"` / `"-0x"` hex literals even under permissive grouping settings.
/// * When `V`/`P` virtual decimal scaling or `%`/`‰` (`scale_pow10`) shifts digits
///   right of the decimal point, any non-zero fractional remainder causes `None`.
/// * Exponent expansion is bounded to 20 digits via `expand_exponent_checked`.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind` and `textPadKind`)
/// * [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (ICU-style text number patterns)
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="strict"`)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (virtual decimal `V` and scaling `P`)
#[allow(clippy::too_many_arguments)]
fn parse_strict_int_abs(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&dfdl_core::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<(bool, u64)> {
    // Prefer precompiled pattern if provided; otherwise compile on demand.
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();
    // Capture outer-whitespace presence before pad stripping so strict whitespace rules apply accurately.
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = trim_pad_directional(clean, pad, trim_kind);
            }
        }
    }
    if clean.is_empty() {
        return None;
    }
    // Strict base-10 DFDL integer parsing never accepts C-style `0x` hex literals.
    if clean.starts_with("0x")
        || clean.starts_with("0X")
        || clean.starts_with("-0x")
        || clean.starts_with("-0X")
    {
        return None;
    }

    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str, grouping_size) = if let Some(c_pat) = compiled_ref {
        // Match positive/negative pattern affixes, extract scale (e.g. `%` or `‰`), and obtain strict group sizes.
        let m = resolve_pattern_affixes_and_sign_compiled(
            clean,
            c_pat,
            had_outer_ws,
            trim_kind,
            pad_char,
            true,
        )?;
        scale_pow10 = m.scale_pow10;
        (m.is_neg, m.body_str, m.strict_grp_size)
    } else {
        // Without a pattern, reject outer whitespace unless space was explicitly trimmed as padChar.
        if had_outer_ws
            && (trim_kind == TextTrimKind::None || pad_char.is_none_or(|p| !p.contains(' ')))
        {
            return None;
        }
        // Default unpatterned strict integers allow `-` but reject an explicit `+` sign.
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if clean.starts_with('+') {
            return None;
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    // Reject residual whitespace inside affixes or empty pattern bodies.
    if has_outer_whitespace(body_str) {
        return None;
    }
    if body_str.is_empty() {
        return None;
    }

    // Virtual decimal (`V`) and scaling (`P`) patterns forbid explicit decimal separators in the data.
    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    if has_vp
        && ((grouping_sep != "." && body_str.contains('.'))
            || find_decimal_sep_in(body_str, eff_dec_sep).is_some())
    {
        return None;
    }

    // Strict mode enforces exact `'E'` casing when `exp_rep` is omitted (`strict_default_e_case = true`).
    let (mant_str, exp_tail_opt) =
        split_exponent_parts(body_str, exp_rep, eff_dec_sep, ignore_case, true)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        // Exponents are disallowed with `V`/`P` or when a compiled pattern omits `E`.
        if has_vp || (compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
        // `E+` in the pattern requires an explicit `+` or `-` sign on the exponent.
        if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
            return None;
        }
        // Without `E+`, an explicit `+` on the exponent is rejected unless `exp_rep == Some("")`.
        if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
            return None;
        }
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    // Split mantissa into integer and optional fractional parts around the effective decimal separator.
    let (int_part, dec_part) = if let Some((idx, sep_len)) = find_decimal_sep_in(mant_str, eff_dec_sep)
    {
        (
            mant_str.get(..idx).unwrap_or(""),
            Some(mant_str.get(idx.saturating_add(sep_len)..).unwrap_or("")),
        )
    } else {
        (mant_str, None)
    };

    let pat_has_decimal = compiled_ref.is_some_and(dfdl_core::schema::semantic::CompiledNumberPattern::has_decimal);
    let pat_ends_dot = compiled_ref.is_some_and(dfdl_core::schema::semantic::CompiledNumberPattern::ends_with_dot);
    if let Some(dec) = dec_part {
        // A decimal separator in input requires a decimal point in the compiled pattern.
        if !pat_has_decimal {
            return None;
        }
        // Without scientific notation, any non-zero fractional digit violates integer semantics.
        if exp_tail_opt.is_none() && dec.chars().any(|c| c != '0') {
            return None;
        }
        // With scientific notation, digits may be non-zero here because positive exponents shift them left.
        if exp_tail_opt.is_some() && dec.chars().any(|c| !c.is_ascii_digit()) {
            return None;
        }
        // A trailing empty decimal separator is valid only if the pattern ends with `.`.
        if dec.is_empty() && !pat_ends_dot {
            return None;
        }
    }
    // Reject grouping separators when the compiled pattern specifies no grouping sizes.
    if !grouping_sep.is_empty()
        && int_part.contains(grouping_sep)
        && compiled_ref.is_some()
        && grouping_size.is_none()
    {
        return None;
    }
    // In strict non-exponent mode, omiting grouping separators when `digits > primary_group_size` is invalid.
    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);
    if !pat_has_exp && !grouping_sep.is_empty() && !int_part.contains(grouping_sep) {
        if let Some((prim, _)) = grouping_size {
            let eff_int_len = if let Some(v_scale) = v_scale_opt {
                int_part.len().saturating_sub(v_scale)
            } else {
                int_part.len()
            };
            if int_part.bytes().all(|b| b.is_ascii_digit()) && eff_int_len > prim {
                return None;
            }
        }
    }

    // Validate strict primary/secondary grouping sizes and strip separators from the integer digits.
    let clean_int = if let Some(v_scale) = v_scale_opt {
        validate_and_clean_v_grouping(int_part, grouping_sep, grouping_size, v_scale)?
    } else {
        validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?
    };
    // Reconstruct a normalized decimal string incorporating `V`/`P` scaling or explicit decimal digits.
    let mut normalized = if has_vp {
        if let Some(c_pat) = compiled_ref {
            apply_virtual_decimal_and_scaling_kind(&clean_int, c_pat.body_kind)
        } else {
            clean_int
        }
    } else if let Some(dec) = dec_part {
        if dec.is_empty() {
            clean_int
        } else {
            alloc::format!("{}.{}", clean_int, dec)
        }
    } else {
        clean_int
    };
    if let Some(exp_tail) = exp_tail_opt {
        normalized = alloc::format!("{}E{}", normalized, exp_tail);
    }
    // Divide by 10^scale_pow10 when the pattern included percent (`%`) or per-mille (`‰`) scaling.
    if scale_pow10 > 0 {
        normalized = scale_decimal_str_pow10(&normalized, scale_pow10.saturating_neg());
    }
    // Expand scientific notation with a 20-digit cap so `u64` bounds check remains bounded.
    if normalized.contains('E') {
        normalized = super::rounding::expand_exponent_checked(&normalized, 20)?;
    }
    // Verify that no non-zero fractional remainder survives scaling/expansion.
    let final_int = if let Some((ni, nf)) = normalized.split_once('.') {
        if nf.bytes().any(|b| b != b'0') {
            return None;
        }
        ni
    } else {
        normalized.as_str()
    };
    let abs_val = final_int.parse::<u64>().ok()?;
    Some((is_neg, abs_val))
}

/// Parses a strict signed 64-bit integer without custom exponent properties
/// (test-only convenience wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy.
///
/// # Returns
///
/// `Some(i64)` on strict pattern conformance and `i64` range validity; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_strict_int_i64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<i64> {
    parse_strict_int_i64_with_exp(
        s,
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        None,
        false,
    )
}

/// Parses a strict signed 64-bit integer using an optional precompiled number
/// pattern and full exponent/trimming configuration.
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern` string (fallback when `compiled_pattern` is `None`).
/// * `compiled_pattern` - Optional precompiled pattern from semantic compilation.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy (`dfdl:textTrimKind`).
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching ignores case.
///
/// # Returns
///
/// `Some(i64)` when `s` strictly matches the pattern and fits in `[i64::MIN..=i64::MAX]`
/// (including `i64::MIN`), or `None` otherwise.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (text number pattern syntax)
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="strict"`)
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_int_i64_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&dfdl_core::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    let (is_neg, abs_val) = parse_strict_int_abs(
        s,
        pattern,
        compiled_pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )?;
    if is_neg {
        // Handle `|i64::MIN| == i64::MAX as u64 + 1` explicitly without signed overflow.
        let max_neg_abs = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg_abs {
            None
        } else if abs_val == max_neg_abs {
            Some(i64::MIN)
        } else {
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        None
    } else {
        Some(abs_val as i64)
    }
}

/// Parses a strict signed 64-bit integer with exponent configuration, compiling
/// `pattern` on demand.
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy.
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching ignores case.
///
/// # Returns
///
/// `Some(i64)` on strict match within `i64` bounds; `None` otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_int_i64_with_exp(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<i64> {
    parse_strict_int_i64_with_compiled(
        s,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )
}

/// Parses a strict unsigned 64-bit integer without custom exponent properties
/// (test-only convenience wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy.
///
/// # Returns
///
/// `Some(u64)` on strict match for a non-negative integer; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_strict_uint_u64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
) -> Option<u64> {
    parse_strict_uint_u64_with_exp(
        s,
        pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        None,
        false,
    )
}

/// Parses a strict unsigned 64-bit integer using an optional precompiled number
/// pattern and full exponent/trimming configuration.
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern` string (fallback when `compiled_pattern` is `None`).
/// * `compiled_pattern` - Optional precompiled pattern from semantic compilation.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy (`dfdl:textTrimKind`).
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching ignores case.
///
/// # Returns
///
/// `Some(u64)` when `s` strictly matches the pattern and evaluates to a non-negative
/// integer (including `"-0"`), or `None` for negative non-zero values, invalid syntax,
/// or `u64` overflow.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (text number pattern syntax)
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="strict"`)
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_uint_u64_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&dfdl_core::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    let (is_neg, abs_val) = parse_strict_int_abs(
        s,
        pattern,
        compiled_pattern,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )?;
    // Permit signed negative zero (`-0`) while rejecting strictly negative non-zero values.
    if is_neg && abs_val > 0 {
        None
    } else {
        Some(abs_val)
    }
}

/// Parses a strict unsigned 64-bit integer with exponent configuration, compiling
/// `pattern` on demand (test-only wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `pad_char` - Optional `dfdl:textNumberPadCharacter`.
/// * `trim_kind` - Directional trimming policy.
/// * `exp_rep` - Optional `dfdl:textStandardExponentRep`.
/// * `ignore_case` - Whether exponent indicator matching ignores case.
///
/// # Returns
///
/// `Some(u64)` on strict match for a non-negative integer within `u64` bounds; `None` otherwise.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_strict_uint_u64_with_exp(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    pad_char: Option<&str>,
    trim_kind: TextTrimKind,
    exp_rep: Option<&str>,
    ignore_case: bool,
) -> Option<u64> {
    parse_strict_uint_u64_with_compiled(
        s,
        pattern,
        None,
        decimal_sep,
        grouping_sep,
        pad_char,
        trim_kind,
        exp_rep,
        ignore_case,
    )
}

/// Formatting, special-token, and padding options for strict floating-point
/// text parsing.
///
/// Bundles the per-element DFDL properties needed by
/// `parse_strict_float_with_compiled` so callers stay below Clippy's argument
/// limit while keeping all lifetimes borrowed from the parsed schema.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (text number properties)
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StrictFloatOptions<'a> {
    /// Custom `dfdl:textStandardNaNRep` token (`None` defaults to `"NaN"`).
    pub(crate) nan_rep: Option<&'a str>,
    /// Custom `dfdl:textStandardInfinityRep` token (`None` defaults to `"Infinity"`, `"INF"`, `"Inf"`).
    pub(crate) inf_rep: Option<&'a str>,
    /// Custom `dfdl:textStandardExponentRep` (`None` defaults to `'E'`, `Some("")` uses sign-only exponents).
    pub(crate) exp_rep: Option<&'a str>,
    /// Whether `nan_rep`, `inf_rep`, and `exp_rep` match case-insensitively (`dfdl:ignoreCase`).
    pub(crate) ignore_case: bool,
    /// Optional `dfdl:textNumberPadCharacter` string stripped according to `trim_kind`.
    pub(crate) pad_char: Option<&'a str>,
    /// Directional pad-trimming rule (`dfdl:textTrimKind`).
    pub(crate) trim_kind: TextTrimKind,
}

/// Matches a bare or affix-stripped `NaN` or `Infinity` token against configured
/// DFDL special-value representations.
///
/// # Arguments
///
/// * `candidate` - Input token (either full padded-trimmed text for `NaN` or affix-stripped body for `Infinity`).
/// * `nan_rep` - Optional `dfdl:textStandardNaNRep`; defaults to `"NaN"`.
/// * `inf_rep` - Optional `dfdl:textStandardInfinityRep`; when `None`, accepts `"Infinity"`, `"INF"`, and `"Inf"`.
/// * `ignore_case` - Enables case-insensitive token comparison.
/// * `allow_nan` - Whether `NaN` tokens should be considered in this phase.
/// * `allow_inf` - Whether `Infinity` tokens should be considered in this phase.
/// * `allow_bare_signs` - Whether leading `+`/`-` prefixes on `inf_rep` are accepted directly (true in lax/unpatterned modes, false inside patterned strict bodies where affixes determine sign).
///
/// # Returns
///
/// `Some(ParsedFloat::NaN | PosInf | NegInf)` if matched, or `None` otherwise.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardNaNRep` and `textStandardInfinityRep`)
pub(crate) fn match_special_inf_nan(
    candidate: &str,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    ignore_case: bool,
    allow_nan: bool,
    allow_inf: bool,
    allow_bare_signs: bool,
) -> Option<ParsedFloat> {
    if allow_nan {
        let eff_nan = nan_rep.unwrap_or("NaN");
        // Empty `nan_rep` disables NaN matching; otherwise check exact or case-folded equality.
        if !eff_nan.is_empty()
            && (candidate == eff_nan
                || (ignore_case && dfdl_core::expr::properties::entities::eq_ignore_case(candidate, eff_nan)))
        {
            return Some(ParsedFloat::NaN);
        }
    }
    if allow_inf {
        let allow_default_inf = inf_rep.is_none();
        let eff_inf = inf_rep.unwrap_or("Infinity");
        if !eff_inf.is_empty() {
            let eq_inf = |a: &str, b: &str| {
                a == b || (ignore_case && dfdl_core::expr::properties::entities::eq_ignore_case(a, b))
            };
            // Match unsigned or `+`-prefixed positive infinity representations.
            let matches_pos_custom = eq_inf(candidate, eff_inf)
                || (allow_bare_signs && eq_inf(candidate, &alloc::format!("+{}", eff_inf)));
            // When `inf_rep` is omitted, also accept standard XML Schema / IEEE spellings `"INF"` and `"Inf"`.
            let matches_pos_default = allow_default_inf
                && (eq_inf(candidate, "INF")
                    || eq_inf(candidate, "Inf")
                    || (allow_bare_signs
                        && (eq_inf(candidate, "+INF") || eq_inf(candidate, "+Inf"))));
            if matches_pos_custom || matches_pos_default {
                return Some(ParsedFloat::PosInf);
            }
            // Match `-`-prefixed negative infinity only when bare signs are permitted.
            if allow_bare_signs {
                let matches_neg_custom = eq_inf(candidate, &alloc::format!("-{}", eff_inf));
                let matches_neg_default = allow_default_inf
                    && (eq_inf(candidate, "-INF") || eq_inf(candidate, "-Inf"));
                if matches_neg_custom || matches_neg_default {
                    return Some(ParsedFloat::NegInf);
                }
            }
        }
    }
    None
}

/// Parses a floating-point number under DFDL strict checking policy using an
/// optional precompiled number pattern, returning a width-neutral `ParsedFloat`.
///
/// # Arguments
///
/// * `s` - Raw text representation prior to pad trimming.
/// * `pattern` - Optional `dfdl:textNumberPattern` string (used when `compiled_pattern` is `None`).
/// * `compiled_pattern` - Optional precompiled pattern from semantic compilation.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `opts` - Bundled special-value, exponent, case, and pad-trimming options (`StrictFloatOptions`).
///
/// # Returns
///
/// `Some(ParsedFloat)` for valid `NaN`, `+/-Infinity`, or normalized finite ASCII
/// decimal/scientific representations, or `None` on any strict pattern mismatch.
///
/// # Edge Cases
///
/// * Per DFDL §13.6 / ICU rules, `NaN` is unsigned and ignores pattern affixes
///   (matched before affix resolution), whereas `Infinity` obeys pattern affixes
///   and sign subpatterns (matched on the extracted `body_str`).
/// * When `pattern` is `None`, the implicit default pattern `#,##0.###` permits
///   a decimal point with `>= 1` fraction digits.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (special float tokens and affixes)
/// * [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (ICU text number patterns)
/// * [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`textNumberCheckPolicy="strict"`)
/// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (virtual decimal `V` and scaling `P`)
pub(crate) fn parse_strict_float_with_compiled(
    s: &str,
    pattern: Option<&str>,
    compiled_pattern: Option<&dfdl_core::schema::semantic::CompiledNumberPattern>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<ParsedFloat> {
    let compiled_cow = resolve_compiled_pattern(pattern, compiled_pattern);
    let compiled_ref = compiled_cow.as_deref();
    let StrictFloatOptions {
        nan_rep,
        inf_rep,
        exp_rep,
        ignore_case,
        pad_char,
        trim_kind,
    } = opts;
    // Record outer-whitespace presence before trimming padding characters.
    let had_outer_ws = has_outer_whitespace(s);
    let mut clean = s;
    if trim_kind != TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                clean = trim_pad_directional(clean, pad, trim_kind);
            }
        }
    }
    if clean.is_empty() {
        return None;
    }

    // Outer whitespace is allowed only when pad-trimming explicitly removes spaces.
    let eff_ws_ok = !had_outer_ws
        || (trim_kind != TextTrimKind::None && pad_char.is_some_and(|p| p.contains(' ')));
    if compiled_ref.is_none() {
        if !eff_ws_ok {
            return None;
        }
        // Without a pattern, match both NaN and signed/unsigned Infinity directly.
        if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, true, true) {
            return Some(special);
        }
    } else if eff_ws_ok {
        // NaN is unsigned and ignores pattern affixes per ICU/DFDL §13.6; do NOT match Infinity here.
        if let Some(special) = match_special_inf_nan(clean, nan_rep, inf_rep, ignore_case, true, false, false) {
            return Some(special);
        }
    }

    let mut scale_pow10: i32 = 0;
    let (is_neg, body_str, grouping_size) = if let Some(c_pat) = compiled_ref {
        // Extract sign, affix-stripped body, scaling factor, and strict grouping sizes from the pattern.
        let m = resolve_pattern_affixes_and_sign_compiled(
            clean,
            c_pat,
            had_outer_ws,
            trim_kind,
            pad_char,
            true,
        )?;
        scale_pow10 = m.scale_pow10;
        (m.is_neg, m.body_str, m.strict_grp_size)
    } else {
        // Without a pattern, allow leading `-` but reject explicit leading `+`.
        let (is_negative, rest) = if let Some(stripped) = clean.strip_prefix('-') {
            (true, stripped)
        } else if clean.starts_with('+') {
            return None;
        } else {
            (false, clean)
        };
        (is_negative, rest, None)
    };

    let eff_dec_sep = effective_decimal_sep(decimal_sep, grouping_sep);
    if has_outer_whitespace(body_str) {
        return None;
    }
    if body_str.is_empty() {
        return None;
    }

    // Infinity obeys pattern affixes and sign subpatterns; NaN does NOT take pattern affixes.
    if compiled_ref.is_some() {
        if let Some(special) =
            match_special_inf_nan(body_str, nan_rep, inf_rep, ignore_case, false, true, false)
        {
            return Some(match special {
                ParsedFloat::PosInf if is_neg => ParsedFloat::NegInf,
                other => other,
            });
        }
    }

    // Enforce strict exponent rules against `has_vp` and compiled pattern exponent flags.
    let has_vp = compiled_ref.is_some_and(|c| c.has_vp);
    // Strict mode requires exact `'E'` case when `exp_rep` is omitted unless `ignore_case` is true.
    let (mant_str, exp_tail_opt) =
        split_exponent_parts(body_str, exp_rep, eff_dec_sep, ignore_case, true)?;
    let pat_has_exp = compiled_ref.is_some_and(|c| c.has_exp);
    if let Some(exp_tail) = exp_tail_opt {
        // Exponents are invalid alongside `V`/`P` virtual decimals or patterns lacking `E`.
        if has_vp || (compiled_ref.is_some() && !pat_has_exp) {
            return None;
        }
        let pat_exp_plus = compiled_ref.is_some_and(|c| c.exp_requires_plus);
        // Patterns containing `E+` require an explicit sign (`+` or `-`) on the exponent.
        if pat_exp_plus && !exp_tail.starts_with(['+', '-']) {
            return None;
        }
        // Without `E+`, disallow leading `+` unless `exp_rep == Some("")` (sign-only exponent).
        if !pat_exp_plus && exp_rep != Some("") && exp_tail.starts_with('+') {
            return None;
        }
        let exp_digits = exp_tail.strip_prefix(['+', '-']).unwrap_or(exp_tail);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    // Split mantissa into integer and optional fractional parts around the effective decimal separator.
    let (int_part, dec_part) =
        if let Some((idx, sep_len)) = find_decimal_sep_in(mant_str, eff_dec_sep) {
            (
                mant_str.get(..idx).unwrap_or(""),
                Some(mant_str.get(idx.saturating_add(sep_len)..).unwrap_or("")),
            )
        } else {
            (mant_str, None)
        };

    // Virtual decimal (`V`) / scaling (`P`) patterns forbid an explicit decimal separator.
    if has_vp && dec_part.is_some() {
        return None;
    }

    // Reject grouping separators when the compiled pattern has no grouping descriptor.
    if !grouping_sep.is_empty()
        && int_part.contains(grouping_sep)
        && compiled_ref.is_some()
        && grouping_size.is_none()
    {
        return None;
    }
    // Require grouping separators when non-exponent integer digits exceed primary group size.
    let v_scale_opt = compiled_ref.and_then(|c| c.v_scale()).filter(|&v| v > 0);
    if !pat_has_exp && !grouping_sep.is_empty() && !int_part.contains(grouping_sep) {
        if let Some((prim, _)) = grouping_size {
            // Exclude trailing virtual fraction digits (`v_scale`) from the integer digit count.
            let eff_int_len = if let Some(v_scale) = v_scale_opt {
                int_part.len().saturating_sub(v_scale)
            } else {
                int_part.len()
            };
            if int_part.bytes().all(|b| b.is_ascii_digit()) && eff_int_len > prim {
                return None;
            }
        }
    }

    // Validate strict grouping structure and strip grouping separators from integer digits.
    let clean_int = if let Some(v_scale) = v_scale_opt {
        validate_and_clean_v_grouping(int_part, grouping_sep, grouping_size, v_scale)?
    } else {
        validate_and_clean_integer_grouping(int_part, grouping_sep, grouping_size)?
    };

    // Apply virtual decimal (`V`) or scaling (`P`) placement if configured on the compiled pattern.
    let mut full_norm = if has_vp {
        if let Some(c_pat) = compiled_ref {
            apply_virtual_decimal_and_scaling_kind(&clean_int, c_pat.body_kind)
        } else {
            clean_int
        }
    } else {
        clean_int
    };
    // When pattern is None, default pattern "#,##0.###" allows a decimal separator with >= 1 fraction digit.
    let pat_has_decimal = compiled_ref.is_none_or(dfdl_core::schema::semantic::CompiledNumberPattern::has_decimal);
    let pat_ends_dot = compiled_ref.is_some_and(dfdl_core::schema::semantic::CompiledNumberPattern::ends_with_dot);
    if let Some(frac) = dec_part {
        // Reject fractional parts if the pattern lacks `.` or if digits are missing/non-ASCII.
        if !pat_has_decimal
            || (frac.is_empty() && !pat_ends_dot)
            || (int_part.is_empty() && frac.is_empty())
            || frac.chars().any(|c| !c.is_ascii_digit())
        {
            return None;
        }
        full_norm.push('.');
        full_norm.push_str(frac);
    }
    // Append canonical `'E'` exponent suffix for IEEE-754 parsing.
    if let Some(exp_tail) = exp_tail_opt {
        full_norm.push('E');
        full_norm.push_str(exp_tail);
    }

    // Ensure the normalized mantissa starts with a digit or `.` (never a stray sign or empty string).
    if !full_norm
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.')
    {
        return None;
    }
    // Adjust decimal point left by `scale_pow10` for `%` (2) or `‰` (3) pattern scaling.
    if scale_pow10 > 0 {
        full_norm = scale_decimal_str_pow10(&full_norm, scale_pow10.saturating_neg());
    }
    // Return normalized width-neutral representation so `into_f32`/`into_f64` rounds only once.
    Some(ParsedFloat::Finite {
        is_neg,
        repr: full_norm,
    })
}

/// Parses a strict floating-point string into `ParsedFloat`, compiling `pattern`
/// on demand (test-only wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `opts` - Strict float parsing options (`StrictFloatOptions`).
///
/// # Returns
///
/// `Some(ParsedFloat)` on strict match; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_strict_float(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<ParsedFloat> {
    parse_strict_float_with_compiled(s, pattern, None, decimal_sep, grouping_sep, opts)
}

/// Parses a strict floating-point string directly into `f64` (test-only wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `opts` - Strict float parsing options (`StrictFloatOptions`).
///
/// # Returns
///
/// `Some(f64)` on strict match and representability in `f64`; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_strict_f64(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<f64> {
    parse_strict_float(s, pattern, decimal_sep, grouping_sep, opts).and_then(ParsedFloat::into_f64)
}

/// Parses a strict floating-point string directly into `f32` without double
/// rounding through `f64` (test-only wrapper).
///
/// # Arguments
///
/// * `s` - Raw text representation.
/// * `pattern` - Optional `dfdl:textNumberPattern`.
/// * `decimal_sep` - Configured `dfdl:textNumberDecimalSeparator`.
/// * `grouping_sep` - Configured `dfdl:textNumberGroupingSeparator`.
/// * `opts` - Strict float parsing options (`StrictFloatOptions`).
///
/// # Returns
///
/// `Some(f32)` on strict match and representability in `f32`; `None` otherwise.
#[cfg(test)]
pub(crate) fn parse_strict_f32(
    s: &str,
    pattern: Option<&str>,
    decimal_sep: &str,
    grouping_sep: &str,
    opts: StrictFloatOptions<'_>,
) -> Option<f32> {
    parse_strict_float(s, pattern, decimal_sep, grouping_sep, opts).and_then(ParsedFloat::into_f32)
}

/// Converts an arbitrary-precision unsigned integer digit string in `base` (`2..=36`)
/// to its canonical base-10 ASCII string representation.
///
/// Uses little-endian base-10 schoolbook multiplication (`acc = acc * base + digit`)
/// so arbitrarily wide `xs:integer` / `xs:nonNegativeInteger` values represented in
/// binary, octal, or hexadecimal text formats can be decoded without 64-bit or
/// 128-bit overflow.
///
/// # Arguments
///
/// * `digits` - Unsigned digit sequence (must be non-empty for meaningful values;
///   an empty slice returns `"0"`).
/// * `base` - Numeric radix in `[2..=36]` accepted by `char::to_digit`.
///
/// # Returns
///
/// `Ok(String)` containing the converted base-10 integer string.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` if any character in `digits` is invalid for
/// `base` (or if `base` is outside `2..=36`).
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textStandardBase` radix conversion)
pub(crate) fn convert_big_radix_to_dec(digits: &str, base: u32) -> DFDLResult<String> {
    // Store decimal digits in little-endian order (`dec_digits[0]` = ones place).
    let mut dec_digits: Vec<u8> = alloc::vec![0];
    for ch in digits.chars() {
        let d = ch.to_digit(base).ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Invalid digit '{}' for base {}", ch, base),
            )
        })?;
        // Multiply existing little-endian decimal accumulator by `base` and add `d`.
        let mut carry = d;
        for place in &mut dec_digits {
            let prod = (*place as u32).saturating_mul(base).saturating_add(carry);
            *place = (prod.checked_rem(10).unwrap_or(0)) as u8;
            carry = prod.checked_div(10).unwrap_or(0);
        }
        // Propagate remaining high-order carry digits onto the most significant end.
        while carry > 0 {
            dec_digits.push((carry.checked_rem(10).unwrap_or(0)) as u8);
            carry = carry.checked_div(10).unwrap_or(0);
        }
    }
    // Reverse from little-endian to most-significant-first order and encode as ASCII `'0'..='9'`.
    dec_digits.reverse();
    let s: String = dec_digits.into_iter().map(|d| (b'0'.saturating_add(d)) as char).collect();
    Ok(s)
}


/// Unit tests covering lax/strict integer, float, boolean, and big-radix parsing.
#[cfg(test)]
mod tests;
