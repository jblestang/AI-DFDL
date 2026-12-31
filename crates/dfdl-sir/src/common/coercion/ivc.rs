//! `dfdl:inputValueCalc` value coercion and type/range validation.

use dfdl_infoset::{DfdlSimpleType, DfdlValue};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::literal::{
    canonicalize_decimal_lexical, canonicalize_integer_lexical, coerce_float_to_integer_decimal,
    is_non_positive_integer_lexical, is_valid_integer_lexical,
};
use super::{
    cannot_convert_err, check_positive_integer_facet, parse_hex_binary_str, range_parse_err,
    signedness_mismatch_err,
};

/// Coerces a primitive fixed-width integer `DfdlValue` into target simple type `st`.
///
/// Handles all primitive integer sources (`Int`, `Long`, `Short`, `Byte`, and
/// their `Unsigned*` counterparts) uniformly through `val_num: i128` plus
/// `raw_val.is_negative()`, enforcing XSD range bounds, signedness checks,
/// `xs:boolean` (`0`/`1`) rules, and `xs:positiveInteger` constraints.
///
/// # Arguments
///
/// - `raw_val`: Original primitive integer `DfdlValue` (preserved for diagnostics and `String`/`HexBinary` formatting).
/// - `val_num`: Exact value of `raw_val` widened to `i128`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive integers (`> 0`).
///
/// # Returns
///
/// The coerced `DfdlValue` matching `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for integer bounds or
/// signedness mismatches) if `val_num` cannot be represented as `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn coerce_ivc_from_primitive_int(
    raw_val: &DfdlValue,
    val_num: i128,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let is_neg = raw_val.is_negative();
    match st {
        // Only integer 1 and 0 convert to xs:boolean.
        DfdlSimpleType::Boolean => match val_num {
            1 => Ok(DfdlValue::Boolean(true)),
            0 => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::parse(
                dfdl_types::ParseKind::InvalidBooleanLexical,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
        // Checked signed fixed-width narrowing/widening conversions.
        DfdlSimpleType::Int => i32::try_from(val_num)
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Long => i64::try_from(val_num)
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Short => i16::try_from(val_num)
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(raw_val, st)),
        DfdlSimpleType::Byte => i8::try_from(val_num)
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(raw_val, st)),
        // Unsigned targets reject negative values with a signedness diagnostic before range checks.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if is_neg {
                return Err(signedness_mismatch_err(raw_val, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => u64::try_from(val_num).map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => u32::try_from(val_num).map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => {
                    u16::try_from(val_num).map(DfdlValue::UnsignedShort)
                }
                DfdlSimpleType::UnsignedByte => u8::try_from(val_num).map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(raw_val, st))
        }
        // IEEE-754 float/double widening (may round large integers per IEEE-754).
        DfdlSimpleType::Float => Ok(DfdlValue::Float(val_num as f32)),
        DfdlSimpleType::Double => Ok(DfdlValue::Double(val_num as f64)),
        // Arbitrary-precision decimal and integer representations preserve exact digits.
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(alloc::format!("{}", val_num))),
        DfdlSimpleType::Integer => {
            // Enforce `> 0` when the schema element derives from `xs:positiveInteger`.
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0 || is_neg)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        DfdlSimpleType::NonNegativeInteger => {
            // Reject negative inputs before checking the optional positive-integer facet.
            if val_num < 0 || is_neg {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to NonNegativeInteger",
                        val_num
                    ),
                ));
            }
            // Reject `0` when the target is `xs:positiveInteger`.
            check_positive_integer_facet(&val_num, is_positive_int, val_num <= 0)?;
            Ok(DfdlValue::Decimal(alloc::format!("{}", val_num)))
        }
        // Lexical string and hexBinary conversions via Display formatting.
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        DfdlSimpleType::HexBinary => {
            // Format decimal digits as text and require an even count of hex-valid digits.
            let s = alloc::format!("{}", raw_val);
            parse_hex_binary_str(&s, s.trim())
        }
        // Calendar and any other non-numeric targets cannot be coerced from an integer.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Coerces an arbitrary-precision lexical decimal string (`DfdlValue::Decimal`)
