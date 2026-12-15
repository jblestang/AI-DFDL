//! Canonical zero-allocation Gregorian math and ISO-8601 / XSD `xs:date`, `xs:time`,
//! `xs:dateTime`, and timezone parsers shared across infoset validation, schema facets,
//! XPath evaluation, and the parser/unparser kernel.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;

use alloc::format;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlSimpleType;

/// Parsed XSD `xs:date` components.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdDate {
    /// Proleptic Gregorian year (`-0001` represented as `-1`, or `0` if `allow_year_zero`).
    pub year: i64,
    /// 1-based month (`1..=12`).
    pub month: usize,
    /// 1-based day of month (`1..=31`).
    pub day: i64,
}

/// Parsed XSD `xs:time` components (supporting `24:00:00(.0*)` midnight rollover).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdTime<'a> {
    /// Hour (`0..=24`).
    pub hour: u32,
    /// Minute (`0..=59`).
    pub minute: u32,
    /// Second (`0..=59`).
    pub second: u32,
    /// Optional fractional second digit slice without leading `'.'`.
    pub frac: Option<&'a str>,
}

/// Parsed XSD `xs:dateTime` components with optional timezone suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParsedXsdDateTime<'a> {
    /// Date portion.
    pub date: ParsedXsdDate,
    /// Time portion.
    pub time: ParsedXsdTime<'a>,
    /// Optional timezone suffix (`"Z"` or `[+-]HH:MM`).
    pub tz: Option<&'a str>,
}

/// Returns `true` when proleptic Gregorian year `y` is a leap year.
#[inline]
pub(crate) fn is_leap_year(y: i64) -> bool {
    y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0)
}

/// Computes `(year % 400)` directly from ASCII digits to avoid integer overflow on
/// arbitrarily wide XSD lexical years (`> 19` digits).
#[inline]
fn is_leap_year_digits(year_digits: &str, is_neg: bool, allow_year_zero: bool) -> bool {
    let mut rem400: u32 = 0;
    for b in year_digits.bytes() {
        let digit = u32::from(b.saturating_sub(b'0'));
        rem400 = rem400.saturating_mul(10).saturating_add(digit) % 400;
    }
    // XSD 1.0 (which bans year 0000) maps `-Y` mathematically to `1 - Y`,
    // so `(Y - 1)` determines leap years (`-0001` is leap, `-0004` is not).
    let effective = if is_neg && !allow_year_zero {
        rem400.saturating_add(399) % 400
    } else {
        rem400
    };
    effective == 0 || (effective.is_multiple_of(4) && !effective.is_multiple_of(100))
}

/// Checked calculation of days before January 1 of proleptic Gregorian year `y`,
/// using Euclidean division so BCE years (`y <= 0`) align with [`days_to_ymd`].
pub(crate) fn checked_days_before_year(y: i64) -> Option<i64> {
    let y1 = y.checked_sub(1)?;
    let base = y1.checked_mul(365)?;
    let leap4 = y1.div_euclid(4);
    let leap100 = y1.div_euclid(100);
    let leap400 = y1.div_euclid(400);
    base.checked_add(leap4)?.checked_sub(leap100)?.checked_add(leap400)
}

/// Calculates days before January 1 of proleptic Gregorian year `y` using Euclidean division.
pub(crate) fn days_before_year(y: i64) -> i64 {
    let y1 = y.saturating_sub(1);
    y1.saturating_mul(365)
        .saturating_add(y1.div_euclid(4))
        .saturating_sub(y1.div_euclid(100))
        .saturating_add(y1.div_euclid(400))
}

#[inline]
fn days_in_month_with_leap(m: usize, is_leap: bool) -> i64 {
    const DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if m == 2 && is_leap {
        29
    } else if (1..=12).contains(&m) {
        *DAYS.get(m.saturating_sub(1)).unwrap_or(&31)
    } else {
        0
    }
}

