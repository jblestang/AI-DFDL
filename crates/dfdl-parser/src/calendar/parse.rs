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
use alloc::vec::Vec;

// Core DFDL diagnostics and simple-type discrimination (`Date`, `Time`, `DateTime`).
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::DfdlSimpleType;
// Test-only re-export for unit tests validating Gregorian year-day offsets directly.
#[cfg(test)]
pub(crate) use dfdl_core::kernel::shared::iso_calendar::days_before_year;
// Proleptic Gregorian civil-date math and wall-time helpers shared across parser and unparser.
pub(crate) use dfdl_core::kernel::shared::iso_calendar::{
    checked_ymd_to_days, days_in_month, days_to_ymd, is_leap_year,
    parse_xs_date_time_wall_ms, ymd_to_days,
};


// Localized month, weekday, quarter, era, and AM/PM string matchers.
use super::locale::{
    match_day_period, match_era_name, match_month_name, match_quarter_wide, match_weekday_name,
};
// Multi-word timezone display names (e.g. `"Pacific Standard Time"`) recognized in pattern mode.
use super::tz::MULTI_WORD_TZ_ALIASES;
// Compiled LDML pattern token AST generated at schema compilation / property resolution time.
use dfdl_core::schema::semantic::{CalendarPatternToken, CompiledCalendarPattern};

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

