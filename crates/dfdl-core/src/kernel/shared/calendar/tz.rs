//! Generic IANA/Olson timezone and DST resolution backed by `chrono-tz`.
//!
//! Replaces hardcoded zone/offset lookup tables and manual DST transition formulas
//! with the official IANA TZDB (`chrono_tz::Tz`) while keeping a small alias map
//! for non-IANA CLDR/ICU/DFDL abbreviations (`EDT`, `EST`, `Eastern Time`, `usnyc`, ...).
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [IANA Time Zone Database](https://www.iana.org/time-zones).

use chrono::{LocalResult, NaiveDate, TimeZone};
use chrono_tz::{OffsetComponents, Tz};

/// Resolved time zone descriptor: either an official IANA zone (with historical/future DST rules)
/// or a fixed-offset non-IANA abbreviation/display name in minutes from UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedTz {
    Iana(Tz),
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

/// Resolves an IANA time zone identifier or CLDR/DFDL timezone alias.
pub(crate) fn resolve_tz_name(name: &str) -> Option<ResolvedTz> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "Z" {
        return Some(ResolvedTz::Iana(Tz::UTC));
    }
    if let Ok(iana) = trimmed.parse::<Tz>() {
        return Some(ResolvedTz::Iana(iana));
    }
    // Small alias table only for non-IANA CLDR metazone / DFDL abbreviations & display names.
    Some(match trimmed {
        "ET" | "Eastern Time" | "usnyc" => ResolvedTz::Iana(Tz::America__New_York),
        "CT" | "Central Time" => ResolvedTz::Iana(Tz::America__Chicago),
        "MT" | "Mountain Time" => ResolvedTz::Iana(Tz::America__Denver),
        "PT" | "Pacific Time" | "uslax" | "Los Angeles Time" => {
            ResolvedTz::Iana(Tz::America__Los_Angeles)
        }
        "EDT" | "Eastern Daylight Time" => ResolvedTz::FixedMinutes(-240),
        "CDT" | "Eastern Standard Time" | "Central Daylight Time" => {
            ResolvedTz::FixedMinutes(-300)
        }
        "MDT" | "CST" | "Central Standard Time" | "Mountain Daylight Time" => {
            ResolvedTz::FixedMinutes(-360)
        }
        "PDT" | "Mountain Standard Time" | "Pacific Daylight Time" => {
            ResolvedTz::FixedMinutes(-420)
        }
        "AKDT" | "PST" | "Pacific Standard Time" => ResolvedTz::FixedMinutes(-480),
        "AKST" => ResolvedTz::FixedMinutes(-540),
        "BST" => ResolvedTz::FixedMinutes(60),
        "CEST" => ResolvedTz::FixedMinutes(120),
        "IST" => ResolvedTz::FixedMinutes(330),
        "JST" | "KST" => ResolvedTz::FixedMinutes(540),
        "AEST" => ResolvedTz::FixedMinutes(600),
        "AEDT" => ResolvedTz::FixedMinutes(660),
        "NZST" => ResolvedTz::FixedMinutes(720),
        _ => return None,
    })
}

/// Resolves `tz.offset_from_local_datetime` at a civil date `(year, month, day, hour, minute, second)`.
///
/// When `reject_gap` is true, non-existent spring-forward wall times return `None`.
/// Otherwise (Lax policy), probes 2 hours later via `offset_from_local_datetime` to resolve
/// uniformly to the post-gap offset (matching Java/ICU lenient gap advancement across all
/// UTC offsets) rather than re-interpreting the local wall time as UTC.
#[allow(clippy::too_many_arguments)]
fn iana_local_offset(
    tz: Tz,
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    reject_gap: bool,
) -> Option<chrono_tz::TzOffset> {
    let naive_dt = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(
        hour.min(23),
        minute.min(59),
        second.min(59),
    )?;
    match tz.offset_from_local_datetime(&naive_dt) {
        LocalResult::Single(off) | LocalResult::Ambiguous(off, _) => Some(off),
        LocalResult::None => {
            if reject_gap {
                return None;
            }
            if let Some(after) = naive_dt.checked_add_signed(chrono::TimeDelta::hours(2)) {
                match tz.offset_from_local_datetime(&after) {
                    LocalResult::Single(off) | LocalResult::Ambiguous(off, _) => return Some(off),
                    LocalResult::None => {}
                }
            }
            Some(tz.offset_from_utc_datetime(&naive_dt))
        }
    }
}

