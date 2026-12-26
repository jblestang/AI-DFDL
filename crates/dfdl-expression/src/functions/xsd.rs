//! XML Schema constructor and casting functions (`http://www.w3.org/2001/XMLSchema`).
//!
//! This module implements the `xs:` / `xsd:` built-in type constructors dispatched by
//! `functions::eval_fn_call_with_resolved` for `FnNamespace::Xsd`. It handles numeric,
//! boolean, string, binary (`xs:hexBinary`), and Gregorian calendar (`xs:date`, `xs:time`,
//! `xs:dateTime`) conversions according to XPath 2.0 / XML Schema 1.0 Part 2 casting rules
//! as adopted by DFDL 1.0.
//!
//! # Architecture & Delegation
//!
//! - `arity` reports the valid `(min, max)` argument counts (`(1, 1)` for every supported
//!   `xs:*` constructor) before evaluation.
//! - `eval` dispatches on `call.name.local_name` and formats errors using `call.proc_kind`
//!   (`Parse` vs `Unparse`) and `call.proc_pfx` for runtime conversion/range failures, while
//!   emitting `DFDLErrorKind::SchemaDefinition` for statically invalid source-to-target casts.
//! - Fixed-width signed/unsigned integer casts (`xs:byte` through `xs:unsignedLong`) delegate
//!   to `super::shared::cast_to_int!` with `is_dfdl_ns = false`.
//! - Hex-binary casts (`xs:hexBinary`) delegate to `super::shared::eval_hex_binary_cast` with
//!   `is_xsd = true`, restricting inputs to `xs:hexBinary` and `xs:string`.
//! - Calendar validation, timezone suffix splitting, and proleptic Gregorian day arithmetic
//!   delegate to `dfdl_infoset::value` and `dfdl_kernel::shared::calendar`.
//!
//! # Key Invariants
//!
//! - **XSD 1.0 year-0 exclusion**: XML Schema 1.0 has no year `0` (`-0001` is followed directly
//!   by `0001`). Midnight `24:00:00` rollover in `normalize_xs_datetime_24h_date` adjusts
//!   between XSD years and astronomical calendar years so `-0001-12-31T24:00:00` becomes
//!   `0001-01-01`.
//! - **Lexical vs. runtime errors**: Malformed literals or out-of-range values fail with
//!   `call.proc_kind` (`ConversionFailed` / `ValueOutOfRange`), whereas incompatible source
//!   types (e.g., `xs:time` to `xs:date`, or numeric to `xs:hexBinary`) fail with
//!   `DFDLErrorKind::SchemaDefinition`.
//!
//! # Error Model & Representation Invariants
//!
//! - **Lexical backing variants**: Arbitrary-precision `xs:decimal`, `xs:integer`, and
//!   `xs:nonNegativeInteger` results are stored as canonicalized lexical strings inside
//!   `DfdlValue::Decimal`, while `xs:date`, `xs:time`, and `xs:dateTime` results store
//!   trimmed ISO-8601 / XSD 1.0 strings (preserving optional `Z` or `[+-]HH:MM` suffixes).
//! - **Diagnostic codes**: Numeric/boolean constructors attach
//!   `DFDLErrorCode::ConversionFailed` (or `ValueOutOfRange` inside `cast_to_int!`) for
//!   runtime failures, whereas calendar string/format failures emit phase-prefixed
//!   `DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind), ...)` errors matching Daffodil TDML expectations.
//! - **No exponent in `xs:decimal`**: Scientific notation produced when formatting finite
//!   `f32`/`f64` values is expanded into plain decimal digits via
//!   `rounding::expand_exponent_checked` with a `10_000`-digit cap.
//! - **Whitespace handling**: String inputs to `xs:double`, `xs:float`, `xs:decimal`,
//!   `xs:integer`, `xs:nonNegativeInteger`, `xs:boolean`, `xs:date`, `xs:time`, and
//!   `xs:dateTime` are trimmed of leading/trailing whitespace before validation, whereas
//!   `xs:string` preserves the source `Display` output verbatim.
//! - **Sub-millisecond clamping**: String inputs to `xs:dateTime` with more than 3
//!   fractional second digits retain millisecond precision and zero-pad the remaining
//!   fractional places, preserving the original string length and timezone suffix.
//!
//! # Supported Constructors & Casting Summary
//!
//! ```text
//! Constructor(s)                   Accepted Inputs                        Key Normalization / Checks
//! -------------------------------  -------------------------------------  -----------------------------------------
//! xs:string                        Any DfdlValue                          Uses Display lexical representation
//! xs:boolean                       Boolean, numerics, Decimal, String     Strings limited to true/false/1/0; NaN->false
//! xs:double / xs:float             Numerics, Boolean, Decimal, String     Case-sensitive INF/-INF/NaN (String only)
//! xs:decimal                       Decimal, String, finite numerics, Bool Expands e/E notation (10,000-digit limit)
//! xs:integer                       Numerics, Boolean, Decimal, String     Truncates fraction toward 0; strips leading 0s
//! xs:nonNegativeInteger            Numerics, Boolean, Decimal, String     Rejects '.' in String inputs and values < 0
//! xs:{byte,short,int,long}         Numerics, Boolean, Decimal, String     Signed 8/16/32/64-bit bounds via cast_to_int!
//! xs:unsigned{Byte,Short,Int,Long} Numerics, Boolean, Decimal, String     Unsigned 8/16/32/64-bit bounds via cast_to_int!
//! xs:hexBinary                     HexBinary, String                      Strict XSD mode (is_xsd = true)
//! xs:date                          Date, DateTime, String                 24:00:00 rolls date +1 day; DAY_OF_MONTH check
//! xs:dateTime                      Date, DateTime, String                 Date -> T00:00:00; >3 frac digits zero-padded
//! xs:time                          Time, DateTime, String                 24:00:00(.0+) -> 00:00:00; keeps tz suffix
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};

