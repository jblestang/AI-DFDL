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
use dfdl_types::error::{DFDLError, DFDLResult};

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

/// Resolved civil timestamp and locale/week context used while rendering LDML pattern tokens.
struct CalendarRenderCtx<'a> {
    y: i64,
    m: usize,
    d: i64,
    h: u32,
    min: u32,
    sec: u32,
    frac_str: Option<&'a str>,
    tz_offset_mins: Option<i32>,
    lang_opt: Option<&'a str>,
    tz_override_opt: Option<&'a str>,
    eff_observe_dst: bool,
    fdow_iso: i64,
    days_first_wk: i64,
    has_era: bool,
}

/// Renders date/week/era LDML tokens (`y`, `Y`, `u`, `G`, `D`, `M`, `L`, `d`, `e`, `c`, `E`, `F`, `w`, `W`, `Q`, `q`, `g`).
fn render_date_token(
    ch: char,
    count: usize,
    ctx: &CalendarRenderCtx<'_>,
    out: &mut String,
) -> bool {
    use core::fmt::Write;
    match ch {
        'y' => {
            let display_y = if ctx.has_era && ctx.y <= 0 {
                1i64.saturating_sub(ctx.y)
            } else {
                ctx.y
            };
            write_year_digits(display_y, count, out);
        }
        'Y' => {
            let days = ymd_to_days(ctx.y, ctx.m, ctx.d);
            let w1_next =
                week1_start_for_year(ctx.y.saturating_add(1), ctx.fdow_iso, ctx.days_first_wk);
            let w1_curr = week1_start_for_year(ctx.y, ctx.fdow_iso, ctx.days_first_wk);
            let wy = if days >= w1_next {
                ctx.y.saturating_add(1)
            } else if days < w1_curr {
                ctx.y.saturating_sub(1)
            } else {
                ctx.y
            };
            let display_wy = if ctx.has_era && wy <= 0 {
                1i64.saturating_sub(wy)
            } else {
                wy
            };
            write_year_digits(display_wy, count, out);
        }
        'u' => {
            if ctx.y < 0 {
                out.push('-');
                let _ = write!(out, "{:0width$}", ctx.y.unsigned_abs(), width = count);
            } else {
                let _ = write!(out, "{:0width$}", ctx.y, width = count);
            }
        }
        'G' => out.push_str(&format_era_name(ctx.lang_opt, ctx.y > 0, count)),
        'D' => {
            let is_leap = (ctx.y % 4 == 0 && ctx.y % 100 != 0) || (ctx.y % 400 == 0);
            let days_in_months: [u32; 12] = if is_leap {
                [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
            } else {
                [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
            };
            let prior_days: u32 = days_in_months.iter().take(ctx.m.saturating_sub(1)).sum();
            let doy = prior_days.saturating_add(ctx.d.max(1) as u32);
            let _ = write!(out, "{:0width$}", doy, width = count);
        }
        'M' | 'L' => {
            if count == 1 {
                let _ = write!(out, "{}", ctx.m);
            } else if count == 2 {
                let _ = write!(out, "{:02}", ctx.m);
            } else {
                out.push_str(&format_month_name(ctx.lang_opt, ctx.m, count, ch == 'L'));
            }
        }
        'd' => {
            if count == 1 {
                let _ = write!(out, "{}", ctx.d);
            } else {
                let _ = write!(out, "{:0width$}", ctx.d, width = count);
            }
        }
        'e' | 'c' if count <= 2 => {
            let dow_iso = ymd_to_days(ctx.y, ctx.m, ctx.d)
                .rem_euclid(7)
                .saturating_add(1);
            let local_dow = dow_iso
                .saturating_sub(ctx.fdow_iso)
                .rem_euclid(7)
                .saturating_add(1);
            let _ = write!(out, "{:0width$}", local_dow, width = count);
        }
        'E' | 'e' | 'c' => {
            let dow = (ymd_to_days(ctx.y, ctx.m, ctx.d).saturating_add(1)).rem_euclid(7) as usize;
            out.push_str(&format_weekday_name(ctx.lang_opt, dow, count, ch == 'c'));
        }
        'F' => {
            let dom_ord = (ctx.d.saturating_sub(1).div_euclid(7)).saturating_add(1);
            let _ = write!(out, "{:0width$}", dom_ord, width = count);
        }
        'w' => {
            let days = ymd_to_days(ctx.y, ctx.m, ctx.d);
            let w1_next =
                week1_start_for_year(ctx.y.saturating_add(1), ctx.fdow_iso, ctx.days_first_wk);
            let w1_curr = week1_start_for_year(ctx.y, ctx.fdow_iso, ctx.days_first_wk);
            let wk = if days >= w1_next {
                days.saturating_sub(w1_next).div_euclid(7).saturating_add(1)
            } else if days >= w1_curr {
                days.saturating_sub(w1_curr).div_euclid(7).saturating_add(1)
            } else {
                let w1_prev =
                    week1_start_for_year(ctx.y.saturating_sub(1), ctx.fdow_iso, ctx.days_first_wk);
                days.saturating_sub(w1_prev).div_euclid(7).saturating_add(1)
            };
            let _ = write!(out, "{:0width$}", wk, width = count);
        }
        'W' => {
            let days = ymd_to_days(ctx.y, ctx.m, ctx.d);
            let m1 = ymd_to_days(ctx.y, ctx.m, 1);
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let offset = m1_dow.saturating_sub(ctx.fdow_iso).rem_euclid(7);
            let w1_start = if 7i64.saturating_sub(offset) >= ctx.days_first_wk {
                m1.saturating_sub(offset)
            } else {
                m1.saturating_sub(offset).saturating_add(7)
            };
            let wk = if days < w1_start {
                0
            } else {
                days.saturating_sub(w1_start)
                    .div_euclid(7)
                    .saturating_add(1)
            };
            let _ = write!(out, "{:0width$}", wk, width = count);
        }
        'Q' | 'q' => {
            let q = ctx
                .m
                .saturating_sub(1)
                .checked_div(3)
                .unwrap_or(0)
                .saturating_add(1);
            if count <= 2 {
                let _ = write!(out, "{:0width$}", q, width = count);
            } else if count == 3 {
                let _ = write!(out, "Q{}", q);
            } else {
                out.push_str(format_quarter_wide_for_lang(ctx.lang_opt, q));
            }
        }
        'g' => {
            let jd = ymd_to_days(ctx.y, ctx.m, ctx.d).saturating_add(1_721_426);
            if jd < 0 {
                out.push('-');
                let _ = write!(out, "{:0width$}", jd.unsigned_abs(), width = count);
            } else {
                let _ = write!(out, "{:0width$}", jd, width = count);
            }
        }
        _ => return false,
    }
    true
}

/// Writes a calendar or week-year value with 2-digit truncation when `count == 2`.
fn write_year_digits(display_y: i64, count: usize, out: &mut String) {
    use core::fmt::Write;
    if count == 2 {
        let y2 = display_y.unsigned_abs().checked_rem(100).unwrap_or(0) as u32;
        let _ = write!(out, "{:02}", y2);
    } else if display_y < 0 {
        out.push('-');
        let _ = write!(out, "{:0width$}", display_y.unsigned_abs(), width = count);
    } else {
        let _ = write!(out, "{:0width$}", display_y, width = count);
    }
}

/// Renders time-of-day LDML tokens (`H`, `k`, `K`, `h`, `m`, `s`, `A`, `S`, `a`).
fn render_time_token(
    ch: char,
    count: usize,
    ctx: &CalendarRenderCtx<'_>,
    out: &mut String,
) -> bool {
    use core::fmt::Write;
    match ch {
        'H' => {
            let _ = write!(out, "{:0width$}", ctx.h, width = count);
        }
        'k' => {
            let k_val = if ctx.h == 0 { 24 } else { ctx.h };
            let _ = write!(out, "{:0width$}", k_val, width = count);
        }
        'K' => {
            let _ = write!(out, "{:0width$}", ctx.h % 12, width = count);
        }
        'h' => {
            let h_val = match ctx.h % 12 {
                0 => 12,
                val => val,
            };
            let _ = write!(out, "{:0width$}", h_val, width = count);
        }
        'm' => {
            let _ = write!(out, "{:0width$}", ctx.min, width = count);
        }
        's' => {
            let _ = write!(out, "{:0width$}", ctx.sec, width = count);
        }
        'A' => {
            let ms_digits = ctx.frac_str.unwrap_or("");
            let mut ms_buf = String::with_capacity(3);
            for c in ms_digits.chars().take(3) {
                ms_buf.push(c);
            }
            while ms_buf.len() < 3 {
                ms_buf.push('0');
            }
            let sub_ms = ms_buf.parse::<u64>().unwrap_or(0);
            let ms_in_day = u64::from(ctx.h)
                .saturating_mul(3_600_000)
                .saturating_add(u64::from(ctx.min).saturating_mul(60_000))
                .saturating_add(u64::from(ctx.sec).saturating_mul(1_000))
                .saturating_add(sub_ms);
            let _ = write!(out, "{:0width$}", ms_in_day, width = count);
        }
        'S' => {
            let mut s_padded = String::from(ctx.frac_str.unwrap_or(""));
            while s_padded.len() < count {
                s_padded.push('0');
            }
            if let Some(sub) = s_padded.get(..count) {
                out.push_str(sub);
            }
        }
        'a' => out.push_str(&format_day_period(ctx.lang_opt, ctx.h >= 12, count)),
        _ => return false,
    }
    true
}

/// Renders timezone LDML tokens (`z`, `v`, `O`, `V`, `Z`, `X`, `x`).
fn render_tz_token(
    ch: char,
    count: usize,
    ctx: &CalendarRenderCtx<'_>,
    out: &mut String,
) -> DFDLResult<bool> {
    use core::fmt::Write;
    if !matches!(ch, 'z' | 'v' | 'O' | 'V' | 'Z' | 'X' | 'x') {
        return Ok(false);
    }
    let Some(total_mins) = ctx.tz_offset_mins else {
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::InvalidCalendarValue,
            "Unparse Error: Cannot format timezone symbol for calendar value without timezone",
        ));
    };
    let abs_mins = total_mins.abs() % 60;
    let abs_hours = total_mins.abs() / 60;
    let sign = if total_mins < 0 { '-' } else { '+' };
    match ch {
        'z' | 'v' | 'O' => {
            if count < 4 {
                if total_mins == 0 {
                    out.push_str("GMT");
                } else if abs_mins == 0 {
                    let _ = write!(out, "GMT{}{}", sign, abs_hours);
                } else {
                    let _ = write!(out, "GMT{}{}:{:02}", sign, abs_hours, abs_mins);
                }
            } else {
                let _ = write!(out, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
            }
        }
        'V' if count == 1 => out.push_str(if total_mins == 0 { "gmt" } else { "unk" }),
        'V' if count == 2 => {
            let iana = ctx.tz_override_opt.filter(|t| {
                let s = t.trim();
                let looks_iana = s.contains('/')
                    || s.eq_ignore_ascii_case("UTC")
                    || s.eq_ignore_ascii_case("GMT");
                looks_iana
                    && effective_tz_offset_minutes_at_hms(
                        s,
                        super::tz::CivilDateTime {
                            year: ctx.y,
                            month: ctx.m,
                            day: ctx.d,
                            hour: ctx.h,
                            minute: ctx.min,
                            second: ctx.sec,
                        },
                        ctx.eff_observe_dst,
                        false,
                    )
                    .is_some_and(|off| off == total_mins)
            });
            if let Some(zone_id) = iana {
                out.push_str(zone_id.trim());
            } else if total_mins == 0 {
                out.push_str("Etc/GMT");
            } else if total_mins % 60 == 0 && total_mins.abs() <= 12 * 60 {
                let inv_sign = if total_mins < 0 { '+' } else { '-' };
                let _ = write!(out, "Etc/GMT{}{}", inv_sign, abs_hours);
            } else if total_mins % 60 == 0 {
                let _ = write!(out, "GMT{}{:02}:00", sign, abs_hours);
            } else {
                out.push_str("Etc/Unknown");
            }
        }
        'V' => {
            let _ = write!(out, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
        }
        'Z' if count < 4 => {
            let _ = write!(out, "{}{:02}{:02}", sign, abs_hours, abs_mins);
        }
        'Z' if count == 4 => {
            let _ = write!(out, "GMT{}{:02}:{:02}", sign, abs_hours, abs_mins);
        }
        'Z' if total_mins == 0 => out.push('Z'),
        'Z' => {
            let _ = write!(out, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
        }
        'X' if total_mins == 0 => out.push('Z'),
        'X' | 'x' => {
            if count == 1 {
                if abs_mins == 0 {
                    let _ = write!(out, "{}{:02}", sign, abs_hours);
                } else {
                    let _ = write!(out, "{}{:02}{:02}", sign, abs_hours, abs_mins);
                }
            } else if count == 2 || count == 4 {
                let _ = write!(out, "{}{:02}{:02}", sign, abs_hours, abs_mins);
            } else {
                let _ = write!(out, "{}{:02}:{:02}", sign, abs_hours, abs_mins);
            }
        }
        _ => {}
    }
    Ok(true)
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
/// * `opts` - Pre-compiled pattern, locale, timezone, and week-numbering configuration.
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
///   negative years. When `compiled_cow.has_era` is `true`, `'y'` and `'Y'` convert `y <= 0` via `1 - y`.
/// - **End-of-Day Midnight (`24:00:00`)**: If `hour == 24` with zero minutes, seconds, and
///   fractional digits, `hour` resets to `0` and `(y, m, d)` advances by one proleptic day when a
///   date component is present.
/// - **Time-Only Values**: When `infoset_str` has no date component, `y/m/d` default to
///   `2020-01-01` and `eff_observe_dst` is forced to `false`.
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
    let infoset_str = infoset_str.trim();
    let mut year: Option<i64> = None;
    let mut month: Option<usize> = None;
    let mut day: Option<i64> = None;
    let mut hour: Option<u32> = None;
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    let mut frac_str: Option<&str> = None;
    let mut tz_offset_mins: Option<i32> = None;

    let (date_candidate, time_candidate) = if let Some((d, t)) = infoset_str.split_once('T') {
        (Some(d), Some(t))
    } else if infoset_str.as_bytes().get(2) == Some(&b':')
        || (infoset_str.contains(':') && !infoset_str.contains('-'))
    {
        (None, Some(infoset_str))
    } else {
        (Some(infoset_str), None)
    };
    let inferred_st = match (date_candidate.is_some(), time_candidate.is_some()) {
        (true, false) => dfdl_infoset::DfdlSimpleType::Date,
        (false, true) => dfdl_infoset::DfdlSimpleType::Time,
        _ => dfdl_infoset::DfdlSimpleType::DateTime,
    };
    let compiled_cow = match compiled_pattern_opt {
        Some(c) if c.raw == pattern => {
            c.validate_for_type(inferred_st)?;
            alloc::borrow::Cow::Borrowed(c)
        }
        _ => alloc::borrow::Cow::Owned(CompiledCalendarPattern::compile(
            pattern,
            Some(inferred_st),
        )?),
    };
    if let Some(tz_override) = tz_override_opt {
        super::iso::validate_calendar_time_zone(tz_override)?;
    }
    let invalid_cal_err = || {
        DFDLError::unparse(
            dfdl_types::UnparseKind::InvalidCalendarValue,
            &alloc::format!("Unparse Error: Invalid calendar value '{}'", infoset_str),
        )
    };
    if let Some(d_str) = date_candidate {
        let (d_parsed, d_tz) = parse_xsd_date_str(d_str, true).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = d_tz {
            if time_candidate.is_some() {
                return Err(invalid_cal_err());
            }
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        year = Some(d_parsed.year);
        month = Some(d_parsed.month);
        day = Some(d_parsed.day);
    }
    if let Some(t_str) = time_candidate {
        let (t_parsed, t_tz) = parse_xsd_time_str(t_str).ok_or_else(invalid_cal_err)?;
        if let Some(tz) = t_tz {
            if tz_offset_mins.is_none() {
                tz_offset_mins = parse_tz_offset_minutes(tz);
            }
        }
        frac_str = t_parsed.frac;
        hour = Some(t_parsed.hour);
        minute = Some(t_parsed.minute);
        second = Some(t_parsed.second);
    }

    let has_date = year.is_some();
    let eff_observe_dst = observe_dst && has_date;
    let mut y = year.unwrap_or(2020);
    let mut m = month.unwrap_or(1);
    let mut d = day.unwrap_or(1);
    let mut h = hour.unwrap_or(0);
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);
    if h == 24 && min == 0 && sec == 0 && frac_str.is_none_or(|f| f.bytes().all(|b| b == b'0')) {
        h = 0;
        if has_date {
            let (ny, nm, nd) = days_to_ymd(ymd_to_days(y, m, d).saturating_add(1));
            y = ny;
            m = nm;
            d = nd;
        }
    }
    if tz_offset_mins.is_none() {
        if let Some(tz_override) = tz_override_opt {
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

    let ctx = CalendarRenderCtx {
        y,
        m,
        d,
        h,
        min,
        sec,
        frac_str,
        tz_offset_mins,
        lang_opt,
        tz_override_opt,
        eff_observe_dst,
        fdow_iso: fdow_to_iso(first_day_of_week),
        days_first_wk: i64::from(days_in_first_week.clamp(1, 7)),
        has_era: compiled_cow.has_era,
    };
    let mut result = String::with_capacity(32);
    for tok in &compiled_cow.tokens {
        match tok {
            CalendarPatternToken::QuotedLiteral(s) => result.push_str(s),
            CalendarPatternToken::LiteralChar(ch) => result.push(*ch),
            CalendarPatternToken::Field { ch, count } => {
                if !render_date_token(*ch, *count, &ctx, &mut result)
                    && !render_time_token(*ch, *count, &ctx, &mut result)
                    && !render_tz_token(*ch, *count, &ctx, &mut result)?
                {
                    for _ in 0..*count {
                        result.push(*ch);
                    }
                }
            }
        }
    }
    Ok(result)
}
