//! Calendar pattern and text parsing utilities for ISO/civil date-time types.
//!
//! Converts DFDL text representations of `xs:date`, `xs:time`, and
//! `xs:dateTime` elements into canonical XML Schema 1.0 lexical strings for
//! the infoset. Supports both explicit ICU/LDML calendar patterns
//! (`dfdl:calendarPatternKind="explicit"`) and implicit ISO-8601 lexical
//! parsing (`dfdl:calendarPatternKind="implicit"`).
//!
//! # Architecture
//! - Explicit mode compiles or reuses a `CompiledCalendarPattern`, runs a
//!   single-pass token scanner over `text`, reconciles overlapping calendar
//!   fields (era, week-year, Julian day, quarter, week-of-year/month,
//!   ordinal weekday, 12/24-hour clocks, milliseconds-in-day), validates or
//!   rolls over components according to `dfdl:calendarCheckPolicy`, and
//!   resolves DST-aware time zone offsets.
//! - Implicit mode trims padding according to `dfdl:textTrimKind` and
//!   `dfdl:textPadKind`, dispatches on `DfdlSimpleType`, enforces DFDL's
//!   tunable year limit (`0..=9999` for implicit `xs:date`), handles
//!   `24:00:00` midnight rollover, and applies `dfdl:calendarTimeZone` when
//!   no explicit offset is present.
//! - Binary calendar formats (packed/zoned BCD, binary seconds/millis) are
//!   handled separately in the sibling `binary` module, while zone name/TZDB
//!   resolution and locale month/weekday tables live in `tz` and `locale`.
//! - Schema errors (such as invalid `dfdl:calendarTimeZone` values) are
//!   checked eagerly before parsing begins so invalid schemas fail with
//!   `DFDLErrorKind::SchemaDefinition` even on inputs with explicit offsets.
//!
//! # Supported Explicit Pattern Fields
//! ```text
//! Field(s)        Meaning                         Notes
//! --------------  ------------------------------  ----------------------------------------
//! G               Era designator (BC / AD)        Flips positive y/Y via (1 - y) for BC
//! y, Y, u, r      Year / Week-year / Extended     2-digit y/Y/r uses centuryStart pivot
//! Q, q            Quarter (1..=4, Q1..Q4, wide)   Synthesizes start month if month omitted
//! M, L            Month (numeric or localized)    Width >= 3 selects locale month names
//! w, W, F         Week-of-year/month, Nth-DOW     Uses calendarFirstDayOfWeek & min days
//! D, d, g         Day-of-year, day, Julian day    g uses ICU epoch offset 1,721,426
//! E, e, c         Weekday (name or local 1..=7)   e/c < 3 rotates from firstDayOfWeek
//! H, h, K, k, a   Hour (24h/12h) and AM/PM        Resolved before 'A' cross-checking
//! m, s, S, A      Min, sec, frac-sec, ms-in-day   S emits .mmm000; A decomposes to HMS+ms
//! z, Z, v, V,     Time zone names and offsets     Re-evaluated at final civil date/time
//! X, x, O                                         for DST accuracy
//! ```
//!
//! # Key Invariants
//! - All arithmetic uses `checked_*` or `saturating_*` operations so hostile
//!   or malformed input cannot trigger signed/unsigned overflow panics.
//! - Proleptic Gregorian year `0000` represents `1 BC`, and `-2012` represents
//!   `2013 BC`, matching ICU and proleptic ISO-8601 conventions.
//! - Under `CalendarCheckPolicy::Strict`, out-of-range components, cross-field
//!   contradictions, non-canonical field widths, `-00:00` offsets, and
//!   non-existent DST gap wall times are rejected.
//! - Under `CalendarCheckPolicy::Lax`, overflowing seconds, minutes, hours,
//!   days, and months carry forward via Euclidean civil-calendar math.
//! - Uses `alloc` exclusively so the parser kernel stays `no_std`-compatible.
//!
//! # Normative References
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Common to Calendar Types)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Kind & Check Policy)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Calendar Pattern Syntax)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Properties for Text Calendar)
//! - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (LDML/ICU Date Format Pattern Fields)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Canonical `date`, `time`, and `dateTime` Lexical Space)

// `no_std`-compatible allocation primitives for owned error messages and formatted ISO output.
extern crate alloc;
use alloc::string::String;

// Core DFDL diagnostics and simple-type discrimination (`Date`, `Time`, `DateTime`).
use dfdl_core::infoset::DfdlSimpleType;
// Test-only re-export for unit tests validating Gregorian year-day offsets directly.
#[cfg(test)]
pub(crate) use dfdl_kernel::shared::iso_calendar::days_before_year;
// Proleptic Gregorian civil-date math and wall-time helpers shared across parser and unparser.
pub(crate) use dfdl_kernel::shared::iso_calendar::{
    checked_ymd_to_days, days_in_month, days_to_ymd, is_leap_year, parse_xs_date_time_wall_ms,
    ymd_to_days,
};

