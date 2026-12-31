//! Typed XSD/DFDL literal token parsing and lexical canonicalization helpers.


use dfdl_infoset::{DfdlSimpleType, DfdlValue};
use dfdl_types::error::{DFDLError, DFDLResult};


use super::ivc::coerce_and_validate_ivc_value_with_positive;
use super::out_of_range_parse;

/// Returns `true` when `s` is a valid XSD integer lexical string (`[+-]?\d+`).
///
/// # Arguments
///
/// - `s`: Candidate trimmed integer lexical string.
///
/// # Returns
///
/// `true` when `s` has an optional `'+'` or `'-'` followed by one or more ASCII digits.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `integer`
pub(super) fn is_valid_integer_lexical(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `true` when a valid integer lexical string represents a value `<= 0`.
///
/// Assumes `s` is already validated or canonicalized (e.g. `"-00"` is treated as
/// non-positive because it starts with `'-'`, and `"0"`/`"+000"` consists solely
/// of `'0'` digits).
///
/// # Arguments
///
/// - `s`: Integer lexical string to test.
///
/// # Returns
///
/// `true` if `s` starts with `'-'` or contains only `'0'` digits after an optional `'+'`.
pub(super) fn is_non_positive_integer_lexical(s: &str) -> bool {
    s.starts_with('-') || s.strip_prefix('+').unwrap_or(s).bytes().all(|b| b == b'0')
}

/// Canonicalizes an integer lexical string (`"+007"` to `"7"`, `"-00"` to `"0"`).
///
/// Strips surrounding whitespace, leading `'+'` sign, and leading `'0'` digits,
/// collapsing all-zero values (including `"-00"`) to `"0"`.
///
/// # Arguments
///
/// - `raw`: Raw integer lexical string.
///
/// # Returns
///
/// A minimal canonical `alloc::string::String` without leading zeros or `'+'`.
pub(super) fn canonicalize_integer_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed
        .strip_prefix(['+', '-'])
        .unwrap_or(trimmed)
        .trim_start_matches('0');
    // Collapse empty unsigned digits (e.g. "0", "+00", "-00") to canonical "0".
    if unsigned.is_empty() {
        alloc::string::String::from("0")
    } else if is_neg {
        alloc::format!("-{}", unsigned)
    } else {
        alloc::string::String::from(unsigned)
    }
}

