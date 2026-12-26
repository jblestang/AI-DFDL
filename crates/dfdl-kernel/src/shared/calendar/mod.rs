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
pub mod format;
/// ISO-8601, XSD lexical calendar, timezone syntax, and BCP-47 language validation.
pub mod iso;
/// CLDR/ICU4X locale-aware calendar name resolution.
pub mod locale;
/// Pest-based ICU `dfdl:calendarPattern` compiler and validator.
pub mod pattern_compile;
/// IANA TZDB and CLDR/DFDL timezone offset and DST resolution.
pub mod tz;

// Re-export proleptic Gregorian day-number and wall-clock millisecond helpers from `iso_calendar`.
pub use super::iso_calendar::{days_to_ymd, parse_xs_date_time_wall_ms, ymd_to_days};
// Re-export the precompiled pattern formatter for text unparsing.
pub use format::{format_calendar_with_compiled_opts, CalendarFormatOpts};
// Re-export schema validation and XSD lexical parsing helpers from `iso`.
pub use iso::{
    is_known_tz_name, is_valid_xs_date_time_epoch, parse_tz_offset_minutes, parse_xsd_date_str,
    parse_xsd_datetime_str, parse_xsd_time_str, validate_calendar_language_syntax,
    validate_calendar_time_zone,
};
// Re-export civil-timestamp timezone offset resolution for parsing and unparsing.
pub use tz::{effective_tz_offset_minutes_at_hms, CivilDateTime};
// Re-export Pest-based calendar pattern compiler and validator.
pub use pattern_compile::{
    compile_calendar_pattern, parse_calendar_pattern_lenient, validate_binary_calendar_pattern,
};

/// Deterministic default reference year used when callers do not supply an explicit
/// `reference_year` for DFDL 1.0 §13.11 `dfdl:calendarCenturyStart` windowing (`AUD-10`).
pub const DEFAULT_REFERENCE_YEAR: i32 = 2026;

/// Returns [`DEFAULT_REFERENCE_YEAR`] deterministically across `std`, `#![no_std]`, and wall-clock time.
///
/// Hosts that require a wall-clock reference year should pass it explicitly via
/// `ParserEngine::with_reference_year` or `parse_into_arena_with_reference_year` (`AUD-10`).
#[must_use]
pub const fn current_utc_year() -> i32 {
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

/// Returns the DFDL §13.11 implicit binary calendar pattern for `simple_type`.
#[inline]
#[must_use]
pub const fn implicit_binary_calendar_pattern(
    simple_type: dfdl_core::infoset::DfdlSimpleType,
) -> &'static str {
    match simple_type {
        dfdl_core::infoset::DfdlSimpleType::Date => "yyyyMMdd",
        dfdl_core::infoset::DfdlSimpleType::Time => "HHmmss",
        _ => "yyyyMMddHHmmss",
    }
}

/// Resolves `dfdl:binaryCalendarEpoch` into `(wall_ms, tz_offset_ms, tz_slice)`.
///
/// Reuses the pre-parsed `CompiledBinaryEpoch` on `CalendarPlan` when available and falls back
/// to runtime parsing for uncached/malformed epochs.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when the epoch string or timezone offset is invalid.
pub fn resolve_binary_calendar_epoch(
    cal: Option<&dfdl_sir::semantic::CalendarPlan>,
) -> dfdl_types::error::DFDLResult<(i64, i64, &str)> {
    let epoch_str = cal
        .and_then(|c| c.binary_epoch.as_deref())
        .unwrap_or("1970-01-01T00:00:00+00:00");
    if let Some(ep) = cal.and_then(|c| c.compiled_binary_epoch) {
        return Ok((ep.wall_ms, ep.tz_offset_ms, ep.tz_slice(epoch_str)));
    }
    let (wall_ms, tz_slice) = parse_xs_date_time_wall_ms(epoch_str).map_err(|e| {
        dfdl_types::error::DFDLError::new(
            dfdl_types::error::DFDLErrorKind::SchemaDefinition,
            e.message.as_str(),
        )
    })?;
    let tz_off = if tz_slice.is_empty() {
        0i64
    } else {
        let mins = parse_tz_offset_minutes(tz_slice).ok_or_else(|| {
            dfdl_types::error::DFDLError::new(
                dfdl_types::error::DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                    tz_slice
                ),
            )
        })?;
        i64::from(mins).saturating_mul(60_000)
    };
    Ok((wall_ms, tz_off, tz_slice))
}

/// Validates a binary calendar pattern against `cal_rep` and `simple_type`, reusing SIR's
/// `binary_pattern_valid` fast path when possible.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if the pattern tokens are invalid for `cal_rep`
/// or incompatible with `simple_type`.
pub fn validate_binary_calendar_pattern_for_plan(
    cal: Option<&dfdl_sir::semantic::CalendarPlan>,
    pat: &str,
    cal_rep: dfdl_sir::types::BinaryCalendarRep,
    simple_type: dfdl_core::infoset::DfdlSimpleType,
) -> dfdl_types::error::DFDLResult<()> {
    use dfdl_sir::types::BinaryCalendarRep;
    let pattern_prevalidated = cal.is_some_and(|c| {
        c.binary_pattern_valid && c.pattern_raw.as_deref() == Some(pat) && c.pattern_kind_explicit
    });
    if pattern_prevalidated {
        return Ok(());
    }
    let is_decimal_rep = matches!(
        cal_rep,
        BinaryCalendarRep::Packed | BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed
    );
    let rep_name = match cal_rep {
        BinaryCalendarRep::Packed => "packed",
        BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
        _ => "bcd",
    };
    if let Some(compiled) = cal
        .and_then(|c| c.compiled_pattern.as_ref())
        .filter(|c| c.raw == pat)
    {
        if is_decimal_rep {
            compiled.validate_binary_tokens(simple_type, rep_name)?;
        }
        compiled.validate_for_type(simple_type)?;
    } else if is_decimal_rep {
        validate_binary_calendar_pattern(pat, simple_type, rep_name)?;
    } else {
        let _ = compile_calendar_pattern(pat, Some(simple_type))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies `current_utc_year()` is deterministic and matches `DEFAULT_REFERENCE_YEAR` (`AUD-10`).
    #[test]
    fn test_aud10_default_reference_year_is_deterministic() {
        assert_eq!(DEFAULT_REFERENCE_YEAR, 2026);
        assert_eq!(current_utc_year(), DEFAULT_REFERENCE_YEAR);
        assert_eq!(resolve_two_digit_year(5, 5, DEFAULT_REFERENCE_YEAR), 2005);
        assert_eq!(resolve_two_digit_year(4, 5, DEFAULT_REFERENCE_YEAR), 2104);
    }
}