/// Contextual calendar options supplied by [`CalendarPlan`](dfdl_core::schema::semantic::CalendarPlan).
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
    /// Two-digit years strictly below `century_start` resolve to `2000 + yy`;
    /// years `>= century_start` resolve to `1900 + yy` (with `0` mapping all years to `2000 + yy`).
    pub century_start: u8,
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
    pub trim_kind: dfdl_core::schema::types::TextTrimKind,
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
            // Two-digit years `00..=52` map to `2000..=2052`; `53..=99` map to `1953..=1999`.
            century_start: 53,
            // Default to English/root localized names.
            calendar_language: None,
            // Apply Daylight Saving Time rules when resolving named zones.
            calendar_observe_dst: true,
            // Pad-character trimming unless schema specifies `None`/`Head`/`Tail`/`Both`.
            trim_kind: dfdl_core::schema::types::TextTrimKind::PadChar,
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
fn first_day_to_iso(first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek) -> i64 {
    // Straight 1-based ISO-8601 weekday mapping (Monday = 1 .. Sunday = 7).
    match first_day_of_week {
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Monday => 1,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Tuesday => 2,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Wednesday => 3,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Thursday => 4,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Friday => 5,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Saturday => 6,
        dfdl_core::schema::types::CalendarFirstDayOfWeek::Sunday => 7,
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

/// Parses a calendar string against an uncompiled ICU/LDML pattern with default options.
///
/// Convenience test wrapper that delegates to `parse_calendar_with_pattern_opts` using
/// `CalendarParseOpts::default()`.
///
/// # Examples
/// ```text
/// parse_calendar_with_pattern("2024-02-29", "yyyy-MM-dd", Date, Strict, Sunday)
///   -> Some("2024-02-29")
/// ```
///
/// # Arguments
/// * `text` - Input calendar text to parse (must fully match `pattern` aside from lax trimming).
/// * `pattern` - Raw ICU/LDML calendar pattern string (compiled leniently).
/// * `simple_type` - Target XML Schema simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - Validation strictness (`Strict` vs `Lax`).
/// * `first_day_of_week` - Schema-configured first day of the week for `w`/`W`/`e`/`c` fields.
///
/// # Returns
/// `Some(canonical_iso)` when parsing and validation succeed, or `None` otherwise.
///
/// # Errors
/// Returns `None` on pattern mismatch, contradictory cross-field values under `Strict`,
/// or unconsumed trailing non-whitespace characters.
///
/// # Normative References
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
) -> Option<String> {
    // Forward to `_opts` variant with standard DFDL/ICU defaults.
    parse_calendar_with_pattern_opts(
        text,
        pattern,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts::default(),
    )
}

/// Parses a calendar string against an uncompiled ICU/LDML pattern using explicit property options.
///
/// Compiles `pattern` with `CompiledCalendarPattern::parse_lenient` (skipping schema-level
/// type validation) and forwards to `parse_calendar_with_compiled_opts`.
///
/// # Examples
/// ```text
/// parse_calendar_with_pattern_opts("24-05-01", "yy-MM-dd", Date, Strict, Monday, opts_century_53)
///   -> Some("2024-05-01")
/// ```
///
/// # Arguments
/// * `text` - Input calendar text slice.
/// * `pattern` - Raw ICU/LDML pattern string.
/// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - `Strict` or `Lax` calendar validation policy.
/// * `first_day_of_week` - First day of the week used for week/day-of-week computations.
/// * `opts` - Additional DFDL calendar options (`century_start`, `default_tz`, locale, etc.).
///
/// # Returns
/// `Some(canonical_iso)` on match and validation success, or `None` on failure.
///
/// # Edge Cases
/// Because `CompiledCalendarPattern::parse_lenient` is used, this test helper intentionally skips
/// schema-level field-type validation (for example matching time fields on a `Date` pattern).
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
#[cfg(test)]
pub(crate) fn parse_calendar_with_pattern_opts(
    text: &str,
    pattern: &str,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    // Lenient compilation skips schema-time `simple_type` checks so tests can exercise arbitrary tokens.
    let compiled = CompiledCalendarPattern::parse_lenient(pattern);
    parse_calendar_with_compiled_opts(
        text,
        &compiled,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

/// Parses calendar text against a pre-compiled ICU/LDML pattern using resolved DFDL options.
///
/// Executes a two-stage pipeline:
/// 1. **Token scan**: Walks `compiled.tokens` sequentially, consuming prefixes from `text`
///    and recording parsed fields (years, month/quarter, day/day-of-year/week/weekday,
///    Julian day, hour/minute/second/fraction/ms-in-day, era, AM/PM, and timezone token).
///    Numeric fields use lookahead (`next_digit`) to bound digit consumption only when the
///    immediately following pattern token is also numeric (enabling abutted formats such as
///    `yyyyMMdd`).
/// 2. **Field reconciliation & formatting**: Resolves era (`G`) and 2-digit century pivot,
///    validates or synthesizes civil `(year, month, day)` from Julian day (`g`), day-of-year
///    (`D`), week-of-year (`w`), week-of-month (`W`), ordinal weekday-in-month (`F`), or
///    weekday (`E`/`e`/`c`), folds AM/PM (`a`) and milliseconds-in-day (`A`), applies `Lax`
///    overflow rollover or `Strict` bounds/consistency checks, resolves time zones (including
///    DST rules on the final civil timestamp), and formats the canonical XML Schema output.
///
/// # Field Reconciliation Order
/// ```text
/// G + y/Y/u/r  -->  y (proleptic year; default 1970)
/// g            -->  (y, month, day) via ICU Julian Day offset 1,721,426
/// D / w / W / F / E|e|c  -->  synthesizes missing day (and month/year)
/// Q|q          -->  validates month or synthesizes quarter start month (1,4,7,10)
/// a + H|h|K|k  -->  resolves 12-hour vs 24-hour clock into 0..=23+
/// A            -->  decomposes ms-in-day into HMS + ms (cross-checked in Strict)
/// Lax / Strict -->  carries overflow or rejects out-of-range / inconsistent fields
/// tz / default_tz  -->  resolves final civil instant offset (with DST & gap check)
/// ```
///
/// # Edge Cases & ICU/Daffodil Parity Notes
/// * Token order independence: fields like `'D'`, `'Q'`, `'a'`, and timezones may appear before
///   or after year/month/date tokens, so leap-year bounds, quarter agreement, and DST offsets
///   are deferred until Stage 2 after all tokens are scanned.
/// * Hour `'k'` (`1..=24`) maps `24 -> 0` on the same date, whereas `'h'` (`1..=12`) without `'a'`
///   defaults `12 -> 0` (midnight AM) per ICU4J `SimpleDateFormat`.
/// * Week numbering uses locale/schema `dfdl:calendarFirstDayOfWeek` and
///   `dfdl:calendarDaysInFirstWeek` so boundary dates near Jan 1 / Dec 31 may belong to
///   week-year `Y - 1` or `Y + 1`.
///
/// # Examples
/// ```text
/// pattern="yyyyMMdd"           input="20240229"      -> Some("2024-02-29")
/// pattern="G y-MM-dd"          input="BC 2013-03-01" -> Some("-2012-03-01")
/// pattern="yyyy-MM-dd hh:mm a" input="2024-06-01 12:30 PM" -> Some("2024-06-01T12:30:00")
/// ```
///
/// # Arguments
/// * `text` - Input text slice (already pad-trimmed by the caller when applicable).
/// * `compiled` - Pre-compiled `CompiledCalendarPattern` token sequence.
/// * `simple_type` - Target DFDL simple type (`Date`, `DateTime`, or `Time`).
/// * `check_policy` - `Strict` (reject invalid/contradictory fields) or `Lax` (roll over).
/// * `first_day_of_week` - Schema `dfdl:calendarFirstDayOfWeek` for week numbering and `e`/`c`.
/// * `opts` - Resolved `CalendarParseOpts` (default TZ, first-week threshold, century pivot,
///   language tag, DST flag, and trim kind).
///
/// # Returns
/// `Some(canonical_iso_string)` matching `xs:date`, `xs:dateTime`, or `xs:time`, or `None` if
/// any token fails to match, trailing unconsumed non-whitespace characters remain (or any
/// trailing characters remain when `strict_no_trim` is active), or validation/overflow fails.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)
pub(crate) fn parse_calendar_with_compiled_opts(
    mut text: &str,
    compiled: &CompiledCalendarPattern,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> Option<String> {
    // Date-related field accumulators populated during the token scan.
    // Calendar year from `'y'` or `'r'`, adjusted by `century_start` when 2-digit and by era `G`.
    let mut year: Option<i32> = None;
    // Extended proleptic year from `'u'` (already signed astronomically; not flipped by `is_bc`).
    let mut ext_year: Option<i32> = None;
    // Week-based year from `'Y'` (ISO/locale week-numbering year, may differ from `year` near Jan 1).
    let mut week_year: Option<i32> = None;
    // 1-based month (`1..=12` in Strict; may exceed 12 in Lax before normalization).
    let mut month: Option<u32> = None;
    // 1-based calendar quarter (`1..=4` from `'Q'` or `'q'`).
    let mut quarter: Option<u32> = None;
    // 1-based day of month (`'d'`).
    let mut day: Option<u32> = None;
    // 1-based ordinal day of year (`'D'`, `1..=366`).
    let mut day_of_year: Option<u32> = None;
    // 1-based week of year (`'w'`, `1..=53`).
    let mut week_of_year: Option<u32> = None;
    // Week of month (`'W'`, `0..=6`).
    let mut week_of_month: Option<u32> = None;
    // 1-based occurrence of weekday within the month (`'F'`, e.g., `2` for 2nd Monday).
    let mut dow_in_month: Option<u32> = None;
    // Normalized 1-based ISO-8601 target weekday (`1` = Monday .. `7` = Sunday) from `'E'`/`'e'`/`'c'`.
    let mut target_dow: Option<u32> = None;
    // Modified Julian Day count from `'g'` (epoch offset `1_721_426` relative to `0001-01-01`).
    let mut julian_day: Option<i64> = None;
    // Time-of-day field accumulators (`hour_kind` tracks `'H'|'h'|'K'|'k'` for AM/PM rules).
    let mut hour: Option<u32> = None;
    // Distinguishes 24h (`H`/`k`) vs 12h (`h`/`K`) clock semantics during Stage 2 AM/PM resolution.
    let mut hour_kind: Option<char> = None;
    // Minute (`'m'`) and whole second (`'s'`) accumulators; Lax mode carries values `>= 60`.
    let mut minute: Option<u32> = None;
    let mut second: Option<u32> = None;
    // Milliseconds elapsed since midnight (`'A'`, `0..=86_399_999` in Strict mode).
    let mut ms_in_day: Option<u32> = None;
    // Canonical fractional seconds suffix (e.g. `".123000"`) formatted for XML Schema output.
    let mut frac_str = String::new();
    // Tracks whether an explicit `'S'` token was seen so `'A'` knows whether to synthesize or cross-check ms.
    let mut has_frac_sec = false;
    // Day-period (`a`) and era (`G`) state flags.
    let mut has_ampm = false;
    let mut is_pm = false;
    // True when `'a'` appeared after the most recent hour token (ICU4J overrides `'H'` with 0/12).
    let mut ampm_after_hour = false;
    // True when `'G'` matched a BC/BCE designator.
    let mut is_bc = false;
    let mut has_era_token = false;
    // Timezone suffix buffer (`tz_raw_token` keeps original slice for DST re-evaluation).
    let mut tz_str = String::new();
    let mut tz_raw_token: Option<&str> = None;
    // Strict + `TextTrimKind::None` forbids consuming extra trailing/leading whitespace.
    let strict_no_trim = check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == dfdl_core::schema::types::TextTrimKind::None;
    // BCP-47 locale tag passed to localized month/weekday/era/day-period tables.
    let target_locale = opts.calendar_language;

    // Token sequence and era-presence metadata computed when compiling the pattern.
    let tokens = compiled.tokens.as_slice();
    let pattern_has_era = compiled.has_era;

    // Stage 1: Consume `text` sequentially against each compiled LDML pattern token.
    for (tok_idx, tok) in tokens.iter().enumerate() {
        // Look ahead one token to decide whether numeric parsing must stop at `count` digits
        // so abutted numeric tokens (e.g. `yyyyMMddHHmmss`) do not greedily swallow neighbors.
        let next_tok = tokens.get(tok_idx.saturating_add(1));
        let next_digit = next_tok.is_some_and(CalendarPatternToken::is_numeric_field);
        match tok {
            CalendarPatternToken::QuotedLiteral(lit) => {
                // Single-quoted literal sequences (even spaces) must match byte-for-byte.
                text = text.strip_prefix(lit.as_str())?;
            }
            CalendarPatternToken::LiteralChar(ch) => {
                // Unquoted literal characters match literally; in Lax mode, whitespace literals
                // also tolerate zero or more whitespace characters (`trim_start`).
                if let Some(stripped) = text.strip_prefix(*ch) {
                    // Exact single-character literal match.
                    text = stripped;
                } else if ch.is_whitespace() && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax {
                    // Lax mode collapses extra or missing whitespace around whitespace pattern literals.
                    text = text.trim_start();
                } else {
                    // Non-matching literal aborts pattern match immediately.
                    return None;
                }
            }
            CalendarPatternToken::Field { ch: 'g', count } => {
                // Modified Julian Day (`g`): accepts optional leading '-' for pre-epoch dates
                // (4713 BC and earlier), capped at `count` if abutted or 10 digits if separated.
                let sign_len = if text.starts_with('-') { 1usize } else { 0usize };
                let after_sign = text.get(sign_len..).unwrap_or("");
                let max_digits = if next_digit { *count } else { 10 };
                // Count consecutive ASCII digits up to the abutted/unabutted cap.
                let digit_len = after_sign
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Modified Julian Day (`g`): supports optional `'-'` sign; up to `count` digits when abutted.
                if digit_len == 0 {
                    // Fail cleanly on missing digits or a lone `'-'` sign.
                    return None;
                }
                // Split signed integer slice safely on UTF-8 boundary and parse as `i64`.
                let (part, rest) = text.split_at_checked(sign_len.saturating_add(digit_len))?;
                let jd: i64 = part.parse().ok()?;
                julian_day = Some(jd);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: p_ch @ ('w' | 'W' | 'F'),
                count,
            } => {
                // Week-of-year (`w`), week-of-month (`W`), or day-of-week-in-month (`F`).
                // Bound digit scan by `count` only if the next token is numeric
                // so separated widths like `w` can parse both 1-digit (`"5"`) and 2-digit (`"52"`) weeks.
                let max_digits = if next_digit {
                    // Abutted numeric field: cap at exact pattern width `count`.
                    *count
                } else if *count <= 2 {
                    // Non-abutted 1- or 2-letter field allows up to 2 digits (e.g. `1..=53`).
                    2
                } else {
                    // Wider patterns (`www`+) allow up to 4 zero-padded digits.
                    4
                };
                // Extract greedy ASCII digits within `max_digits` (1 byte per ASCII digit).
                let num_len = text.chars().take(max_digits).take_while(|c| c.is_ascii_digit()).count();
                // Reject if no digits are present at the current cursor.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit prefix and parse unsigned ordinal; range check runs in Stage 2c/2f.
                let (part, rest) = text.split_at_checked(num_len)?;
                let val: u32 = part.parse().ok()?;
                // Route parsed integer to the matching week/ordinal accumulator.
                match *p_ch {
                    'w' => week_of_year = Some(val),
                    'W' => week_of_month = Some(val),
                    'F' => dow_in_month = Some(val),
                    _ => {}
                }
                // Advance remaining input slice past the consumed digits.
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'e' | 'c',
                count,
            } => {
                // Local (`e`) or stand-alone (`c`) day-of-week: text names for width >= 3,
                // or 1-based numeric index relative to `first_day_of_week` for width 1..=2.
                if *count >= 3 {
                    // Textual weekday name returns ISO weekday `1..=7` directly regardless of `first_day_of_week`.
                    let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                    target_dow = Some(dow);
                    // Advance cursor by matched UTF-8 byte length (`dow_len`).
                    let (_, rest) = text.split_at_checked(dow_len)?;
                    text = rest;
                } else {
                    // Numeric local weekday (`1` = `first_day_of_week`, ..., `7`).
                    // Unabutted parses up to 2 digits so `Lax` can tolerate zero-padded `"01"`.
                    let max_digits = if next_digit { *count } else { 2 };
                    let num_len = text.chars().take(max_digits).take_while(|c| c.is_ascii_digit()).count();
                    // Fail when no leading ASCII digits exist for the numeric weekday field.
                    if num_len == 0 {
                        return None;
                    }
                    // Slice and parse the raw 1-based local weekday index.
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let dow_raw = part.parse::<u32>().ok()?;
                    // Strict mode forbids local weekday numbers outside `[1..=7]`.
                    if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                        && !(1..=7).contains(&dow_raw)
                    {
                        return None;
                    }
                    // Rotate 1-based local weekday into 1-based ISO weekday (`1` = Monday .. `7` = Sunday).
                    // Subtracting 1 from both `fdow_iso` and `dow_raw` yields 0-based weekday offsets before `% 7`.
                    // Example: if `first_day_of_week` is Sunday (7) and `dow_raw` is 1 -> `(6 + 0) % 7 + 1 = 7`.
                    let fdow_iso = first_day_to_iso(first_day_of_week);
                    let mapped = fdow_iso
                        .saturating_sub(1)
                        .saturating_add(i64::from(dow_raw))
                        .saturating_sub(1)
                        .rem_euclid(7)
                        .saturating_add(1);
                    target_dow = Some(mapped as u32);
                    // Advance input cursor past consumed weekday digits.
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: y_char @ ('y' | 'Y' | 'u' | 'r'),
                count,
            } => {
                // Calendar year (`y`), week-based year (`Y`), extended proleptic year (`u`),
                // or related Gregorian year (`r`).
                // Negative `y`/`Y`/`r` years are disabled when an era (`G`) token is present or width is 2-digit
                // (so `-` in `yy-MM-dd` is never misread as a negative year); `'u'` allows `+` or `-` unconditionally.
                let allow_neg_y = !pattern_has_era && *count != 2 && text.starts_with('-');
                let sign_len = if (*y_char == 'u' && (text.starts_with('-') || text.starts_with('+')))
                    || allow_neg_y
                {
                    // Consume leading sign character before scanning digits.
                    1usize
                } else {
                    0usize
                };
                let after_sign = text.get(sign_len..).unwrap_or("");
                // Two-digit non-`'u'` year fields consume strictly 2 digits for century pivoting.
                // Abutted fields consume exactly `count` digits (e.g. `yyyyMMdd` takes 4); unabutted consumes all digits.
                let digit_len = if *y_char != 'u' && *count == 2 {
                    // Fixed 2-digit capture for century-pivoted `yy`/`YY`/`rr`.
                    2
                } else if next_digit {
                    // Abutted year field stops at exact token width `count`.
                    *count
                } else {
                    // Unabutted year field consumes all contiguous ASCII digits (handles `0001..=9999+`).
                    after_sign.chars().take_while(|c| c.is_ascii_digit()).count()
                };
                // Verify all `digit_len` bytes exist and are ASCII digits before slicing
                // (prevents partial fixed-width match on short strings like `"20"` for `"yyyyMM"`).
                if digit_len == 0
                    || !after_sign
                        .get(..digit_len)
                        .is_some_and(|d| d.len() == digit_len && d.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
                }
                // Consume sign + digits and parse signed `i32` year value.
                let num_len = sign_len.saturating_add(digit_len);
                let (part, rest) = text.split_at_checked(num_len)?;
                let y_val: i32 = part.parse().ok()?;
                text = rest;
                // Resolve 2-digit years via `dfdl:calendarCenturyStart` (`[0..=99]`).
                // Years strictly below `century_start` (or all years when `century_start == 0`) land in 20xx.
                let resolved_y = if *y_char != 'u' && *count == 2 {
                    let cs = i32::from(opts.century_start);
                    if cs == 0 || y_val < cs {
                        // Below pivot -> `2000..=2099`.
                        2000i32.saturating_add(y_val)
                    } else {
                        // At or above pivot -> `1900..=1999`.
                        1900i32.saturating_add(y_val)
                    }
                } else {
                    // Full-width or extended year keeps its parsed numeric value.
                    y_val
                };
                // Store into the distinct accumulator so `Y` and `u` can be cross-checked against `y`/`G` in Stage 2a.
                // Note: `'u'` skips century pivoting even at width 2 (`uu`) because extended proleptic years
                // always represent full astronomical years (e.g. `"05"` -> year `0005`, not `2005`).
                if *y_char == 'Y' {
                    week_year = Some(resolved_y);
                } else if *y_char == 'u' {
                    ext_year = Some(resolved_y);
                } else {
                    year = Some(resolved_y);
                }
            }
            CalendarPatternToken::Field { ch: 'D', count } => {
                // Day of year (`D`, `1..=366`): allow at least 3 digits when not abutted.
                // Exact 365 vs 366 leap-year check waits until Stage 2 because `y` may follow `D`.
                let max_digits = if next_digit { *count } else { (*count).max(3) };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one digit for day-of-year.
                if num_len == 0 {
                    return None;
                }
                let (part, rest) = text.split_at_checked(num_len)?;
                let doy: u32 = part.parse().ok()?;
                // Pre-check `[1..=366]` in Strict mode; exact leap-year 365 vs 366 check runs in Stage 2.
                if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                    && !(1..=366).contains(&doy)
                {
                    return None;
                }
                day_of_year = Some(doy);
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: 'Q' | 'q',
                count,
            } => {
                // Quarter of year (`Q` format / `q` stand-alone):
                // width >= 4 matches wide phrase ("1st quarter"), width == 3 matches "Q1".."Q4"
                // (case-insensitive in Lax), width 1..=2 parses numeric quarter.
                if *count >= 4 {
                    // Wide ordinal English quarter phrase (e.g., `"2nd quarter"`); returns consumed byte length.
                    let (q_val, q_len) = match_quarter_wide(text)?;
                    quarter = Some(q_val);
                    text = text.get(q_len..).unwrap_or("");
                } else if *count == 3 {
                    // Abbreviated `"Q1"`..`"Q4"` (2 ASCII bytes); Lax mode also accepts lowercase `'q'`.
                    let q_tok = text.get(..2)?;
                    let q_bytes = q_tok.as_bytes();
                    let q_first = q_bytes.first().copied()?;
                    let q_second = q_bytes.get(1).copied()?;
                    // Enforce uppercase `'Q'` under Strict policy; permit `'q'` in Lax.
                    let valid_q = if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
                        q_first == b'Q'
                    } else {
                        q_first == b'Q' || q_first == b'q'
                    };
                    // Quarter digit must lie in ASCII `'1'..='4'`.
                    if !valid_q || !(b'1'..=b'4').contains(&q_second) {
                        return None;
                    }
                    // Convert ASCII digit byte to numeric `1..=4` and advance 2 bytes past `Q<d>`.
                    quarter = Some(u32::from(q_second.saturating_sub(b'0')));
                    text = text.get(2..).unwrap_or("");
                } else {
                    // Numeric quarter (`1..=4` validated in Stage 2a regardless of strict/lax).
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
                    // Count up to `max_digits` leading ASCII digits (1 byte per ASCII digit).
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    if num_len == 0 {
                        // Missing numeric quarter digits aborts pattern match.
                        return None;
                    }
                    // Parse numeric quarter digit(s) and defer `[1..=4]` validation to Stage 2a.
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let q_val: u32 = part.parse().ok()?;
                    quarter = Some(q_val);
                    text = rest;
                }
            }
            CalendarPatternToken::Field {
                ch: 'M' | 'L',
                count,
            } => {
                // Month (`M` format / `L` stand-alone): localized month name for width >= 3,
                // or 1..=2+ digit month number otherwise.
                if *count >= 3 {
                    // Match abbreviated (`MMM`), wide (`MMMM`), or narrow (`MMMMM`) month name.
                    // `m_len` is measured in UTF-8 bytes so multi-byte locale names slice safely via `split_at_checked`.
                    let (m_val, m_len) = match_month_name(text, target_locale, *count)?;
                    month = Some(m_val as u32);
                    // Advance slice past the matched localized month name.
                    let (_, rest) = text.split_at_checked(m_len)?;
                    text = rest;
                } else {
                    // Numeric month (`M` or `MM`); range `[1..=12]` vs rollover is checked in Stage 2e.
                    let max_digits = if next_digit { *count } else { (*count).max(2) };
                    // Count up to `max_digits` leading ASCII digits (1 ASCII byte each).
                    let num_len = text
                        .chars()
                        .take(max_digits)
                        .take_while(|c| c.is_ascii_digit())
                        .count();
                    // Fail immediately if no numeric month digits exist at cursor.
                    if num_len == 0 {
                        return None;
                    }
                    // Split consumed month digits and parse `u32` (preserving `> 12` for Lax carry).
                    let (part, rest) = text.split_at_checked(num_len)?;
                    let m_val: u32 = part.parse().ok()?;
                    month = Some(m_val);
                    text = rest;
                }
            }
            CalendarPatternToken::Field { ch: 'd', count } => {
                // Day of month (`d`): exact `count` if abutted, else up to `max(2, count)` digits.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for day of month.
                if num_len == 0 {
                    return None;
                }
                // Parse integer day; actual month-length check or Lax carry happens in Stage 2e
                // because `M`/`y` may follow `'d'` (e.g. `"dd-MM-yyyy"`).
                let (part, rest) = text.split_at_checked(num_len)?;
                let d_val: u32 = part.parse().ok()?;
                day = Some(d_val);
                // Advance cursor past consumed day digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'E', count } => {
                // Day-of-week name (`E`, `EEE`, `EEEE`, `EEEEE`): always matched via locale table.
                // Returns 1-based ISO weekday (`1` = Monday .. `7` = Sunday) plus consumed UTF-8 byte length;
                // unlike `'e'`/`'c'`, `'E'` always yields ISO weekday numbers independent of `first_day_of_week`.
                let (dow, dow_len) = match_weekday_name(text, target_locale, *count)?;
                target_dow = Some(dow);
                // Advance cursor past the matched weekday name.
                let (_, rest) = text.split_at_checked(dow_len)?;
                text = rest;
            }
            CalendarPatternToken::Field {
                ch: hour_char @ ('H' | 'h' | 'K' | 'k'),
                count,
            } => {
                // Hour-of-day variants: `H` (0..=23), `k` (1..=24, 24->0), `K` (0..=11), `h` (1..=12).
                // When not abutted, cap scan at `max(2, count)` so multi-digit Lax rollover (e.g. `H=25`) still parses.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Scan up to `max_digits` leading ASCII digits for the hour field.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for the hour field.
                if num_len == 0 {
                    return None;
                }
                // Parse raw hour digits before clock-specific range validation.
                let (part, rest) = text.split_at_checked(num_len)?;
                let h_val: u32 = part.parse().ok()?;
                // Record clock kind and reset `ampm_after_hour` until an `'a'` field follows this hour token.
                hour_kind = Some(*hour_char);
                ampm_after_hour = false;
                // Apply per-clock-type hour range validation (deferred rollover happens in Stage 2e for Lax).
                match *hour_char {
                    'H' => {
                        // 24-hour clock `0..=23`; Strict rejects `>= 24` up front, Lax defers rollover to Stage 2e.
                        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && h_val > 23 {
                            // Reject out-of-range hour in Strict mode (`24` requires `'k'` or Lax mode).
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'k' => {
                        // 1-based 24-hour clock `1..=24`: ICU accepts `0..=24` in Strict and maps `24` to `00` same day.
                        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && !(0..=24).contains(&h_val) {
                            // Outside `0..=24` range for 1-based 24-hour `'k'` field.
                            return None;
                        }
                        hour = Some(if h_val == 24 { 0 } else { h_val });
                    }
                    'K' => {
                        // 0-based 12-hour clock `0..=11` (shifted `+12` for PM in Stage 2).
                        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && h_val > 11 {
                            // Strict `'K'` forbids `>= 12` (noon/midnight wrap to `0..=11`).
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    'h' => {
                        // 1-based 12-hour clock `1..=12` (`12` maps to `00` AM or `12` PM in Stage 2).
                        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && !(1..=12).contains(&h_val) {
                            // Strict `'h'` forbids `0` or `>= 13`.
                            return None;
                        }
                        hour = Some(h_val);
                    }
                    // Unreachable because outer match arm binds `H | h | K | k`.
                    _ => {}
                }
                // Advance cursor past consumed hour digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'm', count } => {
                // Minute of hour (`m`): exact `count` digits when abutted by another numeric field,
                // otherwise up to `max(2, count)` digits; range check (`<= 59`) vs Lax carry runs in Stage 2e.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Count leading ASCII digit bytes (1 byte == 1 char) within `max_digits`.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for minutes.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit slice safely on UTF-8 boundary (`split_at_checked`).
                let (part, rest) = text.split_at_checked(num_len)?;
                // Parse raw unsigned minute integer; `> 59` carries into hours in Lax or fails in Strict.
                let m_val: u32 = part.parse().ok()?;
                minute = Some(m_val);
                // Advance cursor past consumed minute digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 's', count } => {
                // Second of minute (`s`): exact `count` digits if abutted, else up to `max(2, count)`;
                // bounds check (`<= 59`) or Lax rollover into minutes happens in Stage 2e.
                let max_digits = if next_digit { *count } else { (*count).max(2) };
                // Count leading ASCII digit bytes within `max_digits`.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for whole seconds.
                if num_len == 0 {
                    return None;
                }
                // Split matched digit slice safely on UTF-8 boundary.
                let (part, rest) = text.split_at_checked(num_len)?;
                // Parse raw whole-second integer; `>= 60` carries forward in Lax or fails in Strict.
                let s_val: u32 = part.parse().ok()?;
                second = Some(s_val);
                // Advance cursor past consumed second digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'a', .. } => {
                // Day period (`a`, AM/PM): record presence and whether `'a'` came after the last hour token
                // (required for ICU `H` + trailing `'a'` override semantics in Stage 2).
                has_ampm = true;
                ampm_after_hour = hour.is_some();
                // Match localized AM/PM marker against `target_locale` and advance by `dp_len` UTF-8 bytes.
                let (dp_len, pm) = match_day_period(text, target_locale)?;
                is_pm = pm;
                text = text.get(dp_len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'G', count } => {
                // Era designator (`G`, `GG`..`GGGG`, e.g. `"BC"`/`"AD"` or `"Before Christ"`):
                // deferred `is_bc` flag flips `y` / `Y` in Stage 2a regardless of token ordering.
                let (len, era_bc) = match_era_name(text, target_locale, *count)?;
                has_era_token = true;
                is_bc = era_bc;
                // Advance cursor past matched era designator (`len` bytes).
                text = text.get(len..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch: 'A', count } => {
                // Milliseconds in day (`A`): at most 8 digits (`86_399_999` fits in 8 digits);
                // uses `count.min(8)` when abutted, else allows up to 8 digits for variable-width numbers.
                let max_digits = if next_digit { (*count).min(8) } else { 8 };
                // Scan up to `max_digits` leading ASCII digits for ms-in-day.
                let num_len = text
                    .chars()
                    .take(max_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                // Require at least one ASCII digit for milliseconds-in-day.
                if num_len == 0 {
                    return None;
                }
                // Parse integer ms count; Stage 2d decomposes into HMS+ms and checks consistency.
                let (part, rest) = text.split_at_checked(num_len)?;
                let a_val: u32 = part.parse().ok()?;
                ms_in_day = Some(a_val);
                // Advance cursor past consumed millisecond digits.
                text = rest;
            }
            CalendarPatternToken::Field { ch: 'S', count } => {
                // Fractional seconds (`S`): consume up to 9 digits when not abutted,
                // truncate/right-pad to 3 millisecond digits, and emit `.mmm000` when non-zero.
                let max_frac_digits = if next_digit { (*count).min(9) } else { 9 };
                // Consume fractional second digits (up to 9) using ICU4J millisecond formatting (`ms + "000"`).
                let frac_digits = text
                    .chars()
                    .take(max_frac_digits)
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if frac_digits > 0 {
                    // Split matched fractional digit prefix cleanly on char boundary.
                    let (part, rest) = text.split_at_checked(frac_digits)?;
                    // Truncate sub-millisecond digits past 3 chars per ICU4J millisecond storage model.
                    let mut ms_buf = String::with_capacity(3);
                    for c in part.chars().take(3) {
                        ms_buf.push(c);
                    }
                    // Right-pad short fractions (e.g. `.5` -> `500`, `.12` -> `120`) to 3 millisecond digits.
                    while ms_buf.len() < 3 {
                        ms_buf.push('0');
                    }
                    // Mark `has_frac_sec` even if `ms_buf == "000"` so Stage 2d can validate `'A'` ms parity.
                    has_frac_sec = true;
                    // Canonical XML Schema omits all-zero fractional seconds; non-zero emits 6-digit microsecond tail.
                    if ms_buf != "000" {
                        frac_str = alloc::format!(".{}000", ms_buf);
                    }
                    text = rest;
                } else {
                    // Explicit `'S'` field requires at least one ASCII fraction digit.
                    return None;
                }
            }
            CalendarPatternToken::Field {
                ch: tz_ch @ ('z' | 'Z' | 'v' | 'V' | 'X' | 'x' | 'O'),
                count: tz_count,
            } => {
                // Timezone pattern field (`z`/`Z`/`v`/`V`/`X`/`x`/`O`): extract prefix token
                // and preserve the raw trimmed token so DST-aware offset lookup can run later
                // using the fully resolved civil date/time (e.g. if date/hour appear after TZ in the pattern).
                let (norm_tz, consumed) = consume_calendar_tz_prefix(
                    text,
                    next_tok.is_none(),
                    check_policy,
                    *tz_ch,
                    *tz_count,
                    !strict_no_trim,
                )?;
                // Preserve trimmed raw token for Stage 2g DST-aware re-normalization.
                tz_raw_token = text.get(..consumed).map(str::trim);
                tz_str = norm_tz;
                // Advance remaining input slice past the consumed timezone token.
                text = text.get(consumed..).unwrap_or("");
            }
            CalendarPatternToken::Field { ch, count } => {
                // Any unrecognized pattern letter (such as whitespace inside a `Field` token or custom marker)
                // acts as a literal character repeated `count` times.
                for _ in 0..*count {
                    if let Some(stripped) = text.strip_prefix(*ch) {
                        // Exact character match for one repetition of `*ch`.
                        text = stripped;
                    } else if ch.is_whitespace()
                        && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax
                    {
                        // Collapse optional or repeated whitespace literals in Lax mode.
                        text = text.trim_start();
                    } else {
                        // Missing non-whitespace literal character fails the pattern match.
                        return None;
                    }
                }
            }
        }
    }

    // Stage 2a: Reconcile era (`G`), calendar year (`y`), week-year (`Y`), and extended year (`u`).
    // Tracks whether an explicit calendar/extended year (`y`, `r`, or `u`) was parsed,
    // distinguishing it from week-year (`Y`) or omitted default `1970`.
    let parsed_year_explicit = year.is_some() || ext_year.is_some();
    // In Strict mode, era-based years (`y`, `Y`) must be strictly positive (`>= 1`) because
    // zero or negative values contradict having an explicit `AD`/`BC` era marker.
    if has_era_token
        && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
        && (year.is_some_and(|yv| yv <= 0) || week_year.is_some_and(|wy| wy <= 0))
    {
        // Years 0 and negative values cannot coexist with an explicit AD/BC era token in Strict mode.
        return None;
    }
    // Convert BC era years into proleptic astronomical years: 1 BC -> 0, 2 BC -> -1.
    // Historical BC numbering has no year 0, whereas proleptic ISO counts 1 BC as year 0000;
    // `checked_sub` prevents signed underflow on pathological inputs near `i32::MIN`.
    let era_year = match year {
        Some(yv) if is_bc => Some(1i32.checked_sub(yv)?),
        other => other,
    };
    // Apply the identical BC conversion to `week_year` when `Y` and `G` coexist.
    week_year = match week_year {
        Some(wy) if is_bc => Some(1i32.checked_sub(wy)?),
        other => other,
    };
    // Cross-check extended proleptic year (`u`) against era (`G`) and era-adjusted `year` in Strict mode.
    if let Some(uv) = ext_year {
        // Under BC, proleptic year `'u'` must be `<= 0` (0 = 1 BC); under AD/CE, `uv >= 1`.
        if has_era_token
            && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
            && ((is_bc && uv > 0) || (!is_bc && uv <= 0))
        {
            // Reject sign/era contradiction between `'G'` and `'u'`.
            return None;
        }
        // Reject conflicting `y` and `u` values (e.g., `"2020 2021"` with `"y u"`).
        if let Some(ey) = era_year {
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && ey != uv {
                // Reject mismatch between era-adjusted `y` and astronomical `u`.
                return None;
            }
        }
    }
    // Year resolution precedence: extended `'u'` > era-adjusted `'y'`/`'r'` > week-year `'Y'` > default `1970`.
    let mut y = ext_year.or(era_year).or(week_year).unwrap_or(1970);

    // Validate quarter bounds `[1..=4]` and preliminary consistency if `month` is already known
    // (a second check after Stage 2c catches months synthesized from `g`/`D`/`w`/`W`).
    if let Some(q) = quarter {
        // Both Strict and Lax require quarter numbers in `1..=4`.
        if !(1..=4).contains(&q) {
            return None;
        }
        if let Some(pm) = month {
            // Map 1-based month `[1..=12]` to quarter `((m - 1) / 3) + 1`.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && (1..=12).contains(&pm)
                && pm.saturating_sub(1).checked_div(3).unwrap_or(0).saturating_add(1) != q
            {
                // Explicit month falls outside the parsed quarter.
                return None;
            }
        }
    }

    // Stage 2b: Convert Modified Julian Day (`g`) into proleptic `(year, month, day)`.
    // Epoch day 0 in `days_to_ymd` is `0001-01-01`, which corresponds to ICU Julian Day 1,721,426.
    if let Some(jd) = julian_day {
        // Julian Day 1,721,426 == proleptic Gregorian 0001-01-01 (epoch day 0 in `iso_calendar`).
        const ICU_JULIAN_DAY_OFFSET: i64 = 1_721_426;
        // Shift ICU Julian Day into zero-based `iso_calendar` epoch days (`checked_sub` prevents overflow).
        let jd_days = jd.checked_sub(ICU_JULIAN_DAY_OFFSET)?;
        let (jy, jm, jday) = days_to_ymd(jd_days);
        // Narrow resolved 64-bit proleptic year into `i32` (returns `None` on overflow).
        let jy_i32 = i32::try_from(jy).ok()?;
        // Reject conflicts against explicit year/month/day in Strict; fill missing fields otherwise.
        if parsed_year_explicit {
            // Explicit `y`/`u` must agree with Julian-derived year under Strict policy.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && y != jy_i32 {
                return None;
            }
        } else {
            // Adopt Julian-derived year when no explicit year token was parsed (overrides `1970` default).
            y = jy_i32;
        }
        // Store into `month` and `day` accumulators, rejecting Strict contradictions.
        if let Some(pm) = month {
            // Explicit `M`/`L` must agree with Julian-derived month under Strict policy.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && pm != jm as u32 {
                return None;
            }
        } else {
            // Adopt Julian-derived month when omitted from pattern.
            month = Some(jm as u32);
        }
        if let Some(pd) = day {
            // Explicit `d` must agree with Julian-derived day under Strict policy.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && pd != jday as u32 {
                return None;
            }
        } else {
            // Adopt Julian-derived day-of-month when omitted from pattern.
            day = Some(jday as u32);
        }
    }

    // Week numbering helper bounds: `first_day_of_week` rotates week starts, `days_in_first_week` anchors week 1.
    // Precompute ISO weekday parameters for week-of-year, week-of-month, and ordinal weekday math.
    let fdow_iso = first_day_to_iso(first_day_of_week);
    // Target weekday defaults to `fdow_iso` when no weekday token (`E`/`e`/`c`) was parsed.
    let tdow_iso = i64::from(target_dow.unwrap_or(fdow_iso as u32));
    // Clamp `dfdl:calendarDaysInFirstWeek` into `[1..=7]` so week-1 offset math never panics or underflows.
    let days_first_wk = i64::from(opts.days_in_first_week.clamp(1, 7));

    // In Strict mode, verify explicit `(month, day)` agrees with an explicit day-of-year (`D`).
    // Must check `(m_chk, pd)` civil validity *before* calling `checked_ymd_to_days`, because
    // otherwise invalid dates like `2024-02-30` would fold silently onto `D=61` (`2024-03-01`).
    if let (Some(pd), Some(doy)) = (day, day_of_year) {
        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
            // Bound `doy` against 365 (common year) or 366 (leap year).
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if !(1..=max_doy).contains(&doy) {
                return None;
            }
            // Validate `(m_chk, pd)` before converting to epoch days so invalid dates fail cleanly.
            let m_chk = month.unwrap_or(1);
            if !(1..=12).contains(&m_chk)
                || !(1..=days_in_month(i64::from(y), m_chk as usize)).contains(&i64::from(pd))
            {
                return None;
            }
            // Compute actual 1-based ordinal day in `y` (`md_days - jan1_days + 1`) and reject mismatches.
            let md_days = checked_ymd_to_days(i64::from(y), m_chk as usize, i64::from(pd))?;
            let jan1_days = checked_ymd_to_days(i64::from(y), 1, 1)?;
            let actual_doy = md_days.saturating_sub(jan1_days).saturating_add(1);
            if actual_doy != i64::from(doy) {
                // Explicit month/day disagrees with the supplied day-of-year (e.g. `2024-02-01` vs `D=1`).
                return None;
            }
        }
    }

    // Stage 2c: Synthesize missing `day` (and possibly `month`/`year`) from secondary date fields
    // in precedence order: `day_of_year` (`D`) -> `week_of_year` (`w`) -> `week_of_month` (`W`)
    // -> `dow_in_month` (`F`) -> `target_dow` (`E`/`e`/`c`).
    // Higher-precedence fields resolve `day` directly while Strict week/ordinal checks in Stage 2f
    // ensure any co-occurring secondary fields remain consistent.
    let had_explicit_day = day.is_some();
    // Tracks when `week_of_month == 1` spilled into the end of the prior month (exempts Stage 2f re-check).
    let mut derived_from_wom_prev_month = false;
    if day.is_none() {
        if let Some(doy) = day_of_year {
            // Compute civil date by adding `doy - 1` days to Jan 1 of `y`.
            // Strict enforces `1..=365/366`; Lax passes `doy` to `checked_ymd_to_days(y, 1, doy)` to roll over years.
            let max_doy = if is_leap_year(i64::from(y)) { 366 } else { 365 };
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && !(1..=max_doy).contains(&doy)
            {
                return None;
            }
            // `checked_ymd_to_days` normalizes `day > days_in_month` across month/year boundaries.
            let total_days = checked_ymd_to_days(i64::from(y), 1, i64::from(doy))?;
            let (dy, dm, dd) = days_to_ymd(total_days);
            // In Strict mode, ensure an explicit month matches the resolved day-of-year month.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != dm as u32 {
                        return None;
                    }
                }
            }
            // Update year/month/day (in Lax mode, `doy > 365` may advance `dy` into the next year).
            y = i32::try_from(dy).ok()?;
            month = Some(dm as u32);
            day = Some(dd as u32);
        } else if let Some(wk) = week_of_year {
            // Synthesize date from week-of-year (`w`) using `first_day_of_week` and `days_in_first_week`.
            // ISO/Gregorian years have at most 53 weeks, so Strict rejects `w == 0` or `w > 53`.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && !(1..=53).contains(&wk)
            {
                return None;
            }
            // Prefer week-year (`Y`) over calendar year (`y`) when anchoring week 1,
            // since dates near Dec 31 / Jan 1 belong to `Y`'s week numbering rather than `y`'s.
            let anchor_y = week_year.unwrap_or(y);
            // Epoch day of Jan 1 in `anchor_y` (`0001-01-01` = 0 = Monday) and its 1-based ISO weekday (`1..=7`).
            let jan1 = checked_ymd_to_days(i64::from(anchor_y), 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            // Days elapsed since the most recent `first_day_of_week` on or before Jan 1 (`0..=6`).
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // The week containing Jan 1 contributes `7 - offset` days to `anchor_y`.
            // If `7 - offset >= days_first_wk`, that partial week is week 1 (`jan1 - offset`);
            // otherwise it belongs to the previous year's final week and week 1 starts `+7` days later.
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)?
            } else {
                jan1.checked_sub(offset)?.checked_add(7)?
            };
            // In Strict mode, verify week 53 actually exists in `anchor_y` (a common year can have 52 or 53).
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && wk == 53 {
                // Compute week 1 start of `anchor_y + 1`; if week 53 reaches into `next_w1_start`, reject.
                let next_jan1 = checked_ymd_to_days(i64::from(anchor_y).saturating_add(1), 1, 1)?;
                let next_dow = next_jan1.rem_euclid(7).saturating_add(1);
                let next_off = next_dow.saturating_sub(fdow_iso).rem_euclid(7);
                // Apply the identical `days_first_wk` threshold to the following year's Jan 1 week.
                let next_w1_start = if 7i64.saturating_sub(next_off) >= days_first_wk {
                    next_jan1.checked_sub(next_off)?
                } else {
                    next_jan1.checked_sub(next_off)?.checked_add(7)?
                };
                // Week 53 starts at `week1_start + 52 * 7`; if it collides with `next_w1_start`, `anchor_y` has 52 weeks.
                if week1_start.checked_add(52 * 7)? >= next_w1_start {
                    return None;
                }
            }
            // Compute day count of `target_dow` relative to `fdow_iso` in `0..=6`
            // (zero when no explicit weekday was parsed since `tdow_iso` defaulted to `fdow_iso`),
            // then cast `wk` to `i64` *before* subtracting `1` so `wk == 0` in Lax becomes `-1` week.
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            // Offset `(wk - 1)` weeks (or `-1` week when `wk == 0` in Lax mode) from `week1_start`.
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            // Convert resolved epoch day back to proleptic Gregorian `(wy, wm, wd)`.
            let (wy, wm, wd) = days_to_ymd(target_days);
            // Cross-check resolved year/month against explicit `y` and `month` in Strict mode.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
                // Reject when both `Y` and `y` were explicitly supplied and disagree with `wy`
                // (e.g. a calendar date whose week-year shifts by +-1 near Jan 1).
                if week_year.is_some() && parsed_year_explicit && i64::from(y) != wy {
                    return None;
                }
                // Reject when an explicit month `M`/`L` does not contain the synthesized week/day.
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        return None;
                    }
                }
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(wk) = week_of_month {
            // Synthesize date from week-of-month (`W`), anchored to the 1st of the target month.
            // No month can span more than 6 calendar weeks (max 31 days starting at end of a 7-day week).
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && wk > 6 {
                return None;
            }
            // Resolve base month from explicit `month`, quarter start month, or January.
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1) as usize;
            // Find the start of week 1 relative to the 1st day of `m_val`.
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // If `7 - offset >= days_first_wk`, the 1st's week qualifies as week 1 and starts at `m1 - offset`;
            // otherwise week 1 starts `+7` days later and days `[m1 .. week1_start)` form week 0.
            let week1_start = if 7i64.saturating_sub(offset) >= days_first_wk {
                m1.checked_sub(offset)?
            } else {
                m1.checked_sub(offset)?.checked_add(7)?
            };
            // Week 0 only exists in Strict mode when the 1st falls strictly after week 1's prior boundary,
            // i.e. when `week1_start > m1`.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && wk == 0
                && week1_start <= m1
            {
                return None;
            }
            // Step `(wk - 1)` weeks (widening `wk` to `i64` before subtracting `1` so week 0 shifts `-7` days)
            // plus the weekday delta inside that week (`0..=6`).
            let dow_delta = tdow_iso.saturating_sub(fdow_iso).rem_euclid(7);
            let target_days = week1_start
                .checked_add(i64::from(wk).saturating_sub(1).checked_mul(7)?)?
                .checked_add(dow_delta)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            // Week 1 starting before the 1st may spill into the preceding month when no weekday was given.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && wm != m_val {
                // Spillover is only valid for week 1 without an explicit weekday token; explicit `E`
                // combined with an out-of-month `W` indicates a mismatch.
                if target_dow.is_some() || wk != 1 {
                    return None;
                }
                // Remember that `wm` is the prior month so Stage 2f does not re-check `wom == 1` against `wm`.
                derived_from_wom_prev_month = true;
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(ordinal) = dow_in_month {
            // Synthesize date from Nth weekday in month (`F`, e.g. 2nd Tuesday -> `1 + delta + 7*(N-1)`).
            // Reject `F == 0` or `F >= 6` in Strict mode because any month (`<= 31` days) has at most 5 of each weekday.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && !(1..=5).contains(&ordinal)
            {
                return None;
            }
            // Anchor on explicit month, quarter start month, or January.
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1) as usize;
            // Compute 1-based ISO weekday of day 1 of `m_val`.
            let m1 = checked_ymd_to_days(i64::from(y), m_val, 1)?;
            let m1_dow = m1.rem_euclid(7).saturating_add(1);
            // Distance from the 1st of the month to the first `tdow_iso` (`0..=6`) yields `first_match` in `1..=7`,
            // then step `(ordinal - 1)` weeks of 7 days to locate the Nth occurrence in the month.
            let first_match = 1i64.saturating_add(tdow_iso.saturating_sub(m1_dow).rem_euclid(7));
            let day_num = first_match.saturating_add(i64::from(ordinal).saturating_sub(1).saturating_mul(7));
            // Reject 5th weekday occurrences that exceed the target month's length in Strict mode
            // (e.g. 5th Monday in a 28-day February).
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && day_num > days_in_month(i64::from(y), m_val)
            {
                return None;
            }
            // Convert `(y, m_val, day_num)` via epoch days (allows Lax overflow into next month).
            let target_days = checked_ymd_to_days(i64::from(y), m_val, day_num)?;
            let (wy, wm, wd) = days_to_ymd(target_days);
            // In Strict mode, an explicit month must match the resolved month.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
                if let Some(pm) = month {
                    if pm != wm as u32 {
                        // Explicit month contradicted computed Nth-weekday occurrence.
                        return None;
                    }
                }
            }
            // Commit synthesized civil year, month, and day.
            y = i32::try_from(wy).ok()?;
            month = Some(wm as u32);
            day = Some(wd as u32);
        } else if let Some(tdow) = target_dow {
            // When only a weekday is provided without day/week, pick its first occurrence in days `1..=7`.
            let m_val = month
                .or_else(|| quarter.map(|q| q.saturating_sub(1).saturating_mul(3).saturating_add(1)))
                .unwrap_or(1);
            // Scan the first 7 consecutive days of `m_val`; by pigeonhole principle one matches `tdow`.
            for d_cand in 1..=7 {
                let days = checked_ymd_to_days(i64::from(y), m_val as usize, i64::from(d_cand))?;
                let dow = days.rem_euclid(7).saturating_add(1);
                if dow as u32 == tdow {
                    day = Some(d_cand);
                    break;
                }
            }
        }
    }

    // Defer quarter cross-check / synthesis until after `g`/`D`/`w`/`W`/`F` have resolved `month`.
    if let Some(q) = quarter {
        if let Some(rm) = month {
            // Verify resolved month belongs to quarter `q` when Strict mode is enabled.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && (1..=12).contains(&rm)
                && rm.saturating_sub(1).checked_div(3).unwrap_or(0).saturating_add(1) != q
            {
                return None;
            }
        } else {
            // Synthesize first month of the quarter (`Q1 -> 1`, `Q2 -> 4`, `Q3 -> 7`, `Q4 -> 10`).
            month = Some(q.saturating_sub(1).saturating_mul(3).saturating_add(1));
        }
    }

    // Ensure the pattern consumed the entire input (allowing trailing whitespace unless `strict_no_trim`).
    if strict_no_trim {
        // Under Strict + `TextTrimKind::None`, even trailing whitespace is rejected.
        if !text.is_empty() {
            return None;
        }
    } else if !text.trim().is_empty() {
        // Otherwise allow trailing whitespace only, rejecting unconsumed content.
        return None;
    }

    // Resolve 12-hour vs 24-hour AM/PM fields before cross-checking against milliseconds-in-day (`A`).
    if let Some(mut hh) = hour {
        if has_ampm {
            match hour_kind {
                Some('H') => {
                    // ICU4J `SimpleDateFormat` parity: if `'a'` appeared *after* 24-hour `'H'`, `'a'`
                    // overwrites `hh` with noon (`12`) or midnight (`0`); earlier `'a'` leaves `'H'` intact.
                    if ampm_after_hour {
                        hh = if is_pm { 12 } else { 0 };
                    }
                }
                Some('K') => {
                    // `K` is 0..=11: add 12 for PM (`0 PM` -> `12`, `11 PM` -> `23`).
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                Some('h') => {
                    // `h` is 1..=12: normalize `12` to `0` first (`12 AM` -> `00`), then shift `+12` for PM (`12 PM` -> `12`).
                    if hh == 12 {
                        hh = 0;
                    }
                    if is_pm {
                        hh = hh.saturating_add(12);
                    }
                }
                _ => {
                    // Fallback (`k` or unspecified): shift hours `< 12` by `+12` when PM is set.
                    if is_pm && hh < 12 {
                        hh = hh.saturating_add(12);
                    }
                }
            }
        } else if hour_kind == Some('h') && hh == 12 {
            // Without an explicit AM/PM marker, ICU `'hh'` defaults `12` to AM (`00:xx`).
            hh = 0;
        }
        // Write back AM/PM-adjusted 24-hour value for Stage 2d/2e.
        hour = Some(hh);
    }

    // Stage 2d: Decompose milliseconds-in-day (`A`) into `(hour, minute, second, ms)` and
    // cross-check against any explicitly parsed time components in Strict mode.
    // In Lax mode, `A >= 86_400_000` produces `ah >= 24` which Stage 2e rolls forward into extra days.
    if let Some(a_ms) = ms_in_day {
        // Strict mode requires `A` to fall within a single 24-hour day (`0..=86_399_999` ms).
        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && a_ms >= 86_400_000 {
            return None;
        }
        // Decompose `a_ms` via integer division by 3,600,000 ms/hr, 60,000 ms/min, and 1,000 ms/sec.
        let ah = a_ms.checked_div(3_600_000).unwrap_or(0);
        let rem_h = a_ms.checked_rem(3_600_000).unwrap_or(0);
        let amin = rem_h.checked_div(60_000).unwrap_or(0);
        let rem_m = rem_h.checked_rem(60_000).unwrap_or(0);
        let asec = rem_m.checked_div(1_000).unwrap_or(0);
        let ams = rem_m.checked_rem(1_000).unwrap_or(0);
        // Reconcile `ah` with explicit `hour` and `is_pm` flag.
        if hour.is_none() {
            // Reject when an explicit AM/PM marker disagrees with the 24-hour half of `ah`.
            if has_ampm
                && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && (ah >= 12) != is_pm
            {
                return None;
            }
            hour = Some(ah);
        } else if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && hour != Some(ah) {
            // Explicit hour token contradicted milliseconds-in-day (`A`).
            return None;
        }
        // Reconcile `amin` and `asec` against explicit `minute` and `second`.
        if minute.is_none() {
            // Adopt derived minute when no explicit `'m'` field was present.
            minute = Some(amin);
        } else if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && minute != Some(amin) {
            // Explicit minute token contradicted milliseconds-in-day (`A`).
            return None;
        }
        if second.is_none() {
            // Adopt derived second when no explicit `'s'` field was present.
            second = Some(asec);
        } else if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && second != Some(asec) {
            // Explicit second token contradicted milliseconds-in-day (`A`).
            return None;
        }
        // Synthesize fractional seconds from `ams` or verify agreement with parsed `'S'` digits.
        if !has_frac_sec {
            // Only emit `.mmm000` fractional suffix when milliseconds are non-zero.
            if ams > 0 {
                frac_str = alloc::format!(".{:03}000", ams);
            }
        } else if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
            // Extract parsed millisecond prefix from `frac_str` (`".mmm000"`) and compare to `ams`.
            // Note: when `'S'` parsed all zeros (`.000`), `frac_str` was intentionally left empty, so `f_ms == 0`.
            let f_ms = if frac_str.is_empty() {
                0
            } else {
                frac_str
                    .trim_start_matches('.')
                    .get(..3)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0)
            };
            // Reject when explicit `'S'` fractional milliseconds differ from `a_ms % 1000`.
            if f_ms != ams {
                return None;
            }
        }
    }

    // Apply ICU defaults for any omitted date/time components (`1` for month/day, `0`/`12` for hour).
    let m = month.unwrap_or(1);
    let d = day.unwrap_or(1);

    // If only day-period `'a'` appeared without an hour field, PM defaults to `12:00` and AM to `00:00`.
    let h = match hour {
        Some(hh) => hh,
        None => {
            if has_ampm && is_pm {
                12
            } else {
                0
            }
        }
    };
    let min = minute.unwrap_or(0);
    let sec = second.unwrap_or(0);

    // Stage 2e: Normalize overflowing fields in Lax mode, or strictly validate ranges and weekday.
    let (res_y, res_m, res_d, res_h, res_min, res_sec) = if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax {
        // Carry seconds -> minutes -> hours -> days, and excess months -> years.
        let extra_min = sec.checked_div(60).unwrap_or(0);
        // Remainder seconds in `0..=59`.
        let s_norm = sec.checked_rem(60).unwrap_or(0);

        // Carry minute overflow into hours using checked addition (`None` on `u32` overflow).
        let total_min = min.checked_add(extra_min)?;
        let extra_hr = total_min.checked_div(60).unwrap_or(0);
        // Remainder minutes in `0..=59`.
        let m_norm = total_min.checked_rem(60).unwrap_or(0);

        // Carry hour overflow into full 24-hour days.
        let total_hr = h.checked_add(extra_hr)?;
        let extra_days = total_hr.checked_div(24).unwrap_or(0);
        // Remainder hours in `0..=23`.
        let h_norm = total_hr.checked_rem(24).unwrap_or(0);

        // Fold overflowing months (`> 12`) into years before calling `checked_ymd_to_days`,
        // which validates month range and then folds `total_d` overflow across calendar boundaries.
        let total_d = d.checked_add(extra_days)?;
        let (y_from_m, m_from_m) = if m > 12 {
            // Convert 1-based month into 0-based `m_zero` so `/ 12` and `% 12 + 1` carry cleanly.
            let m_zero = m.saturating_sub(1);
            let add_y = i32::try_from(m_zero.checked_div(12).unwrap_or(0)).ok()?;
            let rem_m = m_zero.checked_rem(12).unwrap_or(0).saturating_add(1);
            (y.checked_add(add_y)?, rem_m)
        } else {
            // Month is `<= 12` (`0` carries back to prior December inside `checked_ymd_to_days`).
            (y, m)
        };

        // Convert normalized `(y_from_m, m_from_m, total_d)` to epoch days and back to fold day overflow.
        let total_days = checked_ymd_to_days(i64::from(y_from_m), m_from_m as usize, i64::from(total_d))?;
        let (ry, rm, rd) = days_to_ymd(total_days);
        (i32::try_from(ry).ok()?, rm as u32, rd as u32, h_norm, m_norm, s_norm)
    } else {
        // Strict mode: verify civil calendar bounds, weekday agreement, and HMS bounds.
        if !(1..=12).contains(&m) || !(1..=days_in_month(i64::from(y), m as usize)).contains(&i64::from(d)) {
            // Reject out-of-range month or day-of-month (including Feb 29 in non-leap years).
            return None;
        }
        // If an explicit weekday (`E`/`e`/`c`) was parsed, verify it matches the resolved civil date.
        if let Some(tdow) = target_dow {
            // Epoch day 0 (`0001-01-01`) is Monday (ISO 1), so `rem_euclid(7) + 1` yields ISO weekday.
            let actual_days = checked_ymd_to_days(i64::from(y), m as usize, i64::from(d))?;
            let actual_dow = actual_days.rem_euclid(7).saturating_add(1) as u32;
            if actual_dow != tdow {
                // Weekday mismatch (e.g. `"Mon 2024-02-29"` when 2024-02-29 is Thursday).
                return None;
            }
        }
        // Reject non-canonical clock values (`24:00:00` is only valid for `'k'`, already mapped to `0` above).
        if h > 23 || min > 59 || sec > 59 {
            // Reject overflowing hour/minute/second under Strict policy.
            return None;
        }
        // All strict civil and clock bounds succeeded; return components verbatim.
        (y, m, d, h, min, sec)
    };

    // Stage 2f: In Strict mode, verify week-based fields (`Y`, `w`, `W`, `F`) against the resolved date.
    // Recomputing actual week-year and week-of-year catches boundary mismatches near Jan 1 / Dec 31
    // (for example, when both `y` and `Y` or both `d` and `w` are explicitly supplied in one input).
    if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
        // Local helper computing the epoch day on which week 1 of `yr` starts.
        // Uses `rem_euclid(7)` so pre-epoch (BCE / year 0000) negative day counts map cleanly onto `1..=7`.
        let week1_start = |yr: i64| -> Option<i64> {
            let jan1 = checked_ymd_to_days(yr, 1, 1)?;
            let jan1_dow = jan1.rem_euclid(7).saturating_add(1);
            let offset = jan1_dow.saturating_sub(fdow_iso).rem_euclid(7);
            // Apply the schema `days_in_first_week` threshold criterion to Jan 1's week.
            if 7i64.saturating_sub(offset) >= days_first_wk {
                jan1.checked_sub(offset)
            } else {
                jan1.checked_sub(offset)?.checked_add(7)
            }
        };
        // Compute week 1 boundaries for `res_y` and `res_y + 1` to locate `res_days`.
        let res_days = checked_ymd_to_days(i64::from(res_y), res_m as usize, i64::from(res_d))?;
        let w1_curr = week1_start(i64::from(res_y))?;
        let w1_next = week1_start(i64::from(res_y).saturating_add(1))?;
        // Determine whether `res_days` falls into previous, current, or next week-year,
        // then compute 1-based week number via `(res_days - w1_start) / 7 + 1`.
        let (actual_wy, actual_woy) = if res_days >= w1_next {
            // Late-December days belonging to week 1+ of `res_y + 1`.
            (i64::from(res_y).saturating_add(1), res_days.saturating_sub(w1_next).div_euclid(7).saturating_add(1))
        } else if res_days < w1_curr {
            // Early-January days belonging to the final week (52 or 53) of `res_y - 1`.
            let w1_prev = week1_start(i64::from(res_y).saturating_sub(1))?;
            (i64::from(res_y).saturating_sub(1), res_days.saturating_sub(w1_prev).div_euclid(7).saturating_add(1))
        } else {
            // Normal days inside week-year `res_y`.
            (i64::from(res_y), res_days.saturating_sub(w1_curr).div_euclid(7).saturating_add(1))
        };
        // Reject mismatched week-year (`Y`) by comparing against `actual_wy` computed above.
        if let Some(wy_parsed) = week_year {
            if i64::from(wy_parsed) != actual_wy {
                return None;
            }
        }
        // Verify parsed week-of-year (`w`) falls in `[1..=53]` and matches `actual_woy`.
        if let Some(wk) = week_of_year {
            if !(1..=53).contains(&wk) || i64::from(wk) != actual_woy {
                return None;
            }
        }
        // Verify parsed week-of-month (`W`) matches `actual_wom` relative to `res_m`'s week-1 anchor.
        if let Some(wom) = week_of_month {
            // Skip when Stage 2c synthesized `res_d` from `wk == 1` spilling into the preceding month
            // (in that case `res_m` is the prior month, whose own week 1 is ~4 weeks earlier).
            if !derived_from_wom_prev_month {
                // Recompute week 1 start for `res_m` to verify the resolved day's week-of-month.
                let m1 = checked_ymd_to_days(i64::from(res_y), res_m as usize, 1)?;
                let m1_dow = m1.rem_euclid(7).saturating_add(1);
                let offset = m1_dow.saturating_sub(fdow_iso).rem_euclid(7);
                let mw1 = if 7i64.saturating_sub(offset) >= days_first_wk {
                    m1.checked_sub(offset)?
                } else {
                    m1.checked_sub(offset)?.checked_add(7)?
                };
                // Days strictly before `mw1` belong to week 0 of `res_m`; days on/after count 1-based weeks.
                let actual_wom = if res_days < mw1 {
                    0
                } else {
                    res_days.saturating_sub(mw1).div_euclid(7).saturating_add(1)
                };
                if i64::from(wom) != actual_wom {
                    return None;
                }
            }
        }
        // Verify day-of-week-in-month (`F`) matches `((day - 1) / 7) + 1` (e.g., day 1..=7 -> 1st, 8..=14 -> 2nd).
        if let Some(ord) = dow_in_month {
            let actual_ord = i64::from(res_d).saturating_sub(1).div_euclid(7).saturating_add(1);
            if i64::from(ord) != actual_ord {
                return None;
            }
        }
        // Retain `had_explicit_day` binding cleanly for future strict-mode diagnostics.
        let _ = had_explicit_day;
    }

    // Stage 2g: Resolve time zone offset using the final civil timestamp and DST settings.
    // DFDL §13.11: dateless `xs:time` anchors at winter date `2020-01-01` with DST disabled so standard time applies.
    let (tz_y, tz_m, tz_d, tz_h, tz_min, tz_sec, tz_obs_dst, tz_reject_gap) = match simple_type {
        DfdlSimpleType::DateTime => (
            // Full civil timestamp: honor `calendar_observe_dst` and reject DST spring-forward gaps in Strict.
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            res_h,
            res_min,
            res_sec,
            opts.calendar_observe_dst,
            check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict,
        ),
        DfdlSimpleType::Date => (
            // Date-only: evaluate DST at noon (`12:00:00`) with gap rejection disabled
            // so midnight DST transitions do not falsely reject valid dates.
            i64::from(res_y),
            res_m as usize,
            i64::from(res_d),
            12,
            0,
            0,
            opts.calendar_observe_dst,
            false,
        ),
        // Time-only (or fallback): anchor at winter date `2020-01-01 12:00:00` with DST disabled.
        _ => (2020, 1, 1, 12, 0, 0, false, false),
    };

    // Apply `dfdl:calendarTimeZone` fallback when no timezone was parsed; otherwise re-evaluate
    // the raw timezone token at the resolved civil date/time (since Stage 1 anchored at winter `2020-01-01`).
    if tz_str.is_empty() {
        if let Some(dtz) = opts.default_tz {
            if !dtz.trim().is_empty() {
                // Returns `None` (aborts match) on nonexistent DST spring-forward wall times when `tz_reject_gap`.
                tz_str = normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    tz_y,
                    tz_m,
                    tz_d,
                    tz_h,
                    tz_min,
                    tz_sec,
                    tz_obs_dst,
                    tz_reject_gap,
                    check_policy,
                )?;
            }
        }
    } else if let Some(raw_tok) = tz_raw_token {
        // Re-resolve the parsed raw timezone token against the final `(tz_y..tz_sec)` instant for DST accuracy.
        tz_str = normalize_calendar_tz_for_date_at_hms(
            raw_tok,
            tz_y,
            tz_m,
            tz_d,
            tz_h,
            tz_min,
            tz_sec,
            tz_obs_dst,
            tz_reject_gap,
            check_policy,
        )?;
    }

    // Stage 2h: Format canonical XML Schema lexical representation for the target simple type.
    // Proleptic years `< 0` get leading `'-'` and zero padding via `format_iso_year`.
    let y_fmt = format_iso_year(res_y);
    // Reject non-calendar `DfdlSimpleType` variants cleanly in the wildcard arm below.
    match simple_type {
        // `xs:date`: `[-]YYYY-MM-DD[±HH:MM]`.
        DfdlSimpleType::Date => Some(alloc::format!("{}-{:02}-{:02}{}", y_fmt, res_m, res_d, tz_str)),
        // `xs:dateTime`: `[-]YYYY-MM-DDTHH:MM:SS[.mmm000][±HH:MM]`.
        DfdlSimpleType::DateTime => Some(alloc::format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}{}{}",
            y_fmt, res_m, res_d, res_h, res_min, res_sec, frac_str, tz_str
        )),
        // `xs:time`: `HH:MM:SS[.mmm000][±HH:MM]`.
        DfdlSimpleType::Time => Some(alloc::format!("{:02}:{:02}:{:02}{}{}", res_h, res_min, res_sec, frac_str, tz_str)),
        // Reject non-calendar `DfdlSimpleType` variants cleanly.
        _ => None,
    }
}

