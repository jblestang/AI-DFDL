//! Unified ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offset, and BCP-47
//! language tag parsers.
//!
//! Compile-time epoch validator (`binaryCalendarEpoch`) uses Pest (`calendar_props.pest`),
//! while runtime `calendarLanguage`, `calendarTimeZone`, and calendar/XPath helpers share
//! zero-allocation Rust parsers in this module.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

extern crate alloc;

use pest::Parser;

use crate::kernel::shared::iso_calendar::days_in_month;
use super::tz::lookup_tz_standard_offset_minutes;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
pub(crate) use crate::kernel::shared::iso_calendar::{
    is_valid_tz_hm_range, parse_xsd_date_str, parse_xsd_datetime_str, parse_xsd_time_str,
};
#[cfg(test)]
use crate::kernel::shared::iso_calendar::parse_xsd_tz_offset_minutes;

mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    #[derive(Parser)]
    #[grammar = "kernel/shared/calendar/calendar_props.pest"]
    pub(super) struct CalendarPropsPestParser;
}

use pest_grammar::{CalendarPropsPestParser, Rule};

/// Validates BCP-47 calendar language syntax according to DFDL §13.11
/// (`([A-Za-z]{1,8}([\-_][A-Za-z0-9]{1,8})*)`).
pub(crate) fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    let trimmed = lang.trim();
    let mut parts = trimmed.split(['-', '_']);
    let valid = match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len())
                && first.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            parts.all(|seg| {
                (1..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        }
        _ => false,
    };
    if !valid {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:calendarLanguage property syntax error: '{}'",
                trimmed
            ),
        ));
    }
    Ok(())
}

/// Parses the syntactic form `hh:mm | hhmm | h[h]` without range-checking `(hh, mm)`.
fn parse_tz_hm_spec_parts(rest: &str) -> Option<(i32, i32)> {
    if let Some((h_str, m_str)) = rest.split_once(':') {
        if !(1..=2).contains(&h_str.len())
            || !h_str.bytes().all(|b| b.is_ascii_digit())
            || m_str.len() != 2
            || !m_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some((h_str.parse::<i32>().ok()?, m_str.parse::<i32>().ok()?))
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        let h = rest.get(..2)?.parse::<i32>().ok()?;
        let m = rest.get(2..4)?.parse::<i32>().ok()?;
        Some((h, m))
    } else if (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()) {
        Some((rest.parse::<i32>().ok()?, 0))
    } else {
        None
    }
}

/// Parses `hh:mm | hhmm | h[h]` and enforces valid DFDL timezone hour/minute bounds.
#[inline]
fn parse_tz_hm_spec(rest: &str) -> Option<(i32, i32)> {
    let (h, m) = parse_tz_hm_spec_parts(rest)?;
    if is_valid_tz_hm_range(h, m) {
        Some((h, m))
    } else {
        None
    }
}

/// Extracts signed `(hh, mm)` minutes from a Pest `xs_tz` inner stream (`tz_sign ~ two_digits ~ ":" ~ two_digits`).
fn parse_pest_signed_hm<'a>(
    mut inner: impl Iterator<Item = pest::iterators::Pair<'a, Rule>>,
) -> Option<i32> {
    let sign = match inner.next()?.as_str() {
        "+" => 1i32,
        "-" => -1i32,
        _ => return None,
    };
    let hh_pair = inner.next()?;
    if hh_pair.as_rule() != Rule::two_digits {
        return None;
    }
    let hh = hh_pair.as_str().parse::<i32>().ok()?;
    let mm = match inner.next() {
        Some(mp) if mp.as_rule() == Rule::two_digits => mp.as_str().parse::<i32>().ok()?,
        Some(_) => return None,
        None => 0,
    };
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Validates `dfdl:calendarTimeZone` syntax without heap allocations (§13.11).
pub(crate) fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
    let trimmed = tz.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let err = || {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
        )
    };

    // Ordered alternatives matching DFDL timezone property grammar:
    // 1. `Etc/GMT±h[h]` (only 0..=14 allowed; exact syntactic match must not fall back to IANA).
    if let Some(after) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(h_str) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                return if h_str.parse::<i32>().is_ok_and(|h| (0..=14).contains(&h)) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 2. `(UTC|utc|GMT|gmt)(±(hh:mm|hhmm|h[h]))?`
    if let Some(after) = trimmed
        .strip_prefix("UTC")
        .or_else(|| trimmed.strip_prefix("utc"))
        .or_else(|| trimmed.strip_prefix("GMT"))
        .or_else(|| trimmed.strip_prefix("gmt"))
    {
        if after.is_empty() {
            return Ok(());
        }
        if let Some(rest) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
                return if is_valid_tz_hm_range(h, m) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 3. Bare `±(hh:mm|hhmm|h[h])`
    if let Some(rest) = trimmed.strip_prefix('+').or_else(|| trimmed.strip_prefix('-')) {
        if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
            return if is_valid_tz_hm_range(h, m) {
                Ok(())
            } else {
                Err(err())
            };
        }
    }

    // 4. `Z`
    if trimmed == "Z" {
        return Ok(());
    }

    // 5. Built-in IANA / Olson zone name
    let is_iana_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b' '));
    if is_iana_chars && lookup_tz_standard_offset_minutes(trimmed).is_some() {
        return Ok(());
    }

    Err(err())
}

