//! Generic IANA/Olson timezone and DST resolution backed by `jiff`.
//!
//! Replaces hardcoded zone/offset lookup tables and manual DST transition formulas
//! with the bundled IANA rearguard TZDB (`jiff::tz::TimeZoneDatabase::bundled`)
//! while keeping a small alias map for non-IANA CLDR/ICU/DFDL abbreviations
//! (`EDT`, `EST`, `Eastern Time`, `usnyc`, ...).
//!
//! # Architecture Role
//!
//! Serves both compile-time schema validation and runtime calendar parse/unparse paths:
//! - `super::iso` calls `lookup_tz_standard_offset_minutes` to validate
//!   `dfdl:calendarTimeZone` values and convert zone names to base offsets.
//! - `super::format` and `kernel::unparser::element::text` call
//!   `effective_tz_offset_minutes_at_hms` when formatting calendar values without an
//!   explicit Infoset offset.
//! - `kernel::parser::calendar::parse` uses `MULTI_WORD_TZ_ALIASES` for mid-pattern
//!   `z`/`v` display-name matching and `effective_tz_offset_minutes_at_hms` to resolve
//!   parsed zone names into UTC offsets.
//!
//! # Key Invariants
//!
//! - **Exact-case IANA matching**: `lookup_bundled_iana` rejects case-folded matches
//!   (such as `"america/new_york"`) and synthetic `"Etc/Unknown"`.
//! - **Rearguard DST semantics**: `jiff`'s bundled database uses IANA rearguard format,
//!   so `Dst::No` (`is_std()`) reflects standard winter time even in negative-DST zones
//!   like `Europe/Dublin`.
//! - **Gap and fold handling**: Fall-back folds always select the earlier (pre-fold)
//!   offset; spring-forward gaps either return `None` (`reject_gap = true`, strict
//!   parsing) or resolve to the post-gap offset (`reject_gap = false`, lax/unparse).
//! - **Bounds safety**: Out-of-range years (outside `-9999..=9999`) or invalid civil
//!   dates (such as Feb 30) fall back to the zone's reference standard offset instead
//!   of panicking.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties: `calendarTimeZone`, `calendarObserveDST`)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar pattern timezone symbols `z`, `v`, `V`, `Z`)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Timezone and DST evaluation rules)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Date/time value space and timezone offsets)
//! - [IANA Time Zone Database](https://www.iana.org/time-zones)

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};

/// Resolved time zone descriptor returned by `resolve_tz_name`.
///
/// Distinguishes full IANA zones (which carry historical and future DST transition
/// rules) from non-IANA fixed-offset abbreviations or display names whose UTC offset
/// is constant regardless of date or `dfdl:calendarObserveDST`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedTz {
    /// Official IANA time zone loaded from `jiff`'s bundled rearguard TZDB.
    Iana(TimeZone),
    /// Fixed UTC offset in whole minutes (east positive, west negative) for non-IANA aliases.
    FixedMinutes(i32),
}

/// Multi-word non-IANA display timezone aliases recognized in mid-pattern text parsing (`z`/`v`).
///
/// Ordered so specific standard/daylight names (e.g., `"Eastern Standard Time"`) are
/// checked before shorter generic metazone names (e.g., `"Eastern Time"`) when scanning
/// unquoted input text in `kernel::parser::calendar::parse`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Pattern symbols `z` and `v`)
pub const MULTI_WORD_TZ_ALIASES: &[&str] = &[
    "Eastern Standard Time",
    "Central Standard Time",
    "Mountain Standard Time",
    "Pacific Standard Time",
    "Eastern Daylight Time",
    "Central Daylight Time",
    "Mountain Daylight Time",
    "Pacific Daylight Time",
    "Los Angeles Time",
    "Eastern Time",
    "Central Time",
    "Mountain Time",
    "Pacific Time",
];

/// Maximum byte length permitted for canonical IANA time zone identifiers.
const MAX_IANA_TZ_NAME_BYTES: usize = 64;