/// Returns the number of days in 1-based month `m` of proleptic Gregorian year `y`.
#[inline]
pub(crate) fn days_in_month(y: i64, m: usize) -> i64 {
    days_in_month_with_leap(m, is_leap_year(y))
}

/// Normalizes month overflow/underflow into `(year, month in 1..=12)` using Euclidean division.
fn normalize_year_month(y: i64, m: usize) -> Option<(i64, usize)> {
    let m0 = i64::try_from(m).ok()?.checked_sub(1)?;
    let eff_y = y.checked_add(m0.div_euclid(12))?;
    let eff_m = usize::try_from(m0.rem_euclid(12).checked_add(1)?).ok()?;
    Some((eff_y, eff_m))
}

/// Checked conversion of proleptic Gregorian `(y, m, d)` into epoch days since `0001-01-01`.
pub(crate) fn checked_ymd_to_days(y: i64, m: usize, d: i64) -> Option<i64> {
    let (eff_y, eff_m) = normalize_year_month(y, m)?;
    let before = checked_days_before_year(eff_y)?;
    let mut total_days = before.checked_add(d)?.checked_sub(1)?;
    for prev_m in 1..eff_m {
        total_days = total_days.checked_add(days_in_month(eff_y, prev_m))?;
    }
    Some(total_days)
}

/// Converts Gregorian year, month, and day into epoch days.
pub(crate) fn ymd_to_days(y: i64, m: usize, d: i64) -> i64 {
    let (eff_y, eff_m) = normalize_year_month(y, m).unwrap_or((y, 1));
    let mut total_days = days_before_year(eff_y).saturating_add(d).saturating_sub(1);
    for prev_m in 1..eff_m {
        total_days = total_days.saturating_add(days_in_month(eff_y, prev_m));
    }
    total_days
}

/// Converts epoch days into Gregorian year, month, and day.
pub(crate) fn days_to_ymd(days: i64) -> (i64, usize, i64) {
    let cycles_400 = days.div_euclid(146_097);
    let day_in_cycle = days.rem_euclid(146_097);

    let mut year_in_cycle = day_in_cycle
        .saturating_mul(400)
        .saturating_add(591)
        .div_euclid(146_097);
    let mut day_in_year = day_in_cycle.saturating_sub(
        days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
    );
    while day_in_year < 0 {
        year_in_cycle = year_in_cycle.saturating_sub(1);
        day_in_year = day_in_cycle.saturating_sub(
            days_before_year(year_in_cycle.saturating_add(1)).saturating_sub(days_before_year(1)),
        );
    }
    let year = cycles_400
        .saturating_mul(400)
        .saturating_add(year_in_cycle)
        .saturating_add(1);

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
    let day = rem_days.saturating_add(1);
    (year, m, day)
}

