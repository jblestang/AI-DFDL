//! Helper conversion, rounding, decimal, and calendar functions for expression evaluation.
//!
//! # Purpose and Architecture
//!
//! Provides `#![no_std]`-compatible (`alloc`) primitive helpers shared across the DFDL expression
//! evaluator:
//! - **Value coercion & validation** (`value_to_i64`, `value_to_i128`, `value_to_f64`,
//!   `value_to_bool`, `validate_bitwise_operand`): bridges `DfdlValue` variants to Rust numeric
//!   and boolean primitives for operators, math functions, `dfdlx:` bitwise extensions, and tests.
//! - **IEEE 754 `no_std` rounding** (`xpath_floor_f64`, `xpath_floor_f32`, `xpath_ceil_f64`,
//!   `xpath_ceil_f32`, `xpath_round_f64`, `xpath_round_f32`, `xpath_round_half_to_even_f64`,
//!   `xpath_round_half_to_even_f32`): implements XPath 2.0 rounding semantics without `std` math.
//! - **Arbitrary-precision `xs:decimal` operations** (`round_decimal_str_half_to_even`,
//!   `round_decimal_str_half_to_even_ex`, `decimal_ceil`, `decimal_floor`, `decimal_round`,
//!   `parse_decimal_lexical`, `decimal_int_to_twos_comp_be_bytes`): performs exact base-10 lexical
//!   validation, rounding, and minimal two's-complement big-endian serialization.
//! - **ISO-8601 / XSD calendar component parsing** (`parse_date_components`,
//!   `parse_time_components`, `parse_datetime_components`, `extract_date_str`): extracts fields
//!   for `fn:*-from-*` accessors and `fn:dateTime`, including `24:00:00` midnight rollover.
//!
//! # Key Invariants
//!
//! - **No `std` floating-point dependency**: IEEE 754 rounding helpers short-circuit at `|x| >= 2^52`
//!   (`f64`) and `|x| >= 2^23` (`f32`) so integer casts never saturate and exact-integer values pass
//!   through unchanged.
//! - **Exact `xs:decimal` arithmetic**: Decimal rounding operates directly on ASCII digits without
//!   intermediate `f64` conversion, avoiding binary floating-point representation drift.
//! - **XSD year-0 conversion on midnight rollover**: `parse_datetime_components` translates XSD
//!   negative years (`-1` = 1 BCE) to astronomical years (`0` = 1 BCE) around `iso_calendar` day
//!   incrementing so `0000` is never emitted.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Calendar Simple Types)
//! - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216) (Expression Language General)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Functions)
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Numeric Rounding & Math Semantics)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (DFDL Extension Functions)
//! - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

extern crate alloc;

use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Best-effort conversion of a `DfdlValue` to a signed 64-bit integer (`i64`).
///
/// Used in non-strict expression contexts (such as shift counts, string indices, and test
/// assertions) where integer-like or lexical values should coerce without raising a runtime error.
///
/// # Arguments
/// - `val`: Reference to the `DfdlValue` operand to coerce.
///
/// # Returns
/// The coerced `i64` value:
/// - Signed integers (`Byte`, `Short`, `Int`, `Long`) sign-extend losslessly.
/// - Unsigned integers (`UnsignedByte`..`UnsignedLong`) bit-cast via `as i64` (values above
///   `i64::MAX` wrap two's-complement).
/// - `Float` and `Double` truncate toward zero via Rust saturating `as i64`.
/// - `String` and `Decimal` are trimmed and parsed as base-10 `i64`, defaulting to `0` on failure.
/// - All other variants (`Boolean`, `Date`, `HexBinary`, etc.) return `0`.
pub(crate) fn value_to_i64(val: &DfdlValue) -> i64 {
    match val {
        // Signed fixed-width integers widen losslessly to `i64`.
        DfdlValue::Int(n) => *n as i64,
        DfdlValue::Long(n) => *n,
        DfdlValue::Short(n) => *n as i64,
        DfdlValue::Byte(n) => *n as i64,
        // Unsigned integers zero-extend (`u8`/`u16`/`u32`) or bit-cast (`u64`) to `i64`.
        DfdlValue::UnsignedLong(n) => *n as i64,
        DfdlValue::UnsignedInt(n) => *n as i64,
        DfdlValue::UnsignedShort(n) => *n as i64,
        DfdlValue::UnsignedByte(n) => *n as i64,
        // Floating-point inputs truncate fractional parts using saturating `as i64`.
        DfdlValue::Float(f) => *f as i64,
        DfdlValue::Double(f) => *f as i64,
        // Lexical strings/decimals trim surrounding XML whitespace; unparseable text yields `0`.
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().unwrap_or(0),
        // Non-numeric / non-string variants default to `0`.
        _ => 0,
    }
}

/// Exact widening conversion of an integer or integer-valued `xs:decimal` `DfdlValue` to `i128`.
///
/// Unlike `value_to_i64`, this helper never truncates floats, never wraps `UnsignedLong`, and
/// rejects non-integer or unparseable operands so callers (such as exact integer arithmetic and
/// comparison operators) can distinguish true integers from approximate or non-integral types.
///
/// # Arguments
/// - `val`: Reference to the `DfdlValue` to convert.
///
/// # Returns
/// - `Some(i128)` for all signed and unsigned integer `DfdlValue` variants (`Byte`..`Long`,
///   `UnsignedByte`..`UnsignedLong`) and `Decimal` strings whose trimmed text parses as `i128`.
/// - `None` for floats, booleans, strings, calendars, and decimals with fractional parts or
///   magnitudes outside `i128::MIN..=i128::MAX`.
pub(crate) fn value_to_i128(val: &DfdlValue) -> Option<i128> {
    match val {
        // Signed and unsigned 8..64-bit integers all fit losslessly in `i128`.
        DfdlValue::Int(n) => Some(*n as i128),
        DfdlValue::Long(n) => Some(*n as i128),
        DfdlValue::Short(n) => Some(*n as i128),
        DfdlValue::Byte(n) => Some(*n as i128),
        DfdlValue::UnsignedLong(n) => Some(*n as i128),
        DfdlValue::UnsignedInt(n) => Some(*n as i128),
        DfdlValue::UnsignedShort(n) => Some(*n as i128),
        DfdlValue::UnsignedByte(n) => Some(*n as i128),
        // Lexical `xs:decimal` succeeds only if it has no fractional digits and fits in `i128`.
        DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok(),
        // Reject floats, strings, booleans, and non-numeric types.
        _ => None,
    }
}

