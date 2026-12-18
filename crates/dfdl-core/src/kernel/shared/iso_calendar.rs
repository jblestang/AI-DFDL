//! Canonical zero-allocation Gregorian math and ISO-8601 / XSD `xs:date`, `xs:time`,
//! `xs:dateTime`, and timezone parsers shared across infoset validation, schema facets,
//! XPath evaluation, and the parser/unparser kernel.
//!
//! # Architecture Role
//! Provides the single source of truth for proleptic Gregorian day-count conversions,
//! strict XSD lexical validation (including arbitrarily wide years), and UTC instant
//! normalization used by `infoset::calendar`, `infoset::value`, `schema::common::facets`,
//! `expr::eval`, and `kernel::{parser,unparser}::calendar`.
//!
//! # Key Invariants
//! - All day-count functions use the proleptic Gregorian calendar with epoch day `0`
//!   anchored at `0001-01-01` (`days_before_year(1) == 0`).
//! - Euclidean division (`div_euclid` / `rem_euclid`) ensures negative/BCE astronomical
//!   years (`y <= 0`) invert cleanly between `days_before_year` and `days_to_ymd`.
//! - Lexical validators distinguish XSD 1.0 (`allow_year_zero = false`, where `-0001`
//!   represents 1 BCE and `0000` is invalid) from astronomical/epoch helpers
//!   (`allow_year_zero = true`).
//! - XSD timezone offsets are bounded to `-14:00..=+14:00` (`14:00` requires `00` minutes).
//!
//! # Normative References
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties for `xs:date`, `xs:time`, `xs:dateTime`)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Calendar properties and timezone handling)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date`, `xs:time`, `xs:dateTime` lexical and value spaces)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Calendar comparison and timezone normalization)

extern crate alloc;

use alloc::format;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlSimpleType;

/// Parsed XSD `xs:date` components extracted from a validated lexical representation.
///
/// Represents a calendar date in the proleptic Gregorian calendar without an attached
/// timezone; callers receive any trailing timezone suffix separately from
/// `parse_xsd_date_str`.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date` value space)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdDate {
    /// Signed proleptic Gregorian year (`-0001` represented as `-1`, or `0` when
    /// `allow_year_zero` is `true`).
    pub year: i64,
    /// 1-based month of year (`1..=12`, where `1` is January).
    pub month: usize,
    /// 1-based day of month (`1..=31`, bounded by the month and leap-year length).
    pub day: i64,
}

/// Parsed XSD `xs:time` components (supporting `24:00:00(.0*)` midnight rollover).
///
/// Borrows the optional fractional-second digit slice directly from the input string
/// so parsing remains zero-allocation.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:time` lexical representation)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdTime<'a> {
    /// Hour of day (`0..=23`, or `24` exclusively for `24:00:00(.0*)`).
    pub hour: u32,
    /// Minute of hour (`0..=59`; must be `0` when `hour == 24`).
    pub minute: u32,
    /// Whole second of minute (`0..=59`; must be `0` when `hour == 24`).
    pub second: u32,
    /// Optional fractional second digit slice without the leading `'.'` separator.
    pub frac: Option<&'a str>,
}