/// Looks up an IANA time zone from `jiff`'s bundled rearguard TZDB using exact-case
/// matching and rejecting synthetic `Etc/Unknown`.
///
/// Enforces an explicit length and ASCII character allowlist before querying `jiff`
/// so malformed, path-traversal, or oversized untrusted strings fail closed immediately.
///
/// # Arguments
///
/// - `name`: Candidate canonical IANA zone identifier (e.g. `"America/New_York"`).
///
/// # Returns
///
/// `Some(TimeZone)` if `name` exists in the bundled TZDB, is not `Etc/Unknown`, and
/// matches `tz.iana_name()` byte-for-byte with identical casing; otherwise `None`.
fn lookup_bundled_iana(name: &str) -> Option<TimeZone> {
    // Reject empty, oversized, or non-IANA-alphabet inputs before calling `jiff`.
    if name.is_empty()
        || name.len() > MAX_IANA_TZ_NAME_BYTES
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+'))
    {
        return None;
    }
    // Query `jiff`'s bundled rearguard TZDB; returns `Err` for unknown identifiers.
    let tz = TimeZoneDatabase::bundled().get(name).ok()?;
    // Enforce exact-case matching (jiff lookups may normalize case) and reject `Etc/Unknown`.
    if tz.is_unknown() || tz.iana_name() != Some(name) {
        return None;
    }
    Some(tz)
}

/// Resolves an IANA time zone identifier or CLDR/DFDL timezone alias.
///
/// Resolution order:
/// 1. Empty/whitespace-only inputs yield `None`.
/// 2. Literal `"Z"` maps to `TimeZone::UTC`.
/// 3. Exact-case bundled IANA identifiers resolve via `lookup_bundled_iana`.
/// 4. Non-IANA CLDR metazone names, short UN/LOCODE-style IDs (`usnyc`, `uslax`), and
///    common regional abbreviations map to either their backing IANA zone (when DST
///    varies by date) or a fixed minute offset.
///
/// # Arguments
///
/// - `name`: Timezone identifier or alias string (leading/trailing whitespace is trimmed).
///
/// # Returns
///
/// `Some(ResolvedTz)` for recognized zones and aliases, or `None` for unknown names or
/// numeric offsets (which callers handle via `parse_tz_offset_minutes`).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`)
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Timezone pattern symbols)
pub fn resolve_tz_name(name: &str) -> Option<ResolvedTz> {
    // Normalize surrounding whitespace; empty strings carry no timezone.
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    // ISO-8601 / XSD `"Z"` designator always denotes UTC (+00:00).
    if trimmed == "Z" {
        return Some(ResolvedTz::Iana(TimeZone::UTC));
    }
    // Prefer exact-case IANA TZDB entries before falling back to legacy/CLDR aliases.
    if let Some(iana) = lookup_bundled_iana(trimmed) {
        return Some(ResolvedTz::Iana(iana));
    }
    // Small alias table only for non-IANA CLDR metazone / DFDL abbreviations & display names.
    match trimmed {
        // Generic US metazone names and CLDR short IDs observe regional DST rules.
        "ET" | "Eastern Time" | "usnyc" => {
            lookup_bundled_iana("America/New_York").map(ResolvedTz::Iana)
        }
        "CT" | "Central Time" => lookup_bundled_iana("America/Chicago").map(ResolvedTz::Iana),
        "MT" | "Mountain Time" => lookup_bundled_iana("America/Denver").map(ResolvedTz::Iana),
        "PT" | "Pacific Time" | "uslax" | "Los Angeles Time" => {
            lookup_bundled_iana("America/Los_Angeles").map(ResolvedTz::Iana)
        }
        // Explicit US Standard/Daylight abbreviations encode a fixed UTC offset.
        "EDT" | "Eastern Daylight Time" => Some(ResolvedTz::FixedMinutes(-240)),
        "CDT" | "Eastern Standard Time" | "Central Daylight Time" => {
            Some(ResolvedTz::FixedMinutes(-300))
        }
        "MDT" | "CST" | "Central Standard Time" | "Mountain Daylight Time" => {
            Some(ResolvedTz::FixedMinutes(-360))
        }
        "PDT" | "Mountain Standard Time" | "Pacific Daylight Time" => {
            Some(ResolvedTz::FixedMinutes(-420))
        }
        "AKDT" | "PST" | "Pacific Standard Time" => Some(ResolvedTz::FixedMinutes(-480)),
        "AKST" => Some(ResolvedTz::FixedMinutes(-540)),
        // Common European, Asian, and Oceania fixed-offset abbreviations.
        "BST" => Some(ResolvedTz::FixedMinutes(60)),
        "CEST" => Some(ResolvedTz::FixedMinutes(120)),
        "IST" => Some(ResolvedTz::FixedMinutes(330)),
        "JST" | "KST" => Some(ResolvedTz::FixedMinutes(540)),
        "AEST" => Some(ResolvedTz::FixedMinutes(600)),
        "AEDT" => Some(ResolvedTz::FixedMinutes(660)),
        "NZST" => Some(ResolvedTz::FixedMinutes(720)),
        _ => None,
    }
}

