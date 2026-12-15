//! Direction-agnostic calendar validation, timezone, locale, and formatting helpers.
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174), [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html).

pub(crate) mod format;
pub(crate) mod iso;
pub(crate) mod locale;
pub(crate) mod tz;

pub(crate) use super::iso_calendar::{days_to_ymd, parse_xs_date_time_wall_ms, ymd_to_days};
pub(crate) use format::format_calendar_with_compiled_opts;
pub(crate) use iso::{
    is_valid_xs_date_time_epoch, parse_tz_offset_minutes, parse_xsd_date_str,
    parse_xsd_datetime_str, parse_xsd_time_str, validate_calendar_language_syntax,
    validate_calendar_time_zone,
};
pub(crate) use tz::effective_tz_offset_minutes_at_hms;