/// Parsed XSD `xs:dateTime` components with an optional trailing timezone suffix.
///
/// Combines a validated `ParsedXsdDate`, a `ParsedXsdTime<'a>`, and an optional raw
/// timezone designator (`"Z"` or `"[+-]HH:MM"`).
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime` lexical representation)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdDateTime<'a> {
    /// Validated calendar date component (`YYYY-MM-DD`).
    pub date: ParsedXsdDate,
    /// Validated wall-clock time component (`hh:mm:ss(.fff)?`).
    pub time: ParsedXsdTime<'a>,
    /// Optional raw timezone suffix (`"Z"` or `"[+-]HH:MM"`), borrowed from input.
    pub tz: Option<&'a str>,
}

/// Returns `true` when proleptic Gregorian year `y` is a leap year.
///
/// Uses Euclidean modulo (`rem_euclid`) so astronomical BCE years (`y <= 0`, where `0` is
/// 1 BCE) obey the 4/100/400 cycle consistently with positive years.
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year (`0` = 1 BCE, `-1` = 2 BCE, `1` = 1 CE).
///
/// # Returns
/// `true` if February of year `y` has 29 days, `false` otherwise.
#[inline]
pub(crate) fn is_leap_year(y: i64) -> bool {
    // Divisible by 4, excluding century years not divisible by 400.
    y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0)
}

/// Computes `(year % 400)` directly from ASCII digits to avoid integer overflow on
/// arbitrarily wide XSD lexical years (`> 19` digits).
///
/// XML Schema 1.0 allows any number of year digits beyond the 4-digit minimum, which can
/// exceed `i64::MAX`. Because the Gregorian leap rule depends only on `year mod 400`,
/// reducing digit-by-digit modulo 400 determines leap status in `O(len)` without parsing
/// into a machine integer.
///
/// # Arguments
/// - `year_digits`: Non-empty ASCII digit slice representing the unsigned year magnitude.
/// - `is_neg`: Whether the lexical year had a leading `'-'` sign.
/// - `allow_year_zero`: If `false` (XSD 1.0), `-Y` maps to astronomical `1 - Y`; if
///   `true`, `-Y` maps directly to `-Y`.
///
/// # Returns
/// `true` if the represented proleptic Gregorian year is a leap year.
#[inline]
fn is_leap_year_digits(year_digits: &str, is_neg: bool, allow_year_zero: bool) -> bool {
    // Horner-method modular reduction: `(acc * 10 + d) mod 400` never overflows `u32`.
    let mut rem400: u32 = 0;
    for b in year_digits.bytes() {
        let digit = u32::from(b.saturating_sub(b'0'));
        rem400 = rem400.saturating_mul(10).saturating_add(digit) % 400;
    }
    // XSD 1.0 (which bans year 0000) maps `-Y` mathematically to `1 - Y`,
    // so `(Y - 1)` determines leap years (`-0001` is leap, `-0004` is not).
    // Notice `(-rem400) mod 400` and `(rem400 - 1) mod 400` share the same divisibility
    // by 4, 100, and 400 because `-(rem400 - 1) = 1 - rem400`.
    let effective = if is_neg && !allow_year_zero {
        rem400.saturating_add(399) % 400
    } else {
        rem400
    };
    effective == 0 || (effective.is_multiple_of(4) && !effective.is_multiple_of(100))
}

/// Checked calculation of days before January 1 of proleptic Gregorian year `y`,
/// using Euclidean division so BCE years (`y <= 0`) align with `days_to_ymd`.
///
/// Anchored at `checked_days_before_year(1) == Some(0)` (`0001-01-01` is epoch day `0`).
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year.
///
/// # Returns
/// `Some(days)` from `0001-01-01` to `y-01-01`, or `None` on `i64` arithmetic overflow
/// (for instance when `y == i64::MIN`).
pub(crate) fn checked_days_before_year(y: i64) -> Option<i64> {
    // Shift by 1 so leap days accumulated *before* year `y` are counted across `[1..y-1]`.
    let y1 = y.checked_sub(1)?;
    let base = y1.checked_mul(365)?;
    // Euclidean floor division keeps BCE negative quotients exact across year 0.
    let leap4 = y1.div_euclid(4);
    let leap100 = y1.div_euclid(100);
    let leap400 = y1.div_euclid(400);
    base.checked_add(leap4)?.checked_sub(leap100)?.checked_add(leap400)
}

/// Calculates days before January 1 of proleptic Gregorian year `y` using Euclidean division.
///
/// Saturating counterpart to `checked_days_before_year`, returning `0` for `y == 1`
/// (`0001-01-01`) and negative values for years `y <= 0`.
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year.
///
/// # Returns
/// Signed day count before `y-01-01` relative to `0001-01-01` (saturating on extreme `i64`).
pub(crate) fn days_before_year(y: i64) -> i64 {
    // Inclusion-exclusion over 4-year, 100-year, and 400-year leap cycles.
    let y1 = y.saturating_sub(1);
    y1.saturating_mul(365)
        .saturating_add(y1.div_euclid(4))
        .saturating_sub(y1.div_euclid(100))
        .saturating_add(y1.div_euclid(400))
}

/// Returns the number of days in 1-based month `m` given precomputed leap-year status.
///
/// Avoids recomputing `is_leap_year` for arbitrarily wide lexical year strings validated
/// via `is_leap_year_digits`.
///
/// # Arguments
/// - `m`: 1-based month index (`1..=12`).
/// - `is_leap`: Whether the enclosing year is a leap year.
///
/// # Returns
/// Days in month `m` (`28..=31`), or `0` when `m` is outside `1..=12`.
#[inline]
fn days_in_month_with_leap(m: usize, is_leap: bool) -> i64 {
    // Non-leap month lengths for January (index 0) through December (index 11).
    const DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 && is_leap {
        // Leap-year February has 29 days.
        29
    } else if (1..=12).contains(&m) {
        *DAYS.get(m.saturating_sub(1)).unwrap_or(&31)
    } else {
        // Out-of-range month produces 0 days so bounds checks reject it cleanly.
        0
    }
}

/// Returns the number of days in 1-based month `m` of proleptic Gregorian year `y`.
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year.
/// - `m`: 1-based month index (`1..=12`).
///
/// # Returns
/// Month length in days (`28..=31`), or `0` if `m` is outside `1..=12`.
#[inline]
pub(crate) fn days_in_month(y: i64, m: usize) -> i64 {
    days_in_month_with_leap(m, is_leap_year(y))
}

/// Normalizes month overflow/underflow into `(year, month in 1..=12)` using Euclidean division.
///
/// Allows calendar arithmetic helpers (such as adding months in XPath/ICU formatting) to
/// pass `m > 12` and resolve the resulting year carry before computing days.
///
/// # Arguments
/// - `y`: Base astronomical Gregorian year.
/// - `m`: Month index (`1..=12` normally; `m == 0` rolls back to `(y - 1, 12)` and
///   `m > 12` carries forward into subsequent years).
///
/// # Returns
/// `Some((eff_y, eff_m))` with `eff_m` in `1..=12`, or `None` if `m` exceeds `i64::MAX` or
/// `eff_y` overflows `i64`.
fn normalize_year_month(y: i64, m: usize) -> Option<(i64, usize)> {
    // Convert 1-based `m` to 0-based `m0` so Euclidean division splits years and months cleanly.
    let m0 = i64::try_from(m).ok()?.checked_sub(1)?;
    let eff_y = y.checked_add(m0.div_euclid(12))?;
    let eff_m = usize::try_from(m0.rem_euclid(12).checked_add(1)?).ok()?;
    Some((eff_y, eff_m))
}

/// Checked conversion of proleptic Gregorian `(y, m, d)` into epoch days since `0001-01-01`.
///
/// Supports month normalization (for `m > 12`) and unnormalized day offsets (for `d`
/// outside `1..=31`), returning `None` on any `i64` overflow.
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year.
/// - `m`: 1-based month index (normalized if `> 12`).
/// - `d`: 1-based day offset (`1` maps to the first day of month `m`).
///
/// # Returns
/// `Some(days)` relative to `0001-01-01` (day `0`), or `None` on overflow.
pub(crate) fn checked_ymd_to_days(y: i64, m: usize, d: i64) -> Option<i64> {
    let (eff_y, eff_m) = normalize_year_month(y, m)?;
    let before = checked_days_before_year(eff_y)?;
    // Subtract 1 so the 1st of January maps to `before + 0`.
    let mut total_days = before.checked_add(d)?.checked_sub(1)?;
    // Accumulate lengths of all preceding months within `eff_y`.
    for prev_m in 1..eff_m {
        total_days = total_days.checked_add(days_in_month(eff_y, prev_m))?;
    }
    Some(total_days)
}

/// Converts Gregorian year, month, and day into epoch days since `0001-01-01`.
///
/// Saturating counterpart to `checked_ymd_to_days`; if month normalization fails
/// (e.g., `m > i64::MAX`), falls back to `(y, 1)` before accumulating day offsets.
///
/// # Arguments
/// - `y`: Astronomical proleptic Gregorian year.
/// - `m`: 1-based month index (normalized via `normalize_year_month`).
/// - `d`: 1-based day of month.
///
/// # Returns
/// Signed epoch days where `0001-01-01` is `0`.
pub(crate) fn ymd_to_days(y: i64, m: usize, d: i64) -> i64 {
    let (eff_y, eff_m) = normalize_year_month(y, m).unwrap_or((y, 1));
    // Anchor at `eff_y-01-01` + `(d - 1)`, then add prior months in `eff_y`.
    let mut total_days = days_before_year(eff_y).saturating_add(d).saturating_sub(1);
    for prev_m in 1..eff_m {
        total_days = total_days.saturating_add(days_in_month(eff_y, prev_m));
    }
    total_days
}

/// Converts epoch days since `0001-01-01` into proleptic Gregorian `(year, month, day)`.
///
/// Exact inverse of `ymd_to_days` across both CE (`days >= 0`) and BCE (`days < 0`) dates
/// by decomposing `days` into 400-year Gregorian cycles (`146_097` days each).
///
/// # Arguments
/// - `days`: Signed epoch day count where `0` represents `0001-01-01`.
///
/// # Returns
/// Tuple `(year, month, day)` with astronomical `year`, 1-based `month` in `1..=12`, and
/// 1-based `day` in `1..=31`.
pub(crate) fn days_to_ymd(days: i64) -> (i64, usize, i64) {
    // 400 consecutive Gregorian years always contain exactly 400 * 365 + 97 = 146,097 days.
    let cycles_400 = days.div_euclid(146_097);
    let day_in_cycle = days.rem_euclid(146_097);

    // Estimate 0-based `year_in_cycle` (`0..=399`); the `+ 591` bias ensures the estimate is
    // never below the true year and at most 1 year above on leap-century boundaries.
    let mut year_in_cycle = day_in_cycle
        .saturating_mul(400)
        .saturating_add(591)
        .div_euclid(146_097);
    // Compute 0-based day offset within the estimated year (using `days_before_year(1) == 0`
    // explicitly for symmetry across cycles).
    let mut day_in_year = day_in_cycle.saturating_sub(
        days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
    );
    // Decrement `year_in_cycle` if the linear estimate overshot New Year's Day.
    while day_in_year < 0 {
        year_in_cycle = year_in_cycle.saturating_sub(1);
        day_in_year = day_in_cycle.saturating_sub(
            days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
        );
    }
    // Reconstruct astronomical year by adding `cycles_400 * 400` and 1-based cycle origin.
    let year = cycles_400
        .saturating_mul(400)
        .saturating_add(year_in_cycle)
        .saturating_add(1);

    // Walk months `1..=12`, subtracting each month's length until `rem_days` fits inside `m`.
    let mut m = 1usize;
    let mut rem_days = day_in_year;
    while m <= 12 {
        let dim = days_in_month(year, m);
        if rem_days < dim {
            break;
        }
        rem_days = rem_days.saturating_sub(dim);
        m = m.saturating_add(1);
    }
    // Convert 0-based `rem_days` to 1-based day-of-month.
    let day = rem_days.saturating_add(1);
    (year, m, day)
}

/// Parses an exact 2-digit ASCII decimal field (`00..=99`).
///
/// Rejects leading `'+'`/`'-'` signs or whitespace that `str::parse::<u32>` would accept.
///
/// # Arguments
/// - `s`: Input slice expected to contain exactly two ASCII digits.
///
/// # Returns
/// `Some(value)` in `0..=99`, or `None` if `s.len() != 2` or any byte is non-digit.
#[inline]
fn parse_two_ascii_digits(s: &str) -> Option<u32> {
    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Validates `[hh, mm]` bounds for UTC offsets (`00:00..=13:59` or `14:00`).
///
/// Enforces the XML Schema 1.0 timezone offset range (`-14:00..=+14:00`).
///
/// # Arguments
/// - `hh`: Unsigned hour magnitude (`0..=14` valid).
/// - `mm`: Unsigned minute magnitude (`0..=59` valid when `hh < 14`, or `0` when `hh == 14`).
///
/// # Returns
/// `true` when `[hh, mm]` forms a legal XSD timezone magnitude.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Timezone bounds `[-14:00, +14:00]`)
#[inline]
pub(crate) fn is_valid_tz_hm_range(hh: i32, mm: i32) -> bool {
    (0..14).contains(&hh) && (0..=59).contains(&mm) || (hh == 14 && mm == 0)
}

/// Parses a strict XSD timezone suffix (`"Z"`, `"+HH:MM"`, `"-HH:MM"`) into UTC offset minutes.
///
/// Enforces `00..=13` hours with `00..=59` minutes, or exact `14:00` (yielding `[-840..=+840]`).
///
/// # Arguments
/// - `tz`: Raw timezone suffix slice without leading whitespace.
///
/// # Returns
/// `Some(offset_minutes)` signed relative to UTC (`"Z"` returns `Some(0)`), or `None` if
/// the syntax or `HH:MM` range is invalid.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`dateTime` / `date` / `time` timezone lexical space)
pub(crate) fn parse_xsd_tz_offset_minutes(tz: &str) -> Option<i32> {
    // Fast path for explicit UTC indicator `'Z'`.
    if tz == "Z" {
        return Some(0);
    }
    // Require explicit leading '+' or '-' sign before `HH:MM`.
    let (sign, rest) = if let Some(r) = tz.strip_prefix('+') {
        (1i32, r)
    } else {
        let r = tz.strip_prefix('-')?;
        (-1i32, r)
    };
    // Split `HH:MM` and require exact 2-digit ASCII fields on both sides.
    let (hh_s, mm_s) = rest.split_once(':')?;
    let (hh, mm) = (
        i32::try_from(parse_two_ascii_digits(hh_s)?).ok()?,
        i32::try_from(parse_two_ascii_digits(mm_s)?).ok()?,
    );
    // Reject out-of-range offsets such as `+14:01` or `-15:00`.
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Splits an optional trailing XSD timezone (`"Z"` or `"[+-]HH:MM"`) from a date/time lexical value.
///
/// Performs a purely structural suffix check; callers that require strict digit/range
/// validation must pass the non-empty timezone slice to `parse_xsd_tz_offset_minutes`.
///
/// # Arguments
/// - `s`: Lexical `xs:date`, `xs:time`, or `xs:dateTime` string.
///
/// # Returns
/// `(core, tz)` where `tz` is `"Z"`, a 6-byte `"[+-]??:??"` tail, or `""` when no
/// timezone suffix shape is present.
pub(crate) fn split_xsd_tz_suffix(s: &str) -> (&str, &str) {
    // Trailing `'Z'` always splits off as a 1-byte UTC suffix.
    if let Some(core) = s.strip_suffix('Z') {
        return (core, "Z");
    }
    // Match a 6-byte `[+-]XX:XX` tail; byte indexing is UTF-8 safe only if the split
    // lands on ASCII boundaries, which is checked via `s.get(..split_idx)` below.
    if s.len() >= 6 {
        let split_idx = s.len().saturating_sub(6);
        if let (Some(core), Some(tail)) = (s.get(..split_idx), s.get(split_idx..)) {
            let tail_bytes = tail.as_bytes();
            if matches!(tail_bytes.first(), Some(b'+' | b'-'))
                && tail_bytes.get(3) == Some(&b':')
            {
                return (core, tail);
            }
        }
    }
    (s, "")
}

/// Validates XSD date core syntax and Gregorian month/day bounds (`[-]?YYYY+-MM-DD`).
///
/// Leaves the year slice unparsed so arbitrarily wide XSD lexical years (`> 19` digits)
/// are validated for syntax, leading-zero rules, and leap-year calendar day bounds without
/// `i64` overflow.
///
/// # Arguments
/// - `core`: Date string with any trailing timezone suffix already stripped.
/// - `allow_year_zero`: If `false`, forbids year `0000` (XSD 1.0 rule); if `true`, permits
///   unsigned `0000` while still rejecting `-0000`.
///
/// # Returns
/// `Some((is_neg, year_digits, month, day))` on valid syntax and Gregorian bounds, or `None`
/// otherwise.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:date` lexical space)
fn parse_xsd_date_core_fields(
    core: &str,
    allow_year_zero: bool,
) -> Option<(bool, &str, usize, i64)> {
    // Extract optional leading minus sign; leading `'+'` is forbidden by XSD `xs:date`.
    let is_neg = core.starts_with('-');
    let abs_d = core.strip_prefix('-').unwrap_or(core);
    // Require exact `YYYY+-MM-DD` structure (3 hyphen-delimited segments, no trailing data).
    let mut d_iter = abs_d.split('-');
    let (Some(y_s), Some(m_s), Some(d_s), None) =
        (d_iter.next(), d_iter.next(), d_iter.next(), d_iter.next())
    else {
        return None;
    };
    // Year must be >= 4 ASCII digits, and years > 4 digits must not have leading `'0'`.
    if y_s.len() < 4
        || !y_s.bytes().all(|b| b.is_ascii_digit())
        || (y_s.len() > 4 && y_s.starts_with('0'))
    {
        return None;
    }
    // Reject `-0000` always, and reject `0000` unless `allow_year_zero` is enabled.
    let all_zero = y_s.bytes().all(|b| b == b'0');
    if (is_neg && all_zero) || (!allow_year_zero && all_zero) {
        return None;
    }
    // Parse exact 2-digit month (`1..=12`) and day (`>= 1`).
    let month = usize::try_from(parse_two_ascii_digits(m_s)?).ok()?;
    let day = i64::from(parse_two_ascii_digits(d_s)?);
    if !(1..=12).contains(&month) || day < 1 {
        return None;
    }
    // Validate day against the month length (accounting for leap-year February via digits).
    let is_leap = is_leap_year_digits(y_s, is_neg, allow_year_zero);
    if day > days_in_month_with_leap(month, is_leap) {
        return None;
    }
    Some((is_neg, y_s, month, day))
}