/// Validates and normalizes an operand for `dfdlx:` bitwise extension functions.
///
/// DFDL extension bitwise operators (`bitAnd`, `bitOr`, `bitXor`, `bitNot`, `leftShift`,
/// `rightShift`) accept only `xs:long`, `xs:unsignedLong`, or subtypes thereof (`xs:int`,
/// `xs:short`, `xs:byte`, `xs:unsignedInt`, `xs:unsignedShort`, `xs:unsignedByte`).
///
/// # Arguments
/// - `val`: Evaluated `DfdlValue` operand to inspect.
/// - `fn_name`: Local function name (e.g., `"bitAnd"`) embedded in the diagnostic message.
///
/// # Returns
/// `Ok((bits, is_signed))` where:
/// - `bits` is the 64-bit two's-complement bit pattern (`i64 as u64` for signed types so negative
///   values are sign-extended to 64 bits; zero-extended `u64` for unsigned types).
/// - `is_signed` is `true` for `xs:long` subtypes and `false` for `xs:unsignedLong` subtypes.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `val` is not one of the eight bounded integer
/// types (for example, `xs:decimal`, `xs:integer`, `xs:double`, or `xs:string`).
///
/// # Normative References
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
pub(crate) fn validate_bitwise_operand(val: &DfdlValue, fn_name: &str) -> DFDLResult<(u64, bool)> {
    match val {
        // Signed subtypes sign-extend to 64 bits before converting to raw `u64` bit patterns.
        DfdlValue::Long(n) => Ok((*n as u64, true)),
        DfdlValue::Int(n) => Ok((*n as i64 as u64, true)),
        DfdlValue::Short(n) => Ok((*n as i64 as u64, true)),
        DfdlValue::Byte(n) => Ok((*n as i64 as u64, true)),
        // Unsigned subtypes zero-extend to 64 bits and report `is_signed = false`.
        DfdlValue::UnsignedLong(n) => Ok((*n, false)),
        DfdlValue::UnsignedInt(n) => Ok((*n as u64, false)),
        DfdlValue::UnsignedShort(n) => Ok((*n as u64, false)),
        DfdlValue::UnsignedByte(n) => Ok((*n as u64, false)),
        // Reject unbounded `xs:decimal` / `xs:integer`, floating-point, string, and other types.
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Arguments to dfdlx:{} must be xs:unsignedLong or xs:long or a subtype of those",
                fn_name
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}

/// Best-effort conversion of a `DfdlValue` to an IEEE 754 `binary64` (`f64`).
///
/// Used by numeric operators, `math:*` functions, and test helpers after type dispatch or when
/// coercing numeric/lexical values into double-precision floating-point form.
///
/// # Arguments
/// - `val`: Reference to the `DfdlValue` to convert.
///
/// # Returns
/// The coerced `f64` value:
/// - `Double` and `Float` convert directly (widening `f32` losslessly to `f64`).
/// - Integer variants convert via `as f64` (integers above `2^53` round to nearest even).
/// - `String` and `Decimal` trim whitespace and parse via `f64::from_str`, falling back to `0.0`.
/// - All other variants return `0.0`.
pub(crate) fn value_to_f64(val: &DfdlValue) -> f64 {
    match val {
        // Floating-point variants: `f64` is identity; `f32` widens losslessly.
        DfdlValue::Double(f) => *f,
        DfdlValue::Float(f) => *f as f64,
        // Signed and unsigned integer variants convert to nearest representable `f64`.
        DfdlValue::Int(n) => *n as f64,
        DfdlValue::Long(n) => *n as f64,
        DfdlValue::Short(n) => *n as f64,
        DfdlValue::Byte(n) => *n as f64,
        DfdlValue::UnsignedLong(n) => *n as f64,
        DfdlValue::UnsignedInt(n) => *n as f64,
        DfdlValue::UnsignedShort(n) => *n as f64,
        DfdlValue::UnsignedByte(n) => *n as f64,
        // Lexical strings and decimals parse after whitespace trimming; invalid text yields `0.0`.
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        // Non-numeric / non-string variants default to `0.0`.
        _ => 0.0,
    }
}

/// Test-only helper computing the effective boolean value (EBV) of a `DfdlValue`.
///
/// Available only under `#[cfg(test)]` for unit tests and test UDFs (`test_udfs.rs`). Follows
/// XSD/XPath-like truthiness conventions for booleans, numbers, and lexical boolean strings.
///
/// # Arguments
/// - `val`: Reference to the `DfdlValue` to evaluate as a boolean.
///
/// # Returns
/// - `Boolean(b)` -> `b`.
/// - Integers -> `n != 0`.
/// - `Float` / `Double` -> `f != 0.0 && !f.is_nan()` (both `+0.0`, `-0.0`, and `NaN` are `false`).
/// - `String(s)` -> `true` if `s` is `"true"` (case-insensitive) or `"1"`; otherwise `false`.
/// - All other variants -> `false`.
#[cfg(test)]
pub(crate) fn value_to_bool(val: &DfdlValue) -> bool {
    match val {
        DfdlValue::Boolean(b) => *b,
        // Numeric integers are truthy when non-zero.
        DfdlValue::Int(n) => *n != 0,
        DfdlValue::Long(n) => *n != 0,
        DfdlValue::Short(n) => *n != 0,
        DfdlValue::Byte(n) => *n != 0,
        DfdlValue::UnsignedLong(n) => *n != 0,
        DfdlValue::UnsignedInt(n) => *n != 0,
        DfdlValue::UnsignedShort(n) => *n != 0,
        DfdlValue::UnsignedByte(n) => *n != 0,
        // Floating-point zero (`±0.0`) and `NaN` evaluate to `false` per XPath EBV rules.
        DfdlValue::Float(f) => *f != 0.0 && !f.is_nan(),
        DfdlValue::Double(f) => *f != 0.0 && !f.is_nan(),
        // Accept `"true"` (ASCII case-insensitive) or `"1"` for string operands in tests.
        DfdlValue::String(s) => s.eq_ignore_ascii_case("true") || s == "1",
        _ => false,
    }
}

/// Computes `fn:floor` on `f64` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Returns the largest (closest to `+∞`) value with no fractional part that is `<= x`.
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary64` value.
///
/// # Returns
/// - Preserves `NaN`, `±0.0` (including `-0.0`), and `±INF`.
/// - Handles all values `|x| >= 2^52` without `i64` saturation (since they have no fractional bits).
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_floor_f64(x: f64) -> f64 {
    // Special IEEE 754 values (`NaN`, `±INF`, `±0.0`) are returned verbatim, preserving `-0.0`.
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // IEEE 754 binary64 has 52 mantissa bits; values `>= 2^52` are already exact integers.
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    // Truncate toward zero into `i64` (safe because `|x| < 2^52 < i64::MAX`).
    let trunc = x as i64;
    if x >= 0.0 {
        // For positive `x`, truncation toward zero equals floor.
        trunc as f64
    } else if (trunc as f64) == x {
        // Exact negative integers remain unchanged.
        x
    } else {
        // Negative non-integers step one further toward `-∞`.
        (trunc.saturating_sub(1)) as f64
    }
}

/// Computes `fn:floor` on `f32` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Returns the largest (closest to `+∞`) `f32` value with no fractional part that is `<= x`.
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary32` value.
///
/// # Returns
/// - Preserves `NaN`, `±0.0` (including `-0.0`), and `±INF`.
/// - Handles all values `|x| >= 2^23` without `i64` saturation.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_floor_f32(x: f32) -> f32 {
    // Special IEEE 754 values (`NaN`, `±INF`, `±0.0`) are returned verbatim, preserving `-0.0`.
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // IEEE 754 binary32 has 23 mantissa bits; values `>= 2^23` are already exact integers.
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    // Truncate toward zero; `|x| < 2^23` fits comfortably inside `i64`.
    let trunc = x as i64;
    if x >= 0.0 {
        trunc as f32
    } else if (trunc as f32) == x {
        // Exact negative integers require no adjustment.
        x
    } else {
        // Negative non-integers round away from zero toward `-∞`.
        (trunc.saturating_sub(1)) as f32
    }
}