#[inline]
fn parse_two_ascii_digits(s: &str) -> Option<u32> {
    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Validates `[hh, mm]` bounds for UTC offsets (`00:00..=13:59` or `14:00`).
#[inline]
pub(crate) fn is_valid_tz_hm_range(hh: i32, mm: i32) -> bool {
    (0..14).contains(&hh) && (0..=59).contains(&mm) || (hh == 14 && mm == 0)
}

/// Parses a strict XSD timezone suffix (`"Z"`, `"+HH:MM"`, `"-HH:MM"`) into UTC offset minutes.
///
/// Enforces `00..=13` hours with `00..=59` minutes, or `14:00`.
pub(crate) fn parse_xsd_tz_offset_minutes(tz: &str) -> Option<i32> {
    if tz == "Z" {
        return Some(0);
    }
    let (sign, rest) = if let Some(r) = tz.strip_prefix('+') {
        (1i32, r)
    } else {
        let r = tz.strip_prefix('-')?;
        (-1i32, r)
    };
    let (hh_s, mm_s) = rest.split_once(':')?;
    let (hh, mm) = (
        i32::try_from(parse_two_ascii_digits(hh_s)?).ok()?,
        i32::try_from(parse_two_ascii_digits(mm_s)?).ok()?,
    );
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Splits an optional trailing XSD timezone (`"Z"` or `"[+-]HH:MM"`) from a date/time lexical value.
/// Returns `""` when no timezone suffix shape is present.
pub(crate) fn split_xsd_tz_suffix(s: &str) -> (&str, &str) {
    if let Some(core) = s.strip_suffix('Z') {
        return (core, "Z");
    }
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
fn parse_xsd_date_core_fields(
    core: &str,
    allow_year_zero: bool,
) -> Option<(bool, &str, usize, i64)> {
    let is_neg = core.starts_with('-');
    let abs_d = core.strip_prefix('-').unwrap_or(core);
    let mut d_iter = abs_d.split('-');
    let (Some(y_s), Some(m_s), Some(d_s), None) =
        (d_iter.next(), d_iter.next(), d_iter.next(), d_iter.next())
    else {
        return None;
    };
    if y_s.len() < 4
        || !y_s.bytes().all(|b| b.is_ascii_digit())
        || (y_s.len() > 4 && y_s.starts_with('0'))
    {
        return None;
    }
    let all_zero = y_s.bytes().all(|b| b == b'0');
    if (is_neg && all_zero) || (!allow_year_zero && all_zero) {
        return None;
    }
    let month = usize::try_from(parse_two_ascii_digits(m_s)?).ok()?;
    let day = i64::from(parse_two_ascii_digits(d_s)?);
    if !(1..=12).contains(&month) || day < 1 {
        return None;
    }
    let is_leap = is_leap_year_digits(y_s, is_neg, allow_year_zero);
    if day > days_in_month_with_leap(month, is_leap) {
        return None;
    }
    Some((is_neg, y_s, month, day))
}

/// Zero-allocation parser for XSD `xs:date` strings with optional trailing XSD timezone suffix.
pub(crate) fn parse_xsd_date_str(
    s: &str,
    allow_year_zero: bool,
) -> Option<(ParsedXsdDate, Option<&str>)> {
    let (d_base, tz_raw) = split_xsd_tz_suffix(s);
    let d_tz = if tz_raw.is_empty() { None } else { Some(tz_raw) };
    if let Some(tz) = d_tz {
        parse_xsd_tz_offset_minutes(tz)?;
    }
    let (is_neg, y_s, month, day) = parse_xsd_date_core_fields(d_base, allow_year_zero)?;
    let raw_y = y_s.parse::<i64>().ok()?;
    let year = if is_neg { raw_y.checked_neg()? } else { raw_y };
    Some((ParsedXsdDate { year, month, day }, d_tz))
}

/// Zero-allocation parser for XSD `xs:time` strings with optional fractional seconds and timezone.
pub(crate) fn parse_xsd_time_str(s: &str) -> Option<(ParsedXsdTime<'_>, Option<&str>)> {
    let (t_base, tz_raw) = split_xsd_tz_suffix(s);
    let t_tz = if tz_raw.is_empty() { None } else { Some(tz_raw) };
    if let Some(tz) = t_tz {
        parse_xsd_tz_offset_minutes(tz)?;
    }
    let (clock_part, frac) = if let Some((c, f)) = t_base.split_once('.') {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        (c, Some(f))
    } else {
        (t_base, None)
    };
    let mut c_iter = clock_part.split(':');
    let (Some(h_s), Some(m_s), Some(s_s), None) =
        (c_iter.next(), c_iter.next(), c_iter.next(), c_iter.next())
    else {
        return None;
    };
    let hour = parse_two_ascii_digits(h_s)?;
    let minute = parse_two_ascii_digits(m_s)?;
    let second = parse_two_ascii_digits(s_s)?;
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
pub(crate) fn parse_xsd_datetime_str(
    s: &str,
    allow_year_zero: bool,
) -> Option<ParsedXsdDateTime<'_>> {
    let (date_part, time_part) = s.split_once('T')?;
    let (date, date_tz) = parse_xsd_date_str(date_part, allow_year_zero)?;
    if date_tz.is_some() {
        return None;
    }
    let (time, tz) = parse_xsd_time_str(time_part)?;
    Some(ParsedXsdDateTime { date, time, tz })
}

/// Validates XSD 1.0 lexical form for `xs:date` (supporting arbitrarily wide years).
pub(crate) fn is_valid_xsd_date(s: &str) -> bool {
    let (core, tz) = split_xsd_tz_suffix(s);
    (tz.is_empty() || parse_xsd_tz_offset_minutes(tz).is_some())
        && parse_xsd_date_core_fields(core, false).is_some()
}

/// Validates XSD lexical form for `xs:time`.
pub(crate) fn is_valid_xsd_time(s: &str) -> bool {
    parse_xsd_time_str(s).is_some()
}

/// Validates XSD 1.0 lexical form for `xs:dateTime` (supporting arbitrarily wide years).
pub(crate) fn is_valid_xsd_datetime(s: &str) -> bool {
    let Some((date_part, time_with_tz)) = s.split_once('T') else {
        return false;
    };
    parse_xsd_date_core_fields(date_part, false).is_some() && is_valid_xsd_time(time_with_tz)
}

/// Parses an xs:dateTime wall-clock timestamp into milliseconds since `0001-01-01T00:00:00`
/// along with its raw optional timezone suffix.
pub(crate) fn parse_xs_date_time_wall_ms(s: &str) -> DFDLResult<(i64, &str)> {
    let dt = parse_xsd_datetime_str(s, true).ok_or_else(|| {
        DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "Invalid xs:dateTime epoch")
    })?;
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
    let days = checked_ymd_to_days(dt.date.year, dt.date.month, dt.date.day).ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Date overflow in xs:dateTime epoch",
        )
    })?;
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