/// Zero-allocation parser for XSD `xs:date` strings with optional trailing XSD timezone suffix.
///
/// Validates both the date core and any trailing timezone offset, and converts the year
/// digits into a signed `i64`. Use `is_valid_xsd_date` when arbitrarily wide years
/// (`> 19` digits) must be accepted for validation only.
///
/// # Arguments
/// - `s`: Lexical `xs:date` string (without surrounding whitespace).
/// - `allow_year_zero`: Whether unsigned `0000` is accepted (`false` for XSD 1.0).
///
/// # Returns
/// `Some((ParsedXsdDate, Option<&str>))` containing the parsed date and optional timezone
/// slice, or `None` if invalid or if the year overflows `i64`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_xsd_date_str(
    s: &str,
    allow_year_zero: bool,
) -> Option<(ParsedXsdDate, Option<&str>)> {
    // Split and validate optional trailing timezone suffix before checking date fields.
    let (d_base, tz_raw) = split_xsd_tz_suffix(s);
    let d_tz = if tz_raw.is_empty() { None } else { Some(tz_raw) };
    if let Some(tz) = d_tz {
        parse_xsd_tz_offset_minutes(tz)?;
    }
    let (is_neg, y_s, month, day) = parse_xsd_date_core_fields(d_base, allow_year_zero)?;
    // Parse year into `i64`; negate safely for BCE/negative years.
    let raw_y = y_s.parse::<i64>().ok()?;
    let year = if is_neg { raw_y.checked_neg()? } else { raw_y };
    Some((ParsedXsdDate { year, month, day }, d_tz))
}