/// Computes `fn:ceiling` on `f64` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Returns the smallest (closest to `-∞`) value with no fractional part that is `>= x`.
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary64` value.
///
/// # Returns
/// - Preserves `NaN`, `±INF`, and sign of zero (`-0.0` for `-1.0 < x <= -0.0`).
/// - Handles all values `|x| >= 2^52` without `i64` saturation.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_ceil_f64(x: f64) -> f64 {
    // Special IEEE 754 values (`NaN`, `±INF`, `±0.0`) pass through verbatim.
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // Values `|x| >= 2^52` have no fractional mantissa bits and are already exact integers.
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    let trunc = x as i64;
    if x > 0.0 {
        if (trunc as f64) == x {
            // Exact positive integers remain unchanged.
            x
        } else {
            // Positive non-integers step one unit toward `+∞`.
            (trunc.saturating_add(1)) as f64
        }
    } else if trunc == 0 {
        // XPath 2.0 §6.4.2: `fn:ceiling` on `-1.0 < x < 0.0` (e.g. `-0.5`) returns `-0.0`.
        -0.0
    } else {
        // Negative values `<= -1.0` truncate toward zero, which equals ceiling.
        trunc as f64
    }
}

/// Computes `fn:ceiling` on `f32` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Returns the smallest (closest to `-∞`) `f32` value with no fractional part that is `>= x`.
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary32` value.
///
/// # Returns
/// - Preserves `NaN`, `±INF`, and sign of zero (`-0.0` for `-1.0 < x <= -0.0`).
/// - Handles all values `|x| >= 2^23` without `i64` saturation.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_ceil_f32(x: f32) -> f32 {
    // Special IEEE 754 values (`NaN`, `±INF`, `±0.0`) pass through verbatim.
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // Values `|x| >= 2^23` have no fractional mantissa bits in `f32`.
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    let trunc = x as i64;
    if x > 0.0 {
        if (trunc as f32) == x {
            x
        } else {
            // Positive non-integers step one unit toward `+∞`.
            (trunc.saturating_add(1)) as f32
        }
    } else if trunc == 0 {
        // Preserve `-0.0` for negative fractions in `(-1.0, 0.0)`.
        -0.0
    } else {
        trunc as f32
    }
}

/// Computes `fn:round` on `f64` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Rounds to the nearest integer, resolving exact half-way ties toward `+∞` (unlike Rust's
/// `f64::round`, which rounds ties away from zero).
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary64` value.
///
/// # Returns
/// - Ties resolve toward positive infinity (e.g., `-1.5 -> -1.0`, `1.5 -> 2.0`).
/// - For `-0.5 <= x < 0.0`, returns `-0.0`.
/// - Preserves `NaN`, `±INF`, and `±0.0`; handles `|x| >= 2^52` without `i64` saturation.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_round_f64(x: f64) -> f64 {
    // Preserve `NaN`, `±INF`, and signed zero (`±0.0`).
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // Values `|x| >= 2^52` are already exact integers in `binary64`.
    if x >= 4503599627370496.0 || x <= -4503599627370496.0 {
        return x;
    }
    // XPath 2.0 §6.4.4: `fn:round(-0.5)` returns `-0.0` (tie toward `+∞` with negative sign).
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    // Compute floor and round up whenever fractional excess is `>= 0.5` (ties go to `+∞`).
    let fl = xpath_floor_f64(x);
    if x - fl >= 0.5 {
        fl + 1.0
    } else {
        fl
    }
}

/// Computes `fn:round` on `f32` according to XPath 2.0 (`#![no_std]` compatible).
///
/// Rounds to the nearest `f32` integer, resolving exact half-way ties toward `+∞`.
///
/// # Arguments
/// - `x`: Input IEEE 754 `binary32` value.
///
/// # Returns
/// - Ties resolve toward positive infinity (e.g., `-1.5 -> -1.0`, `1.5 -> 2.0`).
/// - For `-0.5 <= x < 0.0`, returns `-0.0`.
/// - Preserves `NaN`, `±INF`, and `±0.0`; handles `|x| >= 2^23` without `i64` saturation.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_round_f32(x: f32) -> f32 {
    // Preserve `NaN`, `±INF`, and signed zero (`±0.0`).
    if x.is_nan() || x.is_infinite() || x == 0.0 {
        return x;
    }
    // Values `|x| >= 2^23` are already exact integers in `binary32`.
    if x >= 8388608.0 || x <= -8388608.0 {
        return x;
    }
    // Values in `[-0.5, 0.0)` round to `-0.0` per XPath 2.0 §6.4.4.
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    // Step up from `floor(x)` when distance from floor is at least `0.5`.
    let fl = xpath_floor_f32(x);
    if x - fl >= 0.5 {
        fl + 1.0
    } else {
        fl
    }
}

