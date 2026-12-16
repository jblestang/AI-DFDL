//! Generic IANA/Olson timezone and DST resolution backed by `jiff`.
//!
//! Replaces hardcoded zone/offset lookup tables and manual DST transition formulas
//! with the bundled IANA rearguard TZDB (`jiff::tz::TimeZoneDatabase::bundled`)
//! while keeping a small alias map for non-IANA CLDR/ICU/DFDL abbreviations
//! (`EDT`, `EST`, `Eastern Time`, `usnyc`, ...).
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [IANA Time Zone Database](https://www.iana.org/time-zones).

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};

/// Resolved time zone descriptor: either an official IANA zone (with historical/future DST rules)
/// or a fixed-offset non-IANA abbreviation/display name in minutes from UTC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedTz {
    Iana(TimeZone),
    FixedMinutes(i32),
}

/// Multi-word non-IANA display timezone aliases recognized in mid-pattern text parsing (`z`/`v`).
pub(crate) const MULTI_WORD_TZ_ALIASES: &[&str] = &[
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

/// Looks up an IANA time zone from `jiff`'s bundled rearguard TZDB using exact-case
/// matching and rejecting synthetic `Etc/Unknown`.
fn lookup_bundled_iana(name: &str) -> Option<TimeZone> {
    let tz = TimeZoneDatabase::bundled().get(name).ok()?;
    if tz.is_unknown() || tz.iana_name() != Some(name) {
        return None;
    }
    Some(tz)
}

/// Resolves an IANA time zone identifier or CLDR/DFDL timezone alias.
pub(crate) fn resolve_tz_name(name: &str) -> Option<ResolvedTz> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "Z" {
        return Some(ResolvedTz::Iana(TimeZone::UTC));
    }
    if let Some(iana) = lookup_bundled_iana(trimmed) {
        return Some(ResolvedTz::Iana(iana));
    }
    // Small alias table only for non-IANA CLDR metazone / DFDL abbreviations & display names.
    match trimmed {
        "ET" | "Eastern Time" | "usnyc" => {
            lookup_bundled_iana("America/New_York").map(ResolvedTz::Iana)
        }
        "CT" | "Central Time" => lookup_bundled_iana("America/Chicago").map(ResolvedTz::Iana),
        "MT" | "Mountain Time" => lookup_bundled_iana("America/Denver").map(ResolvedTz::Iana),
        "PT" | "Pacific Time" | "uslax" | "Los Angeles Time" => {
            lookup_bundled_iana("America/Los_Angeles").map(ResolvedTz::Iana)
        }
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
#[inline]
fn offset_to_minutes(offset: Offset) -> i32 {
    offset.seconds().checked_div(60).unwrap_or(0)
}

/// Builds a civil `DateTime` from `(year, month, day, hour, minute, second)`,
/// clamping time-of-day components to valid HMS bounds.
#[inline]
fn build_civil_datetime(
    year: i16,
    month: i8,
    day: i8,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<DateTime> {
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
fn iana_total_offset_minutes(tz: &TimeZone, dt: DateTime, reject_gap: bool) -> Option<i32> {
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
fn iana_standard_offset_minutes_at(tz: &TimeZone, year: i16, month: i8, day: i8) -> i32 {
    let Some(dt) = build_civil_datetime(year, month, day, 12, 0, 0) else {
        return 0;
    };
    let Ok(ts) = tz.to_timestamp(dt) else {
        return 0;
    };
    let info = tz.to_offset_info(ts);
    if info.dst().is_std() {
        return offset_to_minutes(info.offset());
    }
    if let Some(trans) = tz
        .preceding(ts)
        .take(4)
        .find(|t| t.dst().is_std())
        .or_else(|| tz.following(ts).take(4).find(|t| t.dst().is_std()))
    {
        return offset_to_minutes(trans.offset());
    }
    offset_to_minutes(info.offset())
}

/// Looks up the standard (non-DST) UTC offset in minutes for a named IANA zone or alias.
pub(crate) fn lookup_tz_standard_offset_minutes(name: &str) -> Option<i32> {
    match resolve_tz_name(name)? {
        ResolvedTz::FixedMinutes(mins) => Some(mins),
        ResolvedTz::Iana(tz) => Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15)),
    }
}

/// Computes the effective UTC offset in minutes for `tz_str` at civil date/time
/// `(year, month, day, hour, minute, second)`, honoring `observe_dst` and optional strict gap rejection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn effective_tz_offset_minutes_at_hms(
    tz_str: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    minute: u32,
    second: u32,
    observe_dst: bool,
    reject_gap: bool,
) -> Option<i32> {
    let trimmed = tz_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(resolved) = resolve_tz_name(trimmed) {
        return match resolved {
            ResolvedTz::FixedMinutes(mins) => Some(mins),
            ResolvedTz::Iana(tz) => {
                let m8 = i8::try_from(month.clamp(1, 12)).unwrap_or(1);
                let d8 = i8::try_from(day.clamp(1, 31)).unwrap_or(1);
                if !observe_dst {
                    let y_std = i16::try_from(year.clamp(1900, 2100)).unwrap_or(2020);
                    return Some(iana_standard_offset_minutes_at(&tz, y_std, m8, d8));
                }
                let Some(y16) = i16::try_from(year).ok().filter(|y| (-9999..=9999).contains(y))
                else {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                };
                if Date::new(y16, m8, d8).is_err() {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                }
                let Some(dt) = build_civil_datetime(y16, m8, d8, hour, minute, second) else {
                    return Some(iana_standard_offset_minutes_at(&tz, 2020, 1, 15));
                };
                iana_total_offset_minutes(&tz, dt, reject_gap)
            }
        };
    }
    super::iso::parse_tz_offset_minutes(trimmed)
}

/// Computes the effective UTC offset in minutes for `tz_str` at civil date/hour
/// `(year, month, day, hour)`, honoring `observe_dst` (`dfdl:calendarObserveDST`) via `jiff`.
#[cfg(test)]
pub(crate) fn effective_tz_offset_minutes_at(
    tz_str: &str,
    year: i64,
    month: usize,
    day: i64,
    hour: u32,
    observe_dst: bool,
) -> Option<i32> {
    effective_tz_offset_minutes_at_hms(tz_str, year, month, day, hour, 0, 0, observe_dst, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_full_iana_tzdb_and_historical_dst() {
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
        assert_eq!(lookup_tz_standard_offset_minutes("Asia/Kathmandu"), Some(345));
        assert_eq!(lookup_tz_standard_offset_minutes("Asia/Tokyo"), Some(540));
        assert_eq!(lookup_tz_standard_offset_minutes("Etc/GMT+5"), Some(-300));
        assert_eq!(lookup_tz_standard_offset_minutes("GMT0"), Some(0));
        assert_eq!(lookup_tz_standard_offset_minutes("usnyc"), Some(-300));
        assert_eq!(lookup_tz_standard_offset_minutes("Eastern Standard Time"), Some(-300));
        assert_eq!(lookup_tz_standard_offset_minutes("Invalid/Zone"), None);
    }

    #[test]
    fn jiff_rejects_unknown_preserves_case_and_handles_gaps_folds_and_bounds() {
        // Synthetic Etc/Unknown must not be accepted as a valid IANA zone.
        assert!(resolve_tz_name("Etc/Unknown").is_none());
        assert_eq!(lookup_tz_standard_offset_minutes("Etc/Unknown"), None);

        // Exact-case IANA matching must be preserved.
        assert!(resolve_tz_name("america/new_york").is_none());
        assert!(resolve_tz_name("America/New_York").is_some());

        // Spring-forward gaps: Strict rejects (None), Lax resolves to post-gap offset.
        assert_eq!(
            effective_tz_offset_minutes_at_hms("Europe/Paris", 2023, 3, 26, 2, 30, 0, true, true),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms("Europe/Paris", 2023, 3, 26, 2, 30, 0, true, false),
            Some(120)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                2023,
                3,
                12,
                2,
                30,
                0,
                true,
                true
            ),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                2023,
                3,
                12,
                2,
                30,
                0,
                true,
                false
            ),
            Some(-240)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Australia/Lord_Howe",
                2023,
                10,
                1,
                2,
                15,
                0,
                true,
                true
            ),
            None
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "Australia/Lord_Howe",
                2023,
                10,
                1,
                2,
                15,
                0,
                true,
                false
            ),
            Some(660)
        );

        // Fall-back fold disambiguation chooses the earlier (pre-fold) offset.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                2023,
                11,
                5,
                1,
                30,
                0,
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
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Moscow", 2014, 5, 15, 12, false),
            Some(240)
        );
        assert_eq!(
            effective_tz_offset_minutes_at("Europe/Moscow", 2014, 11, 15, 12, false),
            Some(180)
        );

        // Invalid civil dates and out-of-range years fall back cleanly without panicking.
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                2023,
                2,
                30,
                12,
                0,
                0,
                true,
                true
            ),
            Some(-300)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                10_000,
                7,
                15,
                12,
                0,
                0,
                true,
                false
            ),
            Some(-300)
        );
        assert_eq!(
            effective_tz_offset_minutes_at_hms(
                "America/New_York",
                -10_000,
                7,
                15,
                12,
                0,
                0,
                true,
                false
            ),
            Some(-300)
        );
    }
}
