//! DFDL §13.11–§13.13: Properties Specific to Calendar (Common, Text & Binary Representation).
//!
//! Normative reference: [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176), [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177).

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, DfdlProp, TextJustification,
};

use super::super::entities::decode_pad_character;
use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;
use super::text::parse_justification;

/// Intermediate resolved properties for §13.11–§13.13 Calendar.
pub(super) struct CalendarProps {
    // §13.11 Properties Specific to Calendar with Text or Binary Representation
    pub calendar_pattern_prop: Option<DfdlProp<String>>,
    pub compiled_calendar_pattern: Option<crate::schema::ir::CompiledCalendarPattern>,
    pub calendar_language_prop: Option<DfdlProp<String>>,
    pub calendar_time_zone_prop: Option<DfdlProp<String>>,
    pub calendar_check_policy: CalendarCheckPolicy,
    pub calendar_first_day_of_week: CalendarFirstDayOfWeek,
    // §13.12 Properties Specific to Calendar with Text Representation
    pub text_calendar_justification: TextJustification,
    pub text_calendar_pad_character: Option<String>,
    // §13.13 Properties Specific to Calendar with Binary Representation
    pub binary_calendar_rep: BinaryCalendarRep,
    pub binary_calendar_epoch: Option<String>,
    pub calendar_days_in_first_week: u8,
    pub calendar_century_start: u8,
    pub calendar_observe_dst: bool,
    pub calendar_pattern_kind_explicit: bool,
}

