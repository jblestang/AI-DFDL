//! Direction-agnostic calendar validation, timezone, locale, and formatting helpers.
//!
//! # Architecture Role
//!
//! Provides shared calendar primitives consumed by both parsing
//! (`kernel::parser::calendar`) and unparsing (`kernel::unparser::element::text`)
//! across four focused submodules:
//! - `format`: LDML/ICU `dfdl:calendarPattern` compiler and formatter for Infoset
//!   `xs:date`, `xs:time`, and `xs:dateTime` values.
//! - `iso`: Strict ISO-8601 `dfdl:binaryCalendarEpoch` validation, XSD lexical parsers,
//!   BCP-47 `dfdl:calendarLanguage` checks, and `dfdl:calendarTimeZone` syntax checks.
//! - `locale`: CLDR-backed localized month, weekday, era, day-period, and quarter names.
//! - `tz`: Bundled IANA TZDB and CLDR/DFDL timezone alias resolution with DST support.
//!
//! # Key Invariants
//!
//! - Re-exports only direction-agnostic helpers; parser-specific lenient/strict matching
//!   remains under `kernel::parser::calendar`.
//! - Date/time epoch arithmetic delegates to `super::iso_calendar` using proleptic
//!   Gregorian day numbers and XSD 1.0 year-zero rules.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar pattern syntax)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Calendar timezone and DST properties)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar epoch and representation)
//! - [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html)

/// LDML pattern compilation and calendar text formatting for unparsing.
pub(crate) mod format;
/// ISO-8601, XSD lexical calendar, timezone syntax, and BCP-47 language validation.
pub(crate) mod iso;
/// CLDR/ICU4X locale-aware calendar name resolution.
pub(crate) mod locale;
/// IANA TZDB and CLDR/DFDL timezone offset and DST resolution.
pub(crate) mod tz;

// Re-export proleptic Gregorian day-number and wall-clock millisecond helpers from `iso_calendar`.
pub(crate) use super::iso_calendar::{days_to_ymd, parse_xs_date_time_wall_ms, ymd_to_days};
// Re-export the precompiled pattern formatter for text unparsing.
pub(crate) use format::format_calendar_with_compiled_opts;
// Re-export schema validation and XSD lexical parsing helpers from `iso`.
pub(crate) use iso::{
    is_valid_xs_date_time_epoch, parse_tz_offset_minutes, parse_xsd_date_str,
    parse_xsd_datetime_str, parse_xsd_time_str, validate_calendar_language_syntax,
    validate_calendar_time_zone,
};
// Re-export civil-timestamp timezone offset resolution for parsing and unparsing.
pub(crate) use tz::effective_tz_offset_minutes_at_hms;