fn normalize_calendar_to_utc_ms(raw: &str, kind: DfdlSimpleType) -> Option<(i128, u32)> {
    let trimmed = raw.trim();
    let owned: String;
    let dt_str = match kind {
        DfdlSimpleType::DateTime => trimmed,
        DfdlSimpleType::Date if !trimmed.contains('T') => {
            let (date_core, tz_suffix) = split_xsd_tz_suffix(trimmed);
            owned = format!("{}T00:00:00{}", date_core, tz_suffix);
            owned.as_str()
        }
        DfdlSimpleType::Date => trimmed,
        DfdlSimpleType::Time if !trimmed.contains('T') => {
            owned = format!("1970-01-01T{}", trimmed);
            owned.as_str()
        }
        DfdlSimpleType::Time => trimmed,
        _ => return None,
    };
    let (wall_ms, tz_str) = parse_xs_date_time_wall_ms(dt_str).ok()?;
    let tz_mins = if tz_str.is_empty() {
        0i32
    } else {
        parse_xsd_tz_offset_minutes(tz_str)?
    };
    let offset_ms = i128::from(tz_mins).checked_mul(60_000)?;
    let utc_ms = i128::from(wall_ms).checked_sub(offset_ms)?;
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

/// Converts a calendar value/bound into UTC milliseconds relative to Unix epoch (1970-01-01),
/// used by schema facet comparisons.
pub(crate) fn cal_to_utc_ms(kind: DfdlSimpleType, raw: &str) -> Option<i64> {
    let (utc_ms, _) = normalize_calendar_to_utc_ms(raw, kind)?;
    i64::try_from(utc_ms.checked_sub(62_135_596_800_000)?).ok()
}

/// Converts a calendar value into a high-precision UTC instant `(utc_ms, sub_ms_nanos)`
/// for XPath equality/relational comparisons.
pub(crate) fn calendar_to_utc_instant(s: &str, kind: DfdlSimpleType) -> Option<(i128, u32)> {
    normalize_calendar_to_utc_ms(s, kind)
}
