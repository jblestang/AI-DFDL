//! DFDL §13.11–§13.13: Properties Specific to Calendar (Common, Text & Binary Representation).

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, DfdlProp, TextJustification,
};

use super::super::entities::decode_dfdl_character_entities;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.11–§13.13 Calendar.
pub(super) struct CalendarProps {
    // §13.11 Properties Specific to Calendar with Text or Binary Representation
    pub calendar_pattern: Option<String>,
    pub calendar_pattern_prop: Option<DfdlProp<String>>,
    pub calendar_language: Option<String>,
    pub calendar_language_prop: Option<DfdlProp<String>>,
    pub calendar_time_zone: Option<String>,
    pub calendar_time_zone_prop: Option<DfdlProp<String>>,
    pub calendar_check_policy: CalendarCheckPolicy,
    pub calendar_first_day_of_week: CalendarFirstDayOfWeek,
    // §13.12 Properties Specific to Calendar with Text Representation
    pub text_calendar_justification: TextJustification,
    pub text_calendar_pad_character: Option<String>,
    // §13.13 Properties Specific to Calendar with Binary Representation
    pub binary_calendar_rep: BinaryCalendarRep,
    pub binary_calendar_epoch: Option<String>,
}

/// Resolves §13.11–§13.13 calendar properties (common, text, and binary).
pub(super) fn resolve_calendar(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<CalendarProps> {
    let tcj_str = store.resolve_property(parent, "textCalendarJustification", "left");
    let text_calendar_justification = parse_justification("textCalendarJustification", tcj_str)?;

    let cal_pat_kind = store.resolve_property(parent, "calendarPatternKind", "implicit");
    let calendar_pattern = if cal_pat_kind == "explicit" {
        store
            .get_property("calendarPattern")
            .or_else(|| parent.and_then(|p| p.get_property("calendarPattern")))
            .map(String::from)
    } else {
        None
    };

    let calendar_language = store
        .get_property("calendarLanguage")
        .or_else(|| parent.and_then(|p| p.get_property("calendarLanguage")))
        .map(String::from);
    if let Some(ref lang) = calendar_language {
        let trimmed = lang.trim();
        if !trimmed.starts_with('{') {
            crate::kernel::parser::calendar::validate_calendar_language_syntax(trimmed)?;
        }
    }

    let calendar_time_zone = store
        .get_property("calendarTimeZone")
        .or_else(|| parent.and_then(|p| p.get_property("calendarTimeZone")))
        .map(String::from);

    let binary_calendar_rep = match store.resolve_property(parent, "binaryCalendarRep", "bcd") {
        "binarySeconds" => BinaryCalendarRep::BinarySeconds,
        "binaryMilliseconds" => BinaryCalendarRep::BinaryMilliseconds,
        "packed" => BinaryCalendarRep::Packed,
        "ibm4690Packed" => BinaryCalendarRep::Ibm4690Packed,
        _ => BinaryCalendarRep::Bcd,
    };

    let binary_calendar_epoch = store
        .get_property("binaryCalendarEpoch")
        .or_else(|| parent.and_then(|p| p.get_property("binaryCalendarEpoch")))
        .map(String::from);
    if let Some(ref epoch_str) = binary_calendar_epoch {
        if !is_valid_xs_date_time(epoch_str) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid binaryCalendarEpoch '{}'; must be a valid xs:dateTime",
                    epoch_str
                ),
            ));
        }
    }

    let calendar_pattern_prop = calendar_pattern
        .as_deref()
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });
    let calendar_language_prop = calendar_language
        .as_deref()
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });
    let calendar_time_zone_prop = calendar_time_zone
        .as_deref()
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });

    let calendar_check_policy = match store.resolve_property(parent, "calendarCheckPolicy", "lax") {
        "strict" => CalendarCheckPolicy::Strict,
        _ => CalendarCheckPolicy::Lax,
    };

    let calendar_first_day_of_week =
        match store.resolve_property(parent, "calendarFirstDayOfWeek", "Sunday") {
            "Monday" => CalendarFirstDayOfWeek::Monday,
            "Tuesday" => CalendarFirstDayOfWeek::Tuesday,
            "Wednesday" => CalendarFirstDayOfWeek::Wednesday,
            "Thursday" => CalendarFirstDayOfWeek::Thursday,
            "Friday" => CalendarFirstDayOfWeek::Friday,
            "Saturday" => CalendarFirstDayOfWeek::Saturday,
            _ => CalendarFirstDayOfWeek::Sunday,
        };

    let text_calendar_pad_character = store
        .get_property("textCalendarPadCharacter")
        .or_else(|| parent.and_then(|p| p.get_property("textCalendarPadCharacter")))
        .map(decode_dfdl_character_entities);

    Ok(CalendarProps {
        calendar_pattern,
        calendar_pattern_prop,
        calendar_language,
        calendar_language_prop,
        calendar_time_zone,
        calendar_time_zone_prop,
        calendar_check_policy,
        calendar_first_day_of_week,
        text_calendar_justification,
        text_calendar_pad_character,
        binary_calendar_rep,
        binary_calendar_epoch,
    })
}