/// Computes the total UTC offset (standard base + DST offset) in minutes for `tz` at a civil date/time.
#[allow(clippy::too_many_arguments)]
fn iana_total_offset_minutes(
    tz: Tz,
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    reject_gap: bool,
) -> Option<i32> {
    let off = iana_local_offset(tz, year, month, day, hour, minute, second, reject_gap)?;
    let base_m = i32::try_from(off.base_utc_offset().num_minutes()).ok()?;
    let dst_m = i32::try_from(off.dst_offset().num_minutes()).ok()?;
    Some(base_m.saturating_add(dst_m))
}

/// Computes the standard (non-DST) UTC offset in minutes for `tz` at `(year, month, day)`.
///
/// Uses the target civil date's `base_utc_offset()` (capturing mid-year permanent shifts such as
/// Russia 2014-10-26) and adjusts by negative `dst_offset` when a zone models winter as negative DST
/// (such as `Europe/Dublin` Irish Standard Time).
fn iana_standard_offset_minutes_at(tz: Tz, year: i32, month: u32, day: u32) -> i32 {
    let Some(off_at) = iana_local_offset(tz, year, month, day, 12, 0, 0, false) else {
        return 0;
    };
    let base_m = i32::try_from(off_at.base_utc_offset().num_minutes()).unwrap_or(0);
    let jan_dst = iana_local_offset(tz, year, 1, 15, 12, 0, 0, false)
        .and_then(|o| i32::try_from(o.dst_offset().num_minutes()).ok())
        .unwrap_or(0);
    let jul_dst = iana_local_offset(tz, year, 7, 15, 12, 0, 0, false)
        .and_then(|o| i32::try_from(o.dst_offset().num_minutes()).ok())
        .unwrap_or(0);
    let min_dst = jan_dst.min(jul_dst);
    if min_dst < 0 {
        base_m.saturating_add(min_dst)
    } else {
        base_m
    }
}

/// Looks up the standard (non-DST) UTC offset in minutes for a named IANA zone or alias.
pub(crate) fn lookup_tz_standard_offset_minutes(name: &str) -> Option<i32> {
    match resolve_tz_name(name)? {
        ResolvedTz::FixedMinutes(mins) => Some(mins),
        ResolvedTz::Iana(tz) => Some(iana_standard_offset_minutes_at(tz, 2020, 1, 15)),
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
                let y32 = i32::try_from(year).unwrap_or(if year < 0 { 1900 } else { 2100 });
                let m32 = u32::try_from(month).unwrap_or(1).clamp(1, 12);
                let d32 = u32::try_from(day).unwrap_or(1).clamp(1, 31);
                if !observe_dst {
                    return Some(iana_standard_offset_minutes_at(
                        tz,
                        y32.clamp(1900, 2100),
                        m32,
                        d32,
                    ));
                }
                if NaiveDate::from_ymd_opt(y32, m32, d32).is_none() {
                    return Some(iana_standard_offset_minutes_at(tz, 2020, 1, 15));
                }
                iana_total_offset_minutes(
                    tz,
                    y32,
                    m32,
                    d32,
                    hour.min(23),
                    minute.min(59),
                    second.min(59),
                    reject_gap,
                )
            }
        };
    }
    super::iso::parse_tz_offset_minutes(trimmed)
}

/// Computes the effective UTC offset in minutes for `tz_str` at civil date/hour
/// `(year, month, day, hour)`, honoring `observe_dst` (`dfdl:calendarObserveDST`) via `chrono-tz`.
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
}