/// Computes `fn:round-half-to-even` on `f64` via shortest exact base-10 decimal representation.
///
/// Formats `num` with `{:e}` (Rust's shortest round-trip decimal representation) and delegates
/// rounding to `round_decimal_str_half_to_even_ex` with negative-zero preservation enabled, so
/// banker's rounding matches decimal-place precision semantics even for negative or large
/// `precision` values without IEEE 754 scaling overflow.
///
/// # Arguments
/// - `num`: Input `f64` operand.
/// - `precision`: Number of decimal places to retain (`0` rounds to integer; negative values round
///   to powers of 10).
///
/// # Returns
/// The rounded `f64`, preserving `NaN`, `±INF`, and `-0.0` when negative values round to zero.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_round_half_to_even_f64(num: f64, precision: i32) -> f64 {
    // Special values (`NaN`, `±INF`, `±0.0`) pass through unchanged.
    if num.is_nan() || num.is_infinite() || num == 0.0 {
        return num;
    }
    // Format using shortest exact base-10 scientific notation, round in decimal, and re-parse.
    let dec_str = alloc::format!("{:e}", num);
    let rounded_str = round_decimal_str_half_to_even_ex(&dec_str, precision, true);
    let res: f64 = rounded_str.parse().unwrap_or(num);
    // Guarantee `-0.0` if a negative input rounded to zero.
    if num.is_sign_negative() && res == 0.0 {
        -0.0
    } else {
        res
    }
}

/// Computes `fn:round-half-to-even` on `f32` via shortest exact base-10 decimal representation.
///
/// Mirrors `xpath_round_half_to_even_f64` for single-precision `f32` values by formatting the
/// shortest round-trip `{:e}` string, applying exact decimal banker's rounding, and parsing back.
///
/// # Arguments
/// - `num`: Input `f32` operand.
/// - `precision`: Number of decimal places to retain (`0` rounds to integer; negative values round
///   to powers of 10).
///
/// # Returns
/// The rounded `f32`, preserving `NaN`, `±INF`, and `-0.0` when negative values round to zero.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn xpath_round_half_to_even_f32(num: f32, precision: i32) -> f32 {
    // Special values (`NaN`, `±INF`, `±0.0`) pass through unchanged.
    if num.is_nan() || num.is_infinite() || num == 0.0 {
        return num;
    }
    // Format using shortest exact base-10 scientific notation, round in decimal, and re-parse.
    let dec_str = alloc::format!("{:e}", num);
    let rounded_str = round_decimal_str_half_to_even_ex(&dec_str, precision, true);
    let res: f32 = rounded_str.parse().unwrap_or(num);
    // Guarantee `-0.0` if a negative input rounded to zero.
    if num.is_sign_negative() && res == 0.0 {
        -0.0
    } else {
        res
    }
}

/// Exact base-10 half-to-even rounding for XPath `fn:round-half-to-even` on `xs:decimal` (`#![no_std]`).
///
/// Convenience wrapper around `round_decimal_str_half_to_even_ex` with `preserve_neg_zero = false`,
/// matching `xs:decimal` semantics where zero has no sign (`"0"` rather than `"-0"`).
///
/// # Arguments
/// - `raw`: Lexical decimal (or scientific-notation) string.
/// - `precision`: Decimal places to keep (`0` for integer, negative for powers of 10).
///
/// # Returns
/// Canonical decimal string without trailing fractional zeros or leading `+`.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
#[allow(dead_code)]
pub(crate) fn round_decimal_str_half_to_even(raw: &str, precision: i32) -> alloc::string::String {
    round_decimal_str_half_to_even_ex(raw, precision, false)
}