/// Normalizes a numeric UTC offset string into canonical `±HH:MM` format.
///
/// Accepts `±HH:MM`, `±H:MM`, `±HH`, `±H`, and `±HHMM` shapes within XML Schema
/// offset bounds (`-14:00..=+14:00`, i.e., hours `< 14` with minutes `00..=59`, or `14:00`).
/// Negative-zero variants (`"-00:00"`, `"-0000"`, `"-00"`) are coerced to `"+00:00"` under
/// `CalendarCheckPolicy::Lax` and rejected under `CalendarCheckPolicy::Strict`.
///
/// # Edge Cases
/// * Hours with 3+ digits (such as `"+005:00"`) are rejected even if mathematically `< 14`.
/// * Minutes `>= 60` or `14:01..=14:59` are rejected in both `Strict` and `Lax` modes per XSD.
/// * Signed forms without a leading `'+'` or `'-'` (e.g. `"05:00"`) return `None`.
///
/// # Examples
/// ```text
/// "+5"      -> Some("+05:00")
/// "-0530"   -> Some("-05:30")
/// "+14:00"  -> Some("+14:00")
/// "+14:01"  -> None (exceeds XML Schema ±14:00 limit)
/// "-00:00"  -> Some("+00:00") in Lax, None in Strict
/// ```
///
/// # Arguments
/// * `tz` - Raw numeric offset slice (leading/trailing whitespace is trimmed).
/// * `check_policy` - Policy governing `-00:00` negative-zero acceptance.
///
/// # Returns
/// `Some("")` for an empty/whitespace-only input, `Some("±HH:MM")` on success, or `None`
/// when syntax or bounds are invalid.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Timezone offset range `±14:00`)
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
fn normalize_numeric_tz(
    tz: &str,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    // Strip surrounding whitespace; empty input represents a zoneless timestamp.
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    // XML Schema forbids `-00:00`; Lax coerces it to `+00:00`, Strict rejects it.
    if t == "-00:00" || t == "-0000" || t == "-00" {
        return if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax {
            Some(String::from("+00:00"))
        } else {
            None
        };
    }
    // Require explicit `+` or `-` sign prefix (unsigned offsets fall back to TZDB name lookup).
    let (sign, rest) = if let Some(r) = t.strip_prefix('+') {
        ('+', r)
    } else {
        let r = t.strip_prefix('-')?;
        ('-', r)
    };
    // Dispatch between colon-separated (`±H:MM` / `±HH:MM`) and compact digit forms.
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() == 2 {
        // Colon-separated form: `H:MM` or `HH:MM`.
        if let (Some(p0), Some(p1)) = (parts.first(), parts.get(1)) {
            // Require 1..=2 ASCII hour digits and exactly 2 ASCII minute digits
            // (checking `is_ascii_digit()` prevents nested `+`/`-` signs inside hour/minute parts).
            if !p0.is_empty()
                && p0.bytes().all(|b| b.is_ascii_digit())
                && p1.len() == 2
                && p1.bytes().all(|b| b.is_ascii_digit())
            {
                if let (Ok(h), Ok(m)) = (p0.parse::<u32>(), p1.parse::<u32>()) {
                    // Enforce XML Schema offset cap (`-14:00..=+14:00`) and max 2 hour digits.
                    if p0.len() <= 2 && ((h < 14 && m <= 59) || (h == 14 && m == 0)) {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    } else if parts.len() == 1 && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        // Compact digit-only form: `H`, `HH` (`<= 14`), or `HHMM` (`3`-digit compact offsets are invalid).
        if rest.len() == 1 || rest.len() == 2 {
            // Hour-only offset (`±H` or `±HH`) defaults minutes to `:00`.
            if let Ok(h) = rest.parse::<u32>() {
                if h <= 14 {
                    return Some(alloc::format!("{}{:02}:00", sign, h));
                }
            }
        } else if rest.len() == 4 {
            // Packed four-digit offset (`±HHMM`) split into 2-digit hour (`..2`) and minute (`2..`).
            if let (Some(h_str), Some(m_str)) = (rest.get(..2), rest.get(2..)) {
                if let (Ok(h), Ok(m)) = (h_str.parse::<u32>(), m_str.parse::<u32>()) {
                    // Enforce XML Schema offset cap: `-14:00..=+14:00`.
                    if (h < 14 && m <= 59) || (h == 14 && m == 0) {
                        return Some(alloc::format!("{}{:02}:{:02}", sign, h, m));
                    }
                }
            }
        }
    }
    // Unrecognized shape (e.g. `±HMM`, multiple colons) or out-of-range offset.
    None
}

/// Normalizes a calendar time zone string at a fixed winter reference date (`2020-01-01`).
///
/// Used during pattern token scanning when the final civil date/time may not yet be known;
/// DST is disabled (`observe_dst = false`). Named zones are re-evaluated later at the
/// resolved civil timestamp in `parse_calendar_with_compiled_opts`.
///
/// # Arguments
/// * `tz` - Raw timezone token or identifier.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` (`""` or `"±HH:MM"`) or `None` if `tz` cannot be resolved.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub(crate) fn normalize_calendar_tz(
    tz: &str,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date(tz, 2020, 1, 1, false, check_policy)
}

/// Normalizes a calendar time zone at civil date/time `(year, month, day, hour, minute, second)`.
///
/// Handles empty strings, UTC aliases (`"Z"`, `"GMT"`, `"UTC"`, `"unk"`), `"GMT±..."` /
/// `"UTC±..."` prefixes, numeric offsets (`±...`), and named/IANA/abbreviated time zones
/// via `super::tz::effective_tz_offset_minutes_at_hms`.
///
/// # Resolution Order
/// 1. Empty/whitespace -> `Some("")` (zoneless).
/// 2. Case-insensitive `"Z"`, `"GMT"`, `"UTC"`, `"unk"` -> `Some("+00:00")`.
/// 3. `"GMT±..."` / `"UTC±..."` (any case) -> delegates suffix to `normalize_numeric_tz`.
///    Non-signed suffixes like `"GMT0"` fall through to step 5 (TZDB lookup).
/// 4. Leading `'+'` / `'-'` -> `normalize_numeric_tz`.
/// 5. Named/IANA/abbreviation lookup -> `super::tz::effective_tz_offset_minutes_at_hms`.
///
/// # Examples
/// ```text
/// tz="America/New_York", 2024-07-01 12:00:00, observe_dst=true  -> Some("-04:00")
/// tz="America/New_York", 2024-07-01 12:00:00, observe_dst=false -> Some("-05:00")
/// tz="America/New_York", 2024-03-10 02:30:00, reject_gap=true   -> None (DST spring-forward gap)
/// tz="GMT+05:30", ...                                           -> Some("+05:30")
/// ```
///
/// # Arguments
/// * `tz` - Time zone string to normalize (trimmed before matching).
/// * `year` - Proleptic Gregorian year for DST rule evaluation.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `hour` - Wall-clock hour (`0..=23`).
/// * `minute` - Wall-clock minute (`0..=59`).
/// * `second` - Wall-clock second (`0..=59`).
/// * `observe_dst` - Whether Daylight Saving Time transitions apply.
/// * `reject_gap` - When `true`, non-existent spring-forward DST gap wall times return `None`.
/// * `check_policy` - Policy governing `-00:00` numeric offsets.
///
/// # Returns
/// `Some("")` for empty `tz`, `Some("±HH:MM")` on resolution success, or `None` if invalid
/// or rejected due to a DST gap.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`, `dfdl:calendarObserveDST`)
#[allow(clippy::too_many_arguments)]
pub(crate) fn normalize_calendar_tz_for_date_at_hms(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    minute: u32,
    second: u32,
    observe_dst: bool,
    reject_gap: bool,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    // Empty or whitespace-only zone produces a zoneless canonical string.
    let t = tz.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    // Canonical zero-offset aliases (`unk` represents ICU unknown zone `Etc/Unknown` / GMT+00:00).
    if t.eq_ignore_ascii_case("Z")
        || t.eq_ignore_ascii_case("GMT")
        || t.eq_ignore_ascii_case("UTC")
        || t.eq_ignore_ascii_case("unk")
    {
        return Some(String::from("+00:00"));
    }
    // Check whether an explicit `+`/`-` numeric suffix follows `"GMT"`/`"UTC"`.
    if let Some(r) = t
        .strip_prefix("GMT")
        .or_else(|| t.strip_prefix("UTC"))
        .or_else(|| t.strip_prefix("gmt"))
        .or_else(|| t.strip_prefix("utc"))
    {
        if r.starts_with('+') || r.starts_with('-') {
            // Delegate offset part (e.g. `"+05:30"`, `"-5"`) directly to numeric offset normalization.
            return normalize_numeric_tz(r, check_policy);
        }
        // Non-signed suffixes fall through to TZDB lookup so valid zone IDs like `"GMT0"` resolve cleanly.
    }
    // Bare signed numeric offsets bypass TZDB lookup.
    if t.starts_with('+') || t.starts_with('-') {
        return normalize_numeric_tz(t, check_policy);
    }
    // Look up named / IANA / multi-word timezone offset in minutes at the exact wall-clock instant.
    if let Some(mins) = super::tz::effective_tz_offset_minutes_at_hms(
        t,
        year,
        month,
        day,
        hour,
        minute,
        second,
        observe_dst,
        reject_gap,
    ) {
        // Convert signed minute offset into canonical `±HH:MM` format (`+00:00` when zero;
        // `unsigned_abs` avoids negation overflow on `i32::MIN`).
        let sign = if mins < 0 { '-' } else { '+' };
        let abs_m = mins.unsigned_abs();
        return Some(alloc::format!("{}{:02}:{:02}", sign, abs_m / 60, abs_m % 60));
    }
    // Unknown timezone name or non-existent DST gap wall time (`reject_gap == true`).
    None
}

/// Normalizes a calendar time zone at civil date `(year, month, day)` and wall `hour`.
///
/// Convenience wrapper over `normalize_calendar_tz_for_date_at_hms` setting `minute = 0`,
/// `second = 0`, and `reject_gap = false`.
///
/// # Examples
/// ```text
/// ("America/New_York", 2024, 1, 15, 12, true,  Strict) -> Some("-05:00")
/// ("America/New_York", 2024, 7, 15, 12, true,  Strict) -> Some("-04:00")
/// ("America/New_York", 2024, 7, 15, 12, false, Strict) -> Some("-05:00")
/// ```
///
/// # Arguments
/// * `tz` - Raw time zone string.
/// * `year` - Proleptic Gregorian year.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `hour` - Hour of day (`0..=23`).
/// * `observe_dst` - Whether DST transitions are observed.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` or `None` if `tz` is invalid.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarObserveDST`)
pub(crate) fn normalize_calendar_tz_for_date_at(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    observe_dst: bool,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at_hms(
        tz,
        year,
        month,
        day,
        hour,
        0,
        0,
        observe_dst,
        false,
        check_policy,
    )
}

/// Normalizes a calendar time zone at noon (`12:00:00`) on civil date `(year, month, day)`.
///
/// Convenience wrapper over `normalize_calendar_tz_for_date_at` for date-only elements (`xs:date`)
/// and static schema-time timezone validation. Evaluating at `12:00:00` avoids midnight DST
/// boundary transitions (most zones transition at `01:00`–`03:00`).
///
/// # Examples
/// ```text
/// ("America/New_York", 2024, 1, 15, true, Strict) -> Some("-05:00")
/// ("America/New_York", 2024, 7, 15, true, Strict) -> Some("-04:00")
/// ```
///
/// # Arguments
/// * `tz` - Raw time zone string.
/// * `year` - Proleptic Gregorian year.
/// * `month` - 1-based month (`1..=12`).
/// * `day` - 1-based day of month.
/// * `observe_dst` - Whether DST transitions are observed.
/// * `check_policy` - Policy governing numeric `-00:00` offsets.
///
/// # Returns
/// `Some(canonical_offset)` or `None` if `tz` is invalid.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub(crate) fn normalize_calendar_tz_for_date(
    tz: &str,
    year: i64,
    month: usize,
    day: i64,
    observe_dst: bool,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    normalize_calendar_tz_for_date_at(tz, year, month, day, 12, observe_dst, check_policy)
}

/// Validates strict localized `GMT`/`UTC` offset syntax (`GMT`/`UTC` or `GMT±...`/`UTC±...`).
///
/// When `require_long_hhmm` is `true` (used by `OOOO` and `ZZZZ` patterns), only bare
/// `GMT`/`UTC` or exact `±HH:MM` (5 bytes after sign) is accepted. Otherwise, short
/// `±H`, `±HH`, `±H:MM`, and `±HH:MM` forms are permitted.
///
/// # Examples
/// ```text
/// t="GMT",       require_long_hhmm=true  -> true
/// t="GMT+05:30", require_long_hhmm=true  -> true
/// t="GMT+5",     require_long_hhmm=true  -> false (requires ±HH:MM)
/// t="UTC-5:30",  require_long_hhmm=false -> true
/// t="gmt+05:30", require_long_hhmm=false -> false (Strict requires uppercase prefix)
/// ```
///
/// # Arguments
/// * `t` - Trimmed timezone candidate token.
/// * `require_long_hhmm` - Whether `±HH:MM` format is mandatory when an offset is present.
///
/// # Returns
/// `true` if `t` conforms to strict GMT/UTC localized offset syntax.
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Localized GMT Format `O`, `ZZZZ`)
fn is_strict_gmt_utc_offset(t: &str, require_long_hhmm: bool) -> bool {
    // Strip required `"GMT"` or `"UTC"` prefix (case-sensitive in Strict mode).
    let Some(rest) = t.strip_prefix("GMT").or_else(|| t.strip_prefix("UTC")) else {
        return false;
    };
    // Bare `"GMT"` or `"UTC"` (zero offset) is valid in both short and long localized forms.
    if rest.is_empty() {
        return true;
    }
    // Any non-empty trailing offset after `"GMT"`/`"UTC"` must begin with `'+'` or `'-'`.
    let Some(num) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) else {
        return false;
    };
    if require_long_hhmm {
        // Long form (`OOOO` / `ZZZZ`) requires exact 5-byte `HH:MM` after the sign.
        // Byte indexing `.get(2)` is UTF-8 safe only alongside `.bytes()` digit verification.
        return num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit());
    }
    // Short form (`O..OOO`, `Z..ZZZ`) accepts:
    // 1. `H` or `HH` (1 or 2 ASCII digits),
    ((1..=2).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()))
        // 2. `H:MM` (4 bytes with `:` at index 1 and ASCII digits elsewhere), or
        || (num.len() == 4
            && num.as_bytes().get(1) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 1 || b.is_ascii_digit()))
        // 3. `HH:MM` (5 bytes with `:` at index 2 and ASCII digits elsewhere).
        || (num.len() == 5
            && num.as_bytes().get(2) == Some(&b':')
            && num
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 2 || b.is_ascii_digit()))
}