/// Canonicalizes a decimal lexical string (`"+00.50"` to `"0.50"`, `"-0.00"` to `"0.00"`)
/// while preserving trailing fractional zeros.
///
/// Preserves the fractional scale (trailing fractional zeros) for `xs:decimal`
/// infoset formatting while normalizing leading zeros and suppressing negative
/// sign on zero values (`"-0.00"` becomes `"0.00"`).
///
/// # Arguments
///
/// - `raw`: Validated decimal lexical string.
///
/// # Returns
///
/// Canonicalized decimal `alloc::string::String` retaining fractional digits if present.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
pub(super) fn canonicalize_decimal_lexical(raw: &str) -> alloc::string::String {
    let trimmed = raw.trim();
    let is_neg = trimmed.starts_with('-');
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    // Separate integer and optional fractional parts around '.'.
    let (int_raw, frac_opt) = match unsigned.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (unsigned, None),
    };
    let int_trim = int_raw.trim_start_matches('0');
    let int_out = if int_trim.is_empty() { "0" } else { int_trim };
    // Suppress '-' when both integer and fractional parts are entirely zero.
    let all_zero = int_trim.is_empty() && frac_opt.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    let mut out = alloc::string::String::new();
    if is_neg && !all_zero {
        out.push('-');
    }
    out.push_str(int_out);
    if let Some(frac) = frac_opt {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Converts a finite `f64` value (truncated toward zero) into an integer-valued
/// `DfdlValue::Decimal`, enforcing non-negativity for `xs:nonNegativeInteger` and positive constraints.
///
/// # Arguments
///
/// - `v`: Source IEEE-754 `f64` value.
/// - `st`: Target arbitrary-precision integer type (`Integer` or `NonNegativeInteger`).
/// - `is_positive_int`: `true` when the target type requires values strictly `> 0`.
///
/// # Returns
///
/// `Ok(DfdlValue::Decimal(...))` holding the exact truncated integer string.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for `NaN`/infinite `v`)
/// when `v` is non-finite or violates `NonNegativeInteger` (`< 0`) /
/// `xs:positiveInteger` (`<= 0`) constraints after truncation.
///
/// # Normative References
///
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn coerce_float_to_integer_decimal(
    v: f64,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    // Reject NaN and +/-INF before truncating.
    if !v.is_finite() {
        return Err(out_of_range_parse(&alloc::format!(
            "Parsed value {} out of range for {}",
            v,
            st.xsd_name()
        )));
    }
    // Truncate fractional bits toward zero in no_std environments.
    let t = dfdl_infoset::value::trunc_f64_no_std(v);
    if st == DfdlSimpleType::NonNegativeInteger && t < 0.0 {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::ValueOutOfRange,
            &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
        ));
    }
    if is_positive_int && t <= 0.0 {
        return Err(DFDLError::parse(
            dfdl_types::ParseKind::ConversionFailed,
            &alloc::format!("Parse Error: Cannot convert '{}' to PositiveInteger", v),
        ));
    }
    // Every finite IEEE-754 `f64` with `|v| >= 2^52` is already an exact integer.
    let s = if (-4_503_599_627_370_496.0..4_503_599_627_370_496.0).contains(&t) {
        alloc::format!("{}", t as i64)
    } else {
        alloc::format!("{:.0}", t)
    };
    Ok(DfdlValue::Decimal(s))
}

/// Canonicalizes a lexical decimal string (e.g. `"+00.50"`, `"-0.0"`) into minimal comparable
/// representation (`"0.5"`, `"0"`) for typed logical comparisons without float rounding.
///
/// Unlike `canonicalize_decimal_lexical`, this helper strips trailing fractional
/// zeros and drops the decimal point when no non-zero fractional digits remain,
/// ensuring `"1.50"`, `"+01.5"`, and `"1.5"` compare equal as `DfdlValue`.
///
/// # Arguments
///
/// - `raw`: Candidate decimal lexical string.
///
/// # Returns
///
/// `Some(canonical)` if `raw` consists of optional sign and ASCII digits around
/// at most one `'.'` (with at least one digit), or `None` if `raw` is empty or
/// syntactically invalid.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
use crate::common::canonicalize_decimal_str;

