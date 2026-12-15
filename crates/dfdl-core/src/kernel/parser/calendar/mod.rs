//! Calendar, date, and time parsing utilities for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177).

extern crate alloc;

mod binary;
#[cfg(test)]
pub(crate) use crate::kernel::shared::calendar::format;
pub(crate) use crate::kernel::shared::calendar::{iso, locale, tz};
mod parse;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

#[cfg(test)]
pub(crate) use format::{format_calendar_with_pattern, format_calendar_with_pattern_opts};
pub(crate) use iso::{
    parse_tz_offset_minutes, validate_calendar_language_syntax, validate_calendar_time_zone,
};
pub(crate) use parse::{CalendarParseOpts, parse_calendar_from_text_with_compiled_opts};
#[cfg(test)]
pub(crate) use parse::{
    days_before_year, days_in_month, days_to_ymd, is_leap_year, match_day_of_week,
    normalize_timezone_suffix, parse_calendar_from_text, parse_calendar_from_text_with_opts,
    parse_calendar_with_pattern, parse_xs_date_time_wall_ms, ymd_to_days,
};
#[cfg(test)]
pub(crate) use tz::effective_tz_offset_minutes_at_hms;