// Localized weekday matcher for `match_day_of_week`.
#[cfg(test)]
use crate::calendar::locale::match_weekday_name;

/// Matches a localized English weekday prefix (full or 3-letter abbreviated) at the start of `s`.
///
/// Used by unit tests to verify standalone weekday table matching with default
/// (`None`) locale and minimum field width `3` (`EEE`).
///
/// # Examples
/// ```text
/// match_day_of_week("Monday, 2024") -> Some((1, 6))
/// match_day_of_week("Sun")          -> Some((7, 3))
/// match_day_of_week("XYZ")          -> None
/// ```
///
/// # Arguments
/// * `s` - Input text slice whose leading prefix is tested against weekday names.
///
/// # Returns
/// `Some((iso_weekday, bytes_consumed))` where `iso_weekday` is 1-based (`1` = Monday .. `7` = Sunday),
/// or `None` if no weekday name matches at the start of `s`.
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Day of Week)
#[cfg(test)]
pub(crate) fn match_day_of_week(s: &str) -> Option<(u32, usize)> {
    // Delegate with `locale = None` (English/root) and count `3` (`EEE` matches full or abbreviated).
    match_weekday_name(s, None, 3)
}

/// Contextual calendar options supplied by [`CalendarPlan`](dfdl_sir::semantic::CalendarPlan).
///
/// Captures the subset of DFDL calendar and text-trimming schema properties
/// that govern text calendar parsing, century disambiguation, week numbering,
/// locale lookup, and time zone normalization.
///
/// # Examples
/// ```text
/// CalendarParseOpts::default():
///   default_tz: None
///   days_in_first_week: 1
///   century_start: 53      // "52" -> 2052, "53" -> 1953
///   calendar_language: None
///   calendar_observe_dst: true
///   trim_kind: PadChar
/// ```
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
#[derive(Debug, Clone, Copy)]
pub(crate) struct CalendarParseOpts<'a> {
    /// Fallback time zone (`dfdl:calendarTimeZone`) applied when parsed text omits a zone.
    ///
    /// May be an IANA identifier (e.g. `"America/New_York"`), `"UTC"`, `"GMT"`,
    /// or a numeric offset such as `"+05:30"`. `None` or empty leaves infoset values zoneless.
    pub default_tz: Option<&'a str>,
    /// Minimum number of days in week 1 of a year or month (`dfdl:calendarDaysInFirstWeek`).
    ///
    /// Valid range is `1..=7`; values outside this range are clamped at use sites.
    pub days_in_first_week: u8,
    /// Two-digit year pivot (`dfdl:calendarCenturyStart`, `0..=99`) for `yy` patterns.
    ///
    /// Resolved against the 100-year sliding window containing `reference_year` (or
    /// `current_utc_year()`) per GFD.240 §13.11 (`AUD-F10b`).
    pub century_start: u8,
    /// Optional explicit reference year for deterministic `dfdl:calendarCenturyStart`
    /// windowing across `std` and `#![no_std]` (`None` uses `current_utc_year()`).
    pub reference_year: Option<i32>,
    /// Optional BCP-47 language tag (`dfdl:calendarLanguage`) selecting localized field names.
    ///
    /// `None` defaults to English/root locale matching in `super::locale`.
    pub calendar_language: Option<&'a str>,
    /// Whether Daylight Saving Time transitions are honored (`dfdl:calendarObserveDST`).
    ///
    /// When `false`, named zones resolve using their standard (winter) UTC offset.
    pub calendar_observe_dst: bool,
    /// Trimming mode (`dfdl:textTrimKind`) affecting strict trailing/leading whitespace checks.
    ///
    /// When combined with `CalendarCheckPolicy::Strict`, `TextTrimKind::None` disables
    /// implicit stripping of trailing whitespace in explicit pattern mode and implicit `xs:date`/`xs:time`.
    pub trim_kind: dfdl_sir::types::TextTrimKind,
    /// Opt-in truncation of `xs:dateTime` fractional seconds to millisecond precision
    /// (default `false` preserves up to 9 fractional digits).
    pub truncate_to_millis: bool,
}