/// Exact base-10 half-to-even rounding with configurable negative-zero preservation (`#![no_std]`).
///
/// Implements arbitrary-precision banker's rounding directly on base-10 ASCII digits, supporting
/// optional scientific notation (`e`/`E`) so both `xs:decimal` values and `f32`/`f64` `{:e}` strings
/// share a single exact algorithm.
///
/// # Arguments
/// - `raw`: Input lexical number (supports `NaN`, `±INF`/`±Infinity`, optional `[+-]`, `.`, and
///   `e`/`E` exponent).
/// - `precision`: Target fractional digit count (`> 0` fractional places, `0` integer, `< 0`
///   rounding to `10^(-precision)`).
/// - `preserve_neg_zero`: When `true`, returns `"-0"` for negative inputs that round to zero
///   (required by IEEE 754 `f32`/`f64` callers); when `false`, returns `"0"` (`xs:decimal`).
///
/// # Returns
/// Canonicalized decimal string (`"NaN"`, `"INF"`, `"-INF"`, or normalized `[ - ]digits[.digits]`).
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn round_decimal_str_half_to_even_ex(
    raw: &str,
    precision: i32,
    preserve_neg_zero: bool,
) -> alloc::string::String {
    use alloc::string::String;
    use alloc::vec::Vec;

    // Normalize XPath/IEEE special floating-point literals case-insensitively.
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("nan") {
        return String::from("NaN");
    }
    if trimmed.eq_ignore_ascii_case("inf")
        || trimmed.eq_ignore_ascii_case("+inf")
        || trimmed.eq_ignore_ascii_case("infinity")
    {
        return String::from("INF");
    }
    if trimmed.eq_ignore_ascii_case("-inf") || trimmed.eq_ignore_ascii_case("-infinity") {
        return String::from("-INF");
    }

    // Separate optional leading sign from magnitude body.
    let (neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };

    // Closure producing `"0"` or `"-0"` depending on input sign and IEEE vs decimal mode.
    let zero_str = || {
        if neg && preserve_neg_zero {
            String::from("-0")
        } else {
            String::from("0")
        }
    };

    // Split optional scientific exponent (`e`/`E`) and decimal point into integer/fraction parts.
    let (mantissa, exp) = match body.split_once(['e', 'E']) {
        Some((m, e_str)) => (m, e_str.trim().parse::<i64>().unwrap_or(0)),
        None => (body, 0i64),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));

    // Collect all ASCII digits across integer and fractional parts as `0..=9` bytes.
    let mut raw_digits: Vec<u8> =
        Vec::with_capacity(int_part.len().saturating_add(frac_part.len()));
    for b in int_part.bytes().chain(frac_part.bytes()) {
        if b.is_ascii_digit() {
            raw_digits.push(b.saturating_sub(b'0'));
        }
    }
    // Count and strip leading zeros so `raw_digits[0]` is the most-significant non-zero digit.
    let mut lead_zeros = 0i64;
    for &d in &raw_digits {
        if d == 0 {
            lead_zeros = lead_zeros.saturating_add(1);
        } else {
            break;
        }
    }
    let first_nz = lead_zeros as usize;
    if first_nz >= raw_digits.len() {
        // All digits are zero: return signed or unsigned zero immediately.
        return zero_str();
    }
    raw_digits.drain(..first_nz);
    // Strip trailing zeros; scientific position is tracked solely by `int_len`.
    while raw_digits.last() == Some(&0) {
        let _ = raw_digits.pop();
    }

    // Place count of digits `>= 10^0` when first non-zero digit sits at `10^(int_len - 1)`.
    let int_len = (int_part.len() as i64)
        .saturating_add(exp)
        .saturating_sub(lead_zeros);
    // Total significant digits from `raw_digits[0]` down to the `10^(-precision)` place.
    let keep = int_len.saturating_add(i64::from(precision));
    if keep < 0 {
        // Value magnitude is strictly less than `0.5 * 10^(-precision)`: rounds to zero.
        return zero_str();
    }

    let mut out_int_len = int_len;
    let kept: Vec<u8> = if keep == 0 {
        // Boundary case: first non-zero digit sits exactly at `0.5 * 10^(-precision)`'s place.
        // Preceding digit is implicitly `0` (even), so round up only if strictly > 0.5.
        let first = raw_digits.first().copied().unwrap_or(0);
        let has_tail = raw_digits
            .get(1..)
            .is_some_and(|s| s.iter().any(|&d| d != 0));
        if first > 5 || (first == 5 && has_tail) {
            out_int_len = 1i64.saturating_sub(i64::from(precision));
            alloc::vec![1]
        } else {
            return zero_str();
        }
    } else if (keep as u128) >= (raw_digits.len() as u128) {
        // Already has at most `keep` significant digits; no rounding needed.
        raw_digits
    } else {
        // Truncate at `cut = keep` and inspect the dropped digit (`next`), tail, and `prev` parity.
        let cut = keep as usize;
        let next = raw_digits.get(cut).copied().unwrap_or(0);
        let has_tail = raw_digits
            .get(cut.saturating_add(1)..)
            .is_some_and(|s| s.iter().any(|&d| d != 0));
        let prev = raw_digits.get(cut.saturating_sub(1)).copied().unwrap_or(0);
        // Half-to-even: round away from zero if > 0.5, or == 0.5 and the last kept digit is odd.
        let round_up = next > 5 || (next == 5 && (has_tail || (prev & 1) == 1));
        let mut prefix = raw_digits.get(..cut).unwrap_or(&[]).to_vec();
        if round_up {
            // Propagate base-10 carry from least-significant kept digit leftward.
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
            // If all kept digits were `9`, prepend `1` and widen integer digit count by 1.
            if carry > 0 {
                prefix.insert(0, 1);
                out_int_len = out_int_len.saturating_add(1);
            }
        }
        prefix
    };

    // Trim any newly created trailing zeros (e.g., `1.99` rounded to 1 decimal place -> `2`).
    let trimmed_len = kept
        .iter()
        .rposition(|&d| d != 0)
        .map_or(0, |idx| idx.saturating_add(1));
    if trimmed_len == 0 {
        return zero_str();
    }
    let final_digits = kept.get(..trimmed_len).unwrap_or(&[]);

    // Render sign, leading `0.` padding (if `out_int_len <= 0`), integer digits, and fraction.
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if out_int_len <= 0 {
        // Purely fractional magnitude: emit `0.` followed by `-out_int_len` zeros then digits.
        out.push_str("0.");
        let zeros = out_int_len.saturating_neg() as usize;
        for _ in 0..zeros {
            out.push('0');
        }
        for &d in final_digits {
            out.push((b'0'.saturating_add(d)) as char);
        }
    } else {
        // Magnitude `>= 1`: emit integer digits, padding trailing zeros if `il > final_digits.len()`.
        let il = out_int_len as usize;
        let int_present = final_digits.len().min(il);
        for &d in final_digits.get(..int_present).unwrap_or(&[]) {
            out.push((b'0'.saturating_add(d)) as char);
        }
        for _ in int_present..il {
            out.push('0');
        }
        // Emit decimal point and fractional digits only if non-empty fractional tail remains.
        if let Some(frac) = final_digits.get(il..) {
            if !frac.is_empty() {
                out.push('.');
                for &d in frac {
                    out.push((b'0'.saturating_add(d)) as char);
                }
            }
        }
    }
    out
}

