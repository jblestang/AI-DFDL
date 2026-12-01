//! Calendar, date, and time parsing utilities for the DFDL parser engine.

extern crate alloc;

mod binary;
mod format;
mod parse;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

pub(crate) use format::{
    format_calendar_with_pattern, format_calendar_with_pattern_opts, parse_tz_offset_minutes,
    validate_calendar_language_syntax,
};
pub(crate) use parse::{
    CalendarParseOpts, parse_calendar_from_text_with_opts, parse_xs_date_time_wall_ms,
};
#[cfg(test)]
pub(crate) use parse::{
    days_before_year, days_in_month, days_to_ymd, is_leap_year, match_day_of_week,
    normalize_timezone_suffix, parse_calendar_from_text, parse_calendar_with_pattern,
    ymd_to_days,
};