/// Zero-allocation parser for XSD `xs:time` strings with optional fractional seconds and timezone.
///
/// Accepts `HH:MM:SS(.f+)?(Z|[+-]HH:MM)?`, including the XSD `24:00:00(.0*)` midnight
/// rollover representation, while rejecting trailing dots (`12:00:00.`) or non-zero
/// fractions at hour `24`.
///
/// # Arguments
/// - `s`: Lexical `xs:time` string (without surrounding whitespace).
///
/// # Returns
/// `Some((ParsedXsdTime, Option<&str>))` on valid syntax and bounds, or `None` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_xsd_time_str(s: &str) -> Option<(ParsedXsdTime<'_>, Option<&str>)> {
    // Strip and validate any trailing timezone suffix first.
    let (t_base, tz_raw) = split_xsd_tz_suffix(s);
    let t_tz = if tz_raw.is_empty() { None } else { Some(tz_raw) };
    if let Some(tz) = t_tz {
        parse_xsd_tz_offset_minutes(tz)?;
    }
    // Separate optional fractional seconds; if `.` is present, at least one ASCII digit
    // must follow it.
    let (clock_part, frac) = if let Some((c, f)) = t_base.split_once('.') {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (c, Some(f))
    } else {
        (t_base, None)
    };
    // Require exact `HH:MM:SS` three-part colon structure.
    let mut c_iter = clock_part.split(':');
    let (Some(h_s), Some(m_s), Some(s_s), None) =
        (c_iter.next(), c_iter.next(), c_iter.next(), c_iter.next())
    else {
        return None;
    };
    let hour = parse_two_ascii_digits(h_s)?;
    let minute = parse_two_ascii_digits(m_s)?;
    let second = parse_two_ascii_digits(s_s)?;
    // Allow `00:00:00`..`23:59:59` with any fractional digits, or `24:00:00(.0*)` only.
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24
            && minute == 0
            && second == 0
            && frac.is_none_or(|f| f.bytes().all(|b| b == b'0')));
    if !valid_clock {
        return None;
    }
    Some((
        ParsedXsdTime {
            hour,
            minute,
            second,
            frac,
        },
        t_tz,
    ))
}

