//! Unified ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offset, and BCP-47
//! language tag parsers and validators backed by `jiff` and `dfdl-infoset::iso_calendar`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties: `calendarLanguage`, `calendarTimeZone`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar properties: `binaryCalendarEpoch`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime`, `xs:date`, `xs:time` lexical spaces)

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use super::tz::lookup_tz_standard_offset_minutes;
pub use crate::shared::iso_calendar::{
    is_valid_tz_hm_range, parse_tz_hm_spec, parse_xsd_date_str, parse_xsd_datetime_str,
    parse_xsd_time_str,
};
#[cfg(test)]
use crate::shared::iso_calendar::parse_xsd_tz_offset_minutes;

/// Returns `true` if `name` is `"Z"`, an exact-case bundled IANA zone, or a CLDR/DFDL alias.
#[inline]
#[must_use]
pub fn is_known_tz_name(name: &str) -> bool {
    name == name.trim() && super::tz::resolve_tz_name(name).is_some()
}

/// Validates BCP-47 calendar language syntax according to DFDL §13.11.
///
/// Accepts tags matching `([A-Za-z]{1,8}([\-_][A-Za-z0-9]{1,8})*)` after trimming.
pub fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    let trimmed = lang.trim();
    let mut parts = trimmed.split(['-', '_']);
    let valid = match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_alphabetic()) =>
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

/// Validates `dfdl:calendarTimeZone` syntax backed by `jiff`'s bundled IANA TZDB (§13.11).
pub fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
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
            if dfdl_infoset::iso_calendar::parse_tz_hm_spec_parts(rest).is_some() {
                return if parse_tz_hm_spec(rest).is_some() {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    if let Some(rest) = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
    {
        if dfdl_infoset::iso_calendar::parse_tz_hm_spec_parts(rest).is_some() {
            return if parse_tz_hm_spec(rest).is_some() {
                Ok(())
            } else {
                Err(err())
            };
        }
    }

    if trimmed == "Z" {
        return Ok(());
    }

    let is_iana_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b' '));
    if is_iana_chars && is_known_tz_name(trimmed) {
        return Ok(());
    }

    Err(err())
}

/// Validates ISO-8601 `xs:dateTime` syntax and calendar bounds for `dfdl:binaryCalendarEpoch` (§13.13).
#[inline]
#[must_use]
pub fn is_valid_xs_date_time_epoch(s: &str) -> bool {
    parse_xsd_datetime_str(s, false).is_some()
}

/// Parses numeric offsets (`Z`, `±HH:MM`, `±HHMM`, `±HH`, `UTC±...`, `GMT±...`, `Etc/GMT±H`)
/// and built-in IANA time zone names into UTC offset minutes.
pub fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(offset) = lookup_tz_standard_offset_minutes(trimmed) {
        return Some(offset);
    }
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
    if let Some(stripped) = clean
        .strip_prefix("UTC")
        .or_else(|| clean.strip_prefix("utc"))
    {
        clean = stripped;
        had_prefix = true;
    } else if let Some(stripped) = clean
        .strip_prefix("GMT")
        .or_else(|| clean.strip_prefix("gmt"))
    {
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

    /// Verifies runtime `parse_xsd_datetime_str` and `parse_xsd_tz_offset_minutes`.
    #[test]
    fn validates_runtime_xs_date_time_values() {
        let dt = parse_xsd_datetime_str("0000-01-01T24:00:00.000-05:00", true).unwrap();
        assert_eq!(dt.date.year, 0);
        assert_eq!(dt.time.hour, 24);
        assert_eq!(dt.tz, Some("-05:00"));
        assert_eq!(parse_xsd_tz_offset_minutes("-05:00"), Some(-300));
        assert_eq!(parse_xsd_tz_offset_minutes("+14:01"), None);
    }

    /// Verifies `validate_calendar_language_syntax` and `validate_calendar_time_zone`.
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

    /// Verifies `is_valid_xs_date_time_epoch` calendar and clock edge cases.
    #[test]
    fn validates_xs_date_time_epochs() {
        assert!(is_valid_xs_date_time_epoch("1970-01-01T00:00:00Z"));
        assert!(is_valid_xs_date_time_epoch("2024-02-29T24:00:00.000+14:00"));
        assert!(!is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-01-01T24:00:01"));
        assert!(!is_valid_xs_date_time_epoch("01970-01-01T00:00:00"));
    }
}