use super::shared::{cast_to_int, eval_hex_binary_cast};
use super::FnCallCtx;
use crate::helpers::*;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Checks whether a timezone-stripped XSD time core represents end-of-day midnight (`24:00:00`).
///
/// In XML Schema 1.0, `24:00:00` (with an optional fractional part consisting solely of `'0'`
/// digits, e.g. `24:00:00.000`) is a valid lexical representation of midnight at the end of
/// the calendar day, equivalent to `00:00:00` of the following day.
///
/// # Arguments
///
/// - `time_core`: Time component without date prefix (`T`) or trailing timezone suffix. Callers
///   must strip any `Z` or `[+-]HH:MM` suffix first (e.g. via `split_xsd_tz_suffix`).
///
/// # Returns
///
/// `true` iff `time_core` is `"24:00:00"` or `"24:00:00."` followed by one or more `'0'` ASCII
/// digits. Returns `false` for a trailing bare dot (`"24:00:00."`), non-zero fractions such as
/// `"24:00:00.001"`, or `"00:00:00"`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[inline]
fn is_midnight_24h(time_core: &str) -> bool {
    match time_core.strip_prefix("24:00:00") {
        // Exact `24:00:00` without fractional seconds.
        Some("") => true,
        // Fractional suffix must begin with `.`, be non-empty, and contain only `'0'` bytes.
        Some(rest) => rest
            .strip_prefix('.')
            .is_some_and(|f| !f.is_empty() && f.bytes().all(|b| b == b'0')),
        // Any other hour/minute/second prefix is not 24h midnight.
        None => false,
    }
}

/// Advances an XSD date string by one calendar day when paired with a `24:00:00` midnight time.
///
/// When casting `xs:dateTime` to `xs:date`, an end-of-day timestamp such as
/// `2024-02-29T24:00:00` represents `2024-03-01T00:00:00`, so the extracted date must roll
/// forward by one day. Because `dfdl_kernel::shared::calendar` uses astronomical year
/// numbering (which includes year `0`), this helper shifts negative XSD years (`y < 0`) by
/// `+1` before calling `ymd_to_days` and shifts resulting astronomical years `<= 0` by `-1`
/// afterward so XSD 1.0's missing year `0` is skipped accurately.
///
/// # Arguments
///
/// - `date_part`: Lexical `xs:date` portion before `'T'` (e.g. `"2024-12-31"` or `"-0001-12-31"`).
/// - `time_core`: Time portion after `'T'` with any timezone suffix already removed.
///
/// # Returns
///
/// The rolled-over `[-]YYYY-MM-DD` date string (year zero-padded to at least 4 digits, keeping
/// wider multi-digit years intact) when `is_midnight_24h(time_core)` holds and
/// `parse_date_components` succeeds; otherwise returns `date_part` unchanged.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn normalize_xs_datetime_24h_date(date_part: &str, time_core: &str) -> String {
    // Fast path: non-24h timestamps keep their original date component untouched.
    if !is_midnight_24h(time_core) {
        return String::from(date_part);
    }
    // Decompose `[-]YYYY+-MM-DD` into numeric year, month, and day for calendar addition.
    if let Some((y, m, d)) = parse_date_components(date_part) {
        // XSD 1.0 skips year 0 (`-0001-12-31T24:00:00` -> `0001-01-01`).
        // Convert XSD year to astronomical year before epoch-day arithmetic (`-1 -> 0`, `-2 -> -1`).
        let eff_y = if y < 0 { y.saturating_add(1) } else { y };
        // Advance by exactly one proleptic Gregorian day in epoch-day space.
        let next_days =
            dfdl_kernel::shared::calendar::ymd_to_days(eff_y, m as usize, d).saturating_add(1);
        // Convert the incremented epoch-day count back to `(year, month, day)`.
        let (ny_astro, nm, nd) = dfdl_kernel::shared::calendar::days_to_ymd(next_days);
        // Convert astronomical year back to XSD year (`0` becomes `-1`, `-1` becomes `-2`, etc.).
        let ny_xsd = if ny_astro <= 0 {
            ny_astro.saturating_sub(1)
        } else {
            ny_astro
        };
        // Format with leading `-` for BCE years and at least 4 zero-padded year digits.
        if ny_xsd < 0 {
            format!("-{:04}-{:02}-{:02}", ny_xsd.unsigned_abs(), nm, nd)
        } else {
            format!("{:04}-{:02}-{:02}", ny_xsd, nm, nd)
        }
    } else {
        // Defensive fallback if `date_part` could not be decomposed; preserve raw input.
        String::from(date_part)
    }
}