/// into target simple type `st`.
///
/// For `Float` and `Double`, validates non-scientific decimal lexical syntax and
/// rejects overflow to infinity (`!v.is_finite()`). For integer targets, truncates
/// any fractional part before canonicalization and range/signedness checking.
///
/// # Arguments
///
/// - `raw_val`: Original `DfdlValue::Decimal` value (used in fallback error messages).
/// - `s`: Borrowed decimal string payload inside `raw_val`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive values (`> 0`).
///
/// # Returns
///
/// The coerced `DfdlValue` corresponding to `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when `s` is not a valid decimal lexical form,
/// overflows `f32`/`f64` or fixed-width integer bounds, or violates signedness /
/// `xs:positiveInteger` constraints.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type Compatibility
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `decimal`
fn coerce_ivc_from_decimal_str(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    match st {
        // Float/Double and String handle raw decimal text before integer-truncation canonicalization.
        DfdlSimpleType::Float => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            // Reject magnitudes that overflow IEEE-754 binary32 into +/-INF.
            let v = clean
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Float(v));
        }
        DfdlSimpleType::Double => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(range_parse_err(&s, st));
            }
            // Reject magnitudes that overflow IEEE-754 binary64 into +/-INF.
            let v = clean
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| range_parse_err(&s, st))?;
            return Ok(DfdlValue::Double(v));
        }
        // String target preserves the original un-trimmed lexical payload.
        DfdlSimpleType::String => return Ok(DfdlValue::String(alloc::string::String::from(s))),
        _ => {}
    }

    // Validate XSD decimal syntax (exponents disallowed) prior to canonicalization.
    if !is_valid_decimal_lexical(clean, false) {
        return Err(cannot_convert_err(&clean, st));
    }
    let canon_dec = canonicalize_decimal_lexical(clean);
    // Integer targets truncate the fractional component at '.' per XPath numeric-to-integer casting.
    let normalized_trunc =
        canonicalize_integer_lexical(clean.split_once('.').map_or(clean, |(int_p, _)| int_p));
    match st {
        // Decimal preserves fractional scale (trailing fractional zeros).
        DfdlSimpleType::Decimal => Ok(DfdlValue::Decimal(canon_dec)),
        // Integer uses the truncated integer part and checks optional `> 0` facet.
        DfdlSimpleType::Integer => {
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        // NonNegativeInteger allows `"-0.5"` (truncates to `"0"`), rejects `<= -1`, and checks `> 0` if positive.
        DfdlSimpleType::NonNegativeInteger => {
            if normalized_trunc.starts_with('-') {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to NonNegativeInteger",
                        clean
                    ),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&normalized_trunc),
            )?;
            Ok(DfdlValue::Decimal(normalized_trunc))
        }
        // Parse truncated canonical integer into signed fixed-width integers.
        DfdlSimpleType::Int => normalized_trunc
            .parse::<i32>()
            .map(DfdlValue::Int)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Long => normalized_trunc
            .parse::<i64>()
            .map(DfdlValue::Long)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Short => normalized_trunc
            .parse::<i16>()
            .map(DfdlValue::Short)
            .map_err(|_| range_parse_err(&clean, st)),
        DfdlSimpleType::Byte => normalized_trunc
            .parse::<i8>()
            .map(DfdlValue::Byte)
            .map_err(|_| range_parse_err(&clean, st)),
        // Unsigned targets reject negative truncated integers via signedness_mismatch_err.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            // Note that `"-0.5"` truncates and canonicalizes to `"0"`, so it is non-negative here.
            if normalized_trunc.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => {
                    normalized_trunc.parse::<u64>().map(DfdlValue::UnsignedLong)
                }
                DfdlSimpleType::UnsignedInt => {
                    normalized_trunc.parse::<u32>().map(DfdlValue::UnsignedInt)
                }
                DfdlSimpleType::UnsignedShort => normalized_trunc
                    .parse::<u16>()
                    .map(DfdlValue::UnsignedShort),
                DfdlSimpleType::UnsignedByte => {
                    normalized_trunc.parse::<u8>().map(DfdlValue::UnsignedByte)
                }
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // Boolean, HexBinary, and calendar types cannot be coerced from Decimal strings.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

