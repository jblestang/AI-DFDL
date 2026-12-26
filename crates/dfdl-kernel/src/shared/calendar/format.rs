//! Calendar formatting engine for DFDL `xs:date`, `xs:time`, and `xs:dateTime` values.
//!
//! Translates canonical XML Infoset calendar strings into formatted text representations
//! driven by ICU / Unicode LDML `dfdl:calendarPattern` tokens (`CompiledCalendarPattern`).
//!
//! # Architecture Role
//!
//! This module serves the DFDL unparsing path in `kernel::shared::calendar`:
//! - Parses canonical Infoset lexical values via `super::iso` (`parse_xsd_date_str`,
//!   `parse_xsd_time_str`, `parse_tz_offset_minutes`).
//! - Resolves localized month, weekday, era, quarter, and day-period names via
//!   `super::locale` using BCP-47 `dfdl:calendarLanguage` tags.
//! - Computes fallback timezone offsets and DST adjustments via `super::tz` when an
//!   Infoset value omits an explicit timezone suffix and `dfdl:calendarTimeZone` is set.
//! - Performs proleptic Gregorian day-number and calendar arithmetic via
//!   `crate::shared::iso_calendar` (`ymd_to_days`, `days_to_ymd`).
//!
//! # Key Invariants
//!
//! - Input Infoset values are trimmed and classified into `Date`, `Time`, or `DateTime`
//!   before pattern validation or compilation.
//! - XSD `24:00:00` midnight rollover (`hour == 24`, zero minutes/seconds/fraction) is
//!   normalized to `00:00:00` and advances the proleptic date by one day when present.
//! - Explicit timezone suffixes on the Infoset value (`Z` or `[+-]HH:MM`) take precedence
//!   over `tz_override_opt` (`dfdl:calendarTimeZone`); `observe_dst` only applies when a
//!   date component is present (`eff_observe_dst = observe_dst && has_date`).
//! - Week-numbering symbols (`Y`, `w`, `W`, `e`, `c`) clamp `days_in_first_week` to
//!   `1..=7` and compute week boundaries relative to `first_day_of_week`.
//!
//! # Supported Pattern Symbols
//!
//! Each `CalendarPatternToken::Field { ch, count }` formats a calendar component according to
//! DFDL 1.0 §13.11.1 / Unicode LDML conventions:
//! - Year & Era:
//!   - `y`: Calendar year; `yy` emits 2 zero-padded digits (`|y| % 100`), other widths zero-pad
//!     to `count`. When `G` is also present, astronomical years `y <= 0` map to 1-based BCE (`1 - y`).
//!   - `Y`: Week-based year (`week1_start_for_year` boundary adjustment); shares `yy` and BCE rules.
//!   - `u`: Extended proleptic year (always signed, never inverted for BCE or truncated at `uu`).
//!   - `G`: Era designator via `format_era_name` (`AD`/`BC` or localized equivalent).
//! - Month, Quarter & Day:
//!   - `Q` / `q`: Quarter of year (`1..=4`, `Q1..Q4`, or wide quarter name).
//!   - `M` / `L`: Month of year (`1..=12`, zero-padded `01..=12`, or localized format/stand-alone name).
//!   - `D`: Day of year (`1..=366`) accounting for Gregorian leap years.
//!   - `d`: Day of month (`1..=31`, unpadded for `d`, zero-padded to `count` otherwise).
//!   - `F`: Ordinal occurrence of the weekday within the month (`1..=5`).
//!   - `w` / `W`: Week of week-year (`1..=53`) and week of month (`0..=5`) honoring `calendarFirstDayOfWeek`
//!     and `calendarDaysInFirstWeek`.
//!   - `E` / `e` / `c`: Weekday name (`E`, or `e`/`c` with `count >= 3`) or 1-based local numeric
//!     day of week (`e`/`ee`, `c`/`cc`) relative to `first_day_of_week`.
//!   - `g`: Modified Julian Day number (`ymd_to_days(y, m, d) + 1_721_426`).
//! - Time of Day:
//!   - `H` (`0..=23`), `k` (`1..=24`), `K` (`0..=11`), `h` (`1..=12`): Hour fields.
//!   - `m` (`0..=59`), `s` (`0..=59`): Minute and second fields.
//!   - `S`: Fractional seconds truncated or right-padded with `'0'` to exact width `count`.
//!   - `A`: Milliseconds elapsed in day (`0..=86_399_999`).
//!   - `a`: Localized AM/PM day period (`h >= 12`).
//! - Timezones (require an explicit Infoset offset or `dfdl:calendarTimeZone`):
//!   - `z` / `v` / `O`: Localized GMT offset (`GMT`, `GMT±H`, `GMT±H:MM`, or `GMT±HH:MM`).
//!   - `V`: Time zone ID (`V` -> `gmt`/`unk`, `VV` -> matching IANA ID or `Etc/GMT±H`, `VVV+` -> `GMT±HH:MM`).
//!   - `Z`: RFC 822 / localized GMT / ISO extended (`[+-]HHMM`, `GMT[+-]HH:MM`, `Z` / `[+-]HH:MM`).
//!   - `X` / `x`: ISO-8601 offset (`X` emits `'Z'` at UTC; `x` always emits numeric `[+-]...`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) — Calendar properties
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) — Calendar pattern syntax
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) — Specific calendar properties
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in date/time lexical spaces
//! - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) — Date format pattern semantics

extern crate alloc;
use alloc::string::String;