/// Converts a `jiff::tz::Offset` to whole minutes from UTC without unchecked arithmetic.
///
/// # Arguments
///
/// - `offset`: Signed UTC offset from `jiff` (positive east of UTC, negative west).
///
/// # Returns
///
/// Whole minutes from UTC (`offset.seconds() / 60`), defaulting to `0` on overflow.
#[inline]
fn offset_to_minutes(offset: Offset) -> i32 {
    // Use `checked_div` to avoid any unchecked integer division in kernel code.
    offset.seconds().checked_div(60).unwrap_or(0)
}

/// Builds a civil `DateTime` from `(year, month, day, hour, minute, second)`,
/// clamping time-of-day components to valid HMS bounds.
///
/// # Arguments
///
/// - `year`: Proleptic Gregorian year in `jiff`'s supported `i16` range (`-9999..=9999`).
/// - `month`: 1-based month (`1..=12`).
/// - `day`: 1-based day of month (`1..=31`).
/// - `hour`: Hour of day (clamped to `0..=23`; e.g., XSD `24` is clamped before lookup).
/// - `minute`: Minute of hour (clamped to `0..=59`).
/// - `second`: Whole second of minute (clamped to `0..=59`).
///
/// # Returns
///
/// `Some(DateTime)` with `0` subsecond nanoseconds, or `None` if `(year, month, day)` is
/// not a valid Gregorian calendar date (e.g., Feb 30 or out-of-range year).
#[inline]
fn build_civil_datetime(
    year: i16,
    month: i8,
    day: i8,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<DateTime> {
    // Clamp HMS fields so caller-provided edge values like `24:00:00` remain representable.
    let h = i8::try_from(hour.min(23)).ok()?;
    let m = i8::try_from(minute.min(59)).ok()?;
    let s = i8::try_from(second.min(59)).ok()?;
    DateTime::new(year, month, day, h, m, s, 0).ok()
}

/// Computes the total UTC offset (standard base + DST offset) in minutes for `tz` at a civil date/time.
///
/// When `reject_gap` is true, non-existent spring-forward wall times return `None`.
/// Otherwise (Lax policy), resolves spring-forward gaps to the post-gap offset and
/// fall-back folds to the earlier (pre-fold) offset.
///
/// # Arguments
///
/// - `tz`: Resolved IANA time zone.
/// - `dt`: Civil wall-clock date/time at which to evaluate the zone offset.
/// - `reject_gap`: When `true`, rejects non-existent local times inside spring-forward
///   DST gaps (required for DFDL strict calendar parsing).
///
/// # Returns
///
/// `Some(minutes)` from UTC, or `None` only when `dt` falls inside a DST gap and
/// `reject_gap` is `true`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (DST gap and ambiguity behavior)
fn iana_total_offset_minutes(tz: &TimeZone, dt: DateTime, reject_gap: bool) -> Option<i32> {
    // Evaluate civil-to-timestamp mapping to detect unambiguous, folded, or gapped wall times.
    let offset = match tz.to_ambiguous_timestamp(dt).offset() {
        AmbiguousOffset::Unambiguous { offset } => offset,
        // Fall-back fold: pick earlier (pre-fold) offset, matching previous chrono behavior.
        AmbiguousOffset::Fold { before, .. } => before,
        // Spring-forward gap: reject in Strict mode, or resolve to post-gap offset in Lax mode.
        AmbiguousOffset::Gap { after, .. } => {
            if reject_gap {
                return None;
            }
            after
        }
    };
    Some(offset_to_minutes(offset))
}

/// Computes the standard (non-DST) UTC offset in minutes for `tz` at `(year, month, day)`.
///
/// Uses `jiff`'s bundled rearguard TZDB so `Dst::No` accurately reflects standard time
/// even for zones that legally model winter as GMT (`Europe/Dublin`), and checks
/// neighboring transitions when the target civil date falls inside a DST period.
///
/// # Arguments
///
/// - `tz`: Resolved IANA time zone.
/// - `year`: Proleptic Gregorian year (`i16`).
/// - `month`: 1-based month (`1..=12`).
/// - `day`: 1-based day of month (`1..=31`).
///
/// # Returns
///
/// Standard-time offset in whole minutes from UTC; falls back to `0` if `dt` cannot be
/// constructed or mapped, or to the current offset if no standard-time transition exists
/// within 4 transitions before or after `ts`.
fn iana_standard_offset_minutes_at(tz: &TimeZone, year: i16, month: i8, day: i8) -> i32 {
    // Probe at civil noon (12:00:00) to avoid midnight DST transition edge cases.
    let Some(dt) = build_civil_datetime(year, month, day, 12, 0, 0) else {
        return 0;
    };
    let Ok(ts) = tz.to_timestamp(dt) else {
        return 0;
    };
    let info = tz.to_offset_info(ts);
    // Fast path: the target date is already in standard time (`Dst::No` in rearguard TZDB).
    if info.dst().is_std() {
        return offset_to_minutes(info.offset());
    }
    // Target date is during DST: scan up to 4 neighboring transitions to find the standard base offset.
    if let Some(trans) = tz
        .preceding(ts)
        .take(4)
        .find(|t| t.dst().is_std())
        .or_else(|| tz.following(ts).take(4).find(|t| t.dst().is_std()))
    {
        return offset_to_minutes(trans.offset());
    }
    // Fallback for hypothetical zones without any neighboring standard-time transitions.
    offset_to_minutes(info.offset())
}

/// Looks up the standard (non-DST) UTC offset in minutes for a named IANA zone or alias.
///
/// Evaluates IANA zones at `2020-01-15` so modern standard-time offsets are returned
/// consistently regardless of hemisphere or historical rule shifts.
///
/// # Arguments
///
/// - `name`: IANA time zone name or CLDR/DFDL alias.
///
/// # Returns
///
/// `Some(minutes)` from UTC if `name` resolves via `resolve_tz_name`, or `None` otherwise.
pub fn lookup_tz_standard_offset_minutes(name: &str) -> Option<i32> {
    match resolve_tz_name(name)? {
        // Fixed-offset abbreviations have no seasonal DST component.
        ResolvedTz::FixedMinutes(mins) => Some(mins),
        // IANA zones probe standard time at a fixed modern reference date (2020-01-15).
        ResolvedTz::Iana(tz) => Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15)),
    }
}

