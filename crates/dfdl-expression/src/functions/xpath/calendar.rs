//! XPath 2.0 calendar constructor and component extraction functions (`fn:dateTime`, `fn:*-from-*`).
//!
//! # Purpose
//! Implements the XPath 2.0 calendar functions supported by DFDL 1.0 expressions:
//! - Constructor: `fn:dateTime($arg1 as xs:date, $arg2 as xs:time)`
//! - `xs:date` accessors: `fn:year-from-date`, `fn:month-from-date`, `fn:day-from-date`
//! - `xs:dateTime` accessors: `fn:year-from-dateTime`, `fn:month-from-dateTime`,
//!   `fn:day-from-dateTime`, `fn:hours-from-dateTime`, `fn:minutes-from-dateTime`,
//!   `fn:seconds-from-dateTime`
//! - `xs:time` accessors: `fn:hours-from-time`, `fn:minutes-from-time`, `fn:seconds-from-time`
//!
//! # Architecture Role
//! Dispatched as the final fallback inside `xpath::eval` (after `string::eval` and
//! `numeric::eval`). Argument-count bounds are validated ahead of time by `xpath::arity`.
//!
//! # Key Invariants
//! - Calendar arguments are strictly type-checked against their expected `DfdlValue` variant
//!   (`Date`, `DateTime`, or `Time`) via `extract_date_str_in`; raw `String` values are rejected
//!   with `DFDLErrorKind::SchemaDefinition`.
//! - Binary calendar variants (`CalendarDate::Binary`, `CalendarDateTime::Binary`, and
//!   `CalendarTime::Binary`) extract numeric components directly without formatting to text,
//!   while raw lexical variants fall back to `IsoStackBuf` formatting and component parsing.
//! - `fn:dateTime` validates timezone compatibility across its two operands: if both carry a
//!   timezone, their UTC offsets in minutes must be equal and valid (`00:00..=14:00`); if only
//!   one carries a timezone, that suffix is preserved; if neither does, the result is unzoned.
//! - Integer calendar components return `DfdlValue::Long` (`xs:integer`), whereas seconds
//!   components preserve fractional precision as `DfdlValue::Decimal` (`xs:decimal`).
//!
//! # Normative References
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Calendar Simple Types)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Standard XPath Functions)
//! - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

extern crate alloc;
use alloc::format;

use super::super::FnCallCtx;
use crate::helpers::*;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_infoset::{CalendarDate, CalendarDateTime, CalendarTime, IsoStackBuf};
use dfdl_kernel::shared::iso_calendar::{
    days_to_ymd, parse_xsd_tz_offset_minutes, split_xsd_tz_suffix, ymd_to_days,
};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Formats binary seconds and nanoseconds as an XPath `xs:decimal` (`DfdlValue::Decimal`).
///
/// Mirrors the canonical decimal serialization used by `parse_time_components_raw`:
/// fractional zeros are stripped from the right, and if no non-zero fractional digits
/// remain (or `frac_digits == 0`), the integer second is emitted without a decimal point.
///
/// # Arguments
/// - `second`: Whole seconds (`0..=59`).
/// - `nanos`: Fractional seconds in nanoseconds (`0..1_000_000_000`).
/// - `frac_digits`: Number of fractional digits recorded during binary parsing (`0..=9`).
///
/// # Returns
/// A `DfdlValue::Decimal` containing the canonical unpadded decimal seconds string
/// (for example `"5"` for `5.000`, or `"5.25"` for `5.250000000`).
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[inline]
fn binary_seconds_decimal(second: u8, nanos: u32, frac_digits: u8) -> DfdlValue {
    // Fast path when no fractional digits were parsed or nanoseconds are exactly zero.
    if frac_digits == 0 || nanos == 0 {
        return DfdlValue::Decimal(format!("{}", second));
    }
    // Render the 9-digit nanosecond fraction right-to-left into a fixed ASCII buffer.
    let mut frac_buf = [b'0'; 9];
    let mut n = nanos;
    for slot in frac_buf.iter_mut().rev() {
        *slot = b'0'.saturating_add((n % 10) as u8);
        n /= 10;
    }
    // Trim trailing `'0'` bytes to satisfy canonical `xs:decimal` output for seconds extractors.
    let trimmed = core::str::from_utf8(&frac_buf)
        .unwrap_or("")
        .trim_end_matches('0');
    // Omit the decimal point when trimming leaves no fractional digits.
    if trimmed.is_empty() {
        DfdlValue::Decimal(format!("{}", second))
    } else {
        DfdlValue::Decimal(format!("{}.{}", second, trimmed))
    }
}