use super::iso::{parse_tz_offset_minutes, parse_xsd_date_str, parse_xsd_time_str};
use super::locale::{
    format_day_period, format_era_name, format_month_name, format_quarter_wide_for_lang,
    format_weekday_name,
};
use super::tz::effective_tz_offset_minutes_at_hms;
use crate::shared::iso_calendar::{days_to_ymd, ymd_to_days};
use dfdl_sir::semantic::{CalendarPatternToken, CompiledCalendarPattern};
use dfdl_sir::types::CalendarFirstDayOfWeek;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Maps a `CalendarFirstDayOfWeek` enum variant to its 1-based ISO-8601 weekday number.
///
/// # Arguments
///
/// * `first_day_of_week` - Configured `dfdl:calendarFirstDayOfWeek` value.
///
/// # Returns
///
/// An `i64` in `1..=7` where `1` is Monday and `7` is Sunday, matching the modular
/// arithmetic of `ymd_to_days(y, m, d).rem_euclid(7) + 1` (since `0001-01-01` is Monday, day `0`).
///
/// # Edge Cases & Pattern Semantics
///
/// - **Proleptic BCE Years**: XSD `xs:date` / `xs:dateTime` lexical parsing yields `y <= 0` for
///   negative years (with `0` or `-1` representing `1 BCE` depending on XSD 1.0/1.1 mode). When
///   `compiled_cow.has_era` is `true` (pattern contains `'G'`), `'y'` and `'Y'` convert `y <= 0`
///   via `1 - y` so `-0001` formats as year `2 BC` or `0000` formats as `1 BC`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` (a leap year) and `eff_observe_dst` is forced to `false` so `tz_override_opt`
///   uses standard offset rather than arbitrary seasonal DST transitions.
/// - **Missing Timezone**: Any timezone pattern symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) fails
///   with `DFDLErrorKind::Unparse` if neither `infoset_str` nor `tz_override_opt` provides an offset.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`calendarFirstDayOfWeek`)
fn fdow_to_iso(first_day_of_week: CalendarFirstDayOfWeek) -> i64 {
    match first_day_of_week {
        CalendarFirstDayOfWeek::Monday => 1,
        CalendarFirstDayOfWeek::Tuesday => 2,
        CalendarFirstDayOfWeek::Wednesday => 3,
        CalendarFirstDayOfWeek::Thursday => 4,
        CalendarFirstDayOfWeek::Friday => 5,
        CalendarFirstDayOfWeek::Saturday => 6,
        CalendarFirstDayOfWeek::Sunday => 7,
    }
}

/// Computes the proleptic epoch day on which week 1 of calendar year `yr` begins.
///
/// Determines the candidate week containing January 1 of `yr` aligned to `fdow_iso`.
/// If that partial week has at least `days_first_wk` days within `yr` (`7 - offset >= days_first_wk`),
/// that week is week 1; otherwise week 1 starts seven days later on the next `fdow_iso`.
///
/// # Arguments
///
/// * `yr` - Proleptic Gregorian year (`1` = 1 CE, `0` = 1 BCE).
/// * `fdow_iso` - 1-based ISO weekday (`1 = Monday .. 7 = Sunday`) for the start of each week.
/// * `days_first_wk` - Minimum number of days in `yr` required for week 1 (`1..=7`).
///
/// # Returns
///
/// Epoch day offset since `0001-01-01` (day `0`) marking the first day of week 1 for `yr`.
///
/// # Edge Cases & Pattern Semantics
///
/// - **Proleptic BCE Years**: XSD `xs:date` / `xs:dateTime` lexical parsing yields `y <= 0` for
///   negative years (with `0` or `-1` representing `1 BCE` depending on XSD 1.0/1.1 mode). When
///   `compiled_cow.has_era` is `true` (pattern contains `'G'`), `'y'` and `'Y'` convert `y <= 0`
///   via `1 - y` so `-0001` formats as year `2 BC` or `0000` formats as `1 BC`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` (a leap year) and `eff_observe_dst` is forced to `false` so `tz_override_opt`
///   uses standard offset rather than arbitrary seasonal DST transitions.
/// - **Missing Timezone**: Any timezone pattern symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) fails
///   with `DFDLErrorKind::Unparse` if neither `infoset_str` nor `tz_override_opt` provides an offset.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`calendarDaysInFirstWeek`)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Week-of-year and week-year rules)
fn week1_start_for_year(yr: i64, fdow_iso: i64, days_first_wk: i64) -> i64 {
    // Epoch day of January 1 of `yr` (`0001-01-01` == 0, which is a Monday).
    let jan1 = ymd_to_days(yr, 1, 1);
    // 1-based ISO day of week (`1 = Mon .. 7 = Sun`) for January 1.
    let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
    // Days elapsed since the most recent `fdow_iso` on or before January 1 (`0..=6`).
    let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
    // Remaining days in January 1's week that fall within `yr`: `7 - offset`.
    if 7i64.saturating_sub(offset) >= days_first_wk {
        // Enough days fall in `yr`, so week 1 starts on or before January 1.
        jan1.saturating_sub(offset)
    } else {
        // Too few days in `yr`; week 1 shifts to the next `fdow_iso` occurrence.
        jan1.saturating_sub(offset).saturating_add(7)
    }
}

/// Formats a calendar value from an XML Infoset string according to a DFDL `calendarPattern`.
///
/// Convenience test wrapper around `format_calendar_with_pattern_opts` using DFDL defaults:
/// `Sunday` as first day of week, `1` day minimum in the first week, and DST observation enabled.
///
/// # Arguments
///
/// * `infoset_str` - Canonical XSD `xs:date`, `xs:time`, or `xs:dateTime` lexical string.
/// * `pattern` - Explicit ICU/LDML `dfdl:calendarPattern` string.
/// * `lang_opt` - Optional BCP-47 `dfdl:calendarLanguage` tag (defaults to English when `None`).
/// * `tz_override_opt` - Optional `dfdl:calendarTimeZone` fallback string when `infoset_str` has no timezone.
///
/// # Returns
///
/// The formatted calendar text representation on success.
///
/// # Errors
///
/// Returns `DFDLError` (`SchemaDefinition` for invalid patterns/timezones, or `Unparse` for
/// malformed Infoset values or missing required timezone data).
///
/// # Edge Cases & Pattern Semantics
///
/// - **Proleptic BCE Years**: XSD `xs:date` / `xs:dateTime` lexical parsing yields `y <= 0` for
///   negative years (with `0` or `-1` representing `1 BCE` depending on XSD 1.0/1.1 mode). When
///   `compiled_cow.has_era` is `true` (pattern contains `'G'`), `'y'` and `'Y'` convert `y <= 0`
///   via `1 - y` so `-0001` formats as year `2 BC` or `0000` formats as `1 BC`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` (a leap year) and `eff_observe_dst` is forced to `false` so `tz_override_opt`
///   uses standard offset rather than arbitrary seasonal DST transitions.
/// - **Missing Timezone**: Any timezone pattern symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) fails
///   with `DFDLErrorKind::Unparse` if neither `infoset_str` nor `tz_override_opt` provides an offset.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn format_calendar_with_pattern(
    infoset_str: &str,
    pattern: &str,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
) -> DFDLResult<String> {
    format_calendar_with_pattern_opts(
        infoset_str,
        pattern,
        lang_opt,
        tz_override_opt,
        dfdl_sir::common::CalendarFirstDayOfWeek::Sunday,
        1,
        true,
    )
}