/// Shared arbitrary-precision integer rounding helper for `xs:decimal` lexical strings.
///
/// Parses `raw` via `parse_decimal_lexical`, extracts the integer digits plus the first fractional
/// digit and non-zero tail flags, and delegates the increment decision to `should_inc` so
/// `decimal_ceil`, `decimal_floor`, and `decimal_round` share carry-propagation and zero
/// normalization logic.
///
/// # Arguments
/// - `raw`: Input `xs:decimal` lexical string.
/// - `should_inc`: Predicate receiving `(is_negative, has_nonzero_frac, first_frac_digit,
///   has_nonzero_tail_after_first_frac)` and returning `true` if the magnitude should increment
///   away from zero by `1`.
///
/// # Returns
/// `Some(canonical_integer_string)` (never `"-0"`), or `None` if `raw` is not a valid decimal.
fn decimal_round_to_int(
    raw: &str,
    should_inc: impl FnOnce(bool, bool, u8, bool) -> bool,
) -> Option<alloc::string::String> {
    let (neg, int_part, frac_part) = parse_decimal_lexical(raw)?;
    let trimmed_int = int_part.trim_start_matches('0');
    // Inspect first fractional digit (`0..=9`) and whether any later fractional digit is non-zero.
    let first_frac = frac_part
        .as_bytes()
        .first()
        .map_or(0, |&b| b.saturating_sub(b'0'));
    let has_nonzero_frac = frac_part.bytes().any(|b| b != b'0');
    let has_tail = frac_part
        .as_bytes()
        .get(1..)
        .is_some_and(|rest| rest.iter().any(|&b| b != b'0'));
    // Build base-10 integer digit vector (`[0]` if integer part is empty or all zeros).
    let mut digits: alloc::vec::Vec<u8> = if trimmed_int.is_empty() {
        alloc::vec![0]
    } else {
        trimmed_int
            .bytes()
            .map(|b| b.saturating_sub(b'0'))
            .collect()
    };
    if should_inc(neg, has_nonzero_frac, first_frac, has_tail) {
        // Increment magnitude by 1 with right-to-left base-10 carry propagation.
        let mut carry = 1u8;
        for d in digits.iter_mut().rev() {
            let sum = d.saturating_add(carry);
            if sum >= 10 {
                *d = sum.saturating_sub(10);
                carry = 1;
            } else {
                *d = sum;
                carry = 0;
                break;
            }
        }
        // Handle carry out of the most-significant digit (e.g., `999 -> 1000`).
        if carry > 0 {
            digits.insert(0, 1);
        }
    }
    // Canonical `xs:decimal` zero has no negative sign (`"-0.2"` -> `"0"`).
    if digits.iter().all(|&d| d == 0) {
        return Some(alloc::string::String::from("0"));
    }
    // Serialize sign (if negative and non-zero) followed by ASCII decimal digits.
    let mut out = alloc::string::String::with_capacity(digits.len().saturating_add(1));
    if neg {
        out.push('-');
    }
    for &d in &digits {
        out.push((b'0'.saturating_add(d)) as char);
    }
    Some(out)
}

/// Computes exact `fn:ceiling` on an `xs:decimal` lexical string.
///
/// Positive values with any non-zero fractional digit increment magnitude by `1` (toward `+∞`);
/// negative values truncate their fractional digits (toward `+∞`).
///
/// # Arguments
/// - `raw`: Lexical `xs:decimal` string.
///
/// # Returns
/// `Some(integer_string)` on valid decimal input, or `None` on invalid lexical syntax.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn decimal_ceil(raw: &str) -> Option<alloc::string::String> {
    decimal_round_to_int(raw, |neg, has_nz, _, _| !neg && has_nz)
}

/// Computes exact `fn:floor` on an `xs:decimal` lexical string.
///
/// Negative values with any non-zero fractional digit increment magnitude by `1` (toward `-∞`);
/// non-negative values truncate their fractional digits (toward `-∞`).
///
/// # Arguments
/// - `raw`: Lexical `xs:decimal` string.
///
/// # Returns
/// `Some(integer_string)` on valid decimal input, or `None` on invalid lexical syntax.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn decimal_floor(raw: &str) -> Option<alloc::string::String> {
    decimal_round_to_int(raw, |neg, has_nz, _, _| neg && has_nz)
}

/// Computes exact `fn:round` (XPath half toward `+∞`) on an `xs:decimal` lexical string.
///
/// Positive fractions `>= 0.5` round up (`+∞`), while negative fractions round away from zero
/// only when strictly greater than `0.5` in magnitude (`first > 5 || (first == 5 && tail)`), so
/// `-1.5` resolves to `-1` and `-0.5` resolves to `0`.
///
/// # Arguments
/// - `raw`: Lexical `xs:decimal` string.
///
/// # Returns
/// `Some(integer_string)` on valid decimal input, or `None` on invalid lexical syntax.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn decimal_round(raw: &str) -> Option<alloc::string::String> {
    decimal_round_to_int(raw, |neg, _, first, tail| {
        if !neg {
            // Positive half (`>= .5`) rounds away from zero (toward `+∞`).
            first >= 5
        } else {
            // Negative exact `.5` (`tail == false`) rounds toward zero (toward `+∞`).
            first > 5 || (first == 5 && tail)
        }
    })
}

/// Validates `[+-]?(\d+(\.\d*)?|\.\d+)` and splits optional sign and digits around `'.'`.
///
/// Surrounding whitespace is trimmed before validation. Disallows scientific notation (`e`/`E`)
/// and bare signs or bare decimal points (`"."`, `"+."`, `"-."`).
///
/// # Arguments
/// - `s`: Input string to validate as an XSD `xs:decimal` lexical representation.
///
/// # Returns
/// `Some((is_negative, int_digits, frac_digits))` borrowing slices from `s`, or `None` if `s`
/// does not conform to the decimal lexical grammar.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_decimal_lexical(s: &str) -> Option<(bool, &str, &str)> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Extract optional leading `'+'` or `'-'` sign.
    let (neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (int_part, frac_part) = body.split_once('.').unwrap_or((body, ""));
    if body.contains('.') {
        // Require at least one digit on either side of `'.'` and ASCII digits on both sides.
        if (int_part.is_empty() && frac_part.is_empty())
            || !int_part.bytes().all(|b| b.is_ascii_digit())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
    } else if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        // Without a decimal point, integer digits must be non-empty and purely ASCII digits.
        return None;
    }
    Some((neg, int_part, frac_part))
}