/// Validates ISO-8601 `xs:dateTime` syntax and calendar bounds for `dfdl:binaryCalendarEpoch` (§13.13).
pub(crate) fn is_valid_xs_date_time_epoch(s: &str) -> bool {
    let Ok(mut pairs) = CalendarPropsPestParser::parse(Rule::xs_date_time, s) else {
        return false;
    };
    let Some(root) = pairs.next() else {
        return false;
    };
    let mut is_neg = false;
    let mut year_str: Option<&str> = None;
    let mut two_digit_parts = [0u32; 5];
    let mut td_idx = 0usize;
    let mut frac: Option<&str> = None;
    let mut tz_pair = None;
    for part in root.into_inner() {
        match part.as_rule() {
            Rule::neg_sign => is_neg = true,
            Rule::year => year_str = Some(part.as_str()),
            Rule::two_digits => {
                if let Some(slot) = two_digit_parts.get_mut(td_idx) {
                    let Ok(val) = part.as_str().parse::<u32>() else {
                        return false;
                    };
                    *slot = val;
                    td_idx = td_idx.saturating_add(1);
                } else {
                    return false;
                }
            }
            Rule::frac_digits => frac = Some(part.as_str()),
            Rule::xs_tz => tz_pair = Some(part),
            _ => {}
        }
    }
    let Some(y_s) = year_str else {
        return false;
    };
    if td_idx != 5 || (y_s.len() > 4 && y_s.starts_with('0')) {
        return false;
    }
    let Ok(raw_y) = y_s.parse::<i64>() else {
        return false;
    };
    if raw_y == 0 {
        return false;
    }
    let Some(year) = (if is_neg { raw_y.checked_neg() } else { Some(raw_y) }) else {
        return false;
    };
    let [month_u, day_u, hour, minute, second] = two_digit_parts;
    let month = month_u as usize;
    if !(1..=12).contains(&month) {
        return false;
    }
    let leap_y = if year < 0 { year.saturating_add(1) } else { year };
    let max_d = days_in_month(leap_y, month);
    let day = i64::from(day_u);
    if day < 1 || day > max_d {
        return false;
    }
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24
            && minute == 0
            && second == 0
            && frac.is_none_or(|f| f.bytes().all(|b| b == b'0')));
    if !valid_clock {
        return false;
    }
    if let Some(tz_p) = tz_pair {
        let inner = tz_p.into_inner();
        if inner.peek().is_some() && parse_pest_signed_hm(inner).is_none() {
            return false;
        }
    }
    true
}