/// Zero-allocation parser for XSD `xs:dateTime` strings (`date 'T' time`).
///
/// Splits at `'T'`, ensures no timezone is attached to the date segment before `'T'`,
/// and delegates time + timezone parsing to `parse_xsd_time_str`.
///
/// # Arguments
/// - `s`: Lexical `xs:dateTime` string (without surrounding whitespace).
/// - `allow_year_zero`: Whether unsigned `0000` is accepted (`false` for XSD 1.0).
///
/// # Returns
/// `Some(ParsedXsdDateTime)` when valid and the year fits in `i64`, or `None` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn parse_xsd_datetime_str(
    s: &str,
    allow_year_zero: bool,
) -> Option<ParsedXsdDateTime<'_>> {
    let (date_part, time_part) = s.split_once('T')?;
    let (date, date_tz) = parse_xsd_date_str(date_part, allow_year_zero)?;
    // Reject misplaced timezone designators on the date half (e.g., `2024-01-01ZT00:00:00`).
    if date_tz.is_some() {
        return None;
    }
    let (time, tz) = parse_xsd_time_str(time_part)?;
    Some(ParsedXsdDateTime { date, time, tz })
}

/// Validates XSD 1.0 lexical form for `xs:date` (supporting arbitrarily wide years).
///
/// Unlike `parse_xsd_date_str`, this validator does not parse the year into `i64`, so
/// valid XSD 1.0 dates with 20+ year digits still pass validation while year `0000` is
/// rejected.
///
/// # Arguments
/// - `s`: Candidate `xs:date` lexical string.
///
/// # Returns
/// `true` if `s` conforms to the XSD 1.0 `xs:date` lexical space.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn is_valid_xsd_date(s: &str) -> bool {
    let (core, tz) = split_xsd_tz_suffix(s);
    (tz.is_empty() || parse_xsd_tz_offset_minutes(tz).is_some())
        && parse_xsd_date_core_fields(core, false).is_some()
}