/// Civil wall-clock date/time components passed to [`effective_tz_offset_minutes_at_hms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilDateTime {
    /// Astronomical proleptic Gregorian year (`0` = 1 BCE).
    pub year: i64,
    /// 1-based month (`1..=12`).
    pub month: usize,
    /// 1-based day of month (`1..=31`).
    pub day: i64,
    /// Hour (`0..=23`).
    pub hour: u32,
    /// Minute (`0..=59`).
    pub minute: u32,
    /// Second (`0..=59`).
    pub second: u32,
}

/// Computes the effective UTC offset in minutes for `tz_str` at civil date/time
/// `(year, month, day, hour, minute, second)`, honoring `observe_dst` and optional strict gap rejection.
///
/// Supports IANA time zones, CLDR/DFDL timezone aliases, `"Z"`, and explicit numeric
/// offset strings (`[+-]HH:MM`, `GMT+H`, `UTC-05:00`, `Etc/GMT+5`, etc.).
///
/// # Arguments
///
/// - `tz_str`: Timezone name, alias, or numeric offset string (trimmed before lookup).
/// - `year`: Proleptic Gregorian year (`i64`). Years outside `-9999..=9999` fall back
///   to the zone's standard offset at `2020-01-15` when `observe_dst` is `true`.
/// - `month`: 1-based month (`1..=12`, clamped into `1..=12`).
/// - `day`: 1-based day of month (`1..=31`, clamped into `1..=31`).
/// - `hour`: Hour of day (`0..=23`; clamped if higher).
/// - `minute`: Minute of hour (`0..=59`; clamped if higher).
/// - `second`: Second of minute (`0..=59`; clamped if higher).
/// - `observe_dst`: Mirrors `dfdl:calendarObserveDST`. When `false`, returns the zone's
///   standard (non-DST) offset for the clamped year (`1900..=2100`); when `true`,
///   evaluates total offset including DST at the given civil timestamp.
/// - `reject_gap`: When `true`, returns `None` if the civil timestamp falls inside a
///   spring-forward DST gap (used by strict parsing).
///
/// # Returns
///
/// `Some(minutes)` from UTC if `tz_str` is valid and (when `reject_gap` is `true`)
/// the timestamp is not in a DST gap; `None` for empty strings, unrecognized zones, or
/// rejected DST gaps.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`, `dfdl:calendarObserveDST`)
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (DST observation and local-time disambiguation)
pub fn effective_tz_offset_minutes_at_hms(
    tz_str: &str,
    dt: CivilDateTime,
    observe_dst: bool,
    reject_gap: bool,
) -> Option<i32> {
    let CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    } = dt;
    // Reject empty or whitespace-only timezone specifications immediately.
    let trimmed = tz_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    // First attempt IANA / CLDR / DFDL named zone resolution.
    if let Some(resolved) = resolve_tz_name(trimmed) {
        return match resolved {
            // Fixed-offset aliases ignore civil date/time and `observe_dst`.
            ResolvedTz::FixedMinutes(mins) => Some(mins),
            ResolvedTz::Iana(tz) => {
                // Clamp month and day into valid `i8` calendar bounds for `jiff::civil::Date`.
                let m8 = i8::try_from(month.clamp(1, 12)).unwrap_or(1);
                let d8 = i8::try_from(day.clamp(1, 31)).unwrap_or(1);
                // When DST observation is disabled, return the historical/modern standard offset.
                // Map out-of-range years to a leap/non-leap representative inside `1900..=2100`
                // so Feb 29 on proleptic Gregorian leap years (e.g., 1896, 2400) does not fail
                // `Date::new` on non-leap `1900`/`2100` and silently return `+00:00` (`AUD-09`).
                if !observe_dst {
                    let is_leap = (year.rem_euclid(4) == 0 && year.rem_euclid(100) != 0)
                        || year.rem_euclid(400) == 0;
                    let y_std = if year < 1900 {
                        if is_leap {
                            1904
                        } else {
                            1901
                        }
                    } else if year > 2100 {
                        if is_leap {
                            2096
                        } else {
                            2099
                        }
                    } else {
                        i16::try_from(year).unwrap_or(2020)
                    };
                    // Invalid civil dates (e.g. Feb 30 during lax validation) fall back safely (`AUD-M08`).
                    if Date::new(y_std, m8, d8).is_err() {
                        return Some(iana_standard_offset_minutes_at(&tz, y_std, 1, 15));
                    }
                    return Some(iana_standard_offset_minutes_at(&tz, y_std, m8, d8));
                }
                // Guard `jiff`'s `-9999..=9999` year limit; out-of-range years use modern standard time.
                let Some(y16) = i16::try_from(year)
                    .ok()
                    .filter(|y| (-9999..=9999).contains(y))
                else {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                };
                // Invalid civil dates (e.g. Feb 30 during lax validation) fall back safely.
                if Date::new(y16, m8, d8).is_err() {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                }
                let Some(dt) = build_civil_datetime(y16, m8, d8, hour, minute, second) else {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                };
                // Evaluate total offset (standard + DST) with caller's gap-rejection policy.
                iana_total_offset_minutes(&tz, dt, reject_gap)
            }
        };
    }
    // Fall back to numeric offset parsing (`[+-]HH:MM`, `UTC±H`, `Etc/GMT±H`, etc.).
    super::iso::parse_tz_offset_minutes(trimmed)
}