/// Converts an integer-valued `xs:decimal` lexical string to minimal big-endian two's-complement bytes.
///
/// Used when serializing integer `xs:decimal` / `xs:integer` values into `xs:hexBinary` or
/// binary integer representations where redundant leading sign-extension bytes (`0x00` or `0xFF`)
/// must be stripped while preserving the sign bit (`MSB < 0x80` for non-negative, `>= 0x80` for
/// negative).
///
/// # Arguments
/// - `raw`: Lexical `xs:decimal` string whose fractional digits (if any) must all be `'0'`.
///
/// # Returns
/// - `Some(bytes)`: Minimal big-endian two's-complement byte vector (`vec![0]` for zero).
/// - `None`: If `raw` is not a valid decimal, has non-zero fractional digits, or is a negative
///   integer outside `i128::MIN..=i128::MAX` (arbitrary-precision fallback handles non-negative
///   values of any width).
pub(crate) fn decimal_int_to_twos_comp_be_bytes(raw: &str) -> Option<alloc::vec::Vec<u8>> {
    use alloc::vec::Vec;
    let (neg, int_part, frac_part) = parse_decimal_lexical(raw)?;
    // Reject values with non-zero fractional digits (cannot be represented as an integer).
    if !frac_part.bytes().all(|b| b == b'0') {
        return None;
    }
    let trimmed_int = int_part.trim_start_matches('0');
    if trimmed_int.is_empty() {
        return Some(alloc::vec![0]);
    }
    // Fast path for any signed integer within `i128`: strip redundant `0x00` / `0xFF` prefixes.
    if let Ok(val) = raw.trim().parse::<i128>() {
        let full = val.to_be_bytes();
        let mut start = 0usize;
        if val >= 0 {
            // Strip leading `0x00` while the next byte keeps sign bit `0` (`< 0x80`).
            while start.saturating_add(1) < full.len()
                && full.get(start) == Some(&0x00)
                && full.get(start.saturating_add(1)).is_some_and(|&b| b < 0x80)
            {
                start = start.saturating_add(1);
            }
        } else {
            // Strip leading `0xFF` while the next byte keeps sign bit `1` (`>= 0x80`).
            while start.saturating_add(1) < full.len()
                && full.get(start) == Some(&0xFF)
                && full
                    .get(start.saturating_add(1))
                    .is_some_and(|&b| b >= 0x80)
            {
                start = start.saturating_add(1);
            }
        }
        return Some(full.get(start..).unwrap_or(&full).to_vec());
    }
    // Arbitrary-precision negative integers beyond `i128::MIN` are not supported here.
    if neg {
        return None;
    }
    // Arbitrary-precision positive base-10 -> base-256 conversion via repeated divmod by 256.
    let mut dec_digits: Vec<u8> = trimmed_int
        .bytes()
        .map(|b| b.saturating_sub(b'0'))
        .collect();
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
    // Prepend a `0x00` sign byte if the MSB would otherwise have bit 7 set (`>= 0x80`).
    if be_rev.last().is_some_and(|&b| b >= 0x80) {
        be_rev.push(0);
    }
    be_rev.reverse();
    Some(be_rev)
}

/// Parses `(year, month, day)` components from an XSD `xs:date` or `xs:dateTime` date prefix.
///
/// Accepts lexical strings of the form `[-]CCYY-MM-DD` with optional trailing timezone (`Z`,
/// `+HH:MM`, `-HH:MM`) or `T...` time separator, which are stripped before parsing the day field.
///
/// # Arguments
/// - `s`: Trimmed or untrimmed lexical date (or date portion before `'T'`).
///
/// # Returns
/// `Some((year, month, day))` where `year` preserves any leading `'-'` sign (e.g., `-1` for
/// `-0001`), `month` is 1-based, and `day` is 1-based; returns `None` if delimiters or integer
/// fields fail to parse.
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_date_components(s: &str) -> Option<(i64, i64, i64)> {
    let s = s.trim();
    // Preserve optional leading `'-'` for BCE years so `-` isn't treated as a field delimiter.
    let (is_neg, rest) = if let Some(stripped) = s.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, s)
    };
    let mut parts = rest.split('-');
    let year_str = parts.next()?;
    let month_str = parts.next()?;
    let day_rem = parts.next()?;
    // Strip any trailing timezone suffix (`+HH:MM`, `-HH:MM`, `Z`) or `'T'` delimiter from day.
    let day_str = day_rem.split(['+', '-', 'Z', 'T']).next()?;
    let mut year: i64 = year_str.parse().ok()?;
    if is_neg {
        year = year.saturating_neg();
    }
    let month: i64 = month_str.parse().ok()?;
    let day: i64 = day_str.parse().ok()?;
    Some((year, month, day))
}

/// Internal time parser returning `(hour, minute, second_decimal, rolled_midnight)`.
///
/// Parses `HH:MM:SS(.sss)?` (ignoring any trailing `Z`, `+HH:MM`, or `-HH:MM` timezone suffix),
/// normalizes fractional seconds into a canonical `DfdlValue::Decimal` (with trailing zeros
/// stripped), and detects XSD `24:00:00(.0*)` midnight rollover into `00:00:00` (`rolled = true`).
///
/// # Arguments
/// - `s`: Lexical XSD `xs:time` string (or time portion after `'T'`).
///
/// # Returns
/// `Some((hour, minute, sec_val, is_midnight_24))` where `hour` is normalized from `24` to `0`
/// when `is_midnight_24` is `true`, and `sec_val` is `DfdlValue::Decimal`. Returns `None` on
/// malformed `HH:MM:SS` structure or non-numeric fields.
fn parse_time_components_raw(s: &str) -> Option<(i64, i64, DfdlValue, bool)> {
    let s = s.trim();
    let mut parts = s.split(':');
    let hours_str = parts.next()?;
    let minutes_str = parts.next()?;
    let sec_rem = parts.next()?;
    // Drop any trailing timezone indicator (`+HH:MM`, `-HH:MM`, or `Z`) from the seconds field.
    let sec_str = sec_rem.split(['+', '-', 'Z']).next()?;
    let hours: i64 = hours_str.parse().ok()?;
    let minutes: i64 = minutes_str.parse().ok()?;
    // Normalize seconds as an exact `DfdlValue::Decimal`, trimming trailing fractional zeros.
    let (sec_is_zero, sec_val) = if let Some((whole, frac)) = sec_str.split_once('.') {
        let whole_num: u64 = whole.parse().ok()?;
        let frac_trim = frac.trim_end_matches('0');
        let dec_str = if frac_trim.is_empty() {
            alloc::format!("{}", whole_num)
        } else {
            alloc::format!("{}.{}", whole_num, frac_trim)
        };
        (
            whole_num == 0 && frac_trim.is_empty(),
            DfdlValue::Decimal(dec_str),
        )
    } else {
        let sec_num: u64 = sec_str.parse().ok()?;
        (
            sec_num == 0,
            DfdlValue::Decimal(alloc::format!("{}", sec_num)),
        )
    };
    // XSD `24:00:00(.0*)` represents midnight at the end of the day -> normalize hour to `0`.
    let is_midnight_24 = hours == 24 && minutes == 0 && sec_is_zero;
    Some((
        if is_midnight_24 { 0 } else { hours },
        minutes,
        sec_val,
        is_midnight_24,
    ))
}

