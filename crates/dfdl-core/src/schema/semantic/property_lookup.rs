//! SIR-native `dfdl:property()` lookup and pre-compiled AST resolution.
//!
//! Mirrors [`ResolvedProperties::lookup_dfdl_property`](crate::schema::ir::ResolvedProperties::lookup_dfdl_property)
//! and [`ResolvedProperties::lookup_dfdl_property_ast`](crate::schema::ir::ResolvedProperties::lookup_dfdl_property_ast)
//! purely from lowered SIR pools (`FramingPlan`, `TextFormatPlan`, `BinaryFormatPlan`,
//! `CalendarPlan`, `ExtendedFramingPlan`, `PropertyIntrospectionPlan`, `NilPlan`,
//! `CompiledEscapeScheme`, and `TermExprPlan`) without consulting HIR property storage.

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::properties::keys::PropertyKey;
use crate::schema::ir::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep,
    CalendarCheckPolicy, CalendarFirstDayOfWeek, LengthKind, NilKind, NilValueDelimiterPolicy,
    NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    TextJustification, TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode,
    TextZonedSignStyle,
};

use super::expr_plan::ExprOrigin;
use super::framing::DelimiterKind;
use super::lowering::{SemanticSchema, SemanticTermKind};

impl SemanticSchema {
    /// Returns the pre-compiled AST for `prop_name` when stored as a dynamic `{ expr }`
    /// on term `term_id`, matching `ResolvedProperties::lookup_dfdl_property_ast`.
    #[must_use]
    pub fn lookup_dfdl_property_ast(
        &self,
        term_id: NodeId,
        prop_name: &str,
    ) -> Option<&crate::expr::ast::ExprAst> {
        let key = (!prop_name.contains(':')).then(|| PropertyKey::parse(prop_name)).flatten()?;
        let pi = self.term_property_introspection(term_id);
        match key {
            PropertyKey::ByteOrder => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("byteOrder")),
            PropertyKey::Encoding => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("encoding")),
            PropertyKey::OutputNewLine => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("outputNewLine")),
            PropertyKey::Length => self.term_expr_ast(term_id, ExprOrigin::Length),
            PropertyKey::OccursCount => self.term_expr_ast(term_id, ExprOrigin::OccursCount),
            PropertyKey::Initiator => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("initiator")),
            PropertyKey::Terminator => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("terminator")),
            PropertyKey::Separator => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("separator")),
            PropertyKey::TextStandardDecimalSeparator => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("textStandardDecimalSeparator")),
            PropertyKey::TextStandardGroupingSeparator => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("textStandardGroupingSeparator")),
            PropertyKey::TextStandardExponentRep => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("textStandardExponentRep")),
            PropertyKey::TextBooleanTrueRep => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("textBooleanTrueRep")),
            PropertyKey::TextBooleanFalseRep => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("textBooleanFalseRep")),
            PropertyKey::CalendarLanguage => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("calendarLanguage")),
            PropertyKey::CalendarTimeZone => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("calendarTimeZone")),
            PropertyKey::CalendarPattern => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("calendarPattern")),
            PropertyKey::NilValue => self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("nilValue")),
            PropertyKey::BinaryFloatRep => self
                .term_expr_ast(term_id, ExprOrigin::DynamicProperty("binaryFloatRep")),
            PropertyKey::InputValueCalc => pi
                .is_some_and(|p| p.input_value_calc_is_expr)
                .then(|| self.term_expr_ast(term_id, ExprOrigin::InputValueCalc))
                .flatten(),
            PropertyKey::OutputValueCalc => pi
                .is_some_and(|p| p.output_value_calc_is_expr)
                .then(|| self.term_expr_ast(term_id, ExprOrigin::OutputValueCalc))
                .flatten(),
            PropertyKey::ChoiceDispatchKey => {
                self.term_expr_ast(term_id, ExprOrigin::ChoiceDispatchKey)
            }
            PropertyKey::EscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(term_id, ExprOrigin::EscapeScheme("escapeCharacter"))
                }),
            PropertyKey::EscapeEscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(term_id, ExprOrigin::EscapeScheme("escapeEscapeCharacter"))
                }),
            _ => None,
        }
    }

    /// Resolves `dfdl:property($propertyName)` directly from lowered SIR metadata (§18.5.3).
    pub fn lookup_dfdl_property(&self, term_id: NodeId, prop_name: &str) -> DFDLResult<Cow<'_, str>> {
        let sde = || {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is not defined on this schema component",
                prop_name
            );
            DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
        };
        let yes_no = |b: bool| Cow::Borrowed(if b { "yes" } else { "no" });
        let key = (!prop_name.contains(':'))
            .then(|| PropertyKey::parse(prop_name))
            .flatten()
            .ok_or_else(sde)?;
        let term = self.semantic_term(term_id).ok_or_else(sde)?;
        let framing = &term.framing;
        let ext = self.term_extended_framing(term_id);
        let pi = self.term_property_introspection(term_id);
        let text_fmt = self.term_text_format(term_id);
        let bin_fmt = self.term_binary_format(term_id);
        let cal = self.term_calendar(term_id);
        let nil_plan = self.term_nil_plan(term_id);

        match key {
            // §11 Common
            PropertyKey::ByteOrder => Ok(Cow::Borrowed(
                pi.and_then(|p| p.byte_order_raw.as_deref())
                    .unwrap_or_else(|| framing.byte_order.as_str()),
            )),
            PropertyKey::BitOrder => Ok(Cow::Borrowed(framing.bit_order.as_str())),
            PropertyKey::Encoding => Ok(Cow::Borrowed(
                pi.and_then(|p| p.encoding_raw.as_deref())
                    .unwrap_or_else(|| self.encoding(framing.encoding_id).as_str()),
            )),
            PropertyKey::EncodingErrorPolicy => {
                if !pi.is_none_or(|p| p.encoding_error_policy_defined) {
                    Err(sde())
                } else {
                    Ok(Cow::Borrowed(if framing.encoding_error_policy_error {
                        "error"
                    } else {
                        "replace"
                    }))
                }
            }
            PropertyKey::Utf16Width => Ok(Cow::Borrowed(framing.utf16_width.as_str())),
            PropertyKey::IgnoreCase => Ok(yes_no(framing.ignore_case)),

            // §12.1–§12.2 Framing & Delimiters
            PropertyKey::Alignment => {
                let is_implicit = pi.is_some_and(|p| p.alignment_is_implicit);
                let align_raw = pi.map_or(1, |p| p.alignment);
                Ok(if is_implicit || align_raw == 0 {
                    Cow::Borrowed("implicit")
                } else {
                    Cow::Owned(alloc::format!("{}", align_raw))
                })
            }
            PropertyKey::AlignmentUnits => Ok(Cow::Borrowed(
                pi.map_or_else(Default::default, |p| p.alignment_units)
                    .as_str(),
            )),
            PropertyKey::AlignmentKind => Ok(Cow::Borrowed(framing.alignment_kind.as_str())),
            PropertyKey::LeadingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.leading_skip)
            ))),
            PropertyKey::TrailingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.trailing_skip)
            ))),
            PropertyKey::FillByte => {
                if let Some(raw) = pi.and_then(|p| p.fill_byte_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else if !framing.fill_byte_defined {
                    Err(sde())
                } else if framing.fill_byte.is_ascii_graphic() || framing.fill_byte == b' ' {
                    Ok(Cow::Owned(alloc::format!("{}", framing.fill_byte as char)))
                } else {
                    Ok(Cow::Owned(alloc::format!("%#r{:02X};", framing.fill_byte)))
                }
            }
            PropertyKey::Initiator => match framing.initiator {
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.initiator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                DelimiterKind::None => {
                    if framing.initiator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            PropertyKey::Terminator => match framing.terminator {
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.terminator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                DelimiterKind::None => {
                    if framing.terminator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            PropertyKey::DocumentFinalTerminatorCanBeMissing => {
                Ok(yes_no(framing.document_final_terminator_can_be_missing))
            }
            PropertyKey::EmptyValueDelimiterPolicy => {
                Ok(Cow::Borrowed(framing.empty_value_delimiter_policy.as_str()))
            }
            PropertyKey::EmptyElementParsePolicy => {
                Ok(Cow::Borrowed(framing.empty_element_parse_policy.as_str()))
            }
            PropertyKey::OutputNewLine => ext
                .and_then(|e| e.output_new_line.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §12.3 Length
            PropertyKey::LengthKind => Ok(Cow::Borrowed(framing.length_kind.as_str())),
            PropertyKey::Length => {
                if let Some(raw) = pi.and_then(|p| p.length_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    framing
                        .explicit_length
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            PropertyKey::LengthUnits => Ok(Cow::Borrowed(framing.length_units.as_str())),
            PropertyKey::LengthPattern => ext
                .and_then(|e| e.length_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::PrefixLengthType => ext
                .and_then(|e| e.prefix_length_type.as_deref())
                .map(|d| Cow::Borrowed(d.name.as_ref()))
                .ok_or_else(sde),
            PropertyKey::PrefixIncludesPrefixLength => {
                Ok(yes_no(ext.is_some_and(|e| e.prefix_includes_prefix_length)))
            }
            PropertyKey::HiddenGroupRef => pi
                .and_then(|p| p.hidden_group_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §13.1–§13.4 Representation, Text Common & String
            PropertyKey::Representation => Ok(Cow::Borrowed(framing.representation.as_str())),
            PropertyKey::TextBidi => Ok(Cow::Borrowed("no")),
            PropertyKey::TextBidiTextOrdering => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_ordering.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiOrientation => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.orientation.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiSymmetric => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.symmetric.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiTextShaped => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_shaped.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiNumeralShapes => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.numeral_shapes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextPadKind => Ok(Cow::Borrowed(framing.text_pad_kind.as_str())),
            PropertyKey::TextTrimKind => Ok(Cow::Borrowed(framing.text_trim_kind.as_str())),
            PropertyKey::TextOutputMinLength => Ok(Cow::Owned(alloc::format!(
                "{}",
                framing.text_output_min_length
            ))),
            PropertyKey::TextStringJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_string_justification)
                    .as_str(),
            )),
            PropertyKey::TextStringPadCharacter => Ok(Cow::Borrowed(
                text_fmt.map_or(" ", |t| t.text_pad_char.as_str()),
            )),
            PropertyKey::TruncateSpecifiedLengthString => {
                Ok(yes_no(framing.truncate_specified_length_string))
            }

            // §13.2.1 EscapeScheme
            PropertyKey::EscapeSchemeRef => pi
                .and_then(|p| p.escape_scheme_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeKind => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id).ok_or_else(sde)?.escape_kind.as_str(),
            )),
            PropertyKey::EscapeCharacter => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeEscapeCharacter => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeBlockStart => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_start
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeBlockEnd => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_end
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::ExtraEscapedCharacters => {
                let esc = self.term_escape_scheme(term_id).ok_or_else(sde)?;
                if esc.extra_escaped_characters.is_empty() {
                    Ok(Cow::Borrowed(""))
                } else {
                    let mut out = String::new();
                    for (idx, ch) in esc.extra_escaped_characters.iter().enumerate() {
                        if idx > 0 {
                            out.push(' ');
                        }
                        out.push(*ch);
                    }
                    Ok(Cow::Owned(out))
                }
            }
            PropertyKey::EscapeCharacterPolicy => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_character_policy
                    .as_str(),
            )),
            PropertyKey::GenerateEscapeBlock => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .generate_escape_block
                    .as_str(),
            )),

            // §13.5–§13.7 Text & Binary Numbers
            PropertyKey::DecimalSigned => Ok(yes_no(
                text_fmt
                    .map(|t| t.decimal_signed)
                    .or_else(|| bin_fmt.map(|b| b.decimal_signed))
                    .unwrap_or(true),
            )),
            PropertyKey::TextNumberRep => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextNumberRep::default, |t| t.text_number_rep)
                    .as_str(),
            )),
            PropertyKey::TextNumberCheckPolicy => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy)
                    .as_str(),
            )),
            PropertyKey::TextNumberJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Right, |t| t.text_number_justification)
                    .as_str(),
            )),
            PropertyKey::TextStandardBase => Ok(Cow::Owned(alloc::format!(
                "{}",
                text_fmt.map_or(10, |t| t.text_standard_base)
            ))),
            PropertyKey::TextNumberPattern => text_fmt
                .and_then(|t| t.text_number_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardDecimalSeparator => Ok(Cow::Borrowed(
                text_fmt.map_or(".", |t| t.text_standard_decimal_separator.as_str()),
            )),
            PropertyKey::TextStandardGroupingSeparator => Ok(Cow::Borrowed(
                text_fmt.map_or(",", |t| t.text_standard_grouping_separator.as_str()),
            )),
            PropertyKey::TextStandardExponentRep => text_fmt
                .and_then(|t| t.text_standard_exponent_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextNumberPadCharacter => text_fmt
                .and_then(|t| t.text_number_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardNaNRep => text_fmt
                .and_then(|t| t.text_standard_nan_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardInfinityRep => text_fmt
                .and_then(|t| t.text_standard_infinity_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardZeroRep => text_fmt
                .and_then(|t| t.text_standard_zero_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextNumberRounding => Ok(Cow::Borrowed(
                if text_fmt.is_some_and(|t| t.text_number_rounding_explicit) {
                    "explicit"
                } else {
                    "pattern"
                },
            )),
            PropertyKey::TextNumberRoundingMode => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberRoundingMode::RoundHalfEven, |t| {
                        t.text_number_rounding_mode
                    })
                    .as_str(),
            )),
            PropertyKey::TextNumberRoundingIncrement => text_fmt
                .and_then(|t| t.text_number_rounding_increment.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextZonedSignStyle => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
                    .as_str(),
            )),
            PropertyKey::BinaryNumberRep => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberRep::default, |b| b.binary_number_rep)
                    .as_str(),
            )),
            PropertyKey::BinaryDecimalVirtualPoint => Ok(Cow::Owned(alloc::format!(
                "{}",
                bin_fmt.map_or(0, |b| b.binary_decimal_virtual_point)
            ))),
            PropertyKey::BinaryFloatRep => match bin_fmt.and_then(|b| b.binary_float_rep_raw.as_deref()) {
                Some(raw) => Ok(Cow::Borrowed(raw)),
                None => Ok(Cow::Borrowed(
                    bin_fmt
                        .map_or_else(BinaryFloatRep::default, |b| b.binary_float_rep)
                        .as_str(),
                )),
            },
            PropertyKey::BinaryNumberCheckPolicy => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberCheckPolicy::default, |b| {
                        b.binary_number_check_policy
                    })
                    .as_str(),
            )),
            PropertyKey::BinaryPackedSignCodes => bin_fmt
                .and_then(|b| b.binary_packed_sign_codes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §13.9–§13.16 Booleans, Calendars, Nillable
            PropertyKey::TextBooleanTrueRep => text_fmt
                .and_then(|t| t.text_boolean_true_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBooleanFalseRep => text_fmt
                .and_then(|t| t.text_boolean_false_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBooleanJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_boolean_justification)
                    .as_str(),
            )),
            PropertyKey::TextBooleanPadCharacter => text_fmt
                .and_then(|t| t.text_boolean_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::BinaryBooleanTrueRep => match bin_fmt.map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_true_rep) {
                BinaryBooleanRep::NotSpecified => Err(sde()),
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            PropertyKey::BinaryBooleanFalseRep => match bin_fmt.map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_false_rep) {
                BinaryBooleanRep::NotSpecified => Err(sde()),
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            PropertyKey::CalendarPattern => cal
                .and_then(|c| c.pattern_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::CalendarPatternKind => Ok(Cow::Borrowed(
                if cal.is_some_and(|c| c.pattern_kind_explicit) {
                    "explicit"
                } else {
                    "implicit"
                },
            )),
            PropertyKey::CalendarCheckPolicy => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarCheckPolicy::default, |c| c.check_policy)
                    .as_str(),
            )),
            PropertyKey::CalendarTimeZone => cal
                .and_then(|c| c.time_zone_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::CalendarObserveDST => {
                Ok(yes_no(cal.is_none_or(|c| c.observe_dst)))
            }
            PropertyKey::CalendarFirstDayOfWeek => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarFirstDayOfWeek::default, |c| c.first_day_of_week)
                    .as_str(),
            )),
            PropertyKey::CalendarDaysInFirstWeek => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(1, |c| c.days_in_first_week)
            ))),
            PropertyKey::CalendarCenturyStart => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(53, |c| c.century_start)
            ))),
            PropertyKey::CalendarLanguage => cal
                .and_then(|c| c.language.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::BinaryCalendarRep => Ok(Cow::Borrowed(
                cal.map_or_else(BinaryCalendarRep::default, |c| c.binary_rep)
                    .as_str(),
            )),
            PropertyKey::BinaryCalendarEpoch => cal
                .and_then(|c| c.binary_epoch.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextCalendarJustification => Ok(Cow::Borrowed(
                cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
                    .as_str(),
            )),
            PropertyKey::TextCalendarPadCharacter => cal
                .and_then(|c| c.text_calendar_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::NilKind => Ok(Cow::Borrowed(
                nil_plan.map_or_else(NilKind::default, |n| n.nil_kind).as_str(),
            )),
            PropertyKey::NilValue => nil_plan
                .and_then(|n| n.nil_value.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::NilValueDelimiterPolicy => Ok(Cow::Borrowed(
                nil_plan
                    .map_or_else(NilValueDelimiterPolicy::default, |n| {
                        n.nil_value_delimiter_policy
                    })
                    .as_str(),
            )),
            PropertyKey::UseNilForDefault => Ok(yes_no(
                term.occurrence()
                    .map_or_else(|| pi.is_some_and(|p| p.use_nil_for_default), |o| o.use_nil_for_default),
            )),

            // §14–§17 Groups, Arrays, Calculations
            PropertyKey::SequenceKind => {
                let sk = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.kind,
                    _ => pi.map_or_else(SequenceKind::default, |p| p.sequence_kind),
                };
                Ok(Cow::Borrowed(sk.as_str()))
            }
            PropertyKey::Separator => match framing.separator {
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.separator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                DelimiterKind::None => {
                    if framing.separator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            PropertyKey::SeparatorPosition => {
                let sp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_position,
                    _ => pi.map_or_else(SeparatorPosition::default, |p| p.separator_position),
                };
                Ok(Cow::Borrowed(sp.as_str()))
            }
            PropertyKey::SeparatorSuppressionPolicy => {
                let ssp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_policy,
                    _ => pi.map_or_else(
                        SeparatorSuppressionPolicy::default,
                        |p| p.separator_suppression_policy,
                    ),
                };
                Ok(Cow::Borrowed(ssp.as_str()))
            }
            PropertyKey::InitiatedContent => {
                let ic = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.initiated_content,
                    SemanticTermKind::Choice(ch) => ch.initiated_content,
                    _ => pi.is_some_and(|p| p.initiated_content),
                };
                Ok(yes_no(ic))
            }
            PropertyKey::Floating => Ok(Cow::Borrowed("no")),
            PropertyKey::ChoiceLengthKind => {
                let clk = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length_kind,
                    _ => pi.map_or(LengthKind::Implicit, |p| p.choice_length_kind),
                };
                Ok(Cow::Borrowed(clk.as_str()))
            }
            PropertyKey::ChoiceLength => {
                let cl = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length,
                    _ => pi.and_then(|p| p.choice_length),
                };
                cl.map(|n| Cow::Owned(alloc::format!("{}", n)))
                    .ok_or_else(sde)
            }
            PropertyKey::ChoiceDispatchKey => pi
                .and_then(|p| p.choice_dispatch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::ChoiceBranchKey => pi
                .and_then(|p| p.choice_branch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::OccursCountKind => {
                let ock = term.occurrence().map_or_else(
                    || pi.map_or_else(OccursCountKind::default, |p| p.occurs_count_kind),
                    |o| o.occurs_count_kind,
                );
                Ok(Cow::Borrowed(ock.as_str()))
            }
            PropertyKey::OccursCount => {
                if let Some(raw) = pi.and_then(|p| p.occurs_count_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    term.occurrence()
                        .and_then(|o| o.occurs_count_constant)
                        .or_else(|| pi.and_then(|p| p.occurs_count_constant))
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            PropertyKey::OccursStopValue => ext
                .and_then(|e| e.occurs_stop_value.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::InputValueCalc => pi
                .and_then(|p| p.input_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::OutputValueCalc => pi
                .and_then(|p| p.output_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::ParseUnparsePolicy => {
                Ok(Cow::Borrowed(framing.parse_unparse_policy.as_str()))
            }

            _ => Err(sde()),
        }
    }
}