/// Resolves §13.11–§13.13 calendar properties (common, text, and binary).
pub(super) fn resolve_calendar(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<CalendarProps> {
    let tcj_str = store.resolve_property(parent, "textCalendarJustification", "left");
    let text_calendar_justification = parse_justification("textCalendarJustification", tcj_str)?;

    let cal_pat_kind = store.resolve_property(parent, "calendarPatternKind", "implicit");
    let calendar_pattern_kind_explicit = cal_pat_kind == "explicit";
    let calendar_pattern = match cal_pat_kind {
        "explicit" => store
            .get_property_or_inherited(PropertyKey::CalendarPattern, parent)
            .map(String::from),
        "implicit" => None,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid calendarPatternKind property: {}", other),
            ));
        }
    };
    let compiled_calendar_pattern = if calendar_pattern_kind_explicit {
        match calendar_pattern.as_deref() {
            Some(pat) if !pat.is_empty() => {
                Some(crate::schema::ir::CompiledCalendarPattern::compile(pat, None)?)
            }
            Some(_) => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:calendarPattern contains no pattern letters",
                ));
            }
            None => None,
        }
    } else {
        None
    };

    let calendar_language = store
        .get_property_or_inherited(PropertyKey::CalendarLanguage, parent)
        .map(String::from);
    if let Some(ref lang) = calendar_language {
        match crate::expr::PropertySyntax::parse(lang) {
            crate::expr::PropertySyntax::Expression(_) => {}
            crate::expr::PropertySyntax::Literal(lit) => {
                crate::kernel::shared::calendar::validate_calendar_language_syntax(lit.trim())?;
            }
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
            }
        }
    }

    let calendar_time_zone = store
        .get_property_or_inherited(PropertyKey::CalendarTimeZone, parent)
        .map(String::from);
    if let Some(ref tz) = calendar_time_zone {
        crate::kernel::shared::calendar::validate_calendar_time_zone(tz)?;
    }

    let binary_calendar_rep = match store.resolve_property(parent, "binaryCalendarRep", "bcd") {
        "binarySeconds" => BinaryCalendarRep::BinarySeconds,
        "binaryMilliseconds" => BinaryCalendarRep::BinaryMilliseconds,
        "packed" => BinaryCalendarRep::Packed,
        "ibm4690Packed" => BinaryCalendarRep::Ibm4690Packed,
        "bcd" => BinaryCalendarRep::Bcd,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid binaryCalendarRep property: {}", other),
            ));
        }
    };

    let binary_calendar_epoch = store
        .get_property_or_inherited(PropertyKey::BinaryCalendarEpoch, parent)
        .map(String::from);
    if let Some(ref epoch_str) = binary_calendar_epoch {
        if !is_valid_xs_date_time(epoch_str) {
            let day_out_of_range = epoch_str
                .split_once('T')
                .and_then(|(d, _)| d.strip_prefix('-').unwrap_or(d).split('-').nth(2))
                .and_then(|day_s| day_s.parse::<u32>().ok())
                .filter(|&d| d == 0 || d > 31);
            let msg = if let Some(bad_day) = day_out_of_range {
                alloc::format!(
                    "Schema Definition Error: Failed to parse binaryCalendarEpoch: DAY_OF_MONTH={}, valid range=1..31 (Invalid binaryCalendarEpoch '{}'; must be a valid xs:dateTime)",
                    bad_day, epoch_str
                )
            } else {
                alloc::format!(
                    "Schema Definition Error: Failed to parse binaryCalendarEpoch - Format must match the pattern 'uuuu-MM-dd'T'HH:mm:ss' or 'uuuu-MM-dd'T'HH:mm:ssZZZZ' (Invalid binaryCalendarEpoch '{}'; must be a valid xs:dateTime)",
                    epoch_str
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    // calendarPattern and calendarTimeZone do not accept DFDL expressions; calendarLanguage does.
    let calendar_pattern_prop = calendar_pattern.map(DfdlProp::constant);
    let calendar_language_prop = super::parse_optional_prop_str(calendar_language.as_deref())?;
    let calendar_time_zone_prop = calendar_time_zone.map(DfdlProp::constant);

    let calendar_observe_dst = match store.resolve_property(parent, "calendarObserveDST", "yes") {
        "yes" => true,
        "no" => false,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarObserveDST property '{}' (must be 'yes' or 'no')",
                    other
                ),
            ));
        }
    };

    let calendar_check_policy = match store.resolve_property(parent, "calendarCheckPolicy", "lax") {
        "strict" => CalendarCheckPolicy::Strict,
        "lax" => CalendarCheckPolicy::Lax,
        other => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: Invalid calendarCheckPolicy property: {}", other),
            ));
        }
    };

    let calendar_first_day_of_week =
        match store.resolve_property(parent, "calendarFirstDayOfWeek", "Sunday") {
            "Monday" => CalendarFirstDayOfWeek::Monday,
            "Tuesday" => CalendarFirstDayOfWeek::Tuesday,
            "Wednesday" => CalendarFirstDayOfWeek::Wednesday,
            "Thursday" => CalendarFirstDayOfWeek::Thursday,
            "Friday" => CalendarFirstDayOfWeek::Friday,
            "Saturday" => CalendarFirstDayOfWeek::Saturday,
            "Sunday" => CalendarFirstDayOfWeek::Sunday,
            other => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Schema Definition Error: Invalid calendarFirstDayOfWeek property: {}", other),
                ));
            }
        };

    let text_calendar_pad_character = store
        .get_property_or_inherited(PropertyKey::TextCalendarPadCharacter, parent)
        .map(decode_pad_character);

    let cdfw_raw = store.resolve_property(parent, "calendarDaysInFirstWeek", "1");
    let calendar_days_in_first_week = cdfw_raw
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|v| (1..=7).contains(v))
        .ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarDaysInFirstWeek '{}' (must be 1..=7)",
                    cdfw_raw
                ),
            )
        })?;

    let ccs_raw = store.resolve_property(parent, "calendarCenturyStart", "53");
    let calendar_century_start = ccs_raw
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|v| *v <= 99)
        .ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid calendarCenturyStart '{}' (must be 0..=99)",
                    ccs_raw
                ),
            )
        })?;

    Ok(CalendarProps {
        calendar_pattern_prop,
        compiled_calendar_pattern,
        calendar_language_prop,
        calendar_time_zone_prop,
        calendar_check_policy,
        calendar_first_day_of_week,
        text_calendar_justification,
        text_calendar_pad_character,
        binary_calendar_rep,
        binary_calendar_epoch,
        calendar_days_in_first_week,
        calendar_century_start,
        calendar_observe_dst,
        calendar_pattern_kind_explicit,
    })
}

/// Validates that a `binaryCalendarRep` (`packed`/`bcd`/`ibm4690Packed`) pattern contains only
/// digit-producing calendar pattern letters (DFDL §13.13).
pub fn validate_binary_calendar_pattern(
    pat: &str,
    simple_type: crate::infoset::DfdlSimpleType,
    rep_name: &str,
) -> DFDLResult<()> {
    crate::schema::ir::CompiledCalendarPattern::parse_lenient(pat)
        .validate_binary_tokens(simple_type, rep_name)?;
    crate::schema::ir::CompiledCalendarPattern::compile(pat, Some(simple_type))?;
    Ok(())
}

/// Validates ISO-8601 `xs:dateTime` syntax for `dfdl:binaryCalendarEpoch` (§13.13).
#[inline]
pub(crate) fn is_valid_xs_date_time(s: &str) -> bool {
    crate::kernel::shared::calendar::is_valid_xs_date_time_epoch(s)
}