/// Formats a calendar value with explicit week and DST configuration (`calendarFirstDayOfWeek`,
/// `calendarDaysInFirstWeek`, and `calendarObserveDST`).
///
/// Test helper that compiles `pattern` on demand (passing `None` for the pre-compiled cache)
/// and delegates directly to `format_calendar_with_compiled_opts`.
///
/// # Arguments
///
/// * `infoset_str` - Canonical XSD `xs:date`, `xs:time`, or `xs:dateTime` lexical string.
/// * `pattern` - Explicit ICU/LDML `dfdl:calendarPattern` string.
/// * `lang_opt` - Optional BCP-47 `dfdl:calendarLanguage` tag.
/// * `tz_override_opt` - Optional `dfdl:calendarTimeZone` fallback when `infoset_str` omits a timezone.
/// * `first_day_of_week` - Configured `dfdl:calendarFirstDayOfWeek`.
/// * `days_in_first_week` - Configured `dfdl:calendarDaysInFirstWeek` (1-based, clamped to `1..=7`).
/// * `observe_dst` - Whether `dfdl:calendarObserveDST` applies DST rules for `tz_override_opt`.
///
/// # Returns
///
/// The formatted calendar string.
///
/// # Errors
///
/// Propagates schema-definition and unparse errors from `format_calendar_with_compiled_opts`.
///
/// # Edge Cases & Pattern Semantics
///
/// - **Proleptic BCE Years**: XSD `xs:date` / `xs:dateTime` lexical parsing yields `y <= 0` for
///   negative years (with `0` or `-1` representing `1 BCE` depending on XSD 1.0/1.1 mode). When
///   `compiled_cow.has_era` is `true` (pattern contains `'G'`), `'y'` and `'Y'` convert `y <= 0`
///   via `1 - y` so `-0001` formats as year `2 BC` or `0000` formats as `1 BC`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` (a leap year) and `eff_observe_dst` is forced to `false` so `tz_override_opt`
///   uses standard offset rather than arbitrary seasonal DST transitions.
/// - **Missing Timezone**: Any timezone pattern symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) fails
///   with `DFDLErrorKind::Unparse` if neither `infoset_str` nor `tz_override_opt` provides an offset.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub fn format_calendar_with_pattern_opts(
    infoset_str: &str,
    pattern: &str,
    lang_opt: Option<&str>,
    tz_override_opt: Option<&str>,
    first_day_of_week: CalendarFirstDayOfWeek,
    days_in_first_week: u8,
    observe_dst: bool,
) -> DFDLResult<String> {
    format_calendar_with_compiled_opts(
        infoset_str,
        pattern,
        &CalendarFormatOpts {
            compiled_pattern_opt: None,
            lang_opt,
            tz_override_opt,
            first_day_of_week,
            days_in_first_week,
            observe_dst,
        },
    )
}

/// Formatting options for [`format_calendar_with_compiled_opts`].
#[derive(Debug, Clone, Copy)]
pub struct CalendarFormatOpts<'a> {
    /// Optional pre-compiled LDML calendar pattern AST.
    pub compiled_pattern_opt: Option<&'a CompiledCalendarPattern>,
    /// Optional BCP-47 `dfdl:calendarLanguage` tag.
    pub lang_opt: Option<&'a str>,
    /// Optional `dfdl:calendarTimeZone` override when the infoset lacks a zone suffix.
    pub tz_override_opt: Option<&'a str>,
    /// `dfdl:calendarFirstDayOfWeek` value.
    pub first_day_of_week: CalendarFirstDayOfWeek,
    /// `dfdl:calendarDaysInFirstWeek` value (`1..=7`).
    pub days_in_first_week: u8,
    /// Whether daylight-saving transitions are observed.
    pub observe_dst: bool,
}