/// Validates a timezone token against LDML pattern field rules under `CalendarCheckPolicy::Strict`.
///
/// Enforces width- and letter-specific syntax:
/// * `'X'` / `'x'`: ISO-8601 offsets (`'Z'` allowed only for `'X'`, never `'x'`; `X`/`x` -> `±HH` or `±HHMM`,
///   `XX`/`xx`/`XXXX`/`xxxx` -> `±HHMM`, `XXX`/`xxx`/`XXXXX`+ -> `±HH:MM`).
/// * `'O'`: localized GMT (`GMT±...`, requiring long `±HH:MM` for `tz_count >= 4`).
/// * `'Z'`: `Z..ZZZ` accepts RFC-822 `±HHMM` or short GMT/UTC; `ZZZZ` requires long GMT/UTC;
///   `ZZZZZ`+ accepts `'Z'` or `±HH:MM`.
/// * `'z'` / `'v'`: generic/specific zone names (must not be empty, signed numeric, `'Z'`, or contain `'/'`).
/// * `'V'`: time zone IDs (`VV` requires IANA `'/'`, `"UTC"`, or `"GMT"`).
///
/// # Examples
/// ```text
/// cand="Z",                tz_ch='X', tz_count=1 -> true
/// cand="Z",                tz_ch='x', tz_count=1 -> false ('x' forbids 'Z')
/// cand="+0530",            tz_ch='X', tz_count=3 -> false ('XXX' requires colon ±HH:MM)
/// cand="America/New_York", tz_ch='V', tz_count=2 -> true
/// cand="EST",              tz_ch='V', tz_count=2 -> false ('VV' requires '/' or UTC/GMT)
/// ```
///
/// # Arguments
/// * `cand` - Candidate timezone substring (trimmed internally).
/// * `tz_ch` - LDML timezone pattern character.
/// * `tz_count` - Repetition count of `tz_ch` in the pattern.
///
/// # Returns
/// `true` if `cand` satisfies the strict LDML syntax for `(tz_ch, tz_count)`.
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (Time Zone Pattern Fields)
/// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
fn is_valid_strict_tz_token(cand: &str, tz_ch: char, tz_count: usize) -> bool {
    let t = cand.trim();
    match tz_ch {
        'X' | 'x' => {
            // `'X'` allows uppercase `'Z'` for UTC; `'x'` forbids `'Z'`; neither allows lowercase `'z'`.
            if t == "Z" {
                return tz_ch == 'X';
            }
            if t == "z" {
                return false;
            }
            // Otherwise must be a signed numeric ISO offset whose punctuation matches `tz_count`.
            let Some(rest) = t.strip_prefix('+').or_else(|| t.strip_prefix('-')) else {
                return false;
            };
            if tz_count == 1 {
                // `X` / `x`: `±HH` (2 digits) or `±HHMM` (4 digits) with no colon.
                !rest.contains(':')
                    && (rest.len() == 2 || rest.len() == 4)
                    && rest.bytes().all(|b| b.is_ascii_digit())
            } else if tz_count == 2 || tz_count == 4 {
                // `XX` / `XXXX` / `xx` / `xxxx`: compact `±HHMM` (4 digits, no colon).
                rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit())
            } else {
                // `XXX` / `XXXXX`+: extended `±HH:MM` (5 bytes with `:` at index 2).
                rest.len() == 5
                    && rest.as_bytes().get(2) == Some(&b':')
                    && rest
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| i == 2 || b.is_ascii_digit())
            }
        }
        // `O..OOO` allows short `GMT±H(:MM)`; `OOOO`+ requires `GMT±HH:MM`.
        'O' => is_strict_gmt_utc_offset(t, tz_count >= 4),
        'Z' => {
            if tz_count < 4 {
                // `Z`, `ZZ`, `ZZZ`: RFC-822 5-byte `±HHMM` or short localized GMT/UTC.
                let is_rfc822 = (t.starts_with('+') || t.starts_with('-'))
                    && t.len() == 5
                    && t.get(1..).is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()));
                is_rfc822 || is_strict_gmt_utc_offset(t, false)
            } else if tz_count == 4 {
                // `ZZZZ`: long localized GMT/UTC (`GMT±HH:MM` or bare `GMT`/`UTC`).
                is_strict_gmt_utc_offset(t, true)
            } else {
                // `ZZZZZ`+: ISO-8601 extended `'Z'` or 6-byte `±HH:MM` (`:` at index 3 including sign).
                t == "Z"
                    || ((t.starts_with('+') || t.starts_with('-'))
                        && t.len() == 6
                        && t.as_bytes().get(3) == Some(&b':')
                        && t.get(1..)
                            .is_some_and(|r| r.bytes().enumerate().all(|(i, b)| i == 2 || b.is_ascii_digit())))
            }
        }
        'z' | 'v' => {
            // Specific (`z`) and generic (`v`) zone names cannot be empty, signed offsets, `'Z'`/`'z'`, or IANA `'/'` IDs.
            !t.is_empty()
                && !t.starts_with(['+', '-'])
                && t != "Z"
                && t != "z"
                && !t.contains('/')
        }
        'V' => {
            // Timezone ID (`V`): reject empty, signed offsets, and `'Z'`/`'z'` in all widths.
            if t.is_empty() || t.starts_with(['+', '-']) || t == "Z" || t == "z" {
                false
            } else if tz_count == 2 {
                // `VV` requires an IANA zone ID (`Area/Location`) or `UTC`/`GMT`.
                t.contains('/') || t == "UTC" || t == "GMT"
            } else {
                // `V`, `VVV`, `VVVV` accept generic/short/exemplar zone IDs verified later by TZDB lookup.
                true
            }
        }
        // Any other timezone field character delegates directly to zone normalization.
        _ => true,
    }
}