/// Evaluates an XML Schema (`xs:` / `xsd:`) constructor function.
///
/// Dispatches on `call.name.local_name` to convert a single evaluated argument (`args[0]`)
/// into the requested XSD `DfdlValue` variant according to DFDL 1.0 / XPath 2.0 / XML Schema
/// 1.0 casting semantics.
///
/// # Arguments
///
/// - `call`: Function call metadata supplying the qualified name and active `Parse`/`Unparse`
///   error context (`proc_kind`, `proc_pfx`).
/// - `args`: Slice of evaluated arguments; must contain at least 1 element (checked via
///   `get_checked(args, 0)`).
///
/// # Returns
///
/// - `None` if `call.name.local_name` is not handled by this module (allowing callers to
///   fall through to schema-defined or unknown-function diagnostics).
/// - `Some(Ok(DfdlValue))` when casting succeeds and produces the target `DfdlValue` variant.
/// - `Some(Err(DFDLError))` when casting fails due to schema-invalid source types, lexical
///   syntax errors, or numeric/calendar range violations.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Returned when the argument's static `DfdlValue` type
///   cannot be cast to the target type (e.g., `xs:time` to `xs:date`, `xs:date` to `xs:time`,
///   non-string/non-hexBinary to `xs:hexBinary`, or non-numeric/non-string to numeric types).
/// - `call.proc_kind` (`Parse` or `Unparse`) with `DFDLErrorCode::ConversionFailed` or
///   `DFDLErrorCode::ValueOutOfRange`: Returned when runtime lexical parsing fails, a float is
///   non-finite for `xs:decimal`/`xs:integer`, or an integer overflows the target bit width.
/// - `call.proc_kind` without a specific error code: Returned when `xs:date`, `xs:dateTime`, or
///   `xs:time` lexical validation fails or `xs:date` detects a `DAY_OF_MONTH` bounds error.
/// - Out-of-bounds `args` access propagates an internal error from `get_checked`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &crate::context::ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    let (name, proc_kind, proc_pfx) = (call.name, call.proc_kind, call.proc_pfx);
    // Wrap the match in an immediately-invoked closure returning `DFDLResult<Option<DfdlValue>>`
    // so `?` works ergonomically for errors while `_` returns `Ok(None)`, then `.transpose()`
    // converts to `Option<DFDLResult<DfdlValue>>`.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match name.local_name.as_str() {
            // `xs:double($arg)`: IEEE-754 binary64 conversion from numeric, boolean, decimal, or string.
            "double" => {
                // Extract the single constructor argument (bounds-checked against empty slices).
                let arg = get_checked(args, 0)?;
                match arg {
                    // Identity cast for `xs:double` (preserves `NaN`, `+0.0`/`-0.0`, and infinities).
                    DfdlValue::Double(d) => Ok(DfdlValue::Double(*d)),
                    // Exact widening conversion from IEEE-754 binary32 (`f32`) to binary64 (`f64`).
                    DfdlValue::Float(f) => Ok(DfdlValue::Double(*f as f64)),
                    // Signed and unsigned integers convert via standard IEEE-754 round-to-nearest.
                    // 32-bit and narrower integers convert losslessly to `f64` (53-bit significand);
                    // 64-bit `Long` and `UnsignedLong` values above 2^53 round to nearest `f64`.
                    DfdlValue::Int(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Double(*n as f64)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Double(*n as f64)),
                    // Boolean `true` maps to `1.0`, `false` maps to `0.0`.
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Double(if *b { 1.0 } else { 0.0 })),
                    // Lexical parsing for `xs:string` and `xs:decimal`.
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        // XSD whitespace facet for `xs:double` is `collapse` (leading/trailing trim).
                        let trimmed = s.trim();
                        // `xs:decimal` values never permit `NaN`/`INF`/`-INF` literals.
                        let is_dec = matches!(arg, DfdlValue::Decimal(_));
                        // XSD float/double allows case-sensitive `NaN`, `INF`, `-INF` from strings
                        // (never from `xs:decimal`), and rejects other alphabetic words like
                        // `"inf"` or `"infinity"` that Rust's `f64::from_str` would accept.
                        let valid_lex = if matches!(trimmed, "NaN" | "INF" | "-INF") {
                            // Only `xs:string` may produce special IEEE-754 non-finite values.
                            !is_dec
                        } else {
                            // Allow only scientific-notation exponent marker `'e'`/`'E'` as letters.
                            !trimmed.is_empty()
                                && !trimmed
                                    .bytes()
                                    .any(|b| b.is_ascii_alphabetic() && b != b'e' && b != b'E')
                        };
                        // Reject invalid lexical forms with a phase-specific `ConversionFailed` error,
                        // preserving the original untrimmed `s` in diagnostics for user clarity.
                        if !valid_lex {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:double",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Parse trimmed lexical form into IEEE-754 `f64` (overflows past `f64::MAX`
                        // saturate to `±INF` per XPath 2.0 / IEEE-754 rules).
                        // Catches numeric syntax errors without disallowed letters (e.g. `"1.2.3"`, `"1e"`).
                        let val = trimmed.parse::<f64>().map_err(|_| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:double",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        // Wrap parsed `f64` into `DfdlValue::Double`.
                        Ok(DfdlValue::Double(val))
                    }
                    // Incompatible types (e.g., date, time, hexBinary) are static schema definition errors.
                    _ => Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::IncompatiblePropertyForType,
                        "cannot convert value to xs:double",
                    )),
                }
            }
            // `xs:float($arg)`: IEEE-754 binary32 conversion from numeric, boolean, decimal, or string.
            "float" => {
                // Extract the single constructor argument (bounds-checked against empty slices).
                let arg = get_checked(args, 0)?;
                match arg {
                    // Identity cast for `xs:float`.
                    DfdlValue::Float(f) => Ok(DfdlValue::Float(*f)),
                    // Narrowing cast from `f64`: rounds to nearest binary32 (overflows to +-INF).
                    DfdlValue::Double(f) => Ok(DfdlValue::Float(*f as f32)),
                    // Signed and unsigned integers convert via standard IEEE-754 binary32 rounding.
                    // 16-bit and 8-bit integers fit exactly in `f32`'s 24-bit significand;
                    // 32-bit and 64-bit integers round to nearest representable `f32`.
                    DfdlValue::Int(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Float(*n as f32)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Float(*n as f32)),
                    // Boolean `true` maps to `1.0_f32`, `false` maps to `0.0_f32`.
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Float(if *b { 1.0 } else { 0.0 })),
                    // Lexical parsing for `xs:string` and `xs:decimal`.
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        // Trim surrounding XSD whitespace before checking special literals and syntax.
                        let trimmed = s.trim();
                        let is_dec = matches!(arg, DfdlValue::Decimal(_));
                        // Enforce strict XSD special-float spelling (`NaN`, `INF`, `-INF`) for
                        // strings only, and block non-exponent letters before calling `f32::from_str`.
                        let valid_lex = if matches!(trimmed, "NaN" | "INF" | "-INF") {
                            // Reject `NaN`/`INF`/`-INF` when source was `DfdlValue::Decimal`.
                            !is_dec
                        } else {
                            // Allow `'e'`/`'E'` for scientific notation; reject any other ASCII letter.
                            !trimmed.is_empty()
                                && !trimmed
                                    .bytes()
                                    .any(|b| b.is_ascii_alphabetic() && b != b'e' && b != b'E')
                        };
                        // Fail with `ConversionFailed` when lexical pre-validation fails.
                        if !valid_lex {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:float",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Parse validated lexical string to IEEE-754 `f32`.
                        // Catches malformed numeric literals without letters (e.g. `""` is caught above,
                        // while `"1..2"`, `"+"`, or `"1e+"` fail inside `f32::from_str`).
                        let val = trimmed.parse::<f32>().map_err(|_| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!(
                                    "{}: Cannot convert '{}' from String (string) to xs:float",
                                    proc_pfx, s
                                ),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
                        })?;
                        // Wrap parsed `f32` into `DfdlValue::Float`.
                        Ok(DfdlValue::Float(val))
                    }
                    // Incompatible types raise a static schema definition error.
                    _ => Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::IncompatiblePropertyForType,
                        "cannot convert value to xs:float",
                    )),
                }
            }
            // `xs:decimal($arg)`: Arbitrary-precision decimal stored in canonical/validated lexical form.
            "decimal" => {
                // Extract the single constructor argument.
                let arg = get_checked(args, 0)?;
                match arg {
                    // Existing `xs:decimal` preserves value with surrounding whitespace trimmed and `-0` canonicalized.
                    DfdlValue::Decimal(s) => {
                        let trimmed = s.trim();
                        if trimmed.starts_with('-')
                            && trimmed.bytes().skip(1).all(|b| b == b'0' || b == b'.')
                        {
                            Ok(DfdlValue::Decimal(String::from("0")))
                        } else {
                            Ok(DfdlValue::Decimal(trimmed.to_string()))
                        }
                    }
                    // `xs:string` must match XSD decimal syntax `[+-]?(\d+(\.\d*)?|\.\d+)` (no `e`/`E`).
                    DfdlValue::String(s) => {
                        // Trim surrounding whitespace per XSD `collapse` whitespace facet.
                        let trimmed = s.trim();
                        // `parse_decimal_lexical` enforces optional sign, digits, and optional `.` fraction.
                        if parse_decimal_lexical(trimmed).is_none() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, s),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Canonicalize negative zero (`"-0"`, `"-0.0"`) to `"0"` per XSD 1.0 §3.2.3.
                        if trimmed.starts_with('-')
                            && trimmed.bytes().skip(1).all(|b| b == b'0' || b == b'.')
                        {
                            Ok(DfdlValue::Decimal(String::from("0")))
                        } else {
                            Ok(DfdlValue::Decimal(trimmed.to_string()))
                        }
                    }
                    // Non-finite IEEE-754 floats (`NaN`, `INF`, `-INF`) have no `xs:decimal` representation.
                    // Checked before the generic `is_numeric()` guard below.
                    DfdlValue::Float(f) if !f.is_finite() => Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange)
                            .project_to_kind(proc_kind),
                        &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, f),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)),
                    // Same non-finite guard for `f64` (`NaN`, `INF`, `-INF`).
                    DfdlValue::Double(f) if !f.is_finite() => Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange)
                            .project_to_kind(proc_kind),
                        &format!("{}: Cannot convert '{}' to xs:decimal", proc_pfx, f),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)),
                    // Finite numeric values (integers and finite floats) format via `Display`;
                    // scientific notation is expanded without exponents up to 10,000 digits.
                    _ if arg.simple_type().is_numeric() => {
                        // Format integer or finite float using `DfdlValue`'s `Display` impl.
                        let s = format!("{}", arg);
                        // Canonicalize negative zero (`"-0"`, `"-0.0"`) to `"0"` per XSD 1.0 §3.2.3.
                        let canon = if s.starts_with('-')
                            && s.bytes().skip(1).all(|b| b == b'0' || b == b'.')
                        {
                            String::from("0")
                        } else {
                            s
                        };
                        if canon.contains(['e', 'E']) {
                            // XSD `xs:decimal` forbids exponent notation, so expand `e`/`E` strings
                            // with a 10,000-digit safety cap to prevent unbounded allocation.
                            let expanded = dfdl_kernel::shared::rounding::expand_exponent_checked(
                                &canon, 10_000,
                            )
                            .ok_or_else(|| {
                                // Map exponent expansion overflow or syntax error to `ConversionFailed`.
                                DFDLError::from_class(
                                    dfdl_types::ErrorClass::Expression(
                                        dfdl_types::ExprKind::ConversionFailed,
                                    )
                                    .project_to_kind(proc_kind),
                                    &format!(
                                        "{}: Cannot convert '{}' to xs:decimal",
                                        proc_pfx, canon
                                    ),
                                )
                                .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed)
                            })?;
                            // Store the expanded plain-decimal lexical representation.
                            Ok(DfdlValue::Decimal(expanded))
                        } else {
                            // Integers and plain-formatted finite floats need no exponent expansion.
                            Ok(DfdlValue::Decimal(canon))
                        }
                    }
                    // Booleans convert to `"1"` (true) or `"0"` (false) per XPath 2.0 casting rules
                    // (checked after `is_numeric()` because `SimpleType::Boolean` is not numeric).
                    DfdlValue::Boolean(b) => {
                        Ok(DfdlValue::Decimal(String::from(if *b { "1" } else { "0" })))
                    }
                    // Any non-numeric, non-string, non-boolean source type is a schema definition error.
                    _ => Err(DFDLError::sde_static(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: cannot convert value to xs:decimal",
                    )),
                }
            }
            // `xs:integer($arg)` and `xs:nonNegativeInteger($arg)`: arbitrary-precision integer strings
            // stored in `DfdlValue::Decimal` after truncating any fractional part toward zero.
            // Sharing this arm keeps lexical sign/zero canonicalization identical while restricting
            // `nonNegativeInteger` via dot-in-string rejection and the `>= 0` bound.
            "integer" | "nonNegativeInteger" => {
                let target_name = name.local_name.as_str();
                // Differentiates `xs:nonNegativeInteger` sign & string-dot validation from `xs:integer`.
                let is_non_neg = target_name == "nonNegativeInteger";
                let arg = get_checked(args, 0)?;
                // Convert supported source variants into an intermediate decimal lexical string.
                let raw_str = match arg {
                    // Reject `NaN`/`INF`/`-INF` before formatting `f32`/`f64`.
                    DfdlValue::Float(f) => {
                        if !f.is_finite() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot convert '{}' to {}", proc_pfx, f, target_name),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Format finite `f32` to decimal string for integer-part extraction below.
                        format!("{}", f)
                    }
                    // Reject non-finite `f64` (`NaN`, `INF`, `-INF`) before formatting.
                    DfdlValue::Double(f) => {
                        if !f.is_finite() {
                            return Err(DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ValueOutOfRange,
                                )
                                .project_to_kind(proc_kind),
                                &format!("{}: Cannot convert '{}' to {}", proc_pfx, f, target_name),
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                        }
                        // Format finite `f64` to decimal string for integer-part extraction below.
                        format!("{}", f)
                    }
                    // Trim whitespace from `Decimal` and `String` inputs; map boolean to `"1"`/`"0"`.
                    DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim().to_string(),
                    // Booleans convert to `"1"` (`true`) or `"0"` (`false`) before validation.
                    DfdlValue::Boolean(b) => String::from(if *b { "1" } else { "0" }),
                    // Fixed-width integer variants format directly as decimal integers.
                    _ if arg.simple_type().is_numeric() => format!("{}", arg),
                    // Non-numeric, non-string, non-boolean types are statically incompatible.
                    _ => {
                        return Err(DFDLError::sde(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            &format!(
                                "Schema Definition Error: cannot convert value to xs:{}",
                                target_name
                            ),
                        ));
                    }
                };
                // Preserve decimal-string truncation for xs:integer (Functions.tdml::integer_constructor_05),
                // while rejecting '.' in xs:nonNegativeInteger string literals (numeric/decimal inputs
                // such as `xs:decimal("1.5")` still truncate toward zero below).
                if is_non_neg && matches!(arg, DfdlValue::String(_)) && raw_str.contains('.') {
                    return Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange)
                            .project_to_kind(proc_kind),
                        &format!(
                            "{}: Cannot convert '{}' to {}",
                            proc_pfx, raw_str, target_name
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                }
                // Validate decimal lexical syntax and discard any fractional digits (truncation toward zero).
                // Note: `parse_decimal_lexical` splits `(neg, int_part, frac_part)` for `[+-]?(\d+(\.\d*)?|\.\d+)`.
                let Some((neg, int_part, _frac_part)) = parse_decimal_lexical(&raw_str) else {
                    // Reject strings with invalid characters, exponents, or empty mantissa.
                    return Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ConversionFailed)
                            .project_to_kind(proc_kind),
                        &format!(
                            "{}: Cannot convert '{}' to {}",
                            proc_pfx, raw_str, target_name
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                };
                // Strip leading zeros to canonicalize zero representations (`-0`, `000`, `0.9` -> `0`).
                let digits = int_part.trim_start_matches('0');
                let is_zero = digits.is_empty();
                // Enforce `>= 0` for `xs:nonNegativeInteger`; `-0` and negative fractions `(-1, 0)`
                // truncate to `is_zero == true`, so they canonicalize to `"0"` without error.
                if is_non_neg && neg && !is_zero {
                    return Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Expression(dfdl_types::ExprKind::ValueOutOfRange)
                            .project_to_kind(proc_kind),
                        &format!(
                            "{}: Cannot convert '{}' to nonNegativeInteger",
                            proc_pfx, raw_str
                        ),
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::ConversionFailed));
                }
                // Reassemble canonical signed/unsigned integer lexical form inside `DfdlValue::Decimal`.
                let normalized = if is_zero {
                    // Canonicalize empty/all-zero magnitude to `"0"` without a minus sign.
                    String::from("0")
                } else if neg {
                    // Reattach `'-'` for non-zero negative integers.
                    format!("-{}", digits)
                } else {
                    // Positive non-zero integer without leading `'+'` or leading zeros.
                    digits.to_string()
                };
                // Return canonical integer string wrapped in `DfdlValue::Decimal`.
                Ok(DfdlValue::Decimal(normalized))
            }
            // Fixed-width signed integer constructors (`i32`, `i64`, `i16`, `i8`) delegate to
            // `cast_to_int!` with `is_dfdl_ns = false` for standard XSD range & lexical rules.
            // `xs:int($arg)`: signed 32-bit integer (`-2_147_483_648..=2_147_483_647`).
            "int" => {
                // Fetch single argument and cast with `is_dfdl_ns = false` (XSD casting rules).
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "int", i32, Int, proc_kind, proc_pfx, false)
            }
            // `xs:long($arg)`: signed 64-bit integer (`i64::MIN..=i64::MAX`).
            "long" => {
                // Fetch single argument and cast to signed 64-bit `DfdlValue::Long`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "long", i64, Long, proc_kind, proc_pfx, false)
            }
            // `xs:short($arg)`: signed 16-bit integer (`-32_768..=32_767`).
            "short" => {
                // Fetch single argument and cast to signed 16-bit `DfdlValue::Short`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "short", i16, Short, proc_kind, proc_pfx, false)
            }
            // `xs:byte($arg)`: signed 8-bit integer (`-128..=127`).
            "byte" => {
                // Fetch single argument and cast to signed 8-bit `DfdlValue::Byte`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "byte", i8, Byte, proc_kind, proc_pfx, false)
            }
            // Fixed-width unsigned integer constructors (`u8`, `u16`, `u32`, `u64`).
            // `xs:unsignedByte($arg)`: unsigned 8-bit integer (`0..=255`).
            "unsignedByte" => {
                // Rejects negative values and values > 255 with `ValueOutOfRange`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedByte",
                    u8,
                    UnsignedByte,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            // `xs:unsignedShort($arg)`: unsigned 16-bit integer (`0..=65_535`).
            "unsignedShort" => {
                // Rejects negative values and values > 65,535 with `ValueOutOfRange`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedShort",
                    u16,
                    UnsignedShort,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            // `xs:unsignedInt($arg)`: unsigned 32-bit integer (`0..=4_294_967_295`).
            "unsignedInt" => {
                // Rejects negative values and values > 4,294,967,295 with `ValueOutOfRange`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedInt",
                    u32,
                    UnsignedInt,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            // `xs:unsignedLong($arg)`: unsigned 64-bit integer (`0..=u64::MAX`).
            "unsignedLong" => {
                // Rejects negative values and values > u64::MAX with `ValueOutOfRange`.
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedLong",
                    u64,
                    UnsignedLong,
                    proc_kind,
                    proc_pfx,
                    false
                )
            }
            // `xs:string($arg)`: formats any `DfdlValue` into its canonical XSD lexical string.
            // Unlike all other constructors, `xs:string` accepts every variant and preserves
            // existing `DfdlValue::String` whitespace verbatim without trimming.
            "string" => {
                let arg = get_checked(args, 0)?;
                // `Display` on `DfdlValue` emits XSD canonical lexical representations
                // (e.g. lowercase `"true"`/`"false"`, uppercase hex, `INF`/`NaN`).
                Ok(DfdlValue::String(format!("{}", arg)))
            }
            // `xs:boolean($arg)`: numeric zero/NaN check or strict string `"true"|"1"|"false"|"0"`.
            "boolean" => {
                // Extract the single constructor argument.
                let arg = get_checked(args, 0)?;
                match arg {
                    // Identity cast for `xs:boolean`.
                    DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(*b)),
                    // Signed integer variants evaluate to `true` iff non-zero.
                    DfdlValue::Int(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Long(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Short(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::Byte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    // Unsigned integer variants evaluate to `true` iff non-zero.
                    DfdlValue::UnsignedLong(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedInt(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedShort(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    DfdlValue::UnsignedByte(n) => Ok(DfdlValue::Boolean(*n != 0)),
                    // Floating-point `0.0`, `-0.0`, and `NaN` evaluate to `false` (IEEE-754 `!= 0.0`
                    // treats `-0.0 == 0.0`); infinities and non-zero finite values evaluate to `true`.
                    DfdlValue::Float(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                    DfdlValue::Double(f) => Ok(DfdlValue::Boolean(*f != 0.0 && !f.is_nan())),
                    // Arbitrary-precision decimal is `true` iff any ASCII digit is non-zero
                    // (`effective_boolean_value()` checks for `'1'..='9'` in trimmed decimal text).
                    DfdlValue::Decimal(_) => Ok(DfdlValue::Boolean(arg.effective_boolean_value())),
                    // Unlike effective boolean value (`fn:boolean`), `xs:boolean` accepts only
                    // the 4 XSD boolean literals (after whitespace trimming).
                    DfdlValue::String(s) => match s.trim() {
                        // Canonical `"true"` and numeric `"1"` map to `true`.
                        "true" | "1" => Ok(DfdlValue::Boolean(true)),
                        // Canonical `"false"` and numeric `"0"` map to `false`.
                        "false" | "0" => Ok(DfdlValue::Boolean(false)),
                        // Any other string (even non-empty strings like `"yes"`) fails conversion.
                        _ => {
                            let msg = format!(
                                "Cannot convert '{}' to xs:boolean: Must be one of 0, 1, true, or false",
                                s
                            );
                            // Emit typed `InvalidBooleanLexical` under the active `Parse`/`Unparse` kind.
                            Err(match proc_kind {
                                DFDLErrorKind::Unparse => DFDLError::unparse(
                                    dfdl_types::UnparseKind::InvalidBooleanLexical,
                                    &msg,
                                ),
                                _ => DFDLError::parse(
                                    dfdl_types::ParseKind::InvalidBooleanLexical,
                                    &msg,
                                ),
                            })
                        }
                    },
                    // Calendar and hexBinary types cannot be converted to `xs:boolean`.
                    _ => Err(match proc_kind {
                        DFDLErrorKind::Unparse => DFDLError::unparse_static(
                            dfdl_types::UnparseKind::InvalidBooleanLexical,
                            "Cannot convert value to xs:boolean: Must be one of 0, 1, true, or false",
                        ),
                        _ => DFDLError::parse_static(
                            dfdl_types::ParseKind::InvalidBooleanLexical,
                            "Cannot convert value to xs:boolean: Must be one of 0, 1, true, or false",
                        ),
                    }),
                }
            }
            // `xs:hexBinary($arg)`: delegates with `is_xsd = true` (only HexBinary/String allowed;
            // numeric types require `dfdl:hexBinary` instead and fail here with `SchemaDefinition`).
            "hexBinary" => {
                // `eval_hex_binary_cast` validates even-length hex digits and uppercases output.
                let arg = get_checked(args, 0)?;
                eval_hex_binary_cast(arg, true, proc_kind, proc_pfx)
            }
            // `xs:date($arg)`: converts `xs:date`, `xs:dateTime`, or lexical `xs:string`.
            "date" => {
                // Extract the single constructor argument.
                let arg = get_checked(args, 0)?;
                match arg {
                    // Casting `xs:time` to `xs:date` is statically disallowed by XPath/DFDL.
                    DfdlValue::Time(_) => Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: Casting from xs:time to xs:date can never succeed",
                    )),
                    // Identity cast for `xs:date`.
                    DfdlValue::Date(s) => Ok(DfdlValue::Date(s.clone())),
                    // `xs:dateTime` -> `xs:date`: drop time-of-day, roll date if `24:00:00`, keep timezone.
                    DfdlValue::DateTime(cal) => {
                        // Render `CalendarDateTime` into a stack buffer to avoid heap allocation.
                        let mut buf = dfdl_infoset::IsoStackBuf::new();
                        let s = cal.as_str_in(&mut buf);
                        let trimmed = s.trim();
                        // Split ISO-8601 `'T'` separator between date and time+timezone portions.
                        let (date_part, time_part) = trimmed.split_once('T').ok_or_else(|| {
                            // Guard against malformed `DfdlValue::DateTime` payloads missing `'T'`.
                            DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind),
                                &format!(
                                    "{}: Failed to parse xs:date from string: {}",
                                    proc_pfx, s
                                ),
                            )
                        })?;
                        // Separate optional trailing timezone (`Z` or `[+-]HH:MM`) from `HH:MM:SS(.fff)`.
                        let (t_core, tz) = dfdl_infoset::value::split_xsd_tz_suffix(time_part);
                        // Advance date by 1 day (skipping year 0) when time is `24:00:00`.
                        let rolled_date = normalize_xs_datetime_24h_date(date_part, t_core);
                        // Reattach any timezone suffix from the source `xs:dateTime`.
                        Ok(DfdlValue::Date(
                            dfdl_infoset::CalendarDate::parse_or_raw(&format!(
                                "{}{}",
                                rolled_date, tz
                            )),
                        ))
                    }
                    // `xs:string` -> `xs:date`: validate full XSD 1.0 date syntax and calendar bounds.
                    DfdlValue::String(s) => {
                        // Trim surrounding whitespace per XSD `collapse` facet.
                        let trimmed = s.trim();
                        // Fast path when `trimmed` satisfies XSD 1.0 date grammar, leap days, and tz bounds.
                        if dfdl_infoset::value::is_valid_xsd_date(trimmed) {
                            return Ok(Some(DfdlValue::Date(
                                dfdl_infoset::CalendarDate::parse_or_raw(trimmed),
                            )));
                        }
                        // On validation failure, inspect month/day fields to emit Daffodil-compatible
                        // `DAY_OF_MONTH` bounds diagnostics when the day exceeds the month's maximum.
                        let (core, _tz) = dfdl_infoset::value::split_xsd_tz_suffix(trimmed);
                        // Strip optional leading `'-'` (BCE year sign) before splitting `YYYY-MM-DD`.
                        let body = core.strip_prefix('-').unwrap_or(core);
                        // Split right-to-left so arbitrarily wide years (`YYYYY-MM-DD`) parse cleanly.
                        if let Some((ym, day_s)) = body.rsplit_once('-') {
                            // Extract the month segment from the remaining `YYYY-MM` prefix.
                            if let Some((_y_s, m_s)) = ym.rsplit_once('-') {
                                // Only trigger `DAY_OF_MONTH` diagnostics when both fields are unsigned ints.
                                if let (Ok(month), Ok(day)) =
                                    (m_s.parse::<u32>(), day_s.parse::<u32>())
                                {
                                    // Upper bound per month (allowing 29 for Feb in this fast check;
                                    // leap-year rules were already checked by `is_valid_xsd_date`, so
                                    // non-leap Feb 29 falls through to the generic parse error below).
                                    let max_day = match month {
                                        // 31-day months.
                                        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                                        // 30-day months.
                                        4 | 6 | 9 | 11 => 30,
                                        // February upper bound (non-leap Feb 29 falls through below).
                                        2 => 29,
                                        // Fallback unused because `(1..=12).contains(&month)` guards below.
                                        _ => 31,
                                    };
                                    // Emit specific `DAY_OF_MONTH` diagnostic for valid months with invalid day.
                                    if (1..=12).contains(&month) && (day == 0 || day > max_day) {
                                        return Err(DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind),
                                            &format!(
                                                "{}: XSDate failed to convert \"{}\" to xs:date. DAY_OF_MONTH={}, valid range=1..{}",
                                                proc_pfx, trimmed, day, max_day
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                        // Generic parse failure when syntax, year-0, leap-day, or timezone is invalid.
                        Err(DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind),
                            &format!(
                                "{}: Failed to parse xs:date from string: {}",
                                proc_pfx, trimmed
                            ),
                        ))
                    }
                    // All other source types are statically incompatible with `xs:date`.
                    _ => Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: cannot convert value to xs:date",
                    )),
                }
            }
            // `xs:dateTime($arg)`: converts `xs:date`, `xs:dateTime`, or lexical `xs:string`.
            "dateTime" => {
                // Extract the single constructor argument.
                let arg = get_checked(args, 0)?;
                match arg {
                    // Casting `xs:time` to `xs:dateTime` is statically disallowed by XPath/DFDL.
                    DfdlValue::Time(_) => {
                        return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: Casting from xs:time to xs:dateTime can never succeed",
                        ));
                    }
                    // `xs:date` -> `xs:dateTime`: append `T00:00:00` before any trailing timezone.
                    DfdlValue::Date(cal) => {
                        // Render `CalendarDate` into a stack buffer before splitting date and tz.
                        let mut buf = dfdl_infoset::IsoStackBuf::new();
                        let s = cal.as_str_in(&mut buf);
                        // Separate date core from optional timezone so `T00:00:00` precedes the tz.
                        let (core, tz) = dfdl_infoset::value::split_xsd_tz_suffix(s.trim());
                        return Ok(Some(DfdlValue::DateTime(
                            dfdl_infoset::CalendarDateTime::parse_or_raw(&format!(
                                "{}T00:00:00{}",
                                core, tz
                            )),
                        )));
                    }
                    // Identity cast for `xs:dateTime`.
                    DfdlValue::DateTime(s) => return Ok(Some(DfdlValue::DateTime(s.clone()))),
                    // `xs:string` falls through to lexical validation and fractional normalization below.
                    // All non-string variants have already returned above.
                    DfdlValue::String(_) => {}
                    // All other source types are statically incompatible with `xs:dateTime`.
                    _ => {
                        return Err(DFDLError::sde_static(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: cannot convert value to xs:dateTime",
                        ));
                    }
                }
                // Only `DfdlValue::String` reaches this point; `Display` extracts its inner text.
                let s = format!("{}", arg);
                let trimmed = s.trim();
                // Validate full XSD 1.0 dateTime lexical grammar, calendar bounds, and timezone.
                if dfdl_infoset::value::is_valid_xsd_datetime(trimmed) {
                    // Decompose valid dateTime into date, core time, and optional timezone suffix.
                    // Only truncate sub-millisecond precision (> 3 fractional digits) when
                    // `ctx.truncate_datetime_to_millis` is enabled (`AUD-H19`; Daffodil TDML compat
                    // `Functions.tdml::xsDateTime_constructor_06`).
                    let normalized = if ctx.truncate_datetime_to_millis {
                        let (d_part, t_tz) = trimmed.split_once('T').unwrap_or((trimmed, ""));
                        let (t_core, tz) = dfdl_infoset::value::split_xsd_tz_suffix(t_tz);
                        if let Some((hms, frac)) = t_core.split_once('.') {
                            if frac.len() > 3 {
                                let ms = frac.get(..3).unwrap_or(frac);
                                let mut padded = format!("{}T{}.{}", d_part, hms, ms);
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
                        }
                    } else {
                        trimmed.to_string()
                    };
                    Ok(DfdlValue::DateTime(
                        dfdl_infoset::CalendarDateTime::parse_or_raw(&normalized),
                    ))
                } else {
                    // Reject malformed `xs:dateTime` string literals with a phase-specific error.
                    Err(DFDLError::from_class(
                        dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue)
                            .project_to_kind(proc_kind),
                        &format!("{}: xs:dateTime from string '{}'", proc_pfx, s),
                    ))
                }
            }
            // `xs:time($arg)`: converts `xs:time`, `xs:dateTime`, or lexical `xs:string`.
            "time" => {
                // Extract the single constructor argument.
                let arg = get_checked(args, 0)?;
                match arg {
                    // Casting `xs:date` to `xs:time` is statically disallowed by XPath/DFDL.
                    DfdlValue::Date(_) => Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: Casting from xs:date to xs:time can never succeed",
                    )),
                    // Identity cast for `xs:time`.
                    DfdlValue::Time(s) => Ok(DfdlValue::Time(s.clone())),
                    // `xs:dateTime` -> `xs:time`: strip date prefix and normalize `24:00:00` to `00:00:00`.
                    DfdlValue::DateTime(cal) => {
                        // Render `CalendarDateTime` into a stack buffer to avoid heap allocation.
                        let mut buf = dfdl_infoset::IsoStackBuf::new();
                        let s = cal.as_str_in(&mut buf);
                        // Locate the `'T'` separator to extract the time + timezone component.
                        let (_, time_part) = s.trim().split_once('T').ok_or_else(|| {
                            // Guard against malformed `DfdlValue::DateTime` payloads missing `'T'`.
                            DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind),
                                &format!(
                                    "{}: Failed to parse xs:time from string: {}",
                                    proc_pfx, s
                                ),
                            )
                        })?;
                        // Separate time core from optional timezone before testing for `24:00:00`.
                        let (t_core, tz) = dfdl_infoset::value::split_xsd_tz_suffix(time_part);
                        // Canonicalize `24:00:00(.0+)` midnight to `00:00:00` while preserving timezone.
                        if is_midnight_24h(t_core) {
                            Ok(DfdlValue::Time(
                                dfdl_infoset::CalendarTime::parse_or_raw(&format!(
                                    "00:00:00{}",
                                    tz
                                )),
                            ))
                        } else {
                            // Non-24h times preserve their original fractional digits and timezone.
                            Ok(DfdlValue::Time(
                                dfdl_infoset::CalendarTime::parse_or_raw(time_part),
                            ))
                        }
                    }
                    // `xs:string` -> `xs:time`: validate strict XSD time lexical grammar and bounds
                    // (direct `24:00:00` strings are preserved via `parse_or_raw` when valid).
                    DfdlValue::String(s) => {
                        let trimmed = s.trim();
                        // Validate `HH:MM:SS(.f+)?(Z|[+-]HH:MM)?` (including `24:00:00`).
                        if dfdl_infoset::value::is_valid_xsd_time(trimmed) {
                            Ok(DfdlValue::Time(dfdl_infoset::CalendarTime::parse_or_raw(
                                trimmed,
                            )))
                        } else {
                            // Reject invalid time syntax or out-of-range hour/minute/second/tz fields.
                            Err(DFDLError::from_class(dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::InvalidCalendarValue).project_to_kind(proc_kind),
                                &format!(
                                    "{}: Failed to parse xs:time from string: {}",
                                    proc_pfx, trimmed
                                ),
                            ))
                        }
                    }
                    // All other source types are statically incompatible with `xs:time`.
                    _ => Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: cannot convert value to xs:time",
                    )),
                }
            }
            // Unrecognized local name: return `Ok(None)` so the dispatcher can report unknown function.
            _ => return Ok(None),
        };
        // Wrap successful or failed constructor evaluation in `Some` for the recognized arm.
        arm_res.map(Some)
    };
    // Flip `DFDLResult<Option<DfdlValue>>` into `Option<DFDLResult<DfdlValue>>` for the dispatcher.
    inner().transpose()
}
