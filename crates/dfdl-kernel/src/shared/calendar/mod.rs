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
pub mod binary;
pub mod format;
/// ISO-8601, XSD lexical calendar, timezone syntax, and BCP-47 language validation.
pub mod iso;
/// CLDR/ICU4X locale-aware calendar name resolution.
pub mod locale;
/// IANA TZDB and CLDR/DFDL timezone offset and DST resolution.
pub mod tz;

// Re-export proleptic Gregorian day-number and wall-clock millisecond helpers from `iso_calendar`.
pub use super::iso_calendar::{days_to_ymd, parse_xs_date_time_wall_ms, ymd_to_days};
// Re-export the precompiled pattern formatter for text unparsing.
pub use format::{format_calendar_with_compiled_opts, CalendarFormatOpts};
// Re-export schema validation and XSD lexical parsing helpers from `iso`.
pub use iso::{
    is_valid_xs_date_time_epoch, parse_tz_offset_minutes, parse_xsd_date_str,
    parse_xsd_datetime_str, parse_xsd_time_str, validate_calendar_language_syntax,
    validate_calendar_time_zone,
};
// Re-export civil-timestamp timezone offset resolution for parsing and unparsing.
pub use tz::{
    effective_tz_offset_minutes_at_hms, effective_tz_offset_minutes_compiled, CivilDateTime,
};

/// Fallback reference year used under `#![no_std]` (or if the system clock precedes the Unix
/// epoch) for DFDL 1.0 §13.11 `dfdl:calendarCenturyStart` windowing (`AUD-M11`).
pub const DEFAULT_REFERENCE_YEAR: i32 = 2026;

/// Returns the current system UTC year under `std`, or [`DEFAULT_REFERENCE_YEAR`] under
/// `#![no_std]` or pre-epoch system clocks (`AUD-M11`).
///
/// Hosts that require a deterministic reference year across runs should pass it explicitly via
/// `ParserEngine::with_reference_year` or `parse_into_arena_with_reference_year`.
#[must_use]
pub fn current_utc_year() -> i32 {
    #[cfg(feature = "std")]
    {
        if let Ok(dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            // Convert whole elapsed UTC days to proleptic Gregorian year (Howard Hinnant's algorithm).
            let days = (dur.as_secs() / 86_400) as i64;
            let z = days.saturating_add(719_468);
            let era = z.div_euclid(146_097);
            let doe = z.rem_euclid(146_097) as u64; // [0, 146096]
            let yoe = doe
                .saturating_sub(doe / 1460)
                .saturating_add(doe / 36524)
                .saturating_sub(doe / 146_096)
                / 365; // [0, 399]
            let y = (yoe as i64).saturating_add(era.saturating_mul(400));
            let doy = doe.saturating_sub(
                yoe.saturating_mul(365)
                    .saturating_add(yoe / 4)
                    .saturating_sub(yoe / 100),
            ); // [0, 365]
            let mp = doy.saturating_mul(5).saturating_add(2) / 153; // [0, 11]
            let year = if mp >= 10 { y.saturating_add(1) } else { y };
            if let Ok(y32) = i32::try_from(year) {
                return y32;
            }
        }
    }
    DEFAULT_REFERENCE_YEAR
}

/// Resolves a two-digit year `yy` (`0..=99`) into the 100-year window starting at
/// `century_start` that contains `reference_year` (DFDL 1.0 §13.11).
///
/// Example: `century_start = 89`, `reference_year = 2006` -> window `1989..=2088`
/// (`yy = 88` -> `2088`, `yy = 89` -> `1989`).
/// Example: `century_start = 5`, `reference_year = 2026` -> window `2005..=2104`
/// (`yy = 5` -> `2005`, `yy = 4` -> `2104`).
#[must_use]
pub fn resolve_two_digit_year(yy: i32, century_start: u8, reference_year: i32) -> i32 {
    let cs = i32::from(century_start.min(99));
    let ref_century = reference_year.div_euclid(100).saturating_mul(100);
    let mut window_start = ref_century.saturating_add(cs);
    if window_start > reference_year {
        window_start = window_start.saturating_sub(100);
    }
    let offset = (yy.rem_euclid(100)).saturating_sub(cs).rem_euclid(100);
    window_start.saturating_add(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies `current_utc_year()` reads a plausible UTC year under `std` and returns
    /// `DEFAULT_REFERENCE_YEAR` under `#![no_std]` (`AUD-M11`).
    #[test]
    fn test_aud_m11_current_utc_year_and_two_digit_window() {
        assert_eq!(DEFAULT_REFERENCE_YEAR, 2026);
        let y = current_utc_year();
        #[cfg(feature = "std")]
        assert!((2024..=2200).contains(&y), "unexpected UTC year: {y}");
        #[cfg(not(feature = "std"))]
        assert_eq!(y, DEFAULT_REFERENCE_YEAR);
        assert_eq!(resolve_two_digit_year(5, 5, DEFAULT_REFERENCE_YEAR), 2005);
        assert_eq!(resolve_two_digit_year(4, 5, DEFAULT_REFERENCE_YEAR), 2104);
    }
}