/// Returns candidate lengths (in bytes from `+`/`-`, including sign) for bounded timezone offsets.
///
/// Ordered from most-preferred to least-preferred length so prefix scanning matches
/// longer forms (e.g. `+05:30` = 6 bytes, `+0530` = 5 bytes) before shorter prefixes
/// (`+05` = 3 bytes, `+5` = 2 bytes) without over-consuming trailing pattern characters.
///
/// # Examples
/// ```text
/// ('X', 3, strict=true)  -> &[6]          // ±HH:MM only
/// ('X', 2, strict=true)  -> &[5]          // ±HHMM only
/// ('X', 1, strict=true)  -> &[5, 3]       // ±HHMM then ±HH
/// ('Z', 3, strict=true)  -> &[5]          // RFC-822 ±HHMM
/// ('X', 3, strict=false) -> &[6, 5, 3, 2] // Lax tries all offset widths
/// ```
///
/// # Arguments
/// * `tz_ch` - LDML timezone pattern character (`'X'`, `'x'`, `'Z'`, etc.).
/// * `tz_count` - Repetition count of `tz_ch`.
/// * `strict` - Whether `CalendarCheckPolicy::Strict` restricts allowed lengths.
///
/// # Returns
/// Static slice of candidate byte lengths (including the leading `+`/`-` sign).
///
/// # Normative References
/// * [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html) (ISO-8601 `X`/`x` and RFC-822 `Z` widths)
fn candidate_tz_offset_lens(tz_ch: char, tz_count: usize, strict: bool) -> &'static [usize] {
    match tz_ch {
        'X' | 'x' => {
            if strict {
                // Strict ISO pattern widths permit only the exact signed byte count for `tz_count`.
                if tz_count == 3 || tz_count >= 5 {
                    // `XXX`, `XXXXX`+: `±HH:MM` (6 bytes).
                    &[6]
                } else if tz_count == 2 || tz_count == 4 {
                    // `XX`, `XXXX`: `±HHMM` (5 bytes).
                    &[5]
                } else {
                    // `X`: `±HHMM` (5 bytes) or `±HH` (3 bytes).
                    &[5, 3]
                }
            } else if tz_count == 1 {
                // Lax `X`/`x` prefers `±HHMM` / `±HH` before `±HH:MM` / `±H`.
                &[5, 3, 6, 2]
            } else if tz_count == 2 || tz_count == 4 {
                // Lax `XX`/`XXXX` prefers `±HHMM` (5 bytes) then `±HH:MM` (6 bytes).
                &[5, 6, 3, 2]
            } else {
                // Lax `XXX`/`XXXXX`+ prefers `±HH:MM` (6 bytes) first.
                &[6, 5, 3, 2]
            }
        }
        'Z' => {
            if strict {
                // Strict `Z..ZZZ` expects 5-byte RFC-822 (`±HHMM`); `ZZZZZ`+ expects 6-byte `±HH:MM`.
                if tz_count < 4 {
                    &[5]
                } else {
                    &[6]
                }
            } else {
                // Lax `Z` allows any signed offset length from longest to shortest.
                &[6, 5, 3, 2]
            }
        }
        // Fallback probe order: `±HH:MM` (6), `±HHMM` (5), `±HH` (3), `±H` (2).
        _ => &[6, 5, 3, 2],
    }
}