/// Coerces a lexical string (`DfdlValue::String`) into target simple type `st`.
///
/// Trims surrounding whitespace for non-string targets while preserving the raw
/// string for `DfdlSimpleType::String`, and applies W3C XML Schema 1.0 lexical
/// rules for integers, XSD floats (`"INF"`, `"-INF"`, `"NaN"`), calendar types,
/// decimals, hexBinary, and booleans (`"true"`/`"1"`, `"false"`/`"0"`).
///
/// # Arguments
///
/// - `raw_val`: Original `DfdlValue::String` (used in error diagnostics).
/// - `s`: Borrowed string payload inside `raw_val`.
/// - `st`: Target `DfdlSimpleType`.
/// - `is_positive_int`: `true` when the target type requires strictly positive values (`> 0`).
///
/// # Returns
///
/// The parsed and coerced `DfdlValue` matching `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (with `ValueOutOfRange` for numeric bounds or
/// signedness violations) when `s` is not valid in the lexical space of `st`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn coerce_ivc_from_string(
    raw_val: &DfdlValue,
    s: &str,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    let clean = s.trim();
    // Rust's primitive `str::parse` rejects leading '+' on some toolchains/contexts; strip once after lexical validation.
    let clean_int = clean.strip_prefix('+').unwrap_or(clean);
    match st {
        // Signed fixed-width integers: validate strict `[+-]?\d+` syntax first.
        DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::Short
        | DfdlSimpleType::Byte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            match st {
                DfdlSimpleType::Int => clean_int.parse::<i32>().map(DfdlValue::Int),
                DfdlSimpleType::Long => clean_int.parse::<i64>().map(DfdlValue::Long),
                DfdlSimpleType::Short => clean_int.parse::<i16>().map(DfdlValue::Short),
                DfdlSimpleType::Byte => clean_int.parse::<i8>().map(DfdlValue::Byte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // Unsigned fixed-width integers: canonicalize so "-0" becomes "0" and negative non-zeros fail signedness.
        DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedByte => {
            if !is_valid_integer_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(signedness_mismatch_err(&clean, st));
            }
            match st {
                DfdlSimpleType::UnsignedLong => canon.parse::<u64>().map(DfdlValue::UnsignedLong),
                DfdlSimpleType::UnsignedInt => canon.parse::<u32>().map(DfdlValue::UnsignedInt),
                DfdlSimpleType::UnsignedShort => canon.parse::<u16>().map(DfdlValue::UnsignedShort),
                DfdlSimpleType::UnsignedByte => canon.parse::<u8>().map(DfdlValue::UnsignedByte),
                _ => return Err(cannot_convert_err(raw_val, st)),
            }
            .map_err(|_| range_parse_err(&clean, st))
        }
        // XSD float: enforce exact-case "INF", "-INF", "NaN" or ASCII float syntax.
        DfdlSimpleType::Float => {
            // Pre-check rejects Rust-accepted non-XSD spellings such as "inf" or "nan".
            if !dfdl_infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            // Map XSD special float literals explicitly and parse finite/overflowing numbers.
            let v = match clean {
                "INF" => f32::INFINITY,
                "-INF" => f32::NEG_INFINITY,
                "NaN" => f32::NAN,
                _ => clean
                    .parse::<f32>()
                    .map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Float(v))
        }
        // XSD double: enforce exact-case "INF", "-INF", "NaN" or ASCII float syntax.
        DfdlSimpleType::Double => {
            // Pre-check rejects Rust-accepted non-XSD spellings such as "inf" or "nan".
            if !dfdl_infoset::value::is_valid_xsd_float_lexical(clean) {
                return Err(range_parse_err(&clean, st));
            }
            // Map XSD special double literals explicitly and parse numeric mantissa/exponents.
            let v = match clean {
                "INF" => f64::INFINITY,
                "-INF" => f64::NEG_INFINITY,
                "NaN" => f64::NAN,
                _ => clean
                    .parse::<f64>()
                    .map_err(|_| range_parse_err(&clean, st))?,
            };
            Ok(DfdlValue::Double(v))
        }
        // XSD calendar types: validate lexical format before constructing Calendar* wrappers.
        DfdlSimpleType::Date => {
            // Reject invalid calendar field ranges (e.g. month 13) before wrapping.
            if !dfdl_infoset::value::is_valid_xsd_date(clean) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidCalendarValue,
                    &alloc::format!(
                        "Parse Error: Failed to parse xs:date from text: '{}'",
                        clean
                    ),
                ));
            }
            Ok(DfdlValue::Date(dfdl_infoset::CalendarDate::parse_or_raw(
                clean,
            )))
        }
        DfdlSimpleType::Time => {
            // Reject invalid time components (hours > 24, minutes > 59, etc.).
            if !dfdl_infoset::value::is_valid_xsd_time(clean) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidCalendarValue,
                    &alloc::format!(
                        "Parse Error: Failed to parse xs:time from text: '{}'",
                        clean
                    ),
                ));
            }
            Ok(DfdlValue::Time(dfdl_infoset::CalendarTime::parse_or_raw(
                clean,
            )))
        }
        DfdlSimpleType::DateTime => {
            // Validate combined date + 'T' + time + optional timezone lexical grammar.
            if !dfdl_infoset::value::is_valid_xsd_datetime(clean) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidCalendarValue,
                    &alloc::format!(
                        "Parse Error: Failed to parse xs:dateTime from text: '{}'",
                        clean
                    ),
                ));
            }
            Ok(DfdlValue::DateTime(
                dfdl_infoset::CalendarDateTime::parse_or_raw(clean),
            ))
        }
        // Arbitrary-precision decimal: reject scientific exponents and canonicalize leading zeros.
        DfdlSimpleType::Decimal => {
            if !is_valid_decimal_lexical(clean, false) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::InvalidCalendarValue,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", clean),
                ));
            }
            Ok(DfdlValue::Decimal(canonicalize_decimal_lexical(clean)))
        }
        // Arbitrary-precision signed integer: requires strict `[+-]?\d+` lexical form
        // (fractional digits are rejected) plus optional `xs:positiveInteger` facet check.
        DfdlSimpleType::Integer => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:integer", clean),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        // Arbitrary-precision non-negative integer: rejects '-' after canonicalizing `"-0"` to `"0"`,
        // and enforces the `xs:positiveInteger` (`> 0`) facet when `is_positive_int` is set.
        DfdlSimpleType::NonNegativeInteger => {
            if !is_valid_integer_lexical(clean) {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to NonNegativeInteger",
                        clean
                    ),
                ));
            }
            let canon = canonicalize_integer_lexical(clean);
            if canon.starts_with('-') {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!(
                        "Parse Error: Cannot convert '{}' to NonNegativeInteger",
                        clean
                    ),
                ));
            }
            check_positive_integer_facet(
                &clean,
                is_positive_int,
                is_non_positive_integer_lexical(&canon),
            )?;
            Ok(DfdlValue::Decimal(canon))
        }
        // String preserves original whitespace; HexBinary uses trimmed hex pairs; Boolean accepts XSD literals.
        DfdlSimpleType::String => Ok(DfdlValue::String(alloc::string::String::from(s))),
        DfdlSimpleType::HexBinary => parse_hex_binary_str(&s, clean),
        DfdlSimpleType::Boolean => match clean {
            // W3C XSD xs:boolean lexical space admits only lowercase "true"/"false" and "1"/"0".
            "true" | "1" => Ok(DfdlValue::Boolean(true)),
            "false" | "0" => Ok(DfdlValue::Boolean(false)),
            _ => Err(DFDLError::parse(
                dfdl_types::ParseKind::InvalidBooleanLexical,
                &alloc::format!("Parse Error: Cannot convert '{}' to xs:boolean", raw_val),
            )),
        },
    }
}