/// Computes the effective UTC offset in minutes for `tz_str` at civil date/hour
/// `(year, month, day, hour)`, honoring `observe_dst` (`dfdl:calendarObserveDST`) via `jiff`.
///
/// Test-only convenience wrapper around `effective_tz_offset_minutes_at_hms` with
/// `minute = 0`, `second = 0`, and `reject_gap = false`.
///
/// # Arguments
///
/// - `tz_str`: Timezone name, alias, or numeric offset string.
/// - `year`: Proleptic Gregorian year (`i64`).
/// - `month`: 1-based month (`1..=12`).
/// - `day`: 1-based day of month (`1..=31`).
/// - `hour`: Hour of day (`0..=23`).
/// - `observe_dst`: Whether to apply DST rules (`true`) or return standard time (`false`).
///
/// # Returns
///
/// `Some(minutes)` from UTC, or `None` if `tz_str` is empty or unrecognized.
#[cfg(test)]
pub fn effective_tz_offset_minutes_at(
    tz_str: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    observe_dst: bool,
) -> Option<i32> {
    effective_tz_offset_minutes_at_hms(
        tz_str,
        CivilDateTime {
            year,
            month,
            day,
            hour,
            minute: 0,
            second: 0,
        },
        observe_dst,
        false,
    )
}