/// Checks whether `cand` matches one of the allowed ASCII signed timezone offset shapes.
///
/// Valid shapes are `±D`, `±DD`, `±D:DD`, `±DDDD`, and `±DD:DD` (where `D` is an ASCII digit).
///
/// # Examples
/// ```text
/// "+5"     -> true
/// "-05:30" -> true
/// "+0530"  -> true
/// "+5:30"  -> true
/// "+5:3"   -> false
/// "GMT+5"  -> false (missing leading '+'/'-')
/// ```
///
/// # Arguments
/// * `cand` - Candidate slice starting at a `+` or `-` sign.
///
/// # Returns
/// `true` if `cand` has a valid signed numeric offset shape.
///
/// # Edge Cases
/// Rejects 3-digit compact forms (`±HMM`), partial minutes (`±H:M`), and bare signs (`"+"`/`"-"`).
fn is_valid_offset_shape(cand: &str) -> bool {
    // Must begin with an explicit ASCII `+` or `-` sign.
    let Some(rest) = cand.strip_prefix('+').or_else(|| cand.strip_prefix('-')) else {
        return false;
    };
    // Match exact byte-length patterns so partial prefixes never misclassify trailing text.
    match rest.as_bytes() {
        // `±H` (single-digit hour).
        [d0] => d0.is_ascii_digit(),
        // `±HH` (two-digit hour).
        [d0, d1] => d0.is_ascii_digit() && d1.is_ascii_digit(),
        // `±H:MM` (single-digit hour with colon and two-digit minute).
        [d0, b':', d1, d2] => d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit(),
        // `±HHMM` (compact four-digit hour and minute).
        [d0, d1, d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        // `±HH:MM` (extended ISO-8601 offset).
        [d0, d1, b':', d2, d3] => {
            d0.is_ascii_digit() && d1.is_ascii_digit() && d2.is_ascii_digit() && d3.is_ascii_digit()
        }
        // Any other byte sequence (including empty or 3-digit offsets) is not a valid shape.
        _ => false,
    }
}

/// Consumes a timezone prefix token from `text`, allowing remaining pattern tokens to follow `z`/`Z`.
///
/// Handles both terminal timezone fields (`at_pat_end == true`, consuming the full trimmed
/// remainder) and mid-pattern timezone fields (`at_pat_end == false`), checking in order:
/// 1. Standalone `'Z'` / `'z'` (rejected upfront when `tz_ch == 'x'`).
/// 2. `"GMT"` / `"UTC"` / `"gmt"` / `"utc"` with optional `±offset` suffix.
/// 3. Bare signed numeric offsets (`+05:30`, `-0500`, `+5`) using `candidate_tz_offset_lens`.
/// 4. Multi-word timezone display aliases from `MULTI_WORD_TZ_ALIASES` delimited by whitespace
///    or punctuation.
/// 5. Single-word/IANA zone identifiers delimited by whitespace, `','`, or `';'`.
///
/// # Examples
/// ```text
/// text="GMT+05:30 2024", at_pat_end=false, tz_ch='O' -> Some(("+05:30", 9))
/// text="+0200-01",       at_pat_end=false, tz_ch='X' -> Some(("+02:00", 5))
/// text="Z",              at_pat_end=true,  tz_ch='x' -> None ('x' forbids 'Z')
/// ```
///
/// # Arguments
/// * `text` - Remaining unparsed input slice.
/// * `at_pat_end` - `true` when this timezone field is the final token in the compiled pattern.
/// * `check_policy` - `Strict` or `Lax` policy governing token shape and `-00:00` handling.
/// * `tz_ch` - LDML timezone pattern character (`'z'`, `'Z'`, `'v'`, `'V'`, `'X'`, `'x'`, `'O'`).
/// * `tz_count` - Repetition count of `tz_ch`.
/// * `allow_ws` - Whether leading/trailing whitespace around the token is permitted.
///
/// # Returns
/// `Some((normalized_offset, bytes_consumed))` on success, or `None` on mismatch/invalid zone.
fn consume_calendar_tz_prefix(
    text: &str,
    at_pat_end: bool,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    tz_ch: char,
    tz_count: usize,
    allow_ws: bool,
) -> Option<(String, usize)> {
    let strict = check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict;
    // Skip leading whitespace only when `allow_ws` is enabled (`!(strict && trim_kind == None)`),
    // tracking byte length `lead_ws` so consumed offset counts cover skipped spaces accurately.
    let lead_ws = if allow_ws {
        text.len().saturating_sub(text.trim_start().len())
    } else {
        0
    };
    let s = text.get(lead_ws..).unwrap_or("");
    // Empty remainder or unallowed leading whitespace fails immediately.
    if s.is_empty() || (!allow_ws && s.chars().next().is_some_and(char::is_whitespace)) {
        return None;
    }
    // LDML `'x'` never matches literal `'Z'`/`'z'` (only `'X'` does).
    if tz_ch == 'x' && (s.starts_with('Z') || s.starts_with('z')) {
        return None;
    }
    // Fast path when timezone is the final token in the pattern: validate and consume entire tail
    // (supports multi-word names and IANA IDs without needing delimiter heuristics).
    if at_pat_end {
        let candidate = if allow_ws { s.trim() } else { s };
        // When trailing whitespace is disallowed (`!allow_ws`), reject any trailing spaces in `candidate`.
        if !allow_ws && candidate != candidate.trim() {
            return None;
        }
        // In Strict mode, verify the terminal timezone token matches `(tz_ch, tz_count)`.
        if strict && !is_valid_strict_tz_token(candidate, tz_ch, tz_count) {
            return None;
        }
        // Resolve terminal candidate and consume the entire remaining slice (`text.len()`).
        let norm = normalize_calendar_tz(candidate, check_policy)?;
        return Some((norm, text.len()));
    }
    // Mid-pattern timezone field (`!at_pat_end`): probe prefixes cleanly without consuming subsequent tokens.
    if s.starts_with('Z') || s.starts_with('z') {
        // Only treat `'Z'`/`'z'` as a standalone UTC designator if not followed by an alphanumeric char
        // (so `"ZDT"` falls through to zone-name scanning instead of matching `'Z'` + `"DT"`).
        let next_alpha = s.as_bytes().get(1).is_some_and(u8::is_ascii_alphanumeric);
        if !next_alpha {
            let z_slice = s.get(..1).unwrap_or("Z");
            // Strict mode validates whether `'Z'`/`'z'` is allowed for `(tz_ch, tz_count)`.
            if strict && !is_valid_strict_tz_token(z_slice, tz_ch, tz_count) {
                return None;
            }
            let norm = normalize_calendar_tz(z_slice, check_policy)?;
            return Some((norm, lead_ws.saturating_add(1)));
        }
    }
    // Match `GMT`/`UTC` prefixes, greedily probing longer numeric offset suffixes before bare `GMT`/`UTC`.
    for pfx in ["GMT", "UTC", "gmt", "utc"] {
        if let Some(after) = s.strip_prefix(pfx) {
            if after.starts_with('+') || after.starts_with('-') {
                // Probe 6 (`±HH:MM`), 5 (`±HHMM`), 3 (`±HH`), then 2 (`±H`) bytes after `GMT`/`UTC`.
                for &off_len in &[6usize, 5, 3, 2] {
                    if let Some(off_cand) = after.get(..off_len) {
                        if is_valid_offset_shape(off_cand) {
                            let cand_len = pfx.len().saturating_add(off_len);
                            if let Some(cand) = s.get(..cand_len) {
                                // Validate both strict LDML syntax and offset bounds before committing.
                                if (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                                    && normalize_calendar_tz(cand, check_policy).is_some()
                                {
                                    let norm = normalize_calendar_tz(cand, check_policy)?;
                                    return Some((norm, lead_ws.saturating_add(cand_len)));
                                }
                            }
                        }
                    }
                }
            }
            // No valid numeric offset followed `GMT`/`UTC`; try bare `"GMT"`/`"UTC"`.
            if !strict || is_valid_strict_tz_token(pfx, tz_ch, tz_count) {
                let norm = normalize_calendar_tz(pfx, check_policy)?;
                return Some((norm, lead_ws.saturating_add(pfx.len())));
            }
            // Strict mode rejected the bare `GMT`/`UTC` prefix for this pattern field.
            return None;
        }
    }
    // Match bare `+`/`-` numeric offset using pattern-appropriate candidate lengths.
    if s.starts_with('+') || s.starts_with('-') {
        for &off_len in candidate_tz_offset_lens(tz_ch, tz_count, strict) {
            if let Some(cand) = s.get(..off_len) {
                // Check shape, strict LDML token width, and numeric `±14:00` range.
                if is_valid_offset_shape(cand)
                    && (!strict || is_valid_strict_tz_token(cand, tz_ch, tz_count))
                {
                    if let Some(norm) = normalize_calendar_tz(cand, check_policy) {
                        // Return normalized offset and total bytes including any skipped leading spaces.
                        return Some((norm, lead_ws.saturating_add(off_len)));
                    }
                }
            }
        }
    }
    // Match multi-word localized timezone names (e.g. `"Pacific Standard Time"`) before single-token scan.
    for &mw in MULTI_WORD_TZ_ALIASES {
        if let Some(after) = s.strip_prefix(mw) {
            // Require a word/delimiter boundary immediately after the multi-word alias so prefixes never overmatch.
            if after.is_empty()
                || after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ',' | ';' | '.' | '-' | ':'))
            {
                // Enforce strict token validation (e.g. `VV` forbids non-IANA aliases).
                if strict && !is_valid_strict_tz_token(mw, tz_ch, tz_count) {
                    return None;
                }
                let norm = normalize_calendar_tz(mw, check_policy)?;
                return Some((norm, lead_ws.saturating_add(mw.len())));
            }
        }
    }
    // Scan single timezone identifier token ending at whitespace or separator punctuation (`,` / `;`).
    let end = s
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(*c, ',' | ';'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let cand = s.get(..end).unwrap_or("");
    // Reject tokens that violate Strict LDML rules for `(tz_ch, tz_count)`.
    if strict && !is_valid_strict_tz_token(cand, tz_ch, tz_count) {
        return None;
    }
    // Normalize single-token abbreviation or IANA zone ID (e.g. `"EST"`, `"America/New_York"`).
    let norm = normalize_calendar_tz(cand, check_policy)?;
    Some((norm, lead_ws.saturating_add(end)))
}

/// Normalizes an implicit XML Schema timezone suffix (`"Z"`, `"±HH:MM"`, or lax variants).
///
/// Used by implicit (`calendarPatternKind="implicit"`) `xs:date` and `xs:time` parsing:
/// * Under `CalendarCheckPolicy::Strict`, rejects leading whitespace and permits only
///   empty, `"Z"`, or exact `"±HH:MM"` offsets (preserving `"Z"` rather than converting to `"+00:00"`).
/// * Under `CalendarCheckPolicy::Lax`, also accepts `"z"`, `"GMT"`, `"UTC"`, `"GMT±..."`,
///   `"UTC±..."`, and compact numeric offsets via `normalize_numeric_tz`.
///
/// # Examples
/// ```text
/// tz="Z",         Strict -> Some("Z")
/// tz="z",         Strict -> None
/// tz="z",         Lax    -> Some("Z")
/// tz="GMT+05:30", Strict -> None
/// tz="GMT+05:30", Lax    -> Some("+05:30")
/// tz=" -05:00",   Strict -> None (leading whitespace disallowed)
/// ```
///
/// # Arguments
/// * `tz` - Raw trailing timezone substring following the date or time body.
/// * `check_policy` - Validation policy (`Strict` vs `Lax`).
///
/// # Returns
/// `Some("")` if `tz` is whitespace-only/empty, `Some("Z")` or `Some("±HH:MM")` on success,
/// or `None` if malformed or out of `±14:00` range.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Canonical timezone representation)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
pub(crate) fn normalize_timezone_suffix(
    tz: &str,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
) -> Option<String> {
    let t = tz.trim();
    // Empty or whitespace-only timezone suffix produces a zoneless canonical string.
    if t.is_empty() {
        return Some(String::new());
    }
    if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
        // Strict implicit XSD parsing forbids leading whitespace between the date/time body and its timezone.
        if tz.starts_with(char::is_whitespace) {
            return None;
        }
        // Preserve uppercase `'Z'` as canonical UTC marker rather than converting to `"+00:00"`.
        if t == "Z" {
            return Some(String::from("Z"));
        }
        // Strict XML Schema timezone requires exact signed 6-byte `±HH:MM` (no `z`, `±HH`, `±HHMM`, or `-00:00`).
        let rest = t.strip_prefix('+').or_else(|| t.strip_prefix('-'))?;
        if rest.len() == 5
            && rest.as_bytes().get(2) == Some(&b':')
            && rest.get(..2).is_some_and(|h| h.bytes().all(|b| b.is_ascii_digit()))
            && rest.get(3..).is_some_and(|m| m.bytes().all(|b| b.is_ascii_digit()))
        {
            // Range check (`±14:00`) and `-00:00` rejection happen inside `normalize_numeric_tz`.
            return normalize_numeric_tz(t, check_policy);
        }
        // Any non-matching strict suffix (textual zone ID, short offset, etc.) fails.
        return None;
    }
    // Lax mode: preserve `"Z"`/`"z"` as canonical `"Z"`, map bare `GMT`/`UTC` to `"+00:00"`.
    if t == "Z" || t == "z" {
        return Some(String::from("Z"));
    }
    if t.eq_ignore_ascii_case("GMT") || t.eq_ignore_ascii_case("UTC") {
        return Some(String::from("+00:00"));
    }
    // Lax `GMT±...` / `UTC±...` strips prefix and delegates numeric offset normalization.
    if let Some(r) = t
        .strip_prefix("GMT")
        .or_else(|| t.strip_prefix("UTC"))
        .or_else(|| t.strip_prefix("gmt"))
        .or_else(|| t.strip_prefix("utc"))
    {
        if r.starts_with('+') || r.starts_with('-') {
            return normalize_numeric_tz(r, check_policy);
        }
        // Reject bare suffixes like `"GMTfoo"` instead of guessing.
        return None;
    }
    // Fallback for bare numeric offsets (`±H`, `±HH`, `±HHMM`, `±HH:MM`, or Lax `-00:00`).
    normalize_numeric_tz(t, check_policy)
}

/// Parses a DFDL text calendar string into a canonical XML Schema lexical value using default options.
///
/// Test-only convenience wrapper forwarding to `parse_calendar_from_text_with_opts` with
/// `CalendarParseOpts::default()`.
///
/// # Arguments
/// * `s` - Raw input text (prior to pad trimming).
/// * `pattern_opt` - Optional explicit ICU/LDML calendar pattern (`None` selects implicit ISO mode).
/// * `pad_char` - Optional pad character string used with `trim_kind`.
/// * `trim_kind` - DFDL trimming direction (`None`, `Head`, `Tail`, or `Both`).
/// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - Validation policy (`Strict` or `Lax`).
/// * `first_day_of_week` - Schema-configured first day of week for pattern week fields.
///
/// # Returns
/// `Ok(canonical_iso)` on success, or `Err(DFDLError)` (`Parse` or `SchemaDefinition`) on failure.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt`.
/// * `DFDLErrorKind::Parse` - Empty post-trim text, pattern mismatch, or out-of-range value.
///
/// # Examples
/// ```text
/// // Equivalent to calling `parse_calendar_from_text_with_opts` with `CalendarParseOpts::default()`:
/// parse_calendar_from_text("2024-02-29", None, None, TextTrimKind::None, Date, Strict, Sunday)
/// // -> Ok("2024-02-29")
/// ```
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
// Production paths call `parse_calendar_from_text_with_opts` or `_with_compiled_opts` directly so schema options are preserved.
#[cfg(test)]
pub(crate) fn parse_calendar_from_text(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: dfdl_core::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_opts(
        s,
        pattern_opt,
        pad_char,
        trim_kind,
        simple_type,
        check_policy,
        first_day_of_week,
        CalendarParseOpts::default(),
    )
}