impl Default for CalendarParseOpts<'_> {
    /// Constructs default calendar parsing options matching DFDL / ICU defaults.
    ///
    /// Defaults to no fallback timezone, `1` day in the first week, century pivot `53`
    /// (`1953..=2052`), root/English calendar language, DST observation enabled, and
    /// `TextTrimKind::PadChar`.
    /// Returns the default `CalendarParseOpts` used when no property overrides are supplied.
    ///
    /// # Edge Cases
    /// Defaulting `trim_kind` to `PadChar` preserves non-whitespace literal checks unless a
    /// schema explicitly configures `TextTrimKind::None`.
    fn default() -> Self {
        Self {
            // No fallback time zone: zoneless inputs remain zoneless in the infoset.
            default_tz: None,
            // Treat any week containing at least Jan 1 as week 1 (`1..=7`).
            days_in_first_week: 1,
            // Two-digit years resolve via GFD.240 §13.11 sliding 100-year window.
            century_start: 53,
            // Default to ambient UTC year (`2026` under `#![no_std]`).
            reference_year: None,
            // Default to English/root localized names.
            calendar_language: None,
            // Apply Daylight Saving Time rules when resolving named zones.
            calendar_observe_dst: true,
            // Pad-character trimming unless schema specifies `None`/`Head`/`Tail`/`Both`.
            trim_kind: dfdl_sir::types::TextTrimKind::PadChar,
            // Preserve full sub-millisecond fractional digits by default.
            truncate_to_millis: false,
        }
    }
}

/// Maps a DFDL `CalendarFirstDayOfWeek` variant to its 1-based ISO-8601 weekday number.
///
/// ISO-8601 numbers Monday as `1` through Sunday as `7`. Because `iso_calendar` epoch
/// day `0` (`0001-01-01`) is a Monday, `days.rem_euclid(7) + 1` yields the same `1..=7`
/// scale, allowing direct modular arithmetic for week-start offsets.
///
/// # Examples
/// ```text
/// Monday -> 1, Tuesday -> 2, ..., Saturday -> 6, Sunday -> 7
/// ```
///
/// # Arguments
/// * `first_day_of_week` - Schema-configured first day of the calendar week.
///
/// # Returns
/// 1-based ISO weekday index in `[1..=7]`.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarFirstDayOfWeek`)
#[inline]
fn first_day_to_iso(first_day_of_week: dfdl_sir::types::CalendarFirstDayOfWeek) -> i64 {
    // Straight 1-based ISO-8601 weekday mapping (Monday = 1 .. Sunday = 7).
    match first_day_of_week {
        dfdl_sir::types::CalendarFirstDayOfWeek::Monday => 1,
        dfdl_sir::types::CalendarFirstDayOfWeek::Tuesday => 2,
        dfdl_sir::types::CalendarFirstDayOfWeek::Wednesday => 3,
        dfdl_sir::types::CalendarFirstDayOfWeek::Thursday => 4,
        dfdl_sir::types::CalendarFirstDayOfWeek::Friday => 5,
        dfdl_sir::types::CalendarFirstDayOfWeek::Saturday => 6,
        dfdl_sir::types::CalendarFirstDayOfWeek::Sunday => 7,
    }
}

/// Formats a proleptic Gregorian year as a zero-padded 4-digit (or wider) signed ISO string.
///
/// Negative years (e.g. `-2012` for `2013 BC`) are formatted with a leading `'-'` and at
/// least four digits using `unsigned_abs()` so `i32::MIN` cannot overflow.
///
/// # Examples
/// ```text
/// 2024  -> "2024"
/// 42    -> "0042"
/// 0     -> "0000"   // 1 BC in proleptic ISO
/// -2012 -> "-2012"  // 2013 BC in proleptic ISO
/// ```
///
/// # Arguments
/// * `y` - Signed proleptic Gregorian year (`0` = `1 BC`, `-1` = `2 BC`).
///
/// # Returns
/// Canonical year string such as `"2024"`, `"0000"`, or `"-0044"`.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`yearFrag` canonical padding)
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
#[inline]
fn format_iso_year(y: i32) -> String {
    if y < 0 {
        // Use `unsigned_abs()` so negating `i32::MIN` cannot panic; keep `'-'` outside 4-digit zero pad.
        alloc::format!("-{:04}", y.unsigned_abs())
    } else {
        // Zero-pad non-negative years to at least 4 digits per XML Schema lexical rules (`0..=999` -> `0000..=0999`).
        alloc::format!("{:04}", y)
    }
}

mod implicit;
mod pattern_resolve;
mod pattern_scan;
mod timezone;

#[cfg(test)]
pub(crate) use implicit::{parse_calendar_from_text, parse_calendar_from_text_with_opts};
pub(crate) use implicit::{parse_calendar_from_text_with_compiled_opts, CalendarPatternRef};
pub(crate) use pattern_scan::parse_calendar_with_compiled_opts;
#[cfg(test)]
pub(crate) use pattern_scan::{parse_calendar_with_pattern, parse_calendar_with_pattern_opts};
pub(crate) use timezone::normalize_calendar_tz_for_date;
#[cfg(test)]
pub(crate) use timezone::{normalize_calendar_tz, normalize_timezone_suffix};
