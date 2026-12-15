//! Unified ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offset, and BCP-47
//! language tag parsers.
//!
//! Compile-time property validators (`calendarLanguage`, `binaryCalendarEpoch`,
//! `calendarTimeZone`) use Pest (`calendar_props.pest`), while hot-path runtime
//! calendar/XPath helpers share zero-allocation Rust parsers in this module.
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
    if CalendarPropsPestParser::parse(Rule::bcp47_lang, trimmed).is_err() {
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

/// Extracts signed `(hh, mm)` minutes from a Pest timezone offset inner stream (`tz_sign ~ (hh(:mm)? | hhmm)`).
fn parse_pest_signed_hm<'a>(
    mut inner: impl Iterator<Item = pest::iterators::Pair<'a, Rule>>,
) -> Option<i32> {
    let sign = match inner.next()?.as_str() {
        "+" => 1i32,
        "-" => -1i32,
        _ => return None,
    };
    let first = inner.next()?;
    let (hh, mm) = match first.as_rule() {
        Rule::four_digits => {
            let s = first.as_str();
            (
                s.get(..2)?.parse::<i32>().ok()?,
                s.get(2..4)?.parse::<i32>().ok()?,
            )
        }
        Rule::tz_hour_1_2 | Rule::two_digits => {
            let hh = first.as_str().parse::<i32>().ok()?;
            let mm = match inner.next() {
                Some(mp) => mp.as_str().parse::<i32>().ok()?,
                None => 0,
            };
            (hh, mm)
        }
        _ => return None,
    };
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Validates `dfdl:calendarTimeZone` syntax at schema compile time (§13.11).
pub(crate) fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
    let trimmed = tz.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let valid = if let Ok(mut pairs) = CalendarPropsPestParser::parse(Rule::tz_property, trimmed) {
        if let Some(root) = pairs.next() {
            match root.into_inner().next() {
                Some(pair) => match pair.as_rule() {
                    Rule::etc_gmt_offset => {
                        let mut inner = pair.into_inner();
                        let _sign = inner.next();
                        inner
                            .next()
                            .and_then(|hp| hp.as_str().parse::<i32>().ok())
                            .is_some_and(|h| (0..=14).contains(&h))
                    }
                    Rule::prefixed_offset => {
                        let inner = pair.into_inner();
                        if inner.peek().is_none() {
                            true
                        } else {
                            parse_pest_signed_hm(inner).is_some()
                        }
                    }
                    Rule::bare_offset => parse_pest_signed_hm(pair.into_inner()).is_some(),
                    Rule::utc_z => true,
                    Rule::iana_name => lookup_tz_standard_offset_minutes(pair.as_str()).is_some(),
                    _ => false,
                },
                None => false,
            }
        } else {
            false
        }
    } else {
        false
    };
    if valid {
        return Ok(());
    }
    Err(DFDLError::new(
        DFDLErrorKind::SchemaDefinition,
        &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
    ))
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
    if let Some((h_str, m_str)) = rest.split_once(':') {
        if !(1..=2).contains(&h_str.len())
            || !h_str.bytes().all(|b| b.is_ascii_digit())
            || m_str.len() != 2
            || !m_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let h: i32 = h_str.parse().ok()?;
        let m: i32 = m_str.parse().ok()?;
        if !is_valid_tz_hm_range(h, m) {
            return None;
        }
        Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        let h: i32 = rest.get(..2)?.parse().ok()?;
        let m: i32 = rest.get(2..4)?.parse().ok()?;
        if !is_valid_tz_hm_range(h, m) {
            return None;
        }
        Some(sign.saturating_mul(h.saturating_mul(60).saturating_add(m)))
    } else if (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()) {
        let h: i32 = rest.parse().ok()?;
        if !is_valid_tz_hm_range(h, 0) {
            return None;
        }
        Some(sign.saturating_mul(h.saturating_mul(60)))
    } else {
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn validates_bcp47_and_timezones() {
        assert!(validate_calendar_language_syntax("en").is_ok());
        assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());
        assert!(validate_calendar_language_syntax("de_DE").is_ok());
        assert!(validate_calendar_language_syntax("").is_err());
        assert!(validate_calendar_language_syntax("toolongprimary").is_err());

        assert!(validate_calendar_time_zone("").is_ok());
        assert!(validate_calendar_time_zone("UTC").is_ok());
        assert!(validate_calendar_time_zone("GMT").is_ok());
        assert!(validate_calendar_time_zone("UTC+05:30").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
        assert!(validate_calendar_time_zone("GMT+05:30").is_ok());
        assert!(validate_calendar_time_zone("America/New_York").is_ok());
        assert!(validate_calendar_time_zone("Australia/Lord_Howe").is_ok());
        assert!(validate_calendar_time_zone("GMT0").is_ok());
        assert!(validate_calendar_time_zone("UTCZ").is_err());
        assert!(validate_calendar_time_zone("GMTZ").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+005").is_err());
        assert!(validate_calendar_time_zone("GMT99").is_err());
        assert!(validate_calendar_time_zone("GMT+99:99").is_err());
        assert!(validate_calendar_time_zone("Invalid/Zone").is_err());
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
