//! Calendar, date, and time parsing utilities for the DFDL parser engine.
//!
//! Coordinates text and binary parsing for DFDL calendar simple types (`xs:date`,
//! `xs:time`, and `xs:dateTime`) and re-exports direction-agnostic calendar
//! primitives from `dfdl_kernel::shared::calendar`.
//!
//! # Architecture
//! - `parse`: ICU/LDML pattern-driven and implicit ISO-8601 text calendar parsing.
//! - `binary`: `ParserEngine` decoders for packed decimal, BCD, `binarySeconds`,
//!   and `binaryMilliseconds` representations.
//! - `iso`, `locale`, `tz`: Shared civil-date arithmetic, BCP-47 language tag
//!   validation, localized calendar name tables, and time zone offset resolution.
//!
//! # Key Invariants
//! - Parsed values are normalized to canonical XML Schema lexical strings before
//!   entering the infoset.
//! - Calendar language (`dfdl:calendarLanguage`) and time zone
//!   (`dfdl:calendarTimeZone`) overrides are validated prior to pattern matching.
//! - Built on `alloc` so the parser kernel remains `no_std`-compatible.
//!
//! # Normative References
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Common to Calendar Types)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Properties for Text Calendar)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Properties for Binary Calendar)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Canonical `date`, `time`, and `dateTime` lexical representations)

extern crate alloc;

/// Binary calendar decoding (`packed`, `bcd`, `binarySeconds`, `binaryMilliseconds`).
mod binary;
// Test-only calendar formatter module re-exported for round-trip unit tests.
#[cfg(test)]
pub(crate) use dfdl_kernel::shared::calendar::format;
// Shared ISO validation, localized name tables, and time zone helpers used by `parse` and `binary`.
pub(crate) use dfdl_kernel::shared::calendar::{iso, locale, tz};
/// Text and ICU/LDML pattern-based calendar parsing into canonical XML Schema strings.
mod parse;

// Unit test suite for calendar parsing, formatting, and property validation.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

// Test-only pattern formatting entry points used to check parse/format symmetry.
#[cfg(test)]
pub(crate) use format::{format_calendar_with_pattern, format_calendar_with_pattern_opts};
#[cfg(test)]
pub(crate) use dfdl_kernel::shared::iso_calendar::parse_xs_date_time_wall_ms;
#[cfg(test)]
pub(crate) use iso::parse_tz_offset_minutes;
// Runtime timezone offset, timezone name, and BCP-47 language tag validators.
pub(crate) use iso::{
    validate_calendar_language_syntax, validate_calendar_time_zone,
};
// Primary compiled-pattern text calendar parser and its resolved DFDL property options.
pub(crate) use parse::{
    parse_calendar_from_text_with_compiled_opts, CalendarParseOpts, CalendarPatternRef,
};
// Test-only civil-date math and uncompiled pattern parsing helpers.
#[cfg(test)]
pub(crate) use parse::{
    days_before_year, days_in_month, days_to_ymd, is_leap_year, match_day_of_week,
    normalize_timezone_suffix, parse_calendar_from_text, parse_calendar_from_text_with_opts,
    parse_calendar_with_pattern, ymd_to_days,
};
// Test-only DST-aware time zone offset resolution helper.
#[cfg(test)]
pub(crate) use tz::effective_tz_offset_minutes_at_hms;
