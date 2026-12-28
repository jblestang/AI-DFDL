//! Unified ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offset, and BCP-47
//! language tag parsers and validators.
//!
//! Compile-time validators (`validate_calendar_language_syntax`,
//! `validate_calendar_time_zone`, `is_valid_xs_date_time_epoch`) live in
//! [`dfdl_sir::common::calendar_props`] and are re-exported here so `dfdl-hir`
//! avoids depending on `dfdl-kernel` while runtime callers share one namespace.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties: `calendarLanguage`, `calendarTimeZone`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar properties: `binaryCalendarEpoch`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime`, `xs:date`, `xs:time` lexical spaces)

use super::tz::lookup_tz_standard_offset_minutes;
#[cfg(test)]
use crate::shared::iso_calendar::parse_xsd_tz_offset_minutes;
pub use crate::shared::iso_calendar::{
    is_valid_tz_hm_range, parse_xsd_date_str, parse_xsd_datetime_str, parse_xsd_time_str,
};
pub use dfdl_sir::common::calendar_props::{
    is_valid_xs_date_time_epoch, validate_calendar_language_syntax, validate_calendar_time_zone,
};

/// Parses numeric offsets (`Z`, `±HH:MM`, `±HHMM`, `±HH`, `UTC±...`, `GMT±...`, `Etc/GMT±H`)
/// and built-in IANA time zone names into UTC offset minutes.
///
/// Positive return values denote offsets east of UTC (e.g. `+05:30` -> `330`),
/// while negative values denote offsets west of UTC (e.g. `-05:00` -> `-300`).
///
/// # Arguments
///
/// - `s`: Timezone specification string (surrounding whitespace is trimmed).
///
/// # Returns
///
/// `Some(offset_minutes)` in `[-840, +840]` (or the standard offset of the
/// resolved IANA/alias zone), or `None` if `s` is empty, unrecognized, or out of range.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Fast path: resolve known IANA zones and CLDR/DFDL aliases first.
    if let Some(offset) = lookup_tz_standard_offset_minutes(trimmed) {
        return Some(offset);
    }
    dfdl_sir::common::calendar_props::parse_numeric_tz_offset(trimmed)
        .ok()
        .flatten()
}

/// Unit tests for runtime XSD `xs:dateTime` / timezone offset parsing.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies runtime `parse_xsd_datetime_str` and `parse_xsd_tz_offset_minutes`.
    #[test]
    fn validates_runtime_xs_date_time_values() {
        // Runtime XSD parser with `allow_year_zero = true` accepts `0000` and `24:00:00`.
        let dt_opt = parse_xsd_datetime_str("0000-01-01T24:00:00.000-05:00", true);
        assert!(dt_opt.is_some());
        if let Some(dt) = dt_opt {
            assert_eq!(dt.date.year, 0);
            assert_eq!(dt.time.hour, 24);
            assert_eq!(dt.tz, Some("-05:00"));
        }
        // Verify runtime XSD timezone offset bounds (`-05:00` valid, `+14:01` rejected).
        assert_eq!(parse_xsd_tz_offset_minutes("-05:00"), Some(-300));
        assert_eq!(parse_xsd_tz_offset_minutes("+14:01"), None);
    }
}