/// Validates XSD lexical form for `xs:time`.
///
/// # Arguments
/// - `s`: Candidate `xs:time` lexical string.
///
/// # Returns
/// `true` if `s` conforms to the XSD 1.0 `xs:time` lexical space.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn is_valid_xsd_time(s: &str) -> bool {
    parse_xsd_time_str(s).is_some()
}

/// Validates XSD 1.0 lexical form for `xs:dateTime` (supporting arbitrarily wide years).
///
/// Splits at `'T'` and validates the date core (forbidding year `0000` and rejecting any
/// timezone before `'T'`) alongside `is_valid_xsd_time`.
///
/// # Arguments
/// - `s`: Candidate `xs:dateTime` lexical string.
///
/// # Returns
/// `true` if `s` conforms to the XSD 1.0 `xs:dateTime` lexical space.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn is_valid_xsd_datetime(s: &str) -> bool {
    let Some((date_part, time_with_tz)) = s.split_once('T') else {
        return false;
    };
    parse_xsd_date_core_fields(date_part, false).is_some() && is_valid_xsd_time(time_with_tz)
}

/// Parses an `xs:dateTime` wall-clock timestamp into milliseconds since `0001-01-01T00:00:00`
/// along with its raw optional timezone suffix.
///
/// Enables `allow_year_zero = true` so internal epoch specifications (such as DFDL/ICU
/// binary calendar bases or astronomical year `0000`) are accepted. Fractional seconds
/// beyond 3 digits are truncated to millisecond precision (`total_ms`); callers needing
/// sub-millisecond nanoseconds should use `calendar_to_utc_instant`.
///
/// # Arguments
/// - `s`: Lexical `xs:dateTime` string (without surrounding whitespace).
///
/// # Returns
/// `Ok((wall_ms, tz_slice))` where `wall_ms` is unadjusted local milliseconds since
/// `0001-01-01T00:00:00` and `tz_slice` is `""`, `"Z"`, or `"[+-]HH:MM"`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `s` fails `xs:dateTime` parsing or if the
/// date, seconds, or millisecond conversion overflows `i64`.
///
/// # Normative References
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
pub(crate) fn parse_xs_date_time_wall_ms(s: &str) -> DFDLResult<(i64, &str)> {
    // Allow year `0000` for astronomical/epoch calculations.
    let dt = parse_xsd_datetime_str(s, true).ok_or_else(|| {
        DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid xs:dateTime epoch")
    })?;
    // Right-pad fractional seconds to at least 3 digits and take the leading 3 for ms.
    let frac_ms = if let Some(f) = dt.time.frac {
        let mut f_padded = String::from(f);
        while f_padded.len() < 3 {
            f_padded.push('0');
        }
        let ms_sub = f_padded.get(..3).unwrap_or("0");
        ms_sub.parse::<i64>().map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Invalid millisecond fraction in xs:dateTime epoch",
            )
        })?
    } else {
        0
    };
    // Convert calendar date to checked days since `0001-01-01`.
    let days = checked_ymd_to_days(dt.date.year, dt.date.month, dt.date.day).ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Date overflow in xs:dateTime epoch",
        )
    })?;
    // Accumulate whole seconds (`days * 86400 + hour * 3600 + minute * 60 + second`).
    let total_sec = days
        .checked_mul(86_400)
        .and_then(|sec| sec.checked_add(i64::from(dt.time.hour).checked_mul(3_600)?))
        .and_then(|sec| sec.checked_add(i64::from(dt.time.minute).checked_mul(60)?))
        .and_then(|sec| sec.checked_add(i64::from(dt.time.second)))
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Timestamp seconds overflow in xs:dateTime epoch",
            )
        })?;
    // Scale whole seconds to milliseconds and add millisecond fraction.
    let total_ms = total_sec
        .checked_mul(1_000)
        .and_then(|ms| ms.checked_add(frac_ms))
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Timestamp milliseconds overflow in xs:dateTime epoch",
            )
        })?;
    Ok((total_ms, dt.tz.unwrap_or("")))
}