/// Parses a DFDL text calendar string into a canonical XML Schema string with explicit options.
///
/// Compiles `pattern_opt` on demand (when `Some` and non-empty) and delegates to
/// `parse_calendar_from_text_with_compiled_opts`.
///
/// # Arguments
/// * `s` - Raw input text.
/// * `pattern_opt` - Optional explicit calendar pattern; `None` or `Some("")` uses implicit ISO-8601 mode.
/// * `pad_char` - Optional pad character(s) trimmed according to `trim_kind`.
/// * `trim_kind` - DFDL text trimming mode.
/// * `simple_type` - Target `DfdlSimpleType` (`Date`, `Time`, or `DateTime`).
/// * `check_policy` - `Strict` vs `Lax` validation policy.
/// * `first_day_of_week` - First day of week for ICU `w`/`W`/`e`/`c` fields.
/// * `opts` - Calendar options (`default_tz`, `days_in_first_week`, `century_start`, language, DST).
///
/// # Examples
/// ```text
/// // Dynamic pattern compiled on demand when no cached `CompiledCalendarPattern` is available:
/// parse_calendar_from_text_with_opts("03/15/2024", Some("MM/dd/yyyy"), ..., Date, Strict, Sunday, opts)
/// // -> Ok("2024-03-15")
/// ```
///
/// # Returns
/// `Ok(canonical_iso)` on success, or `Err(DFDLError)` (`Parse` or `SchemaDefinition`) on error.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt` or invalid `opts.default_tz`.
/// * `DFDLErrorKind::Parse` - Empty input, pattern mismatch, invalid civil date/time, DST gap
///   under `Strict`, or `TunableLimitExceeded` for years `> 9999`.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_calendar_from_text_with_opts(
    s: &str,
    pattern_opt: Option<&str>,
    pad_char: Option<&str>,
    trim_kind: dfdl_core::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    parse_calendar_from_text_with_compiled_opts(
        s,
        pattern_opt,
        None,
        pad_char,
        trim_kind,
        simple_type,
        check_policy,
        first_day_of_week,
        opts,
    )
}

/// Top-level DFDL text calendar parser supporting both pre-compiled explicit patterns and implicit ISO-8601.
///
/// # Pipeline
/// 1. Validates/borrows `compiled_pattern_opt` (or compiles `pattern_opt` if provided).
/// 2. Trims pad characters per `trim_kind` and whitespace in `Lax` mode (unless `TextTrimKind::None`
///    and the pattern itself begins with literal whitespace). Rejects empty post-trim text.
/// 3. Validates `opts.default_tz` (`dfdl:calendarTimeZone`) up front so invalid time zones emit
///    `SchemaDefinition` errors rather than `Parse` errors.
/// 4. In explicit pattern mode, runs `parse_calendar_with_compiled_opts` (with an ICU4J-parity
///    fallback skipping leading whitespace when `strict_no_trim` is set and the pattern does not
///    start with literal whitespace).
/// 5. In implicit mode, parses `xs:date`, `xs:dateTime`, or `xs:time` lexical forms, enforcing
///    Daffodil's tunable year limit (`0..=9999`), handling `24:00:00` midnight day carry,
///    rolling over overflowing components in `Lax` mode, and applying `default_tz` at the resolved
///    civil date/time.
///
/// # Examples
/// ```text
/// s="2024-02-30",     pattern=None, type=Date,     Lax    -> Ok("2024-03-01")
/// s="2024-02-30",     pattern=None, type=Date,     Strict -> Err(Parse)
/// s="2024-12-31T24:00:00", pattern=None, type=DateTime, Strict -> Ok("2025-01-01T00:00:00")
/// s="10000-01-01",    pattern=None, type=Date,     Lax    -> Err(Parse / TunableLimitExceeded)
/// ```
///
/// # Arguments
/// * `s` - Raw input string from the data stream.
/// * `pattern_opt` - Optional pattern text (`None` or `Some("")` selects implicit mode).
/// * `compiled_pattern_opt` - Optional pre-compiled pattern reused when `raw == pattern_opt`.
/// * `pad_char` - Optional pad character set (`dfdl:textCalendarPadCharacter`).
/// * `trim_kind` - Pad trimming mode (`dfdl:textTrimKind`).
/// * `simple_type` - Target XML Schema calendar type (`Date`, `Time`, `DateTime`).
/// * `check_policy` - `Strict` or `Lax` check policy (`dfdl:calendarCheckPolicy`).
/// * `first_day_of_week` - Schema first day of week (`dfdl:calendarFirstDayOfWeek`).
/// * `opts` - Additional DFDL calendar options (`CalendarParseOpts`).
///
/// # Returns
/// `Ok(canonical_xml_schema_string)` on success.
///
/// # Errors
/// * `DFDLErrorKind::SchemaDefinition` - Invalid `pattern_opt` or invalid `opts.default_tz`.
/// * `DFDLErrorKind::Parse` - Empty value, pattern mismatch, invalid date/time range,
///   non-existent DST gap wall time in `Strict` mode, or `TunableLimitExceeded` for years `> 9999`.
///
/// # Normative References
/// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
/// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176)
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_calendar_from_text_with_compiled_opts(
    s: &str,
    pattern_opt: Option<&str>,
    compiled_pattern_opt: Option<&CompiledCalendarPattern>,
    pad_char: Option<&str>,
    trim_kind: dfdl_core::schema::types::TextTrimKind,
    simple_type: DfdlSimpleType,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    first_day_of_week: dfdl_core::schema::types::CalendarFirstDayOfWeek,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<String> {
    use alloc::string::ToString;

    // Propagate `trim_kind` into `opts` so `parse_calendar_with_compiled_opts` honors `strict_no_trim`.
    // Explicit-pattern parsing only receives `opts` rather than a separate `trim_kind` parameter.
    let mut opts = opts;
    opts.trim_kind = trim_kind;
    // Strict + `TextTrimKind::None` disables implicit whitespace stripping on pattern/implicit values.
    let strict_no_trim = trim_kind == dfdl_core::schema::types::TextTrimKind::None
        && check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict;
    // Reuse pre-compiled pattern when its raw text matches; otherwise compile and validate for `simple_type`.
    // Matching `c.raw == pat` guards against dynamic DFDL pattern expressions returning a different format.
    let compiled_cow = match (pattern_opt.filter(|p| !p.is_empty()), compiled_pattern_opt) {
        (Some(pat), Some(c)) if c.raw == pat => {
            // Re-validate cached pattern fields against the element's `DfdlSimpleType`
            // (a shared pattern cache entry may be reused across Date, Time, or DateTime elements).
            c.validate_for_type(simple_type)?;
            Some(alloc::borrow::Cow::Borrowed(c))
        }
        (Some(pat), _) => Some(alloc::borrow::Cow::Owned(CompiledCalendarPattern::compile(
            pat,
            Some(simple_type),
        )?)),
        // Empty `""` or `None` pattern triggers implicit XML Schema / ISO-8601 parsing below.
        (None, _) => None,
    };
    // Preserve leading whitespace when `TextTrimKind::None` is combined with a pattern starting in whitespace,
    // ensuring leading literal spaces in the pattern (e.g. `" yyyy"`) remain available to match.
    let starts_with_ws_lit = compiled_cow
        .as_deref()
        .is_some_and(|c| c.starts_with_literal_whitespace);
    // Strip pad characters according to `dfdl:textTrimKind`.
    let mut clean = s;
    if trim_kind != dfdl_core::schema::types::TextTrimKind::None {
        if let Some(pad) = pad_char {
            if !pad.is_empty() {
                // Trim only the configured ends (`Head`, `Tail`, or `Both`) matching any char in `pad`.
                clean = match trim_kind {
                    dfdl_core::schema::types::TextTrimKind::Head => {
                        clean.trim_start_matches(|c: char| pad.contains(c))
                    }
                    dfdl_core::schema::types::TextTrimKind::Tail => {
                        clean.trim_end_matches(|c: char| pad.contains(c))
                    }
                    _ => clean.trim_matches(|c: char| pad.contains(c)),
                };
            }
        }
    }
    // In Lax mode, trim surrounding whitespace unless `TextTrimKind::None` protects a leading whitespace literal.
    // Note that Strict mode leaves whitespace intact (explicit pattern fallback handles leading space per ICU4J).
    if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax
        && !(trim_kind == dfdl_core::schema::types::TextTrimKind::None && starts_with_ws_lit)
    {
        clean = clean.trim();
    }
    // Empty text after trimming cannot represent any calendar simple type, even in Lax mode.
    if clean.is_empty() {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Empty text value for {:?}", simple_type),
        ));
    }

    // Human-readable XML Schema type label for diagnostic error messages.
    let type_name = match simple_type {
        DfdlSimpleType::Date => "xs:date",
        DfdlSimpleType::Time => "xs:time",
        DfdlSimpleType::DateTime => "xs:dateTime",
        // Fallback label when non-calendar types invoke this helper defensively.
        _ => "calendar",
    };

    // Validate `dfdl:calendarTimeZone` syntax and resolvability up front (SchemaDefinitionError on failure)
    // so invalid schema properties fail deterministically even when every input carries an explicit offset.
    if let Some(dtz) = opts.default_tz {
        super::iso::validate_calendar_time_zone(dtz)?;
        // Probe against non-DST winter date `2020-01-01` to ensure `dtz` resolves in TZDB / fixed offset,
        // without triggering false failures from nonexistent DST spring-forward instants.
        if normalize_calendar_tz_for_date(dtz, 2020, 1, 1, false, check_policy).is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
            ));
        }
    }

    // Explicit pattern branch: delegate to compiled ICU/LDML token parser.
    if let Some(compiled) = compiled_cow.as_deref() {
        if let Some(parsed) = parse_calendar_with_compiled_opts(
            clean,
            compiled,
            simple_type,
            check_policy,
            first_day_of_week,
            opts,
        ) {
            return Ok(parsed);
        } else if strict_no_trim
            && !starts_with_ws_lit
            && clean.starts_with(char::is_whitespace)
        {
            // TDML/ICU4J parity (Aligned_Data.tdml::implicitAlignmentDateT2/TimeT/DateTimeT):
            // ICU SimpleDateFormat skips leading whitespace before explicit calendar patterns
            // even when calendarCheckPolicy="strict" and textTrimKind="none" (trailing space stays rejected).
            if let Some(parsed) = parse_calendar_with_compiled_opts(
                clean.trim_start(),
                compiled,
                simple_type,
                check_policy,
                first_day_of_week,
                opts,
            ) {
                return Ok(parsed);
            }
        }
        // Surface diagnostic Parse Error including both `clean` input and compiled pattern text.
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse {} from text: '{}' with pattern '{}'", type_name, clean, compiled.raw),
        ));
    }

    // Helper closure resolving `opts.default_tz` at a concrete wall-clock instant for implicit mode,
    // distinguishing DST gap rejections (`Parse`) from invalid zone definitions (`SchemaDefinition`).
    let default_tz_norm = |y_dst: i64,
                           m_dst: usize,
                           d_dst: i64,
                           h_dst: u32,
                           min_dst: u32,
                           sec_dst: u32,
                           eff_obs_dst: bool,
                           reject_gap: bool|
     -> DFDLResult<String> {
        if let Some(dtz) = opts.default_tz {
            // Whitespace-only or empty `dfdl:calendarTimeZone=""` disables fallback offset synthesis.
            if !dtz.trim().is_empty() {
                return normalize_calendar_tz_for_date_at_hms(
                    dtz,
                    y_dst,
                    m_dst,
                    d_dst,
                    h_dst,
                    min_dst,
                    sec_dst,
                    eff_obs_dst,
                    reject_gap,
                    check_policy,
                )
                .ok_or_else(|| {
                    // When `reject_gap` is set, a `None` result indicates a non-existent spring-forward
                    // wall clock time in a valid zone; otherwise `dtz` itself could not be resolved.
                    if reject_gap {
                        DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Non-existent DST wall time in time zone '{}' for '{}'",
                                dtz, s
                            ),
                        )
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", dtz),
                        )
                    }
                });
            }
        }
        // Empty/unset `dfdl:calendarTimeZone` yields zoneless canonical XML Schema output (`""`).
        Ok(String::new())
    };

    // Implicit ISO-8601 parsing branch dispatched by XML Schema calendar simple type.
    match simple_type {
        // Implicit XML Schema `xs:date`: `[-]YYYY-MM-DD[Z|±HH:MM]`.
        DfdlSimpleType::Date => {
            // Strip an optional leading '-' sign for negative (BCE) ISO dates before splitting on '-',
            // keeping `parts[0]` aligned with the unsigned year digits.
            let (neg_sign, body) = if let Some(rest) = clean.strip_prefix('-') {
                ("-", rest)
            } else {
                ("", clean)
            };
            // Split on `'-'` to inspect year and month tokens (day+tz is sliced directly below).
            let parts: Vec<&str> = body.split('-').collect();
            let year_str = parts.first().copied().unwrap_or("");
            // Enforce Daffodil tunable year limit `maxValidYear = 9999` before generic syntax rejections
            // so e.g. `10000-01-01` or `-10000-01-01` reports `TunableLimitExceeded` rather than a plain format error.
            if let Ok(y) = year_str.parse::<u64>() {
                if y > 9999 {
                    // Preserve `DFDLErrorCode::TunableLimitExceeded` so TDML negative tests can match the exact error code.
                    let msg = alloc::format!(
                        "Parse Error: Tunable Limit Exceeded Error: Year {} is not within the limits of minValidYear (0) and maxValidYear (9999)",
                        y
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg)
                        .with_code(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded));
                }
            }
            // Require at least 3 `-`-separated segments (`parts.len() >= 3` permits a 4th segment when a negative
            // timezone offset like `-05:00` follows the day), 4+ year digits, ASCII digits only, and `u32` range.
            let year_digits_ok = year_str.bytes().all(|b| b.is_ascii_digit());
            if parts.len() < 3 || year_str.len() < 4 || !year_digits_ok || year_str.parse::<u32>().is_err() {
                // Reject malformed year tokens (`2024`, missing month/day hyphens, or non-digit characters).
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            // Extract month digits and isolate `day_and_tz` directly after `YYYY-MM-`.
            // Guard `is_ascii_digit()` so `.parse::<u32>()` cannot accept signed tokens like `+5`.
            let m_str = parts.get(1).copied().unwrap_or("");
            let m_digits_ok = !m_str.is_empty() && m_str.bytes().all(|b| b.is_ascii_digit());
            let m_res = if m_digits_ok { m_str.parse::<u32>().ok() } else { None };
            // Slice past `year_str` + `'-'` + `m_str` + `'-'` by exact byte lengths so negative TZ suffixes
            // (e.g. `-05:00`) stay intact inside `day_and_tz`.
            // Example: `"-0044-03-15-05:00"` -> `body = "0044-03-15-05:00"` -> `day_and_tz = "15-05:00"`.
            let day_and_tz = body
                .get(year_str.len().saturating_add(1).saturating_add(m_str.len()).saturating_add(1)..)
                .unwrap_or("");
            // Scan leading ASCII digits of day-of-month; everything after `day_end` is the timezone/trailing slice.
            let day_end = day_and_tz
                .char_indices()
                .find(|(_, c)| !c.is_ascii_digit())
                .map(|(i, _)| i)
                .unwrap_or(day_and_tz.len());
            // Split contiguous day digits from optional timezone suffix (`"15"` / `"-05:00"`).
            let day_str = day_and_tz.get(..day_end).unwrap_or("");
            let tz_part = day_and_tz.get(day_end..).unwrap_or("");
            // Strict XML Schema lexical rules for `xs:date`:
            // - 2-digit month (`MM`) and 2-digit day (`DD`),
            // - no redundant leading zero on >4-digit expanded years (e.g. `02024`),
            // - under `strict_no_trim`, no stray trailing whitespace after date or timezone.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
                && (m_str.len() != 2
                    || day_str.len() != 2
                    || (year_str.len() > 4 && year_str.starts_with('0'))
                    || (strict_no_trim
                        && !tz_part.is_empty()
                        && (tz_part.trim().is_empty() || tz_part.ends_with(char::is_whitespace))))
            {
                // Enforce canonical fixed field widths and strict trailing-whitespace prohibition.
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                ));
            }
            // Require valid parsed unsigned month and day integers.
            let d_res = day_str.parse::<u32>().ok();
            let (m, d) = match (m_res, d_res) {
                (Some(m), Some(d)) => (m, d),
                _ => {
                    // Emit range diagnostic when month or day failed integer parsing (including empty `day_str`).
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                    ));
                }
            };
            // Reject `-0000` (XML Schema 1.0 forbids negative sign on year zero).
            let mut y_val = year_str.parse::<i32>().unwrap_or(1970);
            if !neg_sign.is_empty() {
                if y_val == 0 {
                    // Negative zero year `-0000` is invalid in both Strict and Lax XML Schema dates.
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    ));
                }
                // Negate positive year magnitude for BCE proleptic representation (`-2012` = 2013 BC).
                y_val = y_val.saturating_neg();
            }
            // Validate civil month (`1..=12`) and month-length bounds (including leap Feb 29),
            // rejecting out-of-range dates in Strict mode or rolling over in Lax mode.
            let m_norm = m as usize;
            let d_norm = i64::from(d);
            let is_valid = (1..=12).contains(&m) && (1..=days_in_month(i64::from(y_val), m_norm)).contains(&d_norm);
            if !is_valid && check_policy != dfdl_core::schema::types::CalendarCheckPolicy::Lax {
                // Reject invalid month numbers or days beyond month length under Strict check policy.
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}' (date value not in valid range)", s),
                ));
            }
            let (res_y, res_m, res_d) = if !is_valid {
                // Lax rollover: `ymd_to_days` folds overflow months/days, `days_to_ymd` reconstructs civil date.
                let total_days = ymd_to_days(i64::from(y_val), m_norm, d_norm);
                days_to_ymd(total_days)
            } else {
                // Preserve valid in-bounds civil components without epoch conversion overhead.
                (i64::from(y_val), m_norm, d_norm)
            };
            // Normalize explicit timezone suffix or synthesize `default_tz` at noon (`12:00:00`) with DST.
            // Noon avoids midnight DST gap transitions while preserving the date's standard/daylight offset.
            let tz_out = if tz_part.trim().is_empty() {
                // Zoneless date: resolve `dfdl:calendarTimeZone` (returns `""` if unset).
                default_tz_norm(res_y, res_m, res_d, 12, 0, 0, opts.calendar_observe_dst, false)?
            } else {
                // Explicit suffix: validate XML Schema timezone syntax and range (`Z` or `±HH:MM`).
                normalize_timezone_suffix(tz_part, check_policy).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:date from text: '{}'", s),
                    )
                })?
            };
            // Format canonical `[-]YYYY-MM-DD[Z|±HH:MM]` output via `format_iso_year`.
            // Safe `try_from` fallback to 1970 is unreachable in practice since year magnitude <= 9999 + Lax carry.
            let y_fmt = format_iso_year(i32::try_from(res_y).unwrap_or(1970));
            Ok(alloc::format!("{}-{:02}-{:02}{}", y_fmt, res_m, res_d, tz_out))
        }
        // Implicit ISO-8601 `xs:dateTime`: `<date>T<time>[tz]` (supports `24:00:00` day rollover).
        DfdlSimpleType::DateTime => {
            // Note: time parsing tracks `extra_days` so `"24:00:00"` advances `(dy, dm, dd)` by `+1`.
            // Reject RFC-3339 `-00:00` unknown offset and textual zone names (`GMT`/`UTC`) on implicit `xs:dateTime`,
            // as XML Schema `xs:dateTime` requires numeric `±HH:MM` or `Z` in implicit lexical space.
            // Checked up front across both `Strict` and `Lax` (unlike standalone `xs:time`, where `Lax`
            // allows `normalize_timezone_suffix` to coerce `-00:00`/`GMT`/`UTC` to `+00:00`).
            if clean.ends_with("-00:00")
                || clean.ends_with("-0000")
                || clean.ends_with("-00")
                || clean.ends_with("GMT")
                || clean.ends_with("UTC")
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}'", s),
                ));
            }
            // Strict requires `'T'` separator; Lax also accepts a single space `' '` (ISO 8601 convenience).
            // Splitting once leaves any further spaces in `time_str` to be caught or normalized there.
            let (date_str, time_str) = if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict {
                clean.split_once('T')
            } else {
                clean.split_once('T').or_else(|| clean.split_once(' '))
            }
            .ok_or_else(|| {
                // Missing `'T'` (or `' '` in Lax) separator between date and time components.
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}'", s),
                )
            })?;
            // Reject any timezone suffix attached to the date component before 'T' (DFDL §13.11 / P1-34),
            // e.g. `2024-01-15+02:00T12:00:00`, by requiring strictly 3 ASCII-digit segments.
            let date_no_lead = date_str.strip_prefix('-').unwrap_or(date_str);
            let mut date_parts = date_no_lead.split('-');
            let date_valid_3_parts = matches!(
                (date_parts.next(), date_parts.next(), date_parts.next(), date_parts.next()),
                (Some(y), Some(m), Some(d), None)
                    if !y.is_empty()
                        && y.bytes().all(|b| b.is_ascii_digit())
                        && !m.is_empty()
                        && m.bytes().all(|b| b.is_ascii_digit())
                        && !d.is_empty()
                        && d.bytes().all(|b| b.is_ascii_digit())
            );
            if !date_valid_3_parts {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' (unexpected timezone before 'T')", s),
                ));
            }
            // Parse the date portion zonelessly without re-trimming; `default_tz` is deferred until
            // time parsing and day rollover produce the true final `(dy, dm, dd, hh, mm, ss)`.
            let date_only_opts = CalendarParseOpts {
                default_tz: None,
                days_in_first_week: opts.days_in_first_week,
                century_start: opts.century_start,
                calendar_language: opts.calendar_language,
                calendar_observe_dst: opts.calendar_observe_dst,
                trim_kind: dfdl_core::schema::types::TextTrimKind::None,
            };
            // Recursive implicit `Date` parse yields canonical zoneless `[-]YYYY-MM-DD` (including Lax date carry).
            let date_parsed = parse_calendar_from_text_with_opts(
                date_str,
                None,
                None,
                dfdl_core::schema::types::TextTrimKind::None,
                DfdlSimpleType::Date,
                check_policy,
                first_day_of_week,
                date_only_opts,
            )
            .map_err(|e| {
                // Preserve `TunableLimitExceeded` error code if the year exceeded `maxValidYear`.
                if e.code == Some(dfdl_core::error::DFDLErrorCode::TunableLimitExceeded) {
                    e
                } else {
                    // Wrap underlying date failure with outer `xs:dateTime` context.
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                    )
                }
            })?;
            // Parse time portion, receiving any `24:00:00` or Lax rollover `extra_days`.
            let (time_only_str, extra_days, had_explicit_tz) =
                parse_implicit_time_with_rollover(time_str, s, check_policy, opts).map_err(|e| {
                    // Preserve original error kind while adding outer `xs:dateTime` input context.
                    DFDLError::new(
                        e.kind,
                        &alloc::format!("Parse Error: Unable to parse xs:dateTime from text: '{}' ({})", s, e),
                    )
                })?;
            // Carry `extra_days` onto the parsed date when midnight (`24:00:00`) or overflow rollover occurred.
            let (final_date, dy, dm, dd) = {
                // Reconstruct signed `(dy, dm, dd)` from canonical `date_parsed` (`[-]YYYY-MM-DD`).
                // Leading `'-'` is stripped prior to splitting so negative BCE years decode with `-dy`.
                let (neg_sign, d_body) = if let Some(rest) = date_parsed.strip_prefix('-') {
                    (true, rest)
                } else {
                    (false, date_parsed.as_str())
                };
                // Split `YYYY-MM-DD` emitted by the recursive `Date` parser above.
                let dp: Vec<&str> = d_body.split('-').collect();
                let dy = dp.first().and_then(|v| v.parse::<i64>().ok()).unwrap_or(1970);
                // Reapply proleptic negative sign when the original date was BCE.
                let dy = if neg_sign { dy.saturating_neg() } else { dy };
                let dm = dp.get(1).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
                let dd = dp.get(2).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
                if extra_days > 0 {
                    // Add `extra_days` in epoch-day space to handle month/year/leap-year rollovers accurately.
                    let total_days = ymd_to_days(dy, dm, dd).saturating_add(i64::from(extra_days));
                    let (ry, rm, rd) = days_to_ymd(total_days);
                    // Reformat carried year with 4-digit zero padding and optional `-` sign.
                    let y_fmt = format_iso_year(i32::try_from(ry).unwrap_or(1970));
                    (alloc::format!("{}-{:02}-{:02}", y_fmt, rm, rd), ry, rm, rd)
                } else {
                    // Fast path when no midnight/overflow day carry occurred.
                    (date_parsed, dy, dm, dd)
                }
            };
            // If no explicit timezone was present on `time_str`, resolve `default_tz` at the final wall time,
            // rejecting nonexistent spring-forward DST gaps when `Strict`.
            let tz_append = if !had_explicit_tz {
                // Byte indices `..2`, `3..5`, `6..8` are ASCII-safe because `time_only_str` begins with `HH:MM:SS`.
                let dt_hour = time_only_str
                    .get(..2)
                    .and_then(|hs| hs.parse::<u32>().ok())
                    .unwrap_or(12);
                let dt_min = time_only_str
                    .get(3..5)
                    .and_then(|ms| ms.parse::<u32>().ok())
                    .unwrap_or(0);
                let dt_sec = time_only_str
                    .get(6..8)
                    .and_then(|ss| ss.parse::<u32>().ok())
                    .unwrap_or(0);
                // Resolve schema `dfdl:calendarTimeZone` using rolled-over `(dy, dm, dd)` and canonical `HH:MM:SS`.
                default_tz_norm(
                    dy,
                    dm,
                    dd,
                    dt_hour,
                    dt_min,
                    dt_sec,
                    opts.calendar_observe_dst,
                    check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict,
                )?
            } else {
                // Explicit timezone suffix is already embedded at the end of `time_only_str`.
                String::new()
            };
            // Combine canonical date, `'T'` separator, canonical time, and optional fallback timezone.
            Ok(alloc::format!("{}T{}{}", final_date, time_only_str, tz_append))
        }
        // Implicit XML Schema `xs:time`: `HH:MM:SS[.fff][Z|±HH:MM]`.
        DfdlSimpleType::Time => {
            // Parse implicit `xs:time`; XML Schema `xs:time` discards day carry (e.g. `24:00:00` -> `00:00:00`),
            // and `default_tz` resolves against fixed winter date `2020-01-01 12:00:00` with DST disabled.
            let (time_only_str, _, had_explicit_tz) =
                parse_implicit_time_with_rollover(clean, s, check_policy, opts)?;
            let tz_append = if !had_explicit_tz {
                // Append fallback timezone without DST or gap rejection (`xs:time` has no calendar date).
                default_tz_norm(2020, 1, 1, 12, 0, 0, false, false)?
            } else {
                // Explicit timezone suffix is already included in `time_only_str`.
                String::new()
            };
            Ok(alloc::format!("{}{}", time_only_str, tz_append))
        }
        // Non-calendar simple types pass through trimmed text untouched.
        _ => Ok(clean.to_string()),
    }
}