/// Parses numeric offsets (`Z`, `±HH:MM`, `±HHMM`, `±HH`, `UTC±...`, `GMT±...`, `Etc/GMT±H`)
/// and built-in IANA time zone names into UTC offset minutes.
pub(crate) fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(offset) = lookup_tz_standard_offset_minutes(trimmed) {
        return Some(offset);
    }
    // POSIX Etc/GMT signs are inverted relative to ISO 8601 (`Etc/GMT+5` == `-05:00`).
    if let Some(etc_off) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(h_str) = etc_off.strip_prefix('+') {
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(h) = h_str.parse::<i32>() {
                    if (0..=14).contains(&h) {
                        return Some(h.saturating_mul(60).saturating_neg());
                    }
                }
            }
            return None;
        } else if let Some(h_str) = etc_off.strip_prefix('-') {
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(h) = h_str.parse::<i32>() {
                    if (0..=14).contains(&h) {
                        return Some(h.saturating_mul(60));
                    }
                }
            }
            return None;
        }
    }

    let mut clean = trimmed;
    let mut had_prefix = false;
    if let Some(stripped) = clean.strip_prefix("UTC").or_else(|| clean.strip_prefix("utc")) {
        clean = stripped;
        had_prefix = true;
    } else if let Some(stripped) = clean.strip_prefix("GMT").or_else(|| clean.strip_prefix("gmt")) {
        clean = stripped;
        had_prefix = true;
    }
    if (clean.is_empty() && had_prefix) || (clean == "Z" && !had_prefix) {
        return Some(0);
    }
    let (sign, rest): (i32, &str) = if let Some(stripped) = clean.strip_prefix('+') {
        (1, stripped)
    } else {
        let stripped = clean.strip_prefix('-')?;
        (-1, stripped)
    };
    let (h, m) = parse_tz_hm_spec(rest)?;
    Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn validates_bcp47_and_timezones() {
        assert!(validate_calendar_language_syntax("en").is_ok());
        assert!(validate_calendar_language_syntax("en-US").is_ok());
        assert!(validate_calendar_language_syntax("en_US").is_ok());
        assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());
        assert!(validate_calendar_language_syntax("de_DE").is_ok());
        assert!(validate_calendar_language_syntax("abcdefgh").is_ok());
        assert!(validate_calendar_language_syntax("a-12345678").is_ok());
        assert!(validate_calendar_language_syntax("").is_err());
        assert!(validate_calendar_language_syntax("   ").is_err());
        assert!(validate_calendar_language_syntax("1en").is_err());
        assert!(validate_calendar_language_syntax("toolongprimary").is_err());
        assert!(validate_calendar_language_syntax("en-").is_err());
        assert!(validate_calendar_language_syntax("-en").is_err());
        assert!(validate_calendar_language_syntax("en--US").is_err());
        assert!(validate_calendar_language_syntax("en-123456789").is_err());
        assert!(validate_calendar_language_syntax("en@US").is_err());

        assert!(validate_calendar_time_zone("").is_ok());
        assert!(validate_calendar_time_zone("UTC").is_ok());
        assert!(validate_calendar_time_zone("utc").is_ok());
        assert!(validate_calendar_time_zone("GMT").is_ok());
        assert!(validate_calendar_time_zone("gmt").is_ok());
        assert!(validate_calendar_time_zone("Z").is_ok());
        assert!(validate_calendar_time_zone("UTC+05:30").is_ok());
        assert!(validate_calendar_time_zone("GMT-4").is_ok());
        assert!(validate_calendar_time_zone("UTC+0530").is_ok());
        assert!(validate_calendar_time_zone("+14:00").is_ok());
        assert!(validate_calendar_time_zone("-14:00").is_ok());
        assert!(validate_calendar_time_zone("+00:00").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+0").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+14").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT-14").is_ok());
        assert!(validate_calendar_time_zone("GMT+05:30").is_ok());
        assert!(validate_calendar_time_zone("America/New_York").is_ok());
        assert!(validate_calendar_time_zone("Australia/Lord_Howe").is_ok());
        assert!(validate_calendar_time_zone("GMT0").is_ok());
        assert!(validate_calendar_time_zone("UTCZ").is_err());
        assert!(validate_calendar_time_zone("GMTZ").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+005").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+15").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT-15").is_err());
        assert!(validate_calendar_time_zone("UTC+14:01").is_err());
        assert!(validate_calendar_time_zone("UTC+15:00").is_err());
        assert!(validate_calendar_time_zone("+05:60").is_err());
        assert!(validate_calendar_time_zone("+123").is_err());
        assert!(validate_calendar_time_zone("ZZ").is_err());
        assert!(validate_calendar_time_zone("GMT99").is_err());
        assert!(validate_calendar_time_zone("GMT+99:99").is_err());
        assert!(validate_calendar_time_zone("Invalid/Zone").is_err());
        assert!(validate_calendar_time_zone("UTC+5:3").is_err());
        assert!(validate_calendar_time_zone("+14:30").is_err());
    }

    #[test]
    fn validates_xs_date_time_epochs_and_runtime_values() {
        assert!(is_valid_xs_date_time_epoch("1970-01-01T00:00:00Z"));
        assert!(is_valid_xs_date_time_epoch("2024-02-29T24:00:00.000+14:00"));
        assert!(!is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-01-01T24:00:01"));
        assert!(!is_valid_xs_date_time_epoch("01970-01-01T00:00:00"));

        let dt = parse_xsd_datetime_str("0000-01-01T24:00:00.000-05:00", true).unwrap();
        assert_eq!(dt.date.year, 0);
        assert_eq!(dt.time.hour, 24);
        assert_eq!(dt.tz, Some("-05:00"));
        assert_eq!(parse_xsd_tz_offset_minutes("-05:00"), Some(-300));
        assert_eq!(parse_xsd_tz_offset_minutes("+14:01"), None);
    }
}
