//! HIR-to-SIR lowering for `CalendarPlan`.

use crate::ir::ResolvedProperties;
use alloc::boxed::Box;
use alloc::string::String;
use dfdl_infoset::DfdlSimpleType;
use dfdl_sir::common::CompiledCalendarPattern;
use dfdl_sir::semantic::{
    BcdNumericLayout, CalendarPlan, CompiledBinaryEpoch, CompiledTimeZone, DeferredExprError,
};
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits, Representation};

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

    // Precompile static explicit patterns (validating binary-token and simple-type rules) and
    // capture any SDE into `pattern_error` so untaken branches fail lazily without runtime
    // recompilation (`SIR-06`).
    let pat_is_expr = props
        .calendar_pattern_prop()
        .is_some_and(|p| p.is_expression());
    let mut compiled_pattern: Option<CompiledCalendarPattern> = None;
    let mut pattern_error: Option<Box<DeferredExprError>> = None;
    let mut pattern_validated_for_type = false;

    if let Some(pat) = pattern_raw.as_deref().filter(|p| !p.is_empty()) {
        if !pat_is_expr {
            // Validate decimal-packed binary token restrictions first to match runtime error order.
            if let Some(st) = simple_type_opt {
                if props.representation == Representation::Binary
                    && matches!(
                        binary_rep,
                        BinaryCalendarRep::Packed
                            | BinaryCalendarRep::Bcd
                            | BinaryCalendarRep::Ibm4690Packed
                    )
                {
                    let rep_name = match binary_rep {
                        BinaryCalendarRep::Packed => "packed",
                        BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                        _ => "bcd",
                    };
                    if let Err(e) = CompiledCalendarPattern::parse_lenient(pat)
                        .validate_binary_tokens(st, rep_name)
                    {
                        pattern_error = Some(Box::new(DeferredExprError::from_dfdl_error(
                            &e,
                            dfdl_types::SdeKind::InvalidCalendarConfig,
                        )));
                    }
                }
            }
            if pattern_error.is_none() {
                // Reuse HIR precompiled pattern when raw text matches; otherwise compile once.
                match props.compiled_calendar_pattern().filter(|c| c.raw == pat) {
                    Some(existing) => {
                        if let Some(st) = simple_type_opt {
                            if let Err(e) = existing.validate_for_type(st) {
                                pattern_error = Some(Box::new(DeferredExprError::from_dfdl_error(
                                    &e,
                                    dfdl_types::SdeKind::InvalidCalendarConfig,
                                )));
                            } else {
                                compiled_pattern = Some(existing.clone());
                                pattern_validated_for_type = true;
                            }
                        } else {
                            compiled_pattern = Some(existing.clone());
                        }
                    }
                    None => match CompiledCalendarPattern::compile(pat, simple_type_opt) {
                        Ok(c) => {
                            compiled_pattern = Some(c);
                            pattern_validated_for_type = simple_type_opt.is_some();
                        }
                        Err(e) => {
                            pattern_error = Some(Box::new(DeferredExprError::from_dfdl_error(
                                &e,
                                dfdl_types::SdeKind::InvalidCalendarConfig,
                            )));
                        }
                    },
                }
            }
        }
    }

    // Precompile default implicit binary patterns (`yyyyMMdd`, `HHmmss`, `yyyyMMddHHmmss`) once
    // during lowering so `dfdl-parser/src/calendar/binary.rs` never recompiles them (`SIR-06`).
    let implicit_binary_pattern =
        if is_cal_type && (!pattern_kind_explicit || pattern_raw.is_none()) {
            let default_pat = match simple_type_opt {
                Some(DfdlSimpleType::Date) => "yyyyMMdd",
                Some(DfdlSimpleType::Time) => "HHmmss",
                _ => "yyyyMMddHHmmss",
            };
            Some(CompiledCalendarPattern::parse_lenient(default_pat))
        } else {
            None
        };

    // Attempt generic `BcdNumericLayout` compilation only for static explicit-pattern BCD elements.
    let bcd_layout = if is_cal_type
        && binary_rep == BinaryCalendarRep::Bcd
        && pattern_kind_explicit
        && !dyn_cal_props
    {
        simple_type_opt
            .zip(explicit_bcd_bytes)
            .and_then(|(st, byte_len)| {
                let compiled = compiled_pattern.as_ref()?;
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

    let binary_epoch = props.binary_calendar_epoch().map(String::from);
    // P4: Pre-parse static `binaryCalendarEpoch` (or default Unix epoch for binarySeconds/Millis).
    let compiled_binary_epoch = if binary_epoch.is_some()
        || matches!(
            binary_rep,
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds
        ) {
        let epoch_str = binary_epoch
            .as_deref()
            .unwrap_or("1970-01-01T00:00:00+00:00");
        let is_expr = {
            let t = epoch_str.trim_start();
            t.starts_with('{') && !t.starts_with("{{")
        };
        if is_expr {
            None
        } else {
            Some(
                match dfdl_infoset::iso_calendar::parse_xs_date_time_wall_ms(epoch_str) {
                    Ok((wall_ms, tz_suffix)) => {
                        let tz_res = if tz_suffix.is_empty() {
                            Ok(None)
                        } else {
                            match dfdl_sir::common::calendar_props::parse_numeric_tz_offset(
                                tz_suffix,
                            ) {
                                Ok(Some(mins)) => Ok(Some(mins)),
                                _ => Err(Box::new(DeferredExprError::from_dfdl_error(
                                    &dfdl_types::error::DFDLError::sde(
                                        dfdl_types::SdeKind::InvalidCalendarConfig,
                                        &alloc::format!(
                                            "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                                            tz_suffix
                                        ),
                                    ),
                                    dfdl_types::SdeKind::InvalidCalendarConfig,
                                ))),
                            }
                        };
                        tz_res.map(|tz_offset_minutes| CompiledBinaryEpoch {
                            wall_ms,
                            tz_suffix: Box::from(tz_suffix),
                            tz_offset_minutes,
                        })
                    }
                    Err(e) => Err(Box::new(DeferredExprError::from_dfdl_error(
                        &e,
                        dfdl_types::SdeKind::InvalidCalendarConfig,
                    ))),
                },
            )
        }
    } else {
        None
    };

    // P4: Pre-validate static `calendarLanguage` and `calendarTimeZone` syntax (IANA lookup stays runtime).
    let lang_is_expr = props
        .calendar_language_prop()
        .is_some_and(|p| p.is_expression());
    let tz_is_expr = props
        .calendar_time_zone_prop()
        .is_some_and(|p| p.is_expression());
    // Parse and validate static `calendarTimeZone` once via `dfdl_sir::common::calendar_props`.
    let tz_parsed = if tz_is_expr {
        None
    } else {
        time_zone
            .as_deref()
            .map(dfdl_sir::common::calendar_props::parse_calendar_time_zone)
    };
    let compiled_time_zone = match &tz_parsed {
        Some(Ok(ctz)) => *ctz,
        _ => CompiledTimeZone::None,
    };
    let (static_locale_tz_error, static_locale_tz_validated) = if !lang_is_expr && !tz_is_expr {
        let mut err = None;
        if let Some(lang) = language.as_deref().filter(|l| *l != "en") {
            if let Err(e) =
                dfdl_sir::common::calendar_props::validate_calendar_language_syntax(lang)
            {
                err = Some(Box::new(DeferredExprError::from_dfdl_error(
                    &e,
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                )));
            }
        }
        if err.is_none() {
            if let Some(Err(e)) = tz_parsed {
                err = Some(Box::new(DeferredExprError::from_dfdl_error(
                    &e,
                    dfdl_types::SdeKind::InvalidCalendarConfig,
                )));
            }
        }
        let ok = err.is_none();
        (err, ok)
    } else {
        (None, false)
    };

    // Lot S4: Canonicalize static BCP-47 `calendarLanguage`.
    let canonical_language = if lang_is_expr {
        None
    } else {
        language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| {
                if raw.eq_ignore_ascii_case("root") {
                    Box::from("en")
                } else if raw.contains('_') {
                    Box::from(raw.replace('_', "-").as_str())
                } else {
                    Box::from(raw)
                }
            })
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
        compiled_time_zone,
        time_zone_raw,
        language,
        canonical_language,
        pattern_raw,
        compiled_pattern,
        implicit_binary_pattern,
        pattern_error,
        pattern_validated_for_type,
        observe_dst: props.calendar_observe_dst(),
        text_calendar_justification: props.text_calendar_justification(),
        text_calendar_pad_character: props.text_calendar_pad_character().map(String::from),
        calendar_pad_spec: props
            .text_calendar_pad_character()
            .filter(|raw| !raw.is_empty())
            .map(dfdl_sir::semantic::CompiledPadSpec::parse),
        compiled_calendar_pad: props
            .text_calendar_pad_character()
            .and_then(|raw| super::format::preencode_pad_char(raw, props))
            .map(Box::new),
        binary_epoch,
        compiled_binary_epoch,
        static_locale_tz_error,
        static_locale_tz_validated,
        bcd_layout,
    })
}