/// Computes the normalized `(year, month, day)` triple from a `BinaryDateTime`.
///
/// Handles the XML Schema 1.0 end-of-day midnight representation `T24:00:00`: when
/// `hour == 24` with zero minutes, seconds, and nanoseconds, the calendar date rolls
/// forward by one day using proleptic Gregorian `iso_calendar` epoch-day arithmetic.
/// Because XML Schema 1.0 Part 2 omits year `0` (where `-0001` is 1 BCE immediately
/// preceding `+0001`), negative years are shifted to astronomical numbering (`y + 1`)
/// before calling `ymd_to_days` and shifted back when `ny_astro <= 0`.
///
/// # Arguments
/// - `dt`: Binary date-time value whose `year`, `month`, `day`, and time fields determine
///   whether midnight rollover applies.
///
/// # Returns
/// A `(year, month, day)` tuple with 1-based `month` (`1..=12`) and `day` (`1..=31`),
/// using XSD year numbering.
///
/// # Normative References
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[inline]
fn binary_datetime_ymd(dt: dfdl_infoset::BinaryDateTime) -> (i64, i64, i64) {
    let y = i64::from(dt.year);
    let m = i64::from(dt.month);
    let d = i64::from(dt.day);
    // Roll `T24:00:00.0*` forward to `00:00:00` of the next proleptic Gregorian day.
    if dt.hour == 24 && dt.minute == 0 && dt.second == 0 && dt.nanos == 0 {
        // Map XSD BCE year (`-1` = 1 BCE) to astronomical year (`0`) before day arithmetic.
        let astro_y = if y < 0 { y.saturating_add(1) } else { y };
        let days = ymd_to_days(astro_y, usize::from(dt.month), d).saturating_add(1);
        let (ny_astro, nm, nd) = days_to_ymd(days);
        // Map astronomical year `<= 0` back to XSD BCE numbering unless the input year was `0`.
        let ny = if y != 0 && ny_astro <= 0 {
            ny_astro.saturating_sub(1)
        } else {
            ny_astro
        };
        (ny, nm as i64, nd)
    } else {
        // Non-midnight timestamps keep their original date components unchanged.
        (y, m, d)
    }
}