/// Normalizes a calendar lexical value (`xs:dateTime`, `xs:date`, or `xs:time`) into a
/// UTC instant `(utc_ms, sub_ms_nanos)` anchored at `0001-01-01T00:00:00Z`.
///
/// Missing components are filled according to XPath/facet comparison rules: `xs:date`
/// defaults to `T00:00:00` while preserving its timezone suffix, `xs:time` defaults to
/// `1970-01-01`, and unqualified values default to `+00:00` (UTC). Sub-millisecond
/// fractional digits `[3..9)` are captured into `sub_ms_nanos` (`0..=999_999`).
///
/// # Arguments
/// - `raw`: Raw lexical value (leading/trailing whitespace is trimmed).
/// - `kind`: Target `DfdlSimpleType` (`DateTime`, `Date`, or `Time`).
///
/// # Returns
/// `Some((utc_ms, sub_ms_nanos))` in `i128` milliseconds since `0001-01-01T00:00:00Z` plus
/// remaining nanoseconds (`0..=999_999`), or `None` if `kind` is not a calendar type or
/// parsing/arithmetic fails.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Timezone adjustment for date/time comparisons)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Order relation on date/time datatypes)
fn normalize_calendar_to_utc_ms(raw: &str, kind: DfdlSimpleType) -> Option<(i128, u32)> {
    let trimmed = raw.trim();
    let owned: String;
    // Synthesize a canonical `xs:dateTime` lexical string for `Date` and `Time` inputs.
    let dt_str = match kind {
        DfdlSimpleType::DateTime => trimmed,
        DfdlSimpleType::Date if !trimmed.contains('T') => {
            // Preserve any trailing timezone after appending `T00:00:00`.
            let (date_core, tz_suffix) = split_xsd_tz_suffix(trimmed);
            owned = format!("{}T00:00:00{}", date_core, tz_suffix);
            owned.as_str()
        }
        DfdlSimpleType::Date => trimmed,
        DfdlSimpleType::Time if !trimmed.contains('T') => {
            // Anchor standalone times on `1970-01-01` for consistent UTC comparison.
            owned = format!("1970-01-01T{}", trimmed);
            owned.as_str()
        }
        DfdlSimpleType::Time => trimmed,
        _ => return None,
    };
    let (wall_ms, tz_str) = parse_xs_date_time_wall_ms(dt_str).ok()?;
    // Unqualified calendar values default to UTC offset 0 when comparing normalized instants.
    let tz_mins = if tz_str.is_empty() {
        0i32
    } else {
        parse_xsd_tz_offset_minutes(tz_str)?
    };
    // Subtract signed offset (`UTC = local - offset`) in `i128` to prevent `i64` overflow.
    let offset_ms = i128::from(tz_mins).checked_mul(60_000)?;
    let utc_ms = i128::from(wall_ms).checked_sub(offset_ms)?;
    // Extract fractional digits past the first 3 (milliseconds) into a 6-digit nanosecond
    // remainder (`0..=999_999`), right-padding missing digits with `'0'`.
    let (_, time_part) = dt_str.split_once('T')?;
    let (time_no_tz, _) = split_xsd_tz_suffix(time_part);
    let sub_ms_nanos = if let Some((_, frac)) = time_no_tz.split_once('.') {
        let mut digits = [b'0'; 6];
        for (dst, src) in digits.iter_mut().zip(frac.bytes().skip(3).take(6)) {
            if src.is_ascii_digit() {
                *dst = src;
            }
        }
        core::str::from_utf8(&digits)
            .ok()
            .and_then(|d| d.parse::<u32>().ok())
            .unwrap_or(0)
    } else {
        0
    };
    Some((utc_ms, sub_ms_nanos))
}