/// Coerces and validates an evaluated IVC/OVC or literal `DfdlValue` against `st`.
///
/// Used for `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, and typed literal
/// coercion. Dispatches primitive fixed-width integers through
/// `coerce_ivc_from_primitive_int`, handles IEEE-754 float/double conversions
/// (including truncation to integers and finite-decimal formatting), delegates
/// `Decimal` and `String` payloads, and passes through matching scalar types.
///
/// # Arguments
///
/// - `raw_val`: Source `DfdlValue` produced by expression evaluation or literal parsing.
/// - `st`: Target schema `DfdlSimpleType`.
/// - `is_positive_int`: `true` when `st` carries an `xs:positiveInteger` (`> 0`) restriction.
///
/// # Returns
///
/// A coerced `DfdlValue` whose runtime variant and value satisfy `st`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` (often tagged `ValueOutOfRange`) if `raw_val`
/// cannot be converted to `st`, overflows target bounds, or violates signedness
/// or `xs:positiveInteger` constraints.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Default Values (`inputValueCalc`)
/// - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) — Output Values (`outputValueCalc`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Expression Evaluation
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn coerce_and_validate_ivc_value_with_positive(
    raw_val: &DfdlValue,
    st: &DfdlSimpleType,
    is_positive_int: bool,
) -> DFDLResult<DfdlValue> {
    // Fast-path all 8 fixed-width integer variants through `as_i128()`.
    let is_primitive_int = matches!(
        raw_val,
        DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
    );
    if is_primitive_int {
        if let Some(val_num) = raw_val.as_i128() {
            return coerce_ivc_from_primitive_int(raw_val, val_num, st, is_positive_int);
        }
    }

    match (st, raw_val) {
        // Cross-width IEEE-754 floating-point conversions.
        (DfdlSimpleType::Float, DfdlValue::Double(v)) => {
            let f = *v as f32;
            // Reject finite `xs:double` magnitudes that overflow IEEE-754 binary32 into +/-INF (`AUD-M09`).
            if v.is_finite() && f.is_infinite() {
                return Err(range_parse_err(v, st));
            }
            Ok(DfdlValue::Float(f))
        }
        (DfdlSimpleType::Double, DfdlValue::Float(v)) => Ok(DfdlValue::Double(*v as f64)),
        // Float/Double to fixed-width integers (truncating toward zero and checking exact bounds).
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Double(d),
        ) => {
            dfdl_infoset::value::coerce_float_to_int(*d, *st).ok_or_else(|| range_parse_err(d, st))
        }
        (
            st @ (DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte),
            DfdlValue::Float(f),
        ) => dfdl_infoset::value::coerce_float_to_int(f64::from(*f), *st)
            .ok_or_else(|| range_parse_err(f, st)),
        // Finite Double/Float to xs:decimal, normalizing both +0.0 and -0.0 to "0".
        (DfdlSimpleType::Decimal, DfdlValue::Double(v)) => {
            // XSD xs:decimal has no NaN or infinity representations.
            if !v.is_finite() {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ValueOutOfRange,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", v),
                ));
            }
            // Collapse IEEE-754 negative zero (`-0.0`) to canonical `"0"`.
            if *v == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
            }
        }
        (DfdlSimpleType::Decimal, DfdlValue::Float(f)) => {
            // XSD xs:decimal has no NaN or infinity representations.
            if !f.is_finite() {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!("Parse Error: Cannot convert '{}' to xs:decimal", f),
                ));
            }
            // Collapse IEEE-754 negative zero (`-0.0f32`) to canonical `"0"`.
            if *f == 0.0 {
                Ok(DfdlValue::Decimal(alloc::string::String::from("0")))
            } else {
                Ok(DfdlValue::Decimal(alloc::format!("{}", f)))
            }
        }
        // Float/Double to derived integer decimal representations (truncated toward zero).
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Double(v),
        ) => coerce_float_to_integer_decimal(*v, *st, is_positive_int),
        (
            st @ (DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger),
            DfdlValue::Float(f),
        ) => coerce_float_to_integer_decimal(f64::from(*f), *st, is_positive_int),
        // Explicit Long/Int -> Decimal/Integer/NonNegativeInteger arms (fallback if `as_i128` were ever bypassed).
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Long(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Long(v)) => {
            if *v < 0 {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::Decimal | DfdlSimpleType::Integer, DfdlValue::Int(v)) => {
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        (DfdlSimpleType::NonNegativeInteger, DfdlValue::Int(v)) => {
            if *v < 0 {
                return Err(DFDLError::parse(
                    dfdl_types::ParseKind::ConversionFailed,
                    &alloc::format!("Parse Error: Cannot convert '{}' to NonNegativeInteger", v),
                ));
            }
            Ok(DfdlValue::Decimal(alloc::format!("{}", v)))
        }
        // Delegate lexical Decimal and String sources to dedicated validators.
        (st, DfdlValue::Decimal(s)) => coerce_ivc_from_decimal_str(raw_val, s, st, is_positive_int),
        (st, DfdlValue::String(s)) => coerce_ivc_from_string(raw_val, s, st, is_positive_int),
        // Identity mappings for matching non-integer scalar types.
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(_))
        | (DfdlSimpleType::HexBinary, DfdlValue::HexBinary(_))
        | (DfdlSimpleType::Date, DfdlValue::Date(_))
        | (DfdlSimpleType::Time, DfdlValue::Time(_))
        | (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
        | (DfdlSimpleType::Float, DfdlValue::Float(_))
        | (DfdlSimpleType::Double, DfdlValue::Double(_)) => Ok(raw_val.clone()),
        // Format HexBinary bytes as uppercase canonical hex string when targeting xs:string.
        (DfdlSimpleType::String, DfdlValue::HexBinary(bytes)) => {
            let mut hex = alloc::string::String::with_capacity(bytes.len().saturating_mul(2));
            // Emit two uppercase hex digits per byte in big-endian nibble order.
            for &b in bytes {
                use core::fmt::Write as _;
                let _ = write!(hex, "{:02X}", b);
            }
            Ok(DfdlValue::String(hex))
        }
        // Format remaining scalar variants using their XPath/XSD Display representation.
        (
            DfdlSimpleType::String,
            DfdlValue::Boolean(_)
            | DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Date(_)
            | DfdlValue::Time(_)
            | DfdlValue::DateTime(_),
        ) => Ok(DfdlValue::String(alloc::format!("{}", raw_val))),
        // All remaining (target, source) pairs are incompatible under DFDL coercion rules.
        _ => Err(cannot_convert_err(raw_val, st)),
    }
}

pub use dfdl_infoset::value::is_valid_decimal_lexical;
