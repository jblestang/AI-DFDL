//! DFDL §13.9–§17 (booleans, calendars, nillable, groups, arrays, calcs) property lookup.

use alloc::borrow::Cow;

use crate::semantic::lowering::SemanticTermKind;
use crate::types::{
    BinaryBooleanRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, NilKind,
    NilValueDelimiterPolicy, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy,
    SequenceKind, TextJustification,
};
use dfdl_core::expr::PropertyKey;
use dfdl_types::error::DFDLResult;

use crate::semantic::expr_plan::DynamicPropertyKey;
use crate::semantic::framing::DelimiterKind;
use crate::types::{BinaryCalendarRep, LengthKind};
use super::LookupCtx;

/// Resolves properties belonging to this category; returns `None` if `key` is handled elsewhere.
pub(super) fn lookup<'a>(
    ctx: &LookupCtx<'a, '_>,
    key: PropertyKey,
) -> DFDLResult<Option<Cow<'a, str>>> {
    let LookupCtx {
        schema,
        term_id,
        term,
        framing,
        ext,
        pi,
        text_fmt,
        bin_fmt,
        cal,
        nil_plan,
        sde,
        yes_no,
    } = *ctx;
    let _ = (schema, term_id, term, framing, ext, pi, text_fmt, bin_fmt, cal, nil_plan, sde, yes_no);
    let res = match key {
            // §13.9–§13.16 Booleans, Calendars, Nillable
            // Text boolean `true` token or `{ expr }` (DFDL §13.10); SDE if undefined.
            PropertyKey::TextBooleanTrueRep => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::TextBooleanTrueRep))
                .or_else(|| text_fmt.and_then(|t| t.text_boolean_true_rep.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBooleanFalseRep => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::TextBooleanFalseRep))
                .or_else(|| text_fmt.and_then(|t| t.text_boolean_false_rep.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text boolean justification defaults to `Left` when `text_fmt` is default-elided.
            PropertyKey::TextBooleanJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_boolean_justification)
                    .as_str(),
            )),
            // Text boolean pad character (DFDL §13.10); SDE unless explicitly set on `text_fmt`.
            PropertyKey::TextBooleanPadCharacter => text_fmt
                .and_then(|t| t.text_boolean_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Binary boolean `true` integer rep: unset (`NotSpecified` -> SDE), `Empty` (`""`), or `Value(v)`.
            PropertyKey::BinaryBooleanTrueRep => match bin_fmt
                .map_or(BinaryBooleanRep::NotSpecified, |b| {
                    b.binary_boolean_true_rep
                }) {
                // Absent on `bin_fmt` (or elided `bin_fmt`) raises SDE.
                BinaryBooleanRep::NotSpecified => Err((sde)()),
                // Explicit `binaryBooleanTrueRep=""` means any non-false value is `true`.
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                // Explicit unsigned integer literal.
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            // Binary boolean `false` integer rep: same tri-state handling as `binaryBooleanTrueRep`.
            PropertyKey::BinaryBooleanFalseRep => match bin_fmt
                .map_or(BinaryBooleanRep::NotSpecified, |b| {
                    b.binary_boolean_false_rep
                }) {
                // Absent on `bin_fmt` (or elided `bin_fmt`) raises SDE.
                BinaryBooleanRep::NotSpecified => Err((sde)()),
                // Explicit `binaryBooleanFalseRep=""` means any non-true value is `false`.
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                // Explicit unsigned integer literal.
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            // Calendar pattern (constant or `{ expr }` raw text); SDE when unset.
            PropertyKey::CalendarPattern => cal
                .and_then(|c| c.pattern_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Pattern kind flag (`"explicit"` vs `"implicit"` default, DFDL §13.11).
            PropertyKey::CalendarPatternKind => Ok(Cow::Borrowed(
                // `cal == None` implies `"implicit"` pattern kind via default elision.
                if cal.is_some_and(|c| c.pattern_kind_explicit) {
                    "explicit"
                } else {
                    "implicit"
                },
            )),
            // Calendar check policy (`lax` vs `strict`), defaulting when `cal` is elided.
            PropertyKey::CalendarCheckPolicy => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarCheckPolicy::default, |c| c.check_policy)
                    .as_str(),
            )),
            // Calendar time zone string or `{ expr }`; SDE when unset.
            PropertyKey::CalendarTimeZone => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::CalendarTimeZone))
                .or_else(|| cal.and_then(|c| c.time_zone_raw.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Daylight Saving Time observation flag defaults to `"yes"` (`true`) when `cal` is elided.
            PropertyKey::CalendarObserveDST => Ok(yes_no(cal.is_none_or(|c| c.observe_dst))),
            // First day of week defaults to `Sunday` when `cal` is default-elided (DFDL §13.11).
            PropertyKey::CalendarFirstDayOfWeek => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarFirstDayOfWeek::default, |c| c.first_day_of_week)
                    .as_str(),
            )),
            // Minimum days in the first week of the year (`1..=7`, default `1` when `cal` is elided).
            PropertyKey::CalendarDaysInFirstWeek => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(1, |c| c.days_in_first_week)
            ))),
            // Two-digit year century pivot (`0..=99`, default `53` when `cal` is elided).
            PropertyKey::CalendarCenturyStart => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(53, |c| c.century_start)
            ))),
            // BCP-47 calendar language tag or `{ expr }`; SDE when unset.
            PropertyKey::CalendarLanguage => pi
                .and_then(|p| p.dyn_prop_raw(DynamicPropertyKey::CalendarLanguage))
                .or_else(|| cal.and_then(|c| c.language.as_deref()))
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Binary calendar representation (`packed` vs `bcd` vs `binarySeconds` vs `binaryMilliseconds`).
            PropertyKey::BinaryCalendarRep => Ok(Cow::Borrowed(
                cal.map_or_else(BinaryCalendarRep::default, |c| c.binary_rep)
                    .as_str(),
            )),
            // Epoch timestamp for `binarySeconds` / `binaryMilliseconds`; SDE when unset.
            PropertyKey::BinaryCalendarEpoch => cal
                .and_then(|c| c.binary_epoch.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Calendar text justification defaults to `Left` when `cal` is default-elided.
            PropertyKey::TextCalendarJustification => Ok(Cow::Borrowed(
                cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
                    .as_str(),
            )),
            // Calendar text pad character (DFDL §13.11); SDE unless explicitly set on `cal`.
            PropertyKey::TextCalendarPadCharacter => cal
                .and_then(|c| c.text_calendar_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Nil matching mode (`literalValue`, `literalCharacter`, `logicalValue`, DFDL §13.15).
            PropertyKey::NilKind => Ok(Cow::Borrowed(
                nil_plan
                    .map_or_else(NilKind::default, |n| n.nil_kind)
                    .as_str(),
            )),
            // Whitespace-separated nil tokens (DFDL §13.15); retained on introspection pool (`SIR-03`).
            PropertyKey::NilValue => pi
                .and_then(|p| p.nil_value_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Nil delimiter policy (`initiator`, `terminator`, `both`, `none`, DFDL §13.15).
            PropertyKey::NilValueDelimiterPolicy => Ok(Cow::Borrowed(
                nil_plan
                    .map_or_else(NilValueDelimiterPolicy::default, |n| {
                        n.nil_value_delimiter_policy
                    })
                    .as_str(),
            )),
            // Elements own `use_nil_for_default` on `OccurrencePlan`; non-elements read `pi`.
            PropertyKey::UseNilForDefault => Ok(yes_no(
                term.occurrence()
                    // Fall back to `pi` on model groups/non-elements where `occurrence()` is `None`.
                    .map_or_else(
                        || pi.is_some_and(|p| p.use_nil_for_default),
                        |o| o.use_nil_for_default,
                    ),
            )),

            // §14–§17 Groups, Arrays, Calculations
            // Sequence ordering (`ordered` vs `unordered`): sequences own it; other terms read `pi`.
            PropertyKey::SequenceKind => {
                // Read canonical `SequencePlan::kind` on sequence nodes; inherit from `pi` elsewhere.
                let sk = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.kind,
                    _ => pi.map_or_else(SequenceKind::default, |p| p.sequence_kind),
                };
                Ok(Cow::Borrowed(sk.as_str()))
            }
            // Sequence separator delimiter: static pool entry, dynamic raw expr, or explicit `""` vs SDE.
            PropertyKey::Separator => {
                if let Some(raw) = pi.and_then(|p| p.separator_dyn_raw.as_deref()) {
                    return Ok(Some(Cow::Borrowed(raw)));
                }
                match framing.separator {
                    DelimiterKind::Static(sd_id) => schema
                        .static_delim(sd_id)
                        .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                        .ok_or_else(sde),
                    DelimiterKind::Dynamic => Err((sde)()),
                    DelimiterKind::None => {
                        if framing.separator_defined {
                            Ok(Cow::Borrowed(""))
                        } else {
                            Err((sde)())
                        }
                    }
                }
            }
            // Separator placement (`infix`, `prefix`, `postfix`, DFDL §14.2.1); sequences own it, others use `pi`.
            PropertyKey::SeparatorPosition => {
                // Read canonical `SequencePlan::separator_position` on sequences; inherit from `pi` elsewhere.
                let sp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_position,
                    _ => pi.map_or_else(SeparatorPosition::default, |p| p.separator_position),
                };
                Ok(Cow::Borrowed(sp.as_str()))
            }
            // Separator suppression policy (`anyEmpty`, `never`, `trailingEmpty`, `trailingEmptyStrict`, DFDL §14.2.2).
            PropertyKey::SeparatorSuppressionPolicy => {
                // Read canonical `SequencePlan::separator_policy` on sequences; inherit from `pi` elsewhere.
                let ssp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_policy,
                    _ => pi.map_or_else(SeparatorSuppressionPolicy::default, |p| {
                        p.separator_suppression_policy
                    }),
                };
                Ok(Cow::Borrowed(ssp.as_str()))
            }
            // Both sequences and choices own `initiatedContent`; elements fall back to `pi`.
            PropertyKey::InitiatedContent => {
                // Check owning group plan (`SequencePlan` or `ChoicePlan`) before falling back to `pi`.
                let ic = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.initiated_content,
                    SemanticTermKind::Choice(ch) => ch.initiated_content,
                    _ => pi.is_some_and(|p| p.initiated_content),
                };
                Ok(yes_no(ic))
            }
            // DFDL §14.4 `dfdl:floating` cached in `FramingPlan` for O(1) lookup.
            PropertyKey::Floating => Ok(yes_no(term.framing.is_floating)),
            // Choice length mode (`implicit` vs `explicit`, DFDL §15.1); choices own it, others use `pi`.
            PropertyKey::ChoiceLengthKind => {
                // Read canonical `ChoicePlan::choice_length_kind` on choices; inherit from `pi` elsewhere.
                let clk = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length_kind,
                    _ => pi.map_or(LengthKind::Implicit, |p| p.choice_length_kind),
                };
                Ok(Cow::Borrowed(clk.as_str()))
            }
            // Explicit choice length in bytes (DFDL §15.1); choices own it, others use `pi`; SDE if unset.
            PropertyKey::ChoiceLength => {
                // Read canonical `ChoicePlan::choice_length` on choices; inherit from `pi` elsewhere.
                let cl = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length,
                    _ => pi.and_then(|p| p.choice_length),
                };
                // Format explicit byte count or raise SDE for `choiceLengthKind="implicit"`.
                cl.map(|n| Cow::Owned(alloc::format!("{}", n)))
                    .ok_or_else(sde)
            }
            // Choice dispatch expression string (DFDL §15.1.2); SDE when unset.
            PropertyKey::ChoiceDispatchKey => pi
                .and_then(|p| p.choice_dispatch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Whitespace-separated branch key list on a choice branch (DFDL §15.1.3); SDE when unset.
            PropertyKey::ChoiceBranchKey => pi
                .and_then(|p| p.choice_branch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Element array occurrence policy (DFDL §16.1); elements own it on `OccurrencePlan`.
            PropertyKey::OccursCountKind => {
                // Read canonical `OccurrencePlan::occurs_count_kind` on elements; inherit from `pi` elsewhere.
                let ock = term.occurrence().map_or_else(
                    || pi.map_or_else(OccursCountKind::default, |p| p.occurs_count_kind),
                    |o| o.occurs_count_kind,
                );
                Ok(Cow::Borrowed(ock.as_str()))
            }
            // Prefer raw `{ expr }` text for dynamic `occursCount`; else constant from `OccurrencePlan` or `pi`.
            PropertyKey::OccursCount => {
                // Dynamic `{ expr }` text takes precedence over constant counts.
                if let Some(raw) = pi.and_then(|p| p.occurs_count_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    // Check element `OccurrencePlan` first, then cold `pi` for non-element terms.
                    term.occurrence()
                        .and_then(|o| o.occurs_count_constant)
                        .or_else(|| pi.and_then(|p| p.occurs_count_constant))
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            // Whitespace-separated stop tokens for `occursCountKind="stopValue"` (DFDL §16.1); SDE if unset.
            PropertyKey::OccursStopValue => pi
                .and_then(|p| p.occurs_stop_value_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Raw `dfdl:inputValueCalc` expression/value string (DFDL §17); SDE if unset.
            PropertyKey::InputValueCalc => pi
                .and_then(|p| p.input_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Raw `dfdl:outputValueCalc` expression/value string (DFDL §17); SDE if unset.
            PropertyKey::OutputValueCalc => pi
                .and_then(|p| p.output_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidirectional schema applicability (`both`, `parseOnly`, `unparseOnly`, DFDL §9.4.3).
            PropertyKey::ParseUnparsePolicy => {
                Ok(Cow::Borrowed(framing.parse_unparse_policy.as_str()))
            }

            // Unhandled or unsupported DFDL properties raise a Schema Definition Error.

        _ => return Ok(None),
    };
    res.map(Some)
}