/// Unit tests covering bundled IANA TZDB lookup, historical/negative/fractional DST,
/// strict gap rejection, fold disambiguation, and invalid date/year bounds handling.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies IANA TZDB resolution, historical DST rule changes, southern-hemisphere
    /// and fractional-hour DST, negative-DST (`Europe/Dublin`), and CLDR/DFDL aliases.
    #[test]
    fn resolves_full_iana_tzdb_and_historical_dst() {
        // Northern-hemisphere summer DST vs `observe_dst = false` standard offset.
        assert_eq!(
            effective_tz_offset_minutes_at("America/New_York", 2023, 7, 15, 12, true),
            Some(-240)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("America/New_York", 2023, 7, 15, 12, false),
            Some(-300)
        );
        // Pre-2007 US DST started in April, not March.
        assert_eq!(
            effective_tz_offset_minutes_at("America/New_York", 2005, 3, 20, 12, true),
            Some(-300)
        );
        // Southern hemisphere NZ DST (+13:00 in Jan).
        assert_eq!(
            effective_tz_offset_minutes_at("Pacific/Auckland", 2023, 1, 15, 12, true),
            Some(780)
        );
        // Half-hour DST zone (+10:30 std / +11:00 DST).
        assert_eq!(
            effective_tz_offset_minutes_at("Australia/Lord_Howe", 2023, 7, 15, 12, true),
            Some(630)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("Australia/Lord_Howe", 2023, 1, 15, 12, true),
            Some(660)
        );
        // Negative-DST zone (Europe/Dublin: UTC+0 standard winter, UTC+1 summer).
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Dublin", 2023, 1, 15, 12, true),
            Some(0)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Dublin", 2023, 7, 15, 12, true),
            Some(60)
        );
        assert_eq!(lookup_tz_standard_offset_minutes("Europe/Dublin"), Some(0));
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Dublin", 2023, 7, 15, 12, false),
            Some(0)
        );
        // Historical/fractional offsets and aliases previously missing from manual tables.
        assert_eq!(
            lookup_tz_standard_offset_minutes("Asia/Kathmandu"),
            Some(345)
        );
        assert_eq!(lookup_tz_standard_offset_minutes("Asia/Tokyo"), Some(540));
        // POSIX Etc/GMT+5 means 5 hours west of Greenwich (-300 minutes).
        assert_eq!(lookup_tz_standard_offset_minutes("Etc/GMT+5"), Some(-300));
        assert_eq!(lookup_tz_standard_offset_minutes("GMT0"), Some(0));
        // CLDR short ID (`usnyc`), display name (`Eastern Standard Time`), and invalid zone.
        assert_eq!(lookup_tz_standard_offset_minutes("usnyc"), Some(-300));
        assert_eq!(
            lookup_tz_standard_offset_minutes("Eastern Standard Time"),
            Some(-300)
        );
        assert_eq!(lookup_tz_standard_offset_minutes("Invalid/Zone"), None);
    }

    /// Verifies rejection of `Etc/Unknown`, exact-case IANA matching, spring-forward DST
    /// gaps (strict vs lax), fall-back DST folds, `observe_dst = false` across historical
    /// shifts, and safe fallback on invalid civil dates or out-of-range years.
    #[test]
    fn jiff_rejects_unknown_preserves_case_and_handles_gaps_folds_and_bounds() {
        // Synthetic Etc/Unknown must not be accepted as a valid IANA zone.
        assert!(resolve_tz_name("Etc/Unknown").is_none());
        assert_eq!(lookup_tz_standard_offset_minutes("Etc/Unknown"), None);

        // Exact-case IANA matching must be preserved.
        assert!(resolve_tz_name("america/new_york").is_none());
        assert!(resolve_tz_name("America/New_York").is_some());

        // Spring-forward gaps: Strict rejects (None), Lax resolves to post-gap offset.
        // Europe/Paris 2023-03-26 02:30 falls inside the 02:00->03:00 CET->CEST gap.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Europe/Paris",
                CivilDateTime {
                    year: 2023,
                    month: 3,
                    day: 26,
                    hour: 2,
                    minute: 30,
                    second: 0
                },
                true,
                true
            ),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Europe/Paris",
                CivilDateTime {
                    year: 2023,
                    month: 3,
                    day: 26,
                    hour: 2,
                    minute: 30,
                    second: 0
                },
                true,
                false
            ),
            Some(120)
        );
        // America/New_York 2023-03-12 02:30 falls inside the 02:00->03:00 EST->EDT gap.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: 2023,
                    month: 3,
                    day: 12,
                    hour: 2,
                    minute: 30,
                    second: 0
                },
                true,
                true
            ),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: 2023,
                    month: 3,
                    day: 12,
                    hour: 2,
                    minute: 30,
                    second: 0
                },
                true,
                false
            ),
            Some(-240)
        );
        // Australia/Lord_Howe 2023-10-01 02:15 falls inside the 30-minute 02:00->02:30 gap.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Australia/Lord_Howe",
                CivilDateTime {
                    year: 2023,
                    month: 10,
                    day: 1,
                    hour: 2,
                    minute: 15,
                    second: 0
                },
                true,
                true
            ),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Australia/Lord_Howe",
                CivilDateTime {
                    year: 2023,
                    month: 10,
                    day: 1,
                    hour: 2,
                    minute: 15,
                    second: 0
                },
                true,
                false
            ),
            Some(660)
        );

        // Fall-back fold disambiguation chooses the earlier (pre-fold) offset.
        // America/New_York 2023-11-05 01:30 occurs twice; pre-fold EDT (-240) is selected.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: 2023,
                    month: 11,
                    day: 5,
                    hour: 1,
                    minute: 30,
                    second: 0
                },
                true,
                true
            ),
            Some(-240)
        );

        // Standard offsets when observe_dst = false, including southern hemisphere & historical shift.
        assert_eq!(
            effective_tz_offset_minutes_at("Pacific/Auckland", 2023, 1, 15, 12, false),
            Some(720)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("Australia/Lord_Howe", 2023, 1, 15, 12, false),
            Some(630)
        );
        // Europe/Moscow shifted permanent standard time from UTC+4 (+240) to UTC+3 (+180) in Oct 2014.
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Moscow", 2014, 5, 15, 12, false),
            Some(240)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Moscow", 2014, 11, 15, 12, false),
            Some(180)
        );

        // Invalid civil dates and out-of-range years fall back cleanly without panicking.
        // Feb 30 does not exist in Gregorian calendar; falls back to standard offset (-300).
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: 2023,
                    month: 2,
                    day: 30,
                    hour: 12,
                    minute: 0,
                    second: 0
                },
                true,
                true
            ),
            Some(-300)
        );
        // Years outside jiff's [-9999..=9999] civil range fall back to standard offset (-300).
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: 10_000,
                    month: 7,
                    day: 15,
                    hour: 12,
                    minute: 0,
                    second: 0
                },
                true,
                false
            ),
            Some(-300)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                CivilDateTime {
                    year: -10_000,
                    month: 7,
                    day: 15,
                    hour: 12,
                    minute: 0,
                    second: 0
                },
                true,
                false
            ),
            Some(-300)
        );
    }

    /// Verifies that `dfdl_sir::common::calendar_props::{IANA_TIMEZONE_NAMES, CLDR_DFDL_TZ_ALIASES}`
    /// stay strictly sorted and match `jiff`'s bundled TZDB and `resolve_tz_name`.
    #[test]
    fn sir_iana_tz_table_matches_jiff_bundled_tzdb() {
        let mut expected: std::vec::Vec<std::string::String> = TimeZoneDatabase::bundled()
            .available()
            .filter_map(|name| {
                let s = name.as_str();
                lookup_bundled_iana(s).map(|_| std::string::String::from(s))
            })
            .collect();
        expected.sort_unstable();
        expected.dedup();

        let sir_iana = dfdl_sir::common::calendar_props::IANA_TIMEZONE_NAMES;
        assert!(sir_iana
            .windows(2)
            .all(|w| matches!((w.first(), w.get(1)), (Some(a), Some(b)) if a < b)));
        assert_eq!(
            sir_iana.len(),
            expected.len(),
            "IANA_TIMEZONE_NAMES length drifted from jiff bundled TZDB"
        );
        for (actual, exp) in sir_iana.iter().zip(expected.iter()) {
            assert_eq!(*actual, exp.as_str());
        }

        let sir_aliases = dfdl_sir::common::calendar_props::CLDR_DFDL_TZ_ALIASES;
        assert!(sir_aliases
            .windows(2)
            .all(|w| matches!((w.first(), w.get(1)), (Some(a), Some(b)) if a < b)));
        for alias in sir_aliases {
            assert!(
                resolve_tz_name(alias).is_some(),
                "CLDR_DFDL_TZ_ALIASES entry '{alias}' failed resolve_tz_name"
            );
        }

        assert!(!dfdl_sir::common::is_known_tz_name("Etc/Unknown"));
        assert!(!dfdl_sir::common::is_known_tz_name("america/new_york"));
        assert!(dfdl_sir::common::is_known_tz_name("America/New_York"));
        assert!(dfdl_sir::common::is_known_tz_name("Z"));
    }

    /// Verifies that `lookup_bundled_iana` rejects adversarial timezone inputs (`AUD-F18`).
    #[test]
    fn lookup_bundled_iana_rejects_adversarial_inputs() {
        let long_name = "A".repeat(65);
        for bad in [
            "",
            long_name.as_str(),
            "America/New_York\0",
            "../../../etc/passwd",
            "Europe/Päris",
            "america/new_york",
            "Etc/Unknown",
            "../America/New_York",
        ] {
            assert!(
                lookup_bundled_iana(bad).is_none(),
                "expected None for adversarial TZ input {bad:?}"
            );
        }
        assert!(lookup_bundled_iana("America/New_York").is_some());
        assert!(lookup_bundled_iana("Etc/GMT+5").is_some());
    }

    /// Verifies `AUD-09`: out-of-range leap years (1896, 2400) preserve their standard UTC offset
    /// on Feb 29 when `calendarObserveDST="no"` instead of clamping to non-leap 1900/2100.
    #[test]
    fn test_aud09_leap_year_standard_offset_outside_1900_2100() {
        let ny_1896 = CivilDateTime {
            year: 1896,
            month: 2,
            day: 29,
            hour: 12,
            minute: 0,
            second: 0,
        };
        let ny_2400 = CivilDateTime {
            year: 2400,
            month: 2,
            day: 29,
            hour: 12,
            minute: 0,
            second: 0,
        };
        assert_eq!(
            effective_tz_offset_minutes_at_hms("America/New_York", ny_1896, false, false),
            Some(-300)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms("America/New_York", ny_2400, false, false),
            Some(-300)
        );
    }
}