/// Validates ISO-8601 `xs:dateTime` syntax for `dfdl:binaryCalendarEpoch` (§13.13).
pub(crate) fn is_valid_xs_date_time(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let (date_part, time_part) = match s.split_once('T') {
        Some(parts) => parts,
        None => return false,
    };
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 {
        return false;
    }
    let (Some(year_str), Some(month_str), Some(day_str)) =
        (date_parts.first(), date_parts.get(1), date_parts.get(2))
    else {
        return false;
    };
    if year_str.len() < 4 || !year_str.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if month_str.len() != 2
        || !month_str.chars().all(|c| c.is_ascii_digit())
        || month_str.parse::<u32>().map_or(true, |m| m == 0 || m > 12)
    {
        return false;
    }
    if day_str.len() != 2
        || !day_str.chars().all(|c| c.is_ascii_digit())
        || day_str.parse::<u32>().map_or(true, |d| d == 0 || d > 31)
    {
        return false;
    }

    let (time_no_tz, _tz) = if let Some(stripped) = time_part.strip_suffix('Z') {
        (stripped, Some("Z"))
    } else if let Some(idx) = time_part.rfind('+').or_else(|| time_part.rfind('-')) {
        let (t, tz) = time_part.split_at(idx);
        let tz_digits = tz.get(1..).unwrap_or("");
        let b2 = tz_digits.as_bytes().get(2).copied();
        let sub_0_2 = tz_digits.get(..2).unwrap_or("");
        let sub_3 = tz_digits.get(3..).unwrap_or("");
        if tz_digits.len() != 5
            || b2 != Some(b':')
            || !sub_0_2.chars().all(|c| c.is_ascii_digit())
            || !sub_3.chars().all(|c| c.is_ascii_digit())
        {
            return false;
        }
        (t, Some(tz))
    } else {
        (time_part, None)
    };

    let (base_time, frac) = time_no_tz
        .split_once('.')
        .map_or((time_no_tz, None), |(b, f)| (b, Some(f)));
    if let Some(f) = frac {
        if f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }

    let time_parts: Vec<&str> = base_time.split(':').collect();
    if time_parts.len() != 3 {
        return false;
    }
    for p in &time_parts {
        if p.len() != 2 || !p.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    let (Some(h_str), Some(m_str), Some(s_str)) =
        (time_parts.first(), time_parts.get(1), time_parts.get(2))
    else {
        return false;
    };
    let h = match h_str.parse::<u32>() {
        Ok(v) if v <= 24 => v,
        _ => return false,
    };
    let m = match m_str.parse::<u32>() {
        Ok(v) if v <= 59 => v,
        _ => return false,
    };
    let s = match s_str.parse::<u32>() {
        Ok(v) if v <= 60 => v,
        _ => return false,
    };
    if h == 24 && (m != 0 || s != 0) {
        return false;
    }

    true
}
