//! Assertions, discriminators, dynamic length evaluation, simple value dispatch, and XML string checking.
//!
//! Normative reference: [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117), [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125), [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150).

extern crate alloc;

mod asserts;
mod length;
mod prefix;
mod xml_validate;

pub(super) use xml_validate::validate_string_as_xml;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::io::traits::ByteOrder;
use crate::schema::ir::{Representation, ResolvedProperties};

impl<'a> ParserEngine<'a> {
    /// Parses a simple scalar value without a precomputed term plan (used in standalone unit tests).
    #[cfg(test)]
    pub(crate) fn parse_simple_value_with_content_start(
        &mut self,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
    ) -> DFDLResult<(DfdlValue, usize)> {
        let plan =
            crate::schema::semantic::PhysicalCodecPlan::from_wire_simple_type(simple_type, props);
        self.parse_simple_value_with_resolved_plan(
            &plan,
            None,
            simple_type,
            elem_name,
            props,
            builder,
        )
    }

    /// Parses a simple scalar value using the authoritative precomputed
    /// [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan) for `term_id`.
    pub(crate) fn parse_simple_value_with_plan(
        &mut self,
        term_id: crate::schema::ir::NodeId,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
    ) -> DFDLResult<(DfdlValue, usize)> {
        let Some(codec) = self.schema.codec_plan(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal Semantic IR invariant violation: missing PhysicalCodecPlan for simple element",
            ));
        };
        let plan = match codec {
            crate::schema::semantic::PhysicalCodecPlan::RepType { wire_plan, .. } => {
                wire_plan.as_ref()
            }
            other => other,
        };
        self.parse_simple_value_with_resolved_plan(
            plan,
            Some(term_id),
            simple_type,
            elem_name,
            props,
            builder,
        )
    }

    /// Parses a simple scalar value directly against a pre-resolved [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan).
    pub(crate) fn parse_simple_value_with_resolved_plan(
        &mut self,
        plan: &crate::schema::semantic::PhysicalCodecPlan,
        term_id: Option<crate::schema::ir::NodeId>,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
    ) -> DFDLResult<(DfdlValue, usize)> {
        let wire_plan = match plan {
            crate::schema::semantic::PhysicalCodecPlan::RepType { wire_plan, .. } => {
                wire_plan.as_ref()
            }
            other => other,
        };
        let needs_dynamic_overrides = !self.dynamic_overrides.is_empty()
            || (simple_type == DfdlSimpleType::Boolean
                && props.representation == Representation::Text)
            || term_id
                .and_then(|id| self.schema.term_analysis(id))
                .map_or_else(
                    || crate::schema::semantic::analysis::has_simple_dynamic_override_props(props),
                    |a| {
                        a.local_effects.contains(
                            crate::schema::semantic::EffectFlags::HAS_SIMPLE_DYNAMIC_OVERRIDES,
                        )
                    },
                );
        let prev_overrides_opt = if needs_dynamic_overrides {
            let overrides =
                self.resolve_simple_dynamic_overrides(simple_type, elem_name, props, builder)?;
            let prev = core::mem::take(&mut self.dynamic_overrides);
            self.dynamic_overrides = overrides;
            Some(prev)
        } else {
            None
        };
        let rep = wire_plan.effective_representation();
        let mut content_start_bit = self.reader.position().0;
        let val_res = (|| {
            let dynamic_len =
                self.evaluate_length_property_for_term_rep(term_id, props, elem_name, builder, rep)?;
            if props.length_kind == crate::schema::ir::LengthKind::Prefixed
                && rep == Representation::Text
                && props.rep_type().is_none()
                && props.rep_simple_type().is_none()
            {
                let enc = self.eff_encoding(props);
                self.enforce_mandatory_text_alignment(&enc, props.alignment_kind)?;
            }
            if props.length_kind == crate::schema::ir::LengthKind::Pattern
                && rep == Representation::Binary
            {
                let eff_enc = self.eff_encoding_ref(props);
                let is_iso8859_hex = simple_type == DfdlSimpleType::HexBinary
                    && matches!(eff_enc, crate::encoding::EncodingKind::Iso8859_1);
                if !is_iso8859_hex {
                    let target_name = elem_name.unwrap_or("element");
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:lengthKind='pattern' requires ISO-8859-1 encoding for xs:hexBinary or representation='text' (DFDL-12-088R) on element '{}'",
                        target_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg).with_element_context());
                }
            }
            content_start_bit = self.reader.position().0;
            match rep {
                Representation::Binary => {
                    // Attach element name context to runtime binary Schema Definition Errors
                    // (e.g. dynamic bit-length bounds violations) so schema authors can locate the element.
                    self.parse_binary_value_with_plan(wire_plan, simple_type, props, dynamic_len)
                        .map_err(|err| match elem_name {
                            Some(name)
                                if err.kind == DFDLErrorKind::SchemaDefinition
                                    && !err.has_element_context() =>
                            {
                                let msg = alloc::format!("{} on element '{}'", err.message.as_str(), name);
                                err.wrap_message(msg).with_element_context()
                            }
                            _ => err,
                        })
                }
                Representation::Text => self.parse_text_value_with_plan(
                    wire_plan,
                    simple_type,
                    props,
                    dynamic_len,
                    builder,
                    elem_name,
                ),
            }
        })();
        if let Some(prev_overrides) = prev_overrides_opt {
            self.dynamic_overrides = prev_overrides;
        }
        let val = val_res?;
        let check_xml = match wire_plan {
            crate::schema::semantic::PhysicalCodecPlan::TextString { string_as_xml, .. } => {
                *string_as_xml
            }
            _ => props.string_as_xml,
        };
        if check_xml {
            if let DfdlValue::String(ref s) = val {
                validate_string_as_xml(s)?;
            }
        }
        Ok((val, content_start_bit))
    }

    fn resolve_simple_dynamic_overrides(
        &mut self,
        simple_type: DfdlSimpleType,
        elem_name: Option<&str>,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
    ) -> DFDLResult<super::super::DynamicPropOverrides> {
        let mut overrides = super::super::DynamicPropOverrides {
            byte_order: self.dynamic_overrides.byte_order,
            encoding: self.dynamic_overrides.encoding.clone(),
            ..Default::default()
        };
        let needs_encoding = props.encoding_prop.is_expression() || props.unsignaled_utf_bits() != 0;
        let dyn_encoding_opt = if needs_encoding && overrides.encoding.is_none() {
            if let Some(ast) = props.encoding_prop.expr_ast() {
                Some(self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces(crate::expr::PropertyKey::Encoding)),
                )?)
            } else {
                None
            }
        } else {
            None
        };
        let is_unsignaled_dyn = dyn_encoding_opt
            .as_deref()
            .is_some_and(|e| crate::encoding::EncodingKind::unsignaled_utf_bits(e) != 0);
        let needs_byte_order = (props.representation == crate::schema::ir::Representation::Binary
            && !matches!(simple_type, DfdlSimpleType::HexBinary | DfdlSimpleType::String)
            || props.unsignaled_utf_bits() != 0
            || is_unsignaled_dyn
            || props.prefixed_inherits_byte_order())
            && props.byte_order_prop.is_expression();
        let needs_bool_true = simple_type == DfdlSimpleType::Boolean
            && props
                .text_boolean_true_rep_prop()
                .is_some_and(|p| p.is_expression());
        let needs_bool_false = simple_type == DfdlSimpleType::Boolean
            && props
                .text_boolean_false_rep_prop()
                .is_some_and(|p| p.is_expression());
        let needs_exp_rep = props.representation == Representation::Text
            && props.text_number_rep == crate::schema::ir::TextNumberRep::Standard
            && props.text_standard_base == 10
            && matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
            && props
                .text_standard_exponent_rep_prop()
                .is_some_and(|p| p.is_expression());
        let is_packed_cal = props.representation == Representation::Binary
            && matches!(
                simple_type,
                DfdlSimpleType::DateTime | DfdlSimpleType::Date | DfdlSimpleType::Time
            )
            && matches!(
                props.binary_calendar_rep(),
                crate::schema::ir::BinaryCalendarRep::Packed
                    | crate::schema::ir::BinaryCalendarRep::Bcd
                    | crate::schema::ir::BinaryCalendarRep::Ibm4690Packed
            );
        let needs_bin_cal_lang = is_packed_cal
            && props
                .calendar_language_prop()
                .is_some_and(|p| p.is_expression());
        let needs_bin_cal_tz = is_packed_cal
            && props
                .calendar_time_zone_prop()
                .is_some_and(|p| p.is_expression());
        let needs_binary_float_rep = props.representation == Representation::Binary
            && matches!(simple_type, DfdlSimpleType::Float | DfdlSimpleType::Double)
            && props
                .binary_float_rep_prop()
                .is_some_and(|p| p.is_expression());

        if needs_byte_order && overrides.byte_order.is_none() {
            if let Some(ast) = props.byte_order_prop.expr_ast() {
                let bo = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces(crate::expr::PropertyKey::ByteOrder)),
                )?;
                let parsed_bo = crate::expr::properties::parse_byte_order(&bo)?;
                if props.bit_order == crate::io::traits::BitOrder::LeastSignificantBitFirst
                    && parsed_bo == ByteOrder::BigEndian
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
                    ));
                }
                overrides.byte_order = Some(parsed_bo);
            }
        }
        if needs_encoding && overrides.encoding.is_none() {
            let bo = overrides.byte_order.unwrap_or(props.byte_order);
            if let Some(dyn_encoding) = dyn_encoding_opt {
                let parsed_kind =
                    crate::encoding::EncodingKind::parse_name_with_byte_order(&dyn_encoding, bo);
                if parsed_kind.is_sub_byte() {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Only encodings with byte-sized code units can be computed via expressions. The encoding '{}' must be specified as a literal encoding name in the DFDL schema.",
                        dyn_encoding
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if matches!(parsed_kind, crate::encoding::EncodingKind::Custom(_)) {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Unsupported encoding: {}",
                        dyn_encoding
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                overrides.encoding = Some(parsed_kind);
            } else if props.unsignaled_utf_bits() != 0 {
                overrides.encoding = Some(match (props.unsignaled_utf_bits(), bo) {
                    (16, ByteOrder::LittleEndian) => crate::encoding::EncodingKind::Utf16Le,
                    (16, ByteOrder::BigEndian) => crate::encoding::EncodingKind::Utf16Be,
                    (32, ByteOrder::LittleEndian) => crate::encoding::EncodingKind::Utf32Le,
                    (32, ByteOrder::BigEndian) => crate::encoding::EncodingKind::Utf32Be,
                    _ => props.encoding.clone(),
                });
            }
        }
        if needs_bool_true {
            if let Some(ast) = props
                .text_boolean_true_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("textBooleanTrueRep")),
                )?;
                overrides.text_boolean_true_rep = Some(s);
            }
        }
        if needs_bool_false {
            if let Some(ast) = props
                .text_boolean_false_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("textBooleanFalseRep")),
                )?;
                overrides.text_boolean_false_rep = Some(s);
            }
        }
        if simple_type == DfdlSimpleType::Boolean && props.representation == Representation::Text {
            let tr = overrides
                .text_boolean_true_rep
                .as_deref()
                .or_else(|| props.text_boolean_true_rep_str());
            let fr = overrides
                .text_boolean_false_rep
                .as_deref()
                .or_else(|| props.text_boolean_false_rep_str());
            let enc = overrides.encoding.as_ref().unwrap_or(&props.encoding);
            let _ = crate::expr::properties::entities::validate_and_decode_text_boolean_reps(
                tr,
                fr,
                props.ignore_case,
                crate::expr::properties::entities::text_boolean_requires_equal_length(props),
                props.length_units == crate::schema::ir::LengthUnits::Characters,
                enc,
            )?;
        }
        if needs_exp_rep {
            if let Some(ast) = props
                .text_standard_exponent_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("textStandardExponentRep")),
                )?;
                let decoded = crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
                    "textStandardExponentRep",
                    &s,
                    false,
                )?;
                overrides.text_standard_exponent_rep = Some(decoded);
            }
        }
        if needs_bin_cal_lang {
            if let Some(ast) = props
                .calendar_language_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("calendarLanguage")),
                )?;
                crate::kernel::parser::calendar::validate_calendar_language_syntax(&s)?;
                overrides.calendar_language = Some(s);
            }
        }
        if needs_bin_cal_tz {
            if let Some(ast) = props
                .calendar_time_zone_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("calendarTimeZone")),
                )?;
                crate::kernel::parser::calendar::validate_calendar_time_zone(&s)?;
                overrides.calendar_time_zone = Some(s);
            }
        }
        if needs_binary_float_rep {
            if let Some(ast) = props
                .binary_float_rep_prop()
                .and_then(|prop| prop.expr_ast())
            {
                let s = self.evaluate_ast_at(
                    ast,
                    builder,
                    elem_name,
                    Some(props.binding_namespaces("binaryFloatRep")),
                )?;
                overrides.binary_float_rep = Some(crate::expr::properties::parse_binary_float_rep(&s)?);
            }
        }
        Ok(overrides)
    }
}