/// Parses `(hour, minute, seconds)` from an XSD `xs:time` lexical string.
///
/// Normalizes `24:00:00` to hour `0` and returns seconds as `DfdlValue::Decimal` with trailing
/// fractional zeros stripped, matching XPath `fn:hours-from-time`, `fn:minutes-from-time`, and
/// `fn:seconds-from-time`.
///
/// # Arguments
/// - `s`: Lexical `xs:time` string.
///
/// # Returns
/// `Some((hours, minutes, seconds_decimal))` or `None` if `s` cannot be parsed.
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
pub(crate) fn parse_time_components(s: &str) -> Option<(i64, i64, DfdlValue)> {
    let (h, m, sec, _) = parse_time_components_raw(s)?;
    Some((h, m, sec))
}

/// Parses `(year, month, day, hour, minute, seconds)` from an XSD `xs:dateTime` lexical string.
///
/// Splits around `'T'`, parses date and time components, and rolls `T24:00:00` forward to
/// `00:00:00` of the following calendar day using proleptic Gregorian `iso_calendar` math.
/// Negative XSD years (where year `0` does not exist in XML Schema 1.0) are mapped to and from
/// astronomical year numbering (`astro_y = y + 1` for `y < 0`) across the day increment so
/// `-0001-12-31T24:00:00` rolls over cleanly to `0001-01-01T00:00:00`.
///
/// # Arguments
/// - `s`: Lexical `xs:dateTime` string (`dateTtime[tz]`).
///
/// # Returns
/// `Some((year, month, day, hours, minutes, seconds_decimal))`, or `None` on invalid syntax.
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_datetime_components(s: &str) -> Option<(i64, i64, i64, i64, i64, DfdlValue)> {
    let s = s.trim();
    let (d_str, t_str) = s.split_once('T')?;
    let (y, m, d) = parse_date_components(d_str)?;
    let (hh, mm, ss, rolled) = parse_time_components_raw(t_str)?;
    if rolled {
        // Convert 1-based month and map XSD BCE year (`-1` = 1 BCE) to astronomical year (`0`).
        let m_idx = usize::try_from(m).ok()?;
        let astro_y = if y < 0 { y.saturating_add(1) } else { y };
        // Advance proleptic Gregorian day count by 1 and convert back to `(year, month, day)`.
        let days =
            dfdl_kernel::shared::iso_calendar::ymd_to_days(astro_y, m_idx, d).saturating_add(1);
        let (ny_astro, nm, nd) = dfdl_kernel::shared::iso_calendar::days_to_ymd(days);
        // Map astronomical year `<= 0` back to XSD BCE numbering (`-1` for `0`), unless input was `0`.
        let ny = if y != 0 && ny_astro <= 0 {
            ny_astro.saturating_sub(1)
        } else {
            ny_astro
        };
        Some((ny, nm as i64, nd, hh, mm, ss))
    } else {
        Some((y, m, d, hh, mm, ss))
    }
}

/// Extracts the underlying lexical calendar string from a `DfdlValue` with strict kind checking.
///
/// Enforces XPath/DFDL static type discipline for calendar constructors and `fn:*-from-*`
/// component extractors: a `Date`, `DateTime`, or `Time` operand is accepted only when its
/// variant matches `target_kind`, and `String` or other types are never implicitly coerced.
///
/// # Arguments
/// - `arg`: Evaluated `DfdlValue` argument.
/// - `target_kind`: Expected calendar kind tag (`"Date"`, `"DateTime"`, or `"Time"`).
///
/// # Returns
/// `Ok(&str)` borrowing the canonical lexical calendar string from `arg`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `arg` has a mismatched calendar variant, is a
/// `DfdlValue::String`, or is any non-calendar type.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
pub(crate) fn extract_date_str_in<'a>(
    arg: &'a DfdlValue,
    target_kind: &str,
    buf: &'a mut dfdl_infoset::IsoStackBuf,
) -> DFDLResult<&'a str> {
    match arg {
        // Accept `Date` only when `target_kind == "Date"`.
        DfdlValue::Date(cal) => {
            if target_kind != "Date" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Date cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(cal.as_str_in(buf))
        }
        // Accept `DateTime` only when `target_kind == "DateTime"`.
        DfdlValue::DateTime(cal) => {
            if target_kind != "DateTime" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: DateTime cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(cal.as_str_in(buf))
        }
        // Accept `Time` only when `target_kind == "Time"`.
        DfdlValue::Time(cal) => {
            if target_kind != "Time" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Time cannot be converted to {}",
                        target_kind
                    ),
                ));
            }
            Ok(cal.as_str_in(buf))
        }
        // Reject raw strings explicitly per DFDL/XPath calendar type rules (no implicit string cast).
        DfdlValue::String(_) => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: String cannot be converted to {}",
                target_kind
            ),
        )),
        // Reject all other value types with a descriptive `SchemaDefinition` error.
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

/// Test-only helper materializing `extract_date_str_in` into an owned `String`.
#[cfg(test)]
pub(crate) fn extract_date_str(
    arg: &DfdlValue,
    target_kind: &str,
) -> DFDLResult<alloc::string::String> {
    let mut buf = dfdl_infoset::IsoStackBuf::new();
    extract_date_str_in(arg, target_kind, &mut buf).map(alloc::string::String::from)
}