/// Converts a calendar value/bound into UTC milliseconds relative to the Unix epoch
/// (`1970-01-01T00:00:00Z`), used by schema facet comparisons (`minInclusive`, etc.).
///
/// Shifts the `0001-01-01`-based instant returned by `normalize_calendar_to_utc_ms` by
/// `62_135_596_800_000` ms (`719_162` days * `86_400_000` ms/day).
///
/// # Arguments
/// - `kind`: Calendar `DfdlSimpleType` (`DateTime`, `Date`, or `Time`).
/// - `raw`: Raw lexical value or schema facet bound string.
///
/// # Returns
/// `Some(unix_utc_ms)` when the value is valid and fits in `i64`, or `None` otherwise.
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Order facets on date/time types)
pub(crate) fn cal_to_utc_ms(kind: DfdlSimpleType, raw: &str) -> Option<i64> {
    let (utc_ms, _) = normalize_calendar_to_utc_ms(raw, kind)?;
    // Subtract `days_before_year(1970) * 86_400_000` (`719_162 * 86_400_000`) to re-anchor at Unix epoch.
    i64::try_from(utc_ms.checked_sub(62_135_596_800_000)?).ok()
}

/// Converts a calendar value into a high-precision UTC instant `(utc_ms, sub_ms_nanos)`
/// for XPath equality/relational comparisons.
///
/// Retains `i128` millisecond precision since `0001-01-01T00:00:00Z` plus 6-digit
/// sub-millisecond nanoseconds (`0..=999_999`), avoiding both `i64` range limits and
/// millisecond truncation during XPath `eq`/`lt`/`gt` evaluation.
///
/// # Arguments
/// - `s`: Lexical calendar value (`xs:dateTime`, `xs:date`, or `xs:time`).
/// - `kind`: Calendar `DfdlSimpleType` of `s`.
///
/// # Returns
/// `Some((utc_ms, sub_ms_nanos))` on valid calendar syntax, or `None` otherwise.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Comparison operators on `xs:dateTime`, `xs:date`, `xs:time`)
pub(crate) fn calendar_to_utc_instant(s: &str, kind: DfdlSimpleType) -> Option<(i128, u32)> {
    normalize_calendar_to_utc_ms(s, kind)
}