/// Formats a canonical Infoset calendar string using an optional pre-compiled `CompiledCalendarPattern`.
///
/// Parses `infoset_str` as `xs:date`, `xs:time`, or `xs:dateTime`, validates or compiles
/// `pattern` against the inferred simple type, resolves any timezone offset (preferring an
/// explicit Infoset suffix before falling back to `tz_override_opt`), normalizes `24:00:00`
/// midnight rollover, and renders each `CalendarPatternToken` into the output buffer.
///
/// # Arguments
///
/// * `infoset_str` - Canonical XSD `xs:date`, `xs:time`, or `xs:dateTime` lexical value (leading/trailing whitespace trimmed).
/// * `pattern` - Raw `dfdl:calendarPattern` string used for compilation or cache verification.
/// * `compiled_pattern_opt` - Optional pre-compiled `CompiledCalendarPattern` reused when `c.raw == pattern`.
/// * `lang_opt` - Optional BCP-47 `dfdl:calendarLanguage` tag for localized names; defaults to `"en"` when `None`.
/// * `tz_override_opt` - Optional `dfdl:calendarTimeZone` value applied only when `infoset_str` lacks an explicit timezone.
/// * `first_day_of_week` - Configured `dfdl:calendarFirstDayOfWeek` for week-based fields (`Y`, `w`, `W`, `e`, `c`).
/// * `days_in_first_week` - Configured `dfdl:calendarDaysInFirstWeek` (clamped to `1..=7` days).
/// * `observe_dst` - Configured `dfdl:calendarObserveDST` flag; effective only when a date component is present.
///
/// # Returns
///
/// `Ok(String)` containing the formatted text representation of the calendar value.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if `pattern` fails compilation/type validation or `tz_override_opt` is invalid.
/// - `DFDLErrorKind::Unparse` if `infoset_str` is not a valid XSD calendar value, has a timezone attached to the
///   date half of a `dateTime`, or requires a timezone symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) when no timezone exists.
///
/// # Edge Cases & Pattern Semantics
///
/// - **Proleptic BCE Years**: XSD `xs:date` / `xs:dateTime` lexical parsing yields `y <= 0` for
///   negative years (with `0` or `-1` representing `1 BCE` depending on XSD 1.0/1.1 mode). When
///   `compiled_cow.has_era` is `true` (pattern contains `'G'`), `'y'` and `'Y'` convert `y <= 0`
///   via `1 - y` so `-0001` formats as year `2 BC` or `0000` formats as `1 BC`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` (a leap year) and `eff_observe_dst` is forced to `false` so `tz_override_opt`
///   uses standard offset rather than arbitrary seasonal DST transitions.
/// - **Missing Timezone**: Any timezone pattern symbol (`z`, `v`, `O`, `V`, `Z`, `X`, `x`) fails
///   with `DFDLErrorKind::Unparse` if neither `infoset_str` nor `tz_override_opt` provides an offset.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub fn format_calendar_with_compiled_opts(
    infoset_str: &str,
    pattern: &str,
    opts: &CalendarFormatOpts<'_>,
) -> DFDLResult<String> {
    let CalendarFormatOpts {
        compiled_pattern_opt,
        lang_opt,
        tz_override_opt,
        first_day_of_week,
        days_in_first_week,
        observe_dst,
    } = *opts;
    // Trim surrounding XML whitespace before inspecting lexical structure.
    let infoset_str = infoset_str.trim();
    // Extracted calendar components populated from `date_candidate` and/or `time_candidate`.
    let mut year: Option<i64> = None;
    let mut month: Option<usize> = None;
    let mut day: Option<i64> = None;
    let mut hour: Option<u32> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut frac_str: Option<&str> = None;
    let mut tz_offset_mins: Option<i32> = None;

    // Classify date vs time: If contains 'T', it is dateTime.
    // If it starts with hh: (index 2 is ':') or has ':' without any hyphens '-', it is time.
    // Otherwise (including dates with timezone like 2013-03-01+00:00), it is a date.
    let (date_candidate, time_candidate) = if let Some((d, t)) = infoset_str.split_once('T') {
        // Presence of `'T'` splits `xs:dateTime` into date prefix and time+tz suffix.
        (Some(d), Some(t))
    } else if infoset_str.as_bytes().get(2) == Some(&b':')
        || (infoset_str.contains(':') && !infoset_str.contains('-'))
    {
        // Pure `xs:time` (e.g. `12:30:00Z` or `12:30:00-05:00` where byte 2 is `':'`).
        (None, Some(infoset_str))
    } else {
        // Pure `xs:date` (including negative years and `YYYY-MM-DD[+-]HH:MM` timezone suffixes).
        (Some(infoset_str), None)
    };
    // Map presence of date/time parts to the corresponding DFDL simple type for pattern checks.
    let inferred_st = match (date_candidate.is_some(), time_candidate.is_some()) {
        (true, false) => dfdl_infoset::DfdlSimpleType::Date,
        (false, true) => dfdl_infoset::DfdlSimpleType::Time,
        _ => dfdl_infoset::DfdlSimpleType::DateTime,
    };
    // Reuse the caller's pre-compiled pattern when `raw` matches; otherwise compile on demand.
    let compiled_cow = match compiled_pattern_opt {
        Some(c) if c.raw == pattern => {
            // Even cached patterns must be validated against this value's inferred simple type.
            c.validate_for_type(inferred_st)?;
            alloc::borrow::Cow::Borrowed(c)
        }
        _ => alloc::borrow::Cow::Owned(crate::shared::calendar::compile_calendar_pattern(
            pattern,
            Some(inferred_st),
        )?),
    };
    // Eagerly validate `dfdl:calendarTimeZone` so invalid schema timezone strings fail early.
    if let Some(tz_override) = tz_override_opt {
        super::iso::validate_calendar_time_zone(tz_override)?;
    }

    // Shared unparse error factory for malformed Infoset date/time lexical values.
    let invalid_cal_err = || {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Invalid calendar value '{}'", infoset_str),
        )
    };

    // Parse the XSD date component (allowing optional trailing timezone when date-only).
    if let Some(d_str) = date_candidate {
        let (d_parsed, d_tz) = parse_xsd_date_str(d_str, true).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = d_tz {
            // In `xs:dateTime` (`YYYY-MM-DDThh:mm:ss`), a timezone suffix may appear only after
            // the time half, never between the date and `'T'`.
            if time_candidate.is_some() {
                return Err(invalid_cal_err());
            }
            // Capture explicit date timezone offset in minutes from UTC.
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        year = Some(d_parsed.year);
        month = Some(d_parsed.month);
        day = Some(d_parsed.day);
    }

    // Parse the XSD time component and any trailing timezone suffix (`Z` or `[+-]HH:MM`).
    if let Some(t_str) = time_candidate {
        let (t_parsed, t_tz) = parse_xsd_time_str(t_str).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = t_tz {
            // Preserve any previously resolved offset; otherwise parse the time suffix offset.
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        frac_str = t_parsed.frac;
        hour = Some(t_parsed.hour);
        minute = Some(t_parsed.minute);
        second = Some(t_parsed.second);
    }

    // Track whether a real date was parsed so time-only values do not apply DST transitions.
    let has_date = year.is_some();
    let eff_observe_dst = observe_dst && has_date;
    // Default omitted date fields to leap year 2020-01-01 and omitted time fields to 00:00:00.
    let mut y = year.unwrap_or(2020);
    let mut m = month.unwrap_or(1);
    let mut d = day.unwrap_or(1);
    let mut h = hour.unwrap_or(0);
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);
    // Normalize XSD end-of-day midnight (`24:00:00(.0*)`) to `00:00:00` of the next calendar day.
    if h == 24 && min == 0 && sec == 0 && frac_str.is_none_or(|f| f.bytes().all(|b| b == b'0')) {
        // Reset hour to `0` so hour symbols (`H`, `k`, `K`, `h`) and day period (`a`) see midnight.
        h = 0;
        if has_date {
            // Advance calendar date by 1 proleptic day using `ymd_to_days` / `days_to_ymd` roundtrip.
            let (ny, nm, nd) = days_to_ymd(ymd_to_days(y, m, d).saturating_add(1));
            y = ny;
            m = nm;
            d = nd;
        }
    }

    // When the Infoset value had no explicit timezone, resolve `tz_override_opt` at `(y, m, d, h, min, sec)`.
    if tz_offset_mins.is_none() {
        if let Some(tz_override) = tz_override_opt {
            // Pass `is_utc = false` because `(y..sec)` are local wall-clock components in `tz_override`.
            tz_offset_mins = effective_tz_offset_minutes_at_hms(
                tz_override,
                super::tz::CivilDateTime {
                    year: y,
                    month: m,
                    day: d,
                    hour: h,
                    minute: min,
                    second: sec,
                },
                eff_observe_dst,
                false,
            );
        }
    }

    // Pre-allocate output buffer and precompute week-configuration parameters used across tokens.
    let mut result = String::with_capacity(32);
    let fdow_iso = fdow_to_iso(first_day_of_week);
    // Clamp `calendarDaysInFirstWeek` to the valid `[1..=7]` range per DFDL §13.12.
    let days_first_wk = i64::from(days_in_first_week.clamp(1, 7));
    let has_era = compiled_cow.has_era;
    // Render each compiled pattern token in sequence.
    for tok in &compiled_cow.tokens {
        match tok {
            // Single-quoted literal segments (`'...'` or escaped `''`) emit verbatim.
            CalendarPatternToken::QuotedLiteral(s) => result.push_str(s),
            // Unquoted non-pattern punctuation/whitespace characters emit verbatim.
            CalendarPatternToken::LiteralChar(ch) => result.push(*ch),
            // Pattern field symbol repeated `count` times.
            CalendarPatternToken::Field {
                ch: ch_ref,
                count: count_ref,
            } => {
                let ch = *ch_ref;
                let count = *count_ref;
                match ch {
                    // Calendar year (`y`): converts astronomical `y <= 0` to 1-based BCE year `1 - y`
                    // whenever an era symbol (`G`) is present in the pattern; `yy` truncates to 2 digits.
                    'y' => {
                        // Astronomical year `0` is `1 BCE`, `-1` is `2 BCE`, etc., when paired with era `'G'`.
                        let display_y = if ch == 'y' && has_era && y <= 0 {
                            1i64.saturating_sub(y)
                        } else {
                            y
                        };
                        if count == 2 {
                            // Two-digit year (`yy`) takes `display_y mod 100` zero-padded to width 2.
                            let y2 = display_y.unsigned_abs().checked_rem(100).unwrap_or(0) as u32;
                            use core::fmt::Write;
                            let _ = write!(result, "{:02}", y2);
                        } else if display_y < 0 {
                            // Negative astronomical year (no `G` in pattern): emit leading `'-'` before zero-padded digits.
                            use core::fmt::Write;
                            result.push('-');
                            let _ = write!(
                                result,
                                "{:0width$}",
                                display_y.unsigned_abs(),
                                width = count
                            );
                        } else {
                            // Positive (or era-inverted BCE) year zero-padded to minimum width `count`.
                            use core::fmt::Write;
                            let _ = write!(result, "{:0width$}", display_y, width = count);
                        }
                    }
                    // Week-based year (`Y`): resolves whether `(y, m, d)` belongs to week 1 of `y + 1`,
                    // the trailing week of `y - 1`, or `y` itself using `week1_start_for_year`.
                    'Y' => {
                        let days = ymd_to_days(y, m, d);
                        let w1_next =
                            week1_start_for_year(y.saturating_add(1), fdow_iso, days_first_wk);
                        let w1_curr = week1_start_for_year(y, fdow_iso, days_first_wk);
                        let wy = if days >= w1_next {
                            // Date falls on or after week 1 start of `y + 1`.
                            y.saturating_add(1)
                        } else if days < w1_curr {
                            // Date precedes week 1 start of `y`, so it belongs to `y - 1`'s final week.
                            y.saturating_sub(1)
                        } else {
                            // Date falls within week-year `y`.
                            y
                        };
                        // Apply era-aware BCE inversion (`1 - wy`) when `G` appears in the pattern.
                        let display_wy = if has_era && wy <= 0 {
                            1i64.saturating_sub(wy)
                        } else {
                            wy
                        };
                        if count == 2 {
                            // `YY` truncates week-year to last 2 digits zero-padded.
                            let y2 = display_wy.unsigned_abs().checked_rem(100).unwrap_or(0) as u32;
                            use core::fmt::Write;
                            let _ = write!(result, "{:02}", y2);
                        } else if display_wy < 0 {
                            // Negative week-year without era symbol: emit explicit `'-'` sign.
                            use core::fmt::Write;
                            result.push('-');
                            let _ = write!(
                                result,
                                "{:0width$}",
                                display_wy.unsigned_abs(),
                                width = count
                            );
                        } else {
                            // Non-negative week-year zero-padded to `count`.
                            use core::fmt::Write;
                            let _ = write!(result, "{:0width$}", display_wy, width = count);
                        }
                    }
                    // Extended astronomical year (`u`): always signed without era inversion or `yy` truncation.
                    'u' => {
                        use core::fmt::Write;
                        if y < 0 {
                            // Negative astronomical year keeps `'-'` and zero-pads magnitude to `count`.
                            result.push('-');
                            let _ = write!(result, "{:0width$}", y.unsigned_abs(), width = count);
                        } else {
                            // Year `0` and positive years format directly with zero-padding.
                            let _ = write!(result, "{:0width$}", y, width = count);
                        }
                    }
                    // Era designator (`G`): localized AD/CE (`y > 0`) or BC/BCE (`y <= 0`) at width `count`.
                    'G' => {
                        result.push_str(&format_era_name(lang_opt, y > 0, count));
                    }
                    // Day of year (`D`, 1..=366): sums proleptic month lengths prior to `m`, accounting for leap years.
                    'D' => {
                        // Proleptic Gregorian leap-year rule (divisible by 4, except centuries not divisible by 400).
                        let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
                        let days_in_months: [u32; 12] = if is_leap {
                            [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
                        } else {
                            [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
                        };
                        // Sum completed months `1..(m - 1)` and add 1-based day-of-month `d`.
                        let prior_days: u32 = days_in_months.iter().take(m.saturating_sub(1)).sum();
                        let doy = prior_days.saturating_add(d.max(1) as u32);
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", doy, width = count);
                    }
                    // Month in year: format (`M`) or stand-alone (`L`); numeric for count 1..=2, localized name for >= 3.
                    'M' | 'L' => {
                        if count == 1 {
                            // Single `M`/`L`: unpadded month number `1..=12`.
                            use core::fmt::Write;
                            let _ = write!(result, "{}", m);
                        } else if count == 2 {
                            // `MM`/`LL`: two-digit zero-padded month number `01..=12`.
                            use core::fmt::Write;
                            let _ = write!(result, "{:02}", m);
                        } else {
                            // `MMM+`/`LLL+`: abbreviated, wide, or narrow CLDR month name (`ch == 'L'` selects stand-alone).
                            result.push_str(&format_month_name(lang_opt, m, count, ch == 'L'));
                        }
                    }
                    // Day of month (`d`, 1..=31): unpadded for `d`, zero-padded to `count` otherwise.
                    'd' => {
                        if count == 1 {
                            // Single `d`: unpadded day `1..=31`.
                            use core::fmt::Write;
                            let _ = write!(result, "{}", d);
                        } else {
                            // `dd+`: zero-padded to width `count`.
                            use core::fmt::Write;
                            let _ = write!(result, "{:0width$}", d, width = count);
                        }
                    }
                    // Numeric local day of week (`e`/`ee`, `c`/`cc`): 1-based relative to `fdow_iso`.
                    'e' | 'c' if count <= 2 => {
                        let days = ymd_to_days(y, m, d);
                        // `0001-01-01` (days == 0) is Monday, so `rem_euclid(7) + 1` gives `1=Mon..7=Sun`.
                        let dow_iso = days.rem_euclid(7).saturating_add(1);
                        // Rotate into `1..=7` starting at `fdow_iso`.
                        let local_dow = dow_iso
                            .saturating_sub(fdow_iso)
                            .rem_euclid(7)
                            .saturating_add(1);
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", local_dow, width = count);
                    }
                    // Named weekday (`E`, or `e`/`c` with count >= 3): uses CLDR Sunday-0 indexing (`0=Sun..6=Sat`).
                    'E' | 'e' | 'c' => {
                        let days = ymd_to_days(y, m, d);
                        // Shift `0=Mon` by +1 before `rem_euclid(7)` so `0=Sun, 1=Mon, ..., 6=Sat`.
                        let dow = (days.saturating_add(1)).rem_euclid(7) as usize;
                        result.push_str(&format_weekday_name(lang_opt, dow, count, ch == 'c'));
                    }
                    // Day of week in month (`F`): 1-based ordinal occurrence of this weekday within the month (days 1..=7 -> 1, 8..=14 -> 2, etc.).
                    'F' => {
                        let dom_ord = (d.saturating_sub(1).div_euclid(7)).saturating_add(1);
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", dom_ord, width = count);
                    }
                    // Week of week-year (`w`, 1..=53): measured from the applicable year's week 1 start.
                    'w' => {
                        let days = ymd_to_days(y, m, d);
                        let w1_next =
                            week1_start_for_year(y.saturating_add(1), fdow_iso, days_first_wk);
                        let w1_curr = week1_start_for_year(y, fdow_iso, days_first_wk);
                        let wk = if days >= w1_next {
                            // Date belongs to early week(s) of next week-year.
                            days.saturating_sub(w1_next).div_euclid(7).saturating_add(1)
                        } else if days >= w1_curr {
                            // Date falls within the current year's week sequence.
                            days.saturating_sub(w1_curr).div_euclid(7).saturating_add(1)
                        } else {
                            // Date precedes `w1_curr`, so count weeks from the previous year's week 1 start.
                            let w1_prev =
                                week1_start_for_year(y.saturating_sub(1), fdow_iso, days_first_wk);
                            days.saturating_sub(w1_prev).div_euclid(7).saturating_add(1)
                        };
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", wk, width = count);
                    }
                    // Week of month (`W`): `0` if before the month's week 1 threshold; otherwise 1-based week index.
                    'W' => {
                        let days = ymd_to_days(y, m, d);
                        let m1 = ymd_to_days(y, m, 1);
                        let m1_dow = m1.rem_euclid(7).saturating_add(1);
                        let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
                        // Determine start of week 1 in month `m` using the `days_first_wk` threshold.
                        let w1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                            m1.saturating_sub(offset)
                        } else {
                            m1.saturating_sub(offset).saturating_add(7)
                        };
                        let wk = if days < w1_start {
                            // Partial leading days before month week 1 are numbered `0`.
                            0
                        } else {
                            days.saturating_sub(w1_start)
                                .div_euclid(7)
                                .saturating_add(1)
                        };
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", wk, width = count);
                    }
                    // Hour in day (0..=23).
                    'H' => {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", h, width = count);
                    }
                    // Hour in day (1..=24): midnight `0` maps to `24`.
                    'k' => {
                        let k_val = if h == 0 { 24 } else { h };
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", k_val, width = count);
                    }
                    // Hour in am/pm (0..=11).
                    'K' => {
                        let k_val = h % 12;
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", k_val, width = count);
                    }
                    // Hour in am/pm (1..=12): `0` and `12` map to `12`.
                    'h' => {
                        let h_val = match h % 12 {
                            0 => 12,
                            val => val,
                        };
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", h_val, width = count);
                    }
                    // Minute in hour (0..=59).
                    'm' => {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", min, width = count);
                    }
                    // Second in minute (0..=59).
                    's' => {
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", sec, width = count);
                    }
                    // Quarter of year (`Q` format / `q` stand-alone): 1..=4 numeric, `Q1`..`Q4` abbr, or wide label.
                    'Q' | 'q' => {
                        // Map months 1..=3 -> 1, 4..=6 -> 2, 7..=9 -> 3, 10..=12 -> 4.
                        let q = m
                            .saturating_sub(1)
                            .checked_div(3)
                            .unwrap_or(0)
                            .saturating_add(1);
                        if count <= 2 {
                            // `Q`/`QQ` or `q`/`qq`: numeric quarter `1..=4` or `01..=04`.
                            use core::fmt::Write;
                            let _ = write!(result, "{:0width$}", q, width = count);
                        } else if count == 3 {
                            // `QQQ`/`qqq`: abbreviated `"Q1"`..`"Q4"`.
                            use core::fmt::Write;
                            let _ = write!(result, "Q{}", q);
                        } else {
                            // `QQQQ+`/`qqqq+`: localized wide quarter label (English fallback) (`AUD-L03`).
                            result.push_str(format_quarter_wide_for_lang(lang_opt, q));
                        }
                    }
                    // Milliseconds in day (`A`): `(h * 3_600_000 + min * 60_000 + sec * 1_000 + ms)`.
                    'A' => {
                        let ms_digits = frac_str.unwrap_or("");
                        // Extract up to 3 fractional digits and right-pad with `'0'` to convert to milliseconds.
                        let mut ms_buf = String::with_capacity(3);
                        for c in ms_digits.chars().take(3) {
                            ms_buf.push(c);
                        }
                        while ms_buf.len() < 3 {
                            ms_buf.push('0');
                        }
                        // Combine hours, minutes, seconds, and sub-second milliseconds into total ms since midnight.
                        let sub_ms = ms_buf.parse::<u64>().unwrap_or(0);
                        let ms_in_day = u64::from(h)
                            .saturating_mul(3_600_000)
                            .saturating_add(u64::from(min).saturating_mul(60_000))
                            .saturating_add(u64::from(sec).saturating_mul(1_000))
                            .saturating_add(sub_ms);
                        use core::fmt::Write;
                        let _ = write!(result, "{:0width$}", ms_in_day, width = count);
                    }
                    // Fractional seconds (`S`): right-pad with `'0'` or truncate to exact width `count`.
                    'S' => {
                        let frac = frac_str.unwrap_or("");
                        // Right-pad shorter fractions (e.g. `.5` with `SSS` -> `500`), then slice `..count`
                        // to truncate higher precision (e.g. `.12345` with `SSS` -> `123`).
                        let mut s_padded = String::from(frac);
                        while s_padded.len() < count {
                            s_padded.push('0');
                        }
                        if let Some(sub) = s_padded.get(..count) {
                            result.push_str(sub);
                        }
                    }
                    // AM/PM day period (`a`): `is_pm = (h >= 12)`.
                    'a' => {
                        result.push_str(&format_day_period(lang_opt, h >= 12, count));
                    }
                    // Localized GMT timezone offset (`z`, `v`, `O`): requires a resolved timezone offset.
                    'z' | 'v' | 'O' => {
                        // Fail unparse when the value has no timezone and no `dfdl:calendarTimeZone` fallback.
                        let Some(total_mins) = tz_offset_mins else {
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                        };
                        // Split signed total minutes into sign (`+`/`-`), whole hours, and remainder minutes.
                        let abs_mins = total_mins.abs() % 60;
                        let abs_hours = total_mins.abs() / 60;
                        let sign = if total_mins < 0 { '-' } else { '+' };
                        if count < 4 {
                            // Short localized GMT (`O`, `z`, `v`): omit zero minutes/zero offset.
                            if total_mins == 0 {
                                result.push_str("GMT");
                            } else if abs_mins == 0 {
                                use core::fmt::Write;
                                let _ = write!(result, "GMT{}{}", sign, abs_hours);
                            } else {
                                use core::fmt::Write;
                                let _ = write!(result, "GMT{}{}:{:02}", sign, abs_hours, abs_mins);
                            }
                        } else {
                            // Long localized GMT (`OOOO`, `zzzz`, `vvvv`): always `GMT[+-]HH:MM`.
                            use core::fmt::Write;
                            let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                    // Time zone ID (`V`): `V` short ID, `VV` IANA/Etc-GMT ID, `VVV`/`VVVV` localized GMT fallback.
                    'V' => {
                        let Some(total_mins) = tz_offset_mins else {
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                        };
                        if count == 1 {
                            // Short zone ID (`V`): `"gmt"` for UTC, `"unk"` when only a numeric offset is known.
                            if total_mins == 0 {
                                result.push_str("gmt");
                            } else {
                                result.push_str("unk");
                            }
                        } else if count == 2 {
                            // Long zone ID (`VV`): prefer `tz_override_opt` if it looks like an IANA ID whose
                            // effective offset matches `total_mins`; otherwise synthesize POSIX `Etc/GMT*`.
                            let iana = tz_override_opt.filter(|t| {
                                let s = t.trim();
                                // Heuristic check for IANA-style zone IDs (`Area/Location`, `UTC`, `GMT`).
                                let looks_iana = s.contains('/')
                                    || s.eq_ignore_ascii_case("UTC")
                                    || s.eq_ignore_ascii_case("GMT");
                                // Verify the candidate zone actually produces `total_mins` at this instant.
                                looks_iana
                                    && effective_tz_offset_minutes_at_hms(
                                        s,
                                        super::tz::CivilDateTime {
                                            year: y,
                                            month: m,
                                            day: d,
                                            hour: h,
                                            minute: min,
                                            second: sec,
                                        },
                                        eff_observe_dst,
                                        false,
                                    )
                                    .is_some_and(|off| off == total_mins)
                            });
                            if let Some(zone_id) = iana {
                                result.push_str(zone_id.trim());
                            } else if total_mins == 0 {
                                result.push_str("Etc/GMT");
                            } else if total_mins % 60 == 0 && total_mins.abs() <= 12 * 60 {
                                // POSIX `Etc/GMT` reverses sign: UTC+2 is `Etc/GMT-2`, UTC-5 is `Etc/GMT+5`.
                                // `Etc/GMT±13`/`±14` are non-standard (`AUD-M08`); clamp to `GMT±HH:MM` outside ±12h.
                                let inv_sign = if total_mins < 0 { '+' } else { '-' };
                                let abs_hours = total_mins.abs() / 60;
                                use core::fmt::Write;
                                let _ = write!(result, "Etc/GMT{}{}", inv_sign, abs_hours);
                            } else if total_mins % 60 == 0 {
                                let sign = if total_mins < 0 { '-' } else { '+' };
                                let abs_hours = total_mins.abs() / 60;
                                use core::fmt::Write;
                                let _ = write!(result, "GMT{}{:02}:00", sign, abs_hours);
                            } else {
                                // Sub-hour offsets cannot be represented as `Etc/GMT±N`.
                                result.push_str("Etc/Unknown");
                            }
                        } else {
                            // `VVV` / `VVVV`: fall back to full `GMT[+-]HH:MM` representation.
                            let abs_mins = total_mins.abs() % 60;
                            let abs_hours = total_mins.abs() / 60;
                            let sign = if total_mins < 0 { '-' } else { '+' };
                            use core::fmt::Write;
                            let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                    // Timezone offset (`Z`): `Z`..`ZZZ` => `[+-]HHMM`, `ZZZZ` => `GMT[+-]HH:MM`, `ZZZZZ` => `Z` or `[+-]HH:MM`.
                    'Z' => {
                        let Some(total_mins) = tz_offset_mins else {
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                        };
                        let abs_mins = total_mins.abs() % 60;
                        let abs_hours = total_mins.abs() / 60;
                        let sign = if total_mins < 0 { '-' } else { '+' };
                        if count < 4 {
                            // ISO-8601 basic / RFC 822 offset (`+HHMM`).
                            use core::fmt::Write;
                            let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                        } else if count == 4 {
                            // Localized GMT (`ZZZZ`).
                            use core::fmt::Write;
                            let _ = write!(result, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        } else if total_mins == 0 {
                            // ISO-8601 extended UTC (`ZZZZZ`).
                            result.push('Z');
                        } else {
                            // ISO-8601 extended non-UTC (`ZZZZZ`).
                            use core::fmt::Write;
                            let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                    // ISO-8601 offset with `'Z'` for UTC (`X`): `X` (`[+-]HH[MM]`), `XX`/`XXXX` (`[+-]HHMM`), `XXX`/`XXXXX` (`[+-]HH:MM`).
                    'X' => {
                        let Some(total_mins) = tz_offset_mins else {
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                        };
                        if total_mins == 0 {
                            // Uppercase `X` always emits literal `'Z'` at UTC.
                            result.push('Z');
                        } else {
                            let abs_mins = total_mins.abs() % 60;
                            let abs_hours = total_mins.abs() / 60;
                            let sign = if total_mins < 0 { '-' } else { '+' };
                            use core::fmt::Write;
                            if count == 1 {
                                // `X`: omit minutes when zero (`+02`), otherwise compact `+0530`.
                                if abs_mins == 0 {
                                    let _ = write!(result, "{}{:02}", sign, abs_hours);
                                } else {
                                    let _ =
                                        write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                                }
                            } else if count == 2 || count == 4 {
                                // `XX` / `XXXX`: ISO-8601 basic `[+-]HHMM` without colon.
                                let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                            } else {
                                // `XXX` / `XXXXX`: ISO-8601 extended `[+-]HH:MM` with colon.
                                let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                            }
                        }
                    }
                    // ISO-8601 offset without `'Z'` for UTC (`x`): always emits explicit numeric `[+-]...` offset.
                    'x' => {
                        let Some(total_mins) = tz_offset_mins else {
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
                        ));
                        };
                        let abs_mins = total_mins.abs() % 60;
                        let abs_hours = total_mins.abs() / 60;
                        let sign = if total_mins < 0 { '-' } else { '+' };
                        use core::fmt::Write;
                        if count == 1 {
                            // `x`: `[+-]HH` when minutes are zero, otherwise `[+-]HHMM`.
                            if abs_mins == 0 {
                                let _ = write!(result, "{}{:02}", sign, abs_hours);
                            } else {
                                let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                            }
                        } else if count == 2 || count == 4 {
                            // `xx` / `xxxx`: `[+-]HHMM` without colon.
                            let _ = write!(result, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                        } else {
                            // `xxx` / `xxxxx`: `[+-]HH:MM` with colon.
                            let _ = write!(result, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
                        }
                    }
                    // Modified Julian Day (`g`): `0001-01-01` (epoch day `0`) corresponds to Julian Day `1_721_426`.
                    'g' => {
                        let jd = ymd_to_days(y, m, d).saturating_add(1_721_426);
                        use core::fmt::Write;
                        if jd < 0 {
                            // Pre-epoch negative Julian Day: emit explicit `'-'` before zero-padded magnitude.
                            result.push('-');
                            let _ = write!(result, "{:0width$}", jd.unsigned_abs(), width = count);
                        } else {
                            let _ = write!(result, "{:0width$}", jd, width = count);
                        }
                    }
                    // Fallback for any unhandled pattern symbol: emit `ch` literally `count` times.
                    _ => {
                        for _ in 0..count {
                            result.push(ch);
                        }
                    }
                }
            }
        }
    }

    Ok(result)
}