/// Evaluates an XPath 2.0 calendar constructor or component-extraction function.
///
/// Handles `fn:dateTime` and all `fn:*-from-date`, `fn:*-from-dateTime`, and `fn:*-from-time`
/// functions in the `fn:` namespace. Unrecognized local names yield `None` so callers can chain
/// additional evaluators or report an unsupported function error.
///
/// # Arguments
/// - `call`: Function call metadata carrying the local name and phase error kind (`proc_kind`).
/// - `args`: Slice of pre-evaluated `DfdlValue` arguments (2 for `dateTime`, 1 for accessors).
///
/// # Returns
/// - `None` when `call.name.local_name` is not a calendar function handled here.
/// - `Some(Ok(DfdlValue::DateTime(...)))` for `fn:dateTime`.
/// - `Some(Ok(DfdlValue::Long(...)))` for year, month, day, hours, and minutes extractors.
/// - `Some(Ok(DfdlValue::Decimal(...)))` for `seconds-from-dateTime` and `seconds-from-time`.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition`: Missing argument, wrong `DfdlValue` calendar variant, or
///   inconsistent/malformed timezone offsets in `fn:dateTime`.
/// - `call.proc_kind` (`Parse` or `Unparse`): Malformed lexical representation in a `Date`,
///   `DateTime`, or `Time` value during component parsing.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0 Functions and Operators](https://www.w3.org/TR/xpath-functions/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(super) fn eval(call: &FnCallCtx<'_>, args: &[DfdlValue]) -> Option<DFDLResult<DfdlValue>> {
    // Capture phase error kind (`Parse` or `Unparse`) for lexical component parsing diagnostics.
    let proc_kind = call.proc_kind;
    // Use an inner `Result<Option<_>>` closure so `?` works ergonomically before `.transpose()`.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match call.name.local_name.as_str() {
            "dateTime" => {
                // Fetch `(xs:date, xs:time)` operands and verify their exact `DfdlValue` variants.
                let d_arg = get_checked(args, 0)?;
                let t_arg = get_checked(args, 1)?;
                let mut d_buf = IsoStackBuf::new();
                let mut t_buf = IsoStackBuf::new();
                let d_str = extract_date_str_in(d_arg, "Date", &mut d_buf)?;
                let t_str = extract_date_str_in(t_arg, "Time", &mut t_buf)?;
                // Separate each lexical value into its core date/time and optional trailing TZ token.
                let (d_base, d_tz_raw) = split_xsd_tz_suffix(d_str.trim());
                let (t_base, t_tz_raw) = split_xsd_tz_suffix(t_str.trim());
                let d_tz = (!d_tz_raw.is_empty()).then_some(d_tz_raw);
                let t_tz = (!t_tz_raw.is_empty()).then_some(t_tz_raw);
                // Reconcile optional timezones per XPath 2.0 `fn:dateTime` rules.
                let tz = match (d_tz, t_tz) {
                    (Some(dt), Some(tt)) => {
                        // Both operands are zoned: parse to UTC offset minutes (`00:00..=14:00`).
                        let d_off = parse_xsd_tz_offset_minutes(dt.trim());
                        let t_off = parse_xsd_tz_offset_minutes(tt.trim());
                        // Reject mismatched offsets (e.g. `+01:00` vs `-05:00`) or invalid TZ syntax.
                        if d_off != t_off || d_off.is_none() {
                            return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidCalendarConfig,
                                "Runtime Schema Definition Error: The two arguments to fn:dateTime have inconsistent timezones",
                            ));
                        }
                        // Preserve the date's lexical timezone token (e.g. `"Z"` vs `"+00:00"`).
                        dt
                    }
                    // Single zoned operand: propagate its timezone to the combined `xs:dateTime`.
                    (Some(dt), None) => dt,
                    (None, Some(tt)) => tt,
                    // Neither operand has a timezone: produce an unzoned `xs:dateTime`.
                    (None, None) => "",
                };
                // Normalize `24:00:00(.0+)?` to `00:00:00` on the same day per XSD 1.0 §3.2.8.
                let norm_t_base = if let Some(after_24) = t_base.strip_prefix("24:00:00") {
                    let zero_frac = after_24.is_empty()
                        || after_24
                            .strip_prefix('.')
                            .is_some_and(|f| !f.is_empty() && f.bytes().all(|b| b == b'0'));
                    if zero_frac {
                        format!("00:00:00{}", after_24)
                    } else {
                        alloc::string::String::from(t_base)
                    }
                } else {
                    alloc::string::String::from(t_base)
                };
                // Join date base, `'T'` separator, normalized time base, and reconciled timezone suffix.
                Ok(DfdlValue::DateTime(CalendarDateTime::parse_or_raw(
                    &format!("{}T{}{}", d_base, norm_t_base, tz),
                )))
            }
            "year-from-date" | "month-from-date" | "day-from-date" => {
                // Single `xs:date` operand (arity already checked by `xpath::arity`).
                let arg = get_checked(args, 0)?;
                // Read `CalendarDate::Binary` fields directly; otherwise format and parse text.
                let (y, m, d) = if let DfdlValue::Date(CalendarDate::Binary(bd)) = arg {
                    (i64::from(bd.year), i64::from(bd.month), i64::from(bd.day))
                } else {
                    let mut buf = IsoStackBuf::new();
                    let s = extract_date_str_in(arg, "Date", &mut buf)?;
                    parse_date_components(s).ok_or_else(|| {
                        DFDLError::from_class(
                            dfdl_types::ErrorClass::Expression(
                                dfdl_types::ExprKind::ConversionFailed,
                            )
                            .project_to_kind(proc_kind),
                            "Invalid date format",
                        )
                    })?
                };
                // All `*-from-date` components are returned as `xs:integer` (`DfdlValue::Long`).
                Ok(DfdlValue::Long(match call.name.local_name.as_str() {
                    "year-from-date" => y,
                    "month-from-date" => m,
                    _ => d,
                }))
            }
            "year-from-dateTime"
            | "month-from-dateTime"
            | "day-from-dateTime"
            | "hours-from-dateTime"
            | "minutes-from-dateTime"
            | "seconds-from-dateTime" => {
                // Single `xs:dateTime` operand.
                let arg = get_checked(args, 0)?;
                // Binary fast path avoids formatting/reparsing while matching `T24:00:00` rollover.
                let (y, m, d, hh, mm, ss) =
                    if let DfdlValue::DateTime(CalendarDateTime::Binary(bdt)) = arg {
                        let (ry, rm, rd) = binary_datetime_ymd(*bdt);
                        // Normalize midnight hour `24` to `0` to match XPath `hours-from-dateTime`.
                        let eff_h = if bdt.hour == 24 {
                            0
                        } else {
                            i64::from(bdt.hour)
                        };
                        (
                            ry,
                            rm,
                            rd,
                            eff_h,
                            i64::from(bdt.minute),
                            binary_seconds_decimal(bdt.second, bdt.nanos, bdt.frac_digits),
                        )
                    } else {
                        // Raw lexical representation: enforce `DateTime` kind and parse components.
                        let mut buf = IsoStackBuf::new();
                        let s = extract_date_str_in(arg, "DateTime", &mut buf)?;
                        parse_datetime_components(s).ok_or_else(|| {
                            DFDLError::from_class(
                                dfdl_types::ErrorClass::Expression(
                                    dfdl_types::ExprKind::ConversionFailed,
                                )
                                .project_to_kind(proc_kind),
                                "Invalid dateTime format",
                            )
                        })?
                    };
                // Return integer components as `Long` and fractional seconds as `Decimal`.
                match call.name.local_name.as_str() {
                    "year-from-dateTime" => Ok(DfdlValue::Long(y)),
                    "month-from-dateTime" => Ok(DfdlValue::Long(m)),
                    "day-from-dateTime" => Ok(DfdlValue::Long(d)),
                    "hours-from-dateTime" => Ok(DfdlValue::Long(hh)),
                    "minutes-from-dateTime" => Ok(DfdlValue::Long(mm)),
                    _ => Ok(ss),
                }
            }
            "hours-from-time" | "minutes-from-time" | "seconds-from-time" => {
                // Single `xs:time` operand.
                let arg = get_checked(args, 0)?;
                // Binary fast path reads fields directly; `24:00:00(.0*)` normalizes hour to `0`.
                let (hh, mm, ss) = if let DfdlValue::Time(CalendarTime::Binary(bt)) = arg {
                    let eff_h =
                        if bt.hour == 24 && bt.minute == 0 && bt.second == 0 && bt.nanos == 0 {
                            0
                        } else {
                            i64::from(bt.hour)
                        };
                    (
                        eff_h,
                        i64::from(bt.minute),
                        binary_seconds_decimal(bt.second, bt.nanos, bt.frac_digits),
                    )
                } else {
                    // Raw lexical representation: enforce `Time` kind and parse `HH:MM:SS[.fff]`.
                    let mut buf = IsoStackBuf::new();
                    let s = extract_date_str_in(arg, "Time", &mut buf)?;
                    parse_time_components(s).ok_or_else(|| {
                        DFDLError::from_class(
                            dfdl_types::ErrorClass::Expression(
                                dfdl_types::ExprKind::ConversionFailed,
                            )
                            .project_to_kind(proc_kind),
                            "Invalid time format",
                        )
                    })?
                };
                // Return hours/minutes as `Long` and seconds as `Decimal`.
                match call.name.local_name.as_str() {
                    "hours-from-time" => Ok(DfdlValue::Long(hh)),
                    "minutes-from-time" => Ok(DfdlValue::Long(mm)),
                    _ => Ok(ss),
                }
            }
            // Non-calendar function: signal `None` without turning it into an error.
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    // Flip `Result<Option<DfdlValue>>` into `Option<Result<DfdlValue>>` for caller chaining.
    inner().transpose()
}
