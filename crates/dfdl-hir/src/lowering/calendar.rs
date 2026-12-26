//! HIR-to-SIR lowering for `CalendarPlan`.

use crate::ir::ResolvedProperties;
use alloc::string::String;
use dfdl_infoset::DfdlSimpleType;
use dfdl_sir::semantic::{BcdNumericLayout, CalendarPlan};
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits};

/// Lowers a `CalendarPlan` for a calendar-typed element term from HIR properties.
///
/// # Arguments
///
/// - `simple_type`: Element's resolved `DfdlSimpleType`.
/// - `props`: Scoped HIR properties for the element.
///
/// # Returns
///
/// `Some(CalendarPlan)` when `simple_type` is `Date`, `Time`, or `DateTime`; `None` for
/// non-calendar simple types.
#[must_use]
pub fn calendar_plan_from_term_props(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
) -> Option<CalendarPlan> {
    // Ignore non-calendar scalar types even if ambient calendar properties exist in scope.
    if !matches!(
        simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
    ) {
        return None;
    }
    calendar_plan_from_props_any(Some(simple_type), props)
}

/// Lowers a `CalendarPlan` for any term with calendar properties or a calendar simple type.
///
/// Allows `simple_type_opt == None` when lowering ambient calendar properties (e.g., on
/// formats/groups or `PropertyIntrospectionPlan`), while still computing `bcd_layout` only
/// when a concrete calendar simple type and static explicit BCD preconditions are present.
///
/// # Arguments
///
/// - `simple_type_opt`: Concrete calendar `DfdlSimpleType` when lowering an element, or `None`.
/// - `props`: Scoped HIR property bundle for the term.
///
/// # Returns
///
/// `Some(CalendarPlan)` when `simple_type_opt` is a calendar type or `props.calendar` is
/// present; `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Representation)
#[must_use]
pub fn calendar_plan_from_props_any(
    simple_type_opt: Option<DfdlSimpleType>,
    props: &ResolvedProperties,
) -> Option<CalendarPlan> {
    let is_cal_type = matches!(
        simple_type_opt,
        Some(DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime)
    );
    // Skip lowering when neither a calendar simple type nor explicit calendar props exist.
    if !is_cal_type && props.calendar.is_none() {
        return None;
    }
    let binary_rep = props.binary_calendar_rep();
    let pattern_kind_explicit = props.calendar_pattern_kind_explicit();
    // Preserve raw timezone (`""` or `{ expr }`) separately from normalized non-empty `time_zone`.
    let time_zone_raw = props.calendar_time_zone_str().map(String::from);
    let time_zone = time_zone_raw.clone().filter(|tz| !tz.is_empty());
    let language = props.calendar_language_str().map(String::from);
    let pattern_raw = props.calendar_pattern_str().map(String::from);
    let century_start = props.calendar_century_start();

    // Compute static explicit byte width for BCD fast-path matching; dynamic `{ expr }`
    // lengths or non-byte-aligned bit lengths disable static `BcdNumericLayout` compilation.
    let explicit_bcd_bytes = if props.length_kind == LengthKind::Explicit
        && !props
            .length_prop
            .as_ref()
            .is_some_and(|p| p.is_expression())
    {
        props.length.and_then(|l| match props.length_units {
            LengthUnits::Bytes => u8::try_from(l).ok(),
            LengthUnits::Bits if l > 0 && l.is_multiple_of(8) => u8::try_from(l / 8).ok(),
            _ => None,
        })
    } else {
        None
    };

    // Any dynamic `{ expr }` calendar property prevents static BCD slot compilation.
    let dyn_cal_props = props
        .calendar_pattern_prop()
        .is_some_and(|p| p.is_expression())
        || props
            .calendar_time_zone_prop()
            .is_some_and(|p| p.is_expression())
        || props
            .calendar_language_prop()
            .is_some_and(|p| p.is_expression());

    // Attempt generic `BcdNumericLayout` compilation only for static explicit-pattern BCD elements.
    let bcd_layout = if is_cal_type
        && binary_rep == BinaryCalendarRep::Bcd
        && pattern_kind_explicit
        && !dyn_cal_props
    {
        simple_type_opt
            .zip(explicit_bcd_bytes)
            .and_then(|(st, byte_len)| {
                let pat = props.calendar_pattern_str().filter(|p| !p.is_empty())?;
                // Reuse the HIR precompiled pattern when its raw string matches; otherwise compile once here.
                let compiled_owned;
                let compiled = match props.compiled_calendar_pattern() {
                    Some(c) if c.raw == pat => c,
                    _ => {
                        compiled_owned = dfdl_kernel::shared::calendar::compile_calendar_pattern(pat, Some(st)).ok()?;
                        &compiled_owned
                    }
                };
                BcdNumericLayout::try_compile(
                    st,
                    byte_len,
                    compiled,
                    time_zone.as_deref(),
                    language.as_deref(),
                    century_start,
                )
            })
    } else {
        None
    };

    let compiled_pattern = props.compiled_calendar_pattern().cloned();
    // Gap 5: precompile implicit default binary calendar pattern when `pattern_kind_explicit` is false.
    let implicit_compiled_pattern = if !pattern_kind_explicit
        && is_cal_type
        && matches!(
            binary_rep,
            BinaryCalendarRep::Bcd | BinaryCalendarRep::Packed | BinaryCalendarRep::Ibm4690Packed
        ) {
        let default_pat = match simple_type_opt {
            Some(DfdlSimpleType::Date) => "yyyyMMdd",
            Some(DfdlSimpleType::Time) => "HHmmss",
            _ => "yyyyMMddHHmmss",
        };
        Some(dfdl_kernel::shared::calendar::parse_calendar_pattern_lenient(default_pat))
    } else {
        None
    };

    let binary_epoch = props.binary_calendar_epoch().map(String::from);
    let compiled_binary_epoch = dfdl_sir::semantic::CompiledBinaryEpoch::parse(
        binary_epoch
            .as_deref()
            .unwrap_or("1970-01-01T00:00:00+00:00"),
    );
    // Pre-validate static BCP-47 `calendarLanguage` tags (default/absent or `"en"` is always valid).
    let language_valid = match props.calendar_language_prop() {
        Some(dfdl_sir::types::DfdlProp::Expression(_)) => false,
        Some(dfdl_sir::types::DfdlProp::Constant(lang)) => {
            lang == "en" || dfdl_kernel::shared::calendar::validate_calendar_language_syntax(lang).is_ok()
        }
        None => language.as_deref().is_none_or(|lang| {
            lang == "en" || dfdl_kernel::shared::calendar::validate_calendar_language_syntax(lang).is_ok()
        }),
    };
    // Pre-validate static binary calendar patterns (`bcd`, `packed`, `ibm4690Packed`) against target type.
    let binary_pattern_valid = if is_cal_type
        && !props
            .calendar_pattern_prop()
            .is_some_and(|p| p.is_expression())
        && matches!(
            binary_rep,
            BinaryCalendarRep::Packed | BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed
        ) {
        let rep_name = match binary_rep {
            BinaryCalendarRep::Packed => "packed",
            BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
            _ => "bcd",
        };
        if let Some(st) = simple_type_opt {
            if pattern_kind_explicit {
                match (pattern_raw.as_deref(), compiled_pattern.as_ref()) {
                    (Some(pat), Some(c)) if !pat.is_empty() && c.raw == pat => {
                        c.validate_binary_tokens(st, rep_name).is_ok()
                            && c.validate_for_type(st).is_ok()
                    }
                    _ => false,
                }
            } else if let Some(c) = implicit_compiled_pattern.as_ref() {
                c.validate_binary_tokens(st, rep_name).is_ok() && c.validate_for_type(st).is_ok()
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    };

    // Assemble the deduplicated `CalendarPlan` record for interning on `SemanticSchema`.
    Some(CalendarPlan {
        binary_rep,
        pattern_kind_explicit,
        check_policy: props.calendar_check_policy(),
        century_start,
        first_day_of_week: props.calendar_first_day_of_week(),
        days_in_first_week: props.calendar_days_in_first_week(),
        time_zone,
        time_zone_raw,
        language,
        pattern_raw,
        compiled_pattern,
        implicit_compiled_pattern,
        observe_dst: props.calendar_observe_dst(),
        text_calendar_justification: props.text_calendar_justification(),
        text_calendar_pad_character: props.text_calendar_pad_character().map(String::from),
        text_calendar_pad_decoded: props
            .text_calendar_pad_character()
            .and_then(dfdl_sir::semantic::DecodedPadChar::from_raw),
        binary_epoch,
        compiled_binary_epoch,
        language_valid,
        binary_pattern_valid,
        bcd_layout,
    })
}