/// Parses an implicit XML Schema `xs:time` slice (`HH:MM[:SS[.fff]][tz]`) with rollover tracking.
///
/// Splits `clean` at the first character outside `[0-9:.]` into the time core and optional
/// timezone suffix, validates or normalizes the timezone via `normalize_timezone_suffix`,
/// checks `HH:MM:SS` syntax (requiring 3 two-digit parts in `Strict`, allowing `HH:MM` and
/// overflow carry in `Lax`), strips trailing zeros from fractional seconds per canonical
/// XML Schema rules, and converts `24:00:00(.0*)` into `00:00:00` with `extra_days = 1`.
///
/// # Edge Cases
/// * `24:00:00`, `24:00:00.0`, and `24:00:00.000` are valid in both `Strict` and `Lax`,
///   canonicalizing to `"00:00:00"` with `extra_days = 1` (for `xs:dateTime` day carry).
/// * `24:00:01` and `24:00:00.1` fail in `Strict` and carry `+1` day in `Lax`.
/// * A trailing decimal point with zero fraction digits (`"12:00:00."`) is rejected.
/// * Negative-zero offsets (`"-00:00"`, `"-0000"`, `"-00"`) fail non-`Lax` policies.
///
/// # Examples
/// ```text
/// clean="24:00:00.00Z", Strict -> Ok(("00:00:00Z", 1, true))
/// clean="12:30:45.500", Strict -> Ok(("12:30:45.5", 0, false))
/// clean="25:61:61",     Lax    -> Ok(("02:02:01", 1, false))
/// clean="12:30",        Lax    -> Ok(("12:30:00", 0, false))
/// clean="12:30",        Strict -> Err(Parse)
/// ```
///
/// # Arguments
/// * `clean` - Trimmed input time substring (either standalone `xs:time` or post-`'T'` `xs:dateTime`).
/// * `orig` - Original raw input string used in diagnostic `Parse Error` messages.
/// * `check_policy` - `Strict` (exact 2-digit `HH:MM:SS`, `00..=23` or `24:00:00`) vs `Lax`.
/// * `opts` - Calendar options checked for `TextTrimKind::None` trailing-whitespace strictness.
///
/// # Returns
/// `Ok((canonical_time_with_tz, extra_days, had_explicit_tz))` where `extra_days` is the
/// number of days carried forward by `24:00:00` (`1`) or `Lax` time overflow.
///
/// # Errors
/// * `DFDLErrorKind::Parse` - Malformed `HH:MM:SS`, invalid timezone suffix, trailing
///   whitespace under `strict_no_trim`, or out-of-range HMS values in `Strict` mode.
///
/// # Normative References
/// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:time` lexical & canonical representation)
/// * [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174)
fn parse_implicit_time_with_rollover(
    clean: &str,
    orig: &str,
    check_policy: dfdl_core::schema::types::CalendarCheckPolicy,
    opts: CalendarParseOpts<'_>,
) -> DFDLResult<(String, u32, bool)> {
    // Non-Lax policies reject negative-zero UTC offsets (`-00:00`, `-0000`, `-00`)
    // per XML Schema 1.0 timezone rules; Lax lets `normalize_timezone_suffix` map them to `+00:00`.
    if (clean.ends_with("-00:00") || clean.ends_with("-0000") || clean.ends_with("-00"))
        && check_policy != dfdl_core::schema::types::CalendarCheckPolicy::Lax
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // At least one `':'` separator is mandatory for implicit `xs:time` (`HH:MM`).
    if !clean.contains(':') {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Split time body from trailing timezone suffix at the first character outside `[0-9:.]`
    // (such as `'Z'`, `'+'`, `'-'`, `' '`, or a textual zone identifier).
    let split_pos = clean
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit() && *c != ':' && *c != '.')
        .map(|(i, _)| i)
        .unwrap_or(clean.len());
    // Note: `split_pos` is a char boundary yielded by `char_indices()`, so direct slicing is UTF-8 safe.
    let time_no_tz = &clean[..split_pos];
    let tz_suffix = &clean[split_pos..];
    let strict_no_trim = check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
        && opts.trim_kind == dfdl_core::schema::types::TextTrimKind::None;
    // Reject stray trailing whitespace when `Strict` + `TextTrimKind::None` is active
    // (either spaces alone after the time or whitespace following a timezone suffix).
    if strict_no_trim
        && !tz_suffix.is_empty()
        && (tz_suffix.trim().is_empty() || tz_suffix.ends_with(char::is_whitespace))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Validate and canonicalize the extracted timezone suffix (empty string when zoneless).
    let norm_tz = normalize_timezone_suffix(tz_suffix, check_policy).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
        )
    })?;
    // Remember whether an explicit timezone was supplied so `DateTime`/`Time` skips `default_tz`.
    let had_explicit_tz = !norm_tz.is_empty();
    // Split `HH:MM[:SS[.fff]]`; Strict requires all 3 colon-separated components while Lax permits `HH:MM`.
    let time_parts: Vec<&str> = time_no_tz.split(':').collect();
    if time_parts.len() < 2
        || time_parts.len() > 3
        || (check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
            && time_parts.len() != 3)
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Extract hour and minute digit slices; Strict enforces exact 2-digit zero-padded widths.
    let h_str = time_parts.first().copied().unwrap_or("");
    let m_str = time_parts.get(1).copied().unwrap_or("");
    if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
        && (h_str.len() != 2 || m_str.len() != 2)
    {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}'", orig),
        ));
    }
    // Verify ASCII digits exclusively because Rust `parse::<u32>()` otherwise accepts a leading `'+'`.
    let h_res = if h_str.bytes().all(|b| b.is_ascii_digit()) {
        h_str.parse::<u32>().ok()
    } else {
        // Non-digit character inside hour slice invalidates the time value.
        None
    };
    let m_res = if m_str.bytes().all(|b| b.is_ascii_digit()) {
        m_str.parse::<u32>().ok()
    } else {
        // Non-digit character inside minute slice invalidates the time value.
        None
    };
    // Parse seconds and optional fractional seconds, stripping trailing fractional zeros per XSD canonical form.
    let (s_res, frac_str) = if time_parts.len() >= 3 {
        let sec_part = time_parts.get(2).copied().unwrap_or("0");
        if let Some((s_sec, frac)) = sec_part.split_once('.') {
            // Strict requires 2-digit whole seconds (`SS.fff`), and all modes require >= 1 fractional digit.
            if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict && s_sec.len() != 2 {
                // Wrong whole-second width before `.` under Strict mode.
                (None, String::new())
            } else if !frac.is_empty()
                && frac.bytes().all(|b| b.is_ascii_digit())
                && s_sec.bytes().all(|b| b.is_ascii_digit())
            {
                // Strip trailing `'0'` digits from fractional seconds; omit `.` if all zeros remain.
                let trimmed_frac = frac.trim_end_matches('0');
                let canon_frac = if trimmed_frac.is_empty() {
                    String::new()
                } else {
                    alloc::format!(".{}", trimmed_frac)
                };
                // Parse whole seconds (`frac` is kept at arbitrary precision without float rounding).
                (s_sec.parse::<u32>().ok(), canon_frac)
            } else {
                // Reject empty fractions (trailing `.`) or non-digit seconds/fraction characters.
                (None, String::new())
            }
        } else if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Strict
            && sec_part.len() != 2
        {
            // Without fractional part, Strict still mandates exactly 2 digits for seconds.
            (None, String::new())
        } else if sec_part.bytes().all(|b| b.is_ascii_digit()) {
            // Valid integer seconds with no fractional part.
            (sec_part.parse::<u32>().ok(), String::new())
        } else {
            // Non-digit character in seconds slice fails parsing.
            (None, String::new())
        }
    } else {
        // Lax `HH:MM` omits seconds and defaults them to `00`.
        (Some(0), String::new())
    };
    // Unwrap validated hour, minute, and second integers, or fail with range diagnostic.
    let (h, min, sec) = match (h_res, m_res, s_res) {
        (Some(h), Some(min), Some(sec)) => (h, min, sec),
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    };
    // XML Schema `24:00:00(.0*)` represents end-of-day midnight (`00:00:00` + 1 day) even in Strict mode;
    // any non-zero minute, second, or fraction above `24:00:00` falls through to range/overflow handling below.
    let frac_all_zero = frac_str.trim_start_matches('.').bytes().all(|b| b == b'0');
    if h == 24 && min == 0 && sec == 0 && frac_all_zero {
        // Canonicalize `24:00:00` to `00:00:00` and signal 1 rollover day to `xs:dateTime`.
        return Ok((
            alloc::format!("00:00:00{}{}", frac_str, norm_tz),
            1,
            had_explicit_tz,
        ));
    }
    // Carry overflowing seconds/minutes/hours in Lax mode; reject out-of-range fields in Strict mode.
    if h > 23 || min > 59 || sec > 59 {
        if check_policy == dfdl_core::schema::types::CalendarCheckPolicy::Lax {
            // Propagate excess seconds -> minutes -> hours -> full 24h days with checked/saturating math.
            let extra_min = sec.checked_div(60).unwrap_or(0);
            let s_norm = sec.checked_rem(60).unwrap_or(0);
            // Fold minute carry into hours before rolling total hours into days.
            let total_min = min.saturating_add(extra_min);
            let extra_hr = total_min.checked_div(60).unwrap_or(0);
            let m_norm = total_min.checked_rem(60).unwrap_or(0);
            // Accumulate day carry (`extra_days`) and wrap hour modulo 24.
            let total_hr = h.saturating_add(extra_hr);
            let extra_days = total_hr.checked_div(24).unwrap_or(0);
            let h_norm = total_hr.checked_rem(24).unwrap_or(0);
            return Ok((
                alloc::format!("{:02}:{:02}:{:02}{}{}", h_norm, m_norm, s_norm, frac_str, norm_tz),
                extra_days,
                had_explicit_tz,
            ));
        } else {
            // Reject out-of-range `HH`, `MM`, or `SS` (including `24:00:01+`) in Strict mode.
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Unable to parse xs:time from text: '{}' (time value not in valid range)", orig),
            ));
        }
    }
    // Normal in-range time (`00:00:00..=23:59:59[.fff]`) requires zero rollover days.
    Ok((
        alloc::format!("{:02}:{:02}:{:02}{}{}", h, min, sec, frac_str, norm_tz),
        0,
        had_explicit_tz,
    ))
}