/// Parses a single literal `occursStopValue` or `nilValue` token into a typed `DfdlValue`
/// matching `st`, rejecting tokens that fail to parse cleanly for non-string types.
///
/// Preserves the raw (untrimmed) `decoded_token` when `st` is `DfdlSimpleType::String`,
/// whereas all non-string types trim surrounding whitespace before lexical parsing.
/// For `Integer` and `NonNegativeInteger`, decimal spellings with zero fractional
/// parts (e.g. `"5.00"`) are accepted and normalized to integer lexical form.
///
/// # Arguments
///
/// - `decoded_token`: Decoded literal token extracted from `dfdl:nilValue` or `dfdl:occursStopValue`.
/// - `st`: Target element `DfdlSimpleType`.
/// - `is_positive_int`: `true` when `st` represents `xs:positiveInteger` (`> 0`).
///
/// # Returns
///
/// `Some(DfdlValue)` if `decoded_token` parses as a valid literal for `st`,
/// or `None` if the token is lexically invalid or out of range for `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil Literal Values
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Occurs Stop Value
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn parse_typed_literal_token_with_positive(
    decoded_token: &str,
    st: DfdlSimpleType,
    is_positive_int: bool,
) -> Option<DfdlValue> {
    let clean = decoded_token.trim();
    match st {
        // String stop/nil values must preserve exact whitespace from the decoded token.
        DfdlSimpleType::String => Some(DfdlValue::String(alloc::string::String::from(
            decoded_token,
        ))),
        // Float/Double accept case-insensitive INF/+INF/-INF/NaN literals in schema properties.
        DfdlSimpleType::Float => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Float(f32::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Float(f32::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Float(f32::NAN))
            } else {
                clean.parse::<f32>().ok().map(DfdlValue::Float)
            }
        }
        DfdlSimpleType::Double => {
            if clean.eq_ignore_ascii_case("INF") || clean.eq_ignore_ascii_case("+INF") {
                Some(DfdlValue::Double(f64::INFINITY))
            } else if clean.eq_ignore_ascii_case("-INF") {
                Some(DfdlValue::Double(f64::NEG_INFINITY))
            } else if clean.eq_ignore_ascii_case("NaN") {
                Some(DfdlValue::Double(f64::NAN))
            } else {
                clean.parse::<f64>().ok().map(DfdlValue::Double)
            }
        }
        // Decimal canonicalizes leading/trailing zeros; Integer/NonNegativeInteger require zero fraction.
        DfdlSimpleType::Decimal => canonicalize_decimal_str(clean).map(DfdlValue::Decimal),
        DfdlSimpleType::Integer => {
            let dec = canonicalize_decimal_str(clean)?;
            // Accept integral decimals such as "5.00" while rejecting non-zero fractions like "5.1".
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        DfdlSimpleType::NonNegativeInteger => {
            let dec = canonicalize_decimal_str(clean)?;
            // Reject negative values (note "-0.0" canonicalizes to "0" without '-').
            if dec.starts_with('-') {
                return None;
            }
            // Accept integral decimals such as "5.00" while stripping zero fractional digits.
            if let Some((int_part, frac)) = dec.split_once('.') {
                if !frac.chars().all(|c| c == '0') {
                    return None;
                }
                Some(DfdlValue::Decimal(alloc::string::String::from(int_part)))
            } else {
                Some(DfdlValue::Decimal(dec))
            }
        }
        // Boolean accepts canonical XSD literals ("true"/"1", "false"/"0").
        DfdlSimpleType::Boolean => match clean {
            "true" | "1" => Some(DfdlValue::Boolean(true)),
            "false" | "0" => Some(DfdlValue::Boolean(false)),
            _ => None,
        },
        // HexBinary requires even-length ASCII hex digits before delegating conversion.
        DfdlSimpleType::HexBinary => {
            if !clean.len().is_multiple_of(2) || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            // Delegate decoding and ensure the returned variant is actually HexBinary.
            coerce_and_validate_ivc_value_with_positive(
                &DfdlValue::String(alloc::string::String::from(clean)),
                &st,
                is_positive_int,
            )
            .ok()
            .filter(|v| matches!(v, DfdlValue::HexBinary(_)))
        }
        // Calendar types validate XSD lexical syntax before wrapping.
        DfdlSimpleType::Date => dfdl_infoset::value::is_valid_xsd_date(clean)
            .then(|| DfdlValue::Date(dfdl_infoset::CalendarDate::parse_or_raw(clean))),
        DfdlSimpleType::Time => dfdl_infoset::value::is_valid_xsd_time(clean)
            .then(|| DfdlValue::Time(dfdl_infoset::CalendarTime::parse_or_raw(clean))),
        DfdlSimpleType::DateTime => dfdl_infoset::value::is_valid_xsd_datetime(clean)
            .then(|| DfdlValue::DateTime(dfdl_infoset::CalendarDateTime::parse_or_raw(clean))),
        // Fixed-width signed/unsigned integer types delegate to IVC coercion.
        _ => coerce_and_validate_ivc_value_with_positive(
            &DfdlValue::String(alloc::string::String::from(clean)),
            &st,
            is_positive_int,
        )
        .ok()
        // Guard against unexpected passthrough as an untyped String variant.
        .filter(|v| !matches!(v, DfdlValue::String(_))),
    }
}

