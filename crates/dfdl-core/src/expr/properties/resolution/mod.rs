//! DFDL Property Resolution Engine (DFDL 1.0 §6.3, §7, §8.1, §11–§17).
//!
//! Organizes property compilation into spec-aligned category submodules:
//! - [`framing`]: §11 Content/Encoding/ByteOrder & §12.1–§12.2 Framing/Delimiters/Alignment
//! - [`length`]: §12.3 Length Calculation Properties
//! - [`text`]: §13.2–§13.3 Properties Common to Text Representation, Escape Schemes & Bidi
//! - [`string`]: §13.4 Properties Specific to String
//! - [`number_text`]: §13.5–§13.6 Properties Specific to Number (Common & Text Representation)
//! - [`number_binary`]: §13.7–§13.8 Properties Specific to Number & Float/Double with Binary Representation
//! - [`boolean`]: §13.9–§13.10 Properties Specific to Boolean (Text & Binary Representation)
//! - [`calendar`]: §13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation)
//! - [`nil`]: §13.15–§13.16 Properties for Nillable Elements
//! - [`groups`]: §14 Sequence Groups, §15 Choice Groups & §16 Arrays/Occurs
//! - [`calc`]: §17 Calculated Value Properties & §7 Assertions/Discriminators/Variables
//! - [`extensions`]: `dfdlx:`/`daf:` Extensions, `parseUnparsePolicy`, XSD Facets & Namespaces
//!
//! Normative reference: [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 Appendix G](https://daffodil.apache.org/docs/dfdl/#_Toc62570274).

extern crate alloc;

pub mod boolean;
pub mod calc;
pub mod calendar;
pub mod extensions;
pub mod framing;
pub mod groups;
pub mod length;
pub mod nil;
pub mod number_binary;
pub mod number_text;
pub mod string;
pub mod text;

use crate::error::DFDLResult;
use crate::schema::ir::{CalendarProperties, ResolvedProperties, TextNumberExtras};

use super::store::PropertyStore;

#[cfg(test)]
pub(crate) use calendar::is_valid_xs_date_time;
pub use framing::parse_byte_order;

/// Parses an optional raw DFDL property string into `Option<DfdlProp<String>>`,
/// preserving explicit empty strings as `Some(DfdlProp::constant(""))` so
/// `.is_some()` vs `.is_some_and(|s| !s.is_empty())` distinction remains lossless.
#[inline]
pub(super) fn parse_optional_prop_str(
    raw: Option<&str>,
) -> DFDLResult<Option<crate::schema::ir::DfdlProp<alloc::string::String>>> {
    raw.map(|s| {
        if s.is_empty() {
            Ok(crate::schema::ir::DfdlProp::constant(alloc::string::String::new()))
        } else {
            crate::schema::ir::DfdlProp::parse_str(s)
        }
    })
    .transpose()
}

impl PropertyStore {
    /// Compiles property store into [`ResolvedProperties`] using default [`crate::limits::ResourceLimits`].
    pub fn to_resolved_properties(
        &self,
        parent: Option<&PropertyStore>,
    ) -> DFDLResult<ResolvedProperties> {
        self.to_resolved_properties_with_limits(parent, &crate::limits::ResourceLimits::default())
    }

    /// Compiles property store into [`ResolvedProperties`] for a schema term with explicit [`crate::limits::ResourceLimits`].
    pub fn to_resolved_properties_with_limits(
        &self,
        parent: Option<&PropertyStore>,
        limits: &crate::limits::ResourceLimits,
    ) -> DFDLResult<ResolvedProperties> {
        let f = framing::resolve_framing(self, parent, limits)?;
        let t = text::resolve_text_common(self, parent)?;
        let g = groups::resolve_groups(self, parent)?;
        let l = length::resolve_length(self, parent)?;
        let n = nil::resolve_nil(self, parent)?;
        let s = string::resolve_string(self, parent)?;
        let meta = calc::resolve_asserts_and_discriminator_meta(self)?;
        let nt = number_text::resolve_number_text(self, parent)?;
        let nb = number_binary::resolve_number_binary(self, parent)?;
        let b = boolean::resolve_boolean(self, parent)?;
        let cal = calendar::resolve_calendar(self, parent)?;
        let ext = extensions::resolve_extensions(self, parent)?;
        let (c, choice_dispatch_key_ast) = calc::compile_calc_and_statements(
            self,
            &ext.in_scope_namespaces,
            meta,
            calc::ExternalExprRefs {
                length_expr: l
                    .length_prop
                    .as_ref()
                    .and_then(crate::schema::ir::DfdlProp::raw_expr)
                    .or(l.raw_length_expr_unparsed.as_deref()),
                occurs_count_expr: g
                    .occurs_count_prop
                    .as_ref()
                    .and_then(crate::schema::ir::DfdlProp::raw_expr)
                    .or(g.raw_occurs_count_expr_unparsed.as_deref()),
                byte_order_expr: f.byte_order_prop.raw_expr(),
                choice_dispatch_key: g.choice_dispatch_key.as_deref(),
            },
        )?;

        let extras_candidate = TextNumberExtras {
            text_number_pattern: nt.text_number_pattern,
            compiled_number_pattern: nt.compiled_number_pattern,
            text_standard_decimal_separator_prop: nt.text_standard_decimal_separator_prop,
            text_standard_decimal_separator_explicit: nt.text_standard_decimal_separator_explicit,
            text_standard_grouping_separator_prop: nt.text_standard_grouping_separator_prop,
            text_standard_grouping_separator_explicit: nt.text_standard_grouping_separator_explicit,
            text_standard_exponent_rep_prop: nt.text_standard_exponent_rep_prop,
            text_number_pad_character: nt.text_number_pad_character,
            text_standard_nan_rep: nt.text_standard_nan_rep,
            text_standard_infinity_rep: nt.text_standard_infinity_rep,
            text_standard_zero_rep: nt.text_standard_zero_rep,
            text_number_rounding_mode: nt.text_number_rounding_mode,
            text_number_rounding_explicit: nt.text_number_rounding_explicit,
            text_number_rounding_increment: nt.text_number_rounding_increment,
            text_zoned_sign_style: nt.text_zoned_sign_style,
        };
        let text_number_extras = if extras_candidate != TextNumberExtras::default() {
            Some(alloc::boxed::Box::new(extras_candidate))
        } else {
            None
        };

        let bool_candidate = crate::schema::ir::BooleanProperties {
            text_boolean_true_rep_prop: b.text_boolean_true_rep_prop,
            text_boolean_false_rep_prop: b.text_boolean_false_rep_prop,
            text_boolean_justification: b.text_boolean_justification,
            text_boolean_pad_character: b.text_boolean_pad_character,
            binary_boolean_true_rep: b.binary_boolean_true_rep,
            binary_boolean_false_rep: b.binary_boolean_false_rep,
        };
        let boolean = if bool_candidate != crate::schema::ir::BooleanProperties::default() {
            Some(alloc::boxed::Box::new(bool_candidate))
        } else {
            None
        };

        let cal_candidate = CalendarProperties {
            calendar_pattern_prop: cal.calendar_pattern_prop,
            compiled_calendar_pattern: cal.compiled_calendar_pattern,
            calendar_language_prop: cal.calendar_language_prop,
            calendar_time_zone_prop: cal.calendar_time_zone_prop,
            calendar_check_policy: cal.calendar_check_policy,
            calendar_first_day_of_week: cal.calendar_first_day_of_week,
            text_calendar_justification: cal.text_calendar_justification,
            text_calendar_pad_character: cal.text_calendar_pad_character,
            binary_calendar_rep: cal.binary_calendar_rep,
            binary_calendar_epoch: cal.binary_calendar_epoch,
            calendar_days_in_first_week: cal.calendar_days_in_first_week,
            calendar_century_start: cal.calendar_century_start,
            calendar_observe_dst: cal.calendar_observe_dst,
            calendar_pattern_kind_explicit: cal.calendar_pattern_kind_explicit,
        };
        let calendar = if cal_candidate != CalendarProperties::default() {
            Some(alloc::boxed::Box::new(cal_candidate))
        } else {
            None
        };

        let set_variable_lines: alloc::vec::Vec<Option<usize>> = if c.set_variables_compiled.is_empty() {
            alloc::vec::Vec::new()
        } else {
            let raw_lines = &self.meta().set_variable_lines;
            let lines: alloc::vec::Vec<Option<usize>> = (0..c.set_variables_compiled.len())
                .map(|idx| raw_lines.get(idx).copied().flatten())
                .collect();
            if lines.iter().any(Option::is_some) {
                lines
            } else {
                alloc::vec::Vec::new()
            }
        };
        let new_variable_instance_lines: alloc::vec::Vec<Option<usize>> =
            if c.new_variable_instances_compiled.is_empty() {
                alloc::vec::Vec::new()
            } else {
                let raw_lines = &self.meta().new_variable_instance_lines;
                let lines: alloc::vec::Vec<Option<usize>> = (0..c.new_variable_instances_compiled.len())
                    .map(|idx| raw_lines.get(idx).copied().flatten())
                    .collect();
                if lines.iter().any(Option::is_some) {
                    lines
                } else {
                    alloc::vec::Vec::new()
                }
            };

        let mut binding_ns_envs: alloc::vec::Vec<(
            crate::expr::PropertyKeyName,
            alloc::vec::Vec<(alloc::string::String, alloc::string::String)>,
        )> = alloc::vec::Vec::new();
        let mut binding_source_lines: alloc::vec::Vec<(crate::expr::PropertyKeyName, u32)> =
            alloc::vec::Vec::new();

        for binding in self.bindings() {
            if binding.ns_env != super::keys::NsEnvId::INHERITED {
                let ns = self.binding_namespaces_by_id(binding.ns_env);
                if !ns.is_empty() && ns != ext.in_scope_namespaces.as_slice() {
                    crate::util::try_push(&mut binding_ns_envs, (binding.key.clone(), ns.to_vec()))?;
                }
            }
            if let Some(line) = binding.source_line {
                crate::util::try_push(&mut binding_source_lines, (binding.key.clone(), line))?;
            }
        }
        if let Some(parent_store) = parent {
            for binding in parent_store.bindings() {
                if !binding.key.is_inheritable() || self.get_property(&binding.key).is_some() {
                    continue;
                }
                if binding.ns_env != super::keys::NsEnvId::INHERITED {
                    let ns = parent_store.binding_namespaces_by_id(binding.ns_env);
                    if !ns.is_empty()
                        && ns != ext.in_scope_namespaces.as_slice()
                        && !binding_ns_envs.iter().any(|(k, _)| k == &binding.key)
                    {
                        crate::util::try_push(
                            &mut binding_ns_envs,
                            (binding.key.clone(), ns.to_vec()),
                        )?;
                    }
                }
                if let Some(line) = binding.source_line {
                    if !binding_source_lines.iter().any(|(k, _)| k == &binding.key) {
                        crate::util::try_push(
                            &mut binding_source_lines,
                            (binding.key.clone(), line),
                        )?;
                    }
                }
            }
        }

        let ext_candidate = crate::schema::ir::ColdExtProperties {
            binary_packed_sign_codes: nb.binary_packed_sign_codes,
            layer: ext.layer,
            hidden_group_ref: g.hidden_group_ref,
            escape_scheme_ref: t.escape_scheme_ref,
            text_bidi: t.text_bidi,
            rep_type: ext.rep_type,
            rep_simple_type: ext.rep_simple_type,
            fill_byte_raw: f.fill_byte_raw,
            length_pattern: l.length_pattern,
            length_pattern_regex: l.length_pattern_regex,
            output_new_line_prop: f.output_new_line_prop,
            is_blob: ext.is_blob,
            set_variable_lines,
            new_variable_instance_lines,
            use_nil_for_default: n.use_nil_for_default,
            occurs_stop_value: g.occurs_stop_value,
            utf16_width: f.utf16_width,
            binary_float_rep: nb.binary_float_rep,
            binary_float_rep_prop: nb.binary_float_rep_prop,
            binary_number_check_policy: nb.binary_number_check_policy,
            fixed_value: None,
            alignment_is_implicit: f.alignment_is_implicit,
            implicit_alignment_bits: f.implicit_alignment_bits,
            unsignaled_utf_bits: f.unsignaled_utf_bits,
            binding_ns_envs,
            binding_source_lines,
        };
        let cold_ext = if ext_candidate != crate::schema::ir::ColdExtProperties::default() {
            Some(alloc::boxed::Box::new(ext_candidate))
        } else {
            None
        };

        Ok(ResolvedProperties {
            // §11 Content & Framing Common
            byte_order: f.byte_order,
            byte_order_prop: f.byte_order_prop,
            bit_order: f.bit_order,
            encoding: f.encoding,
            encoding_prop: f.encoding_prop,
            encoding_char_bits: f.encoding_char_bits,
            encoding_unit_bits: f.encoding_unit_bits,
            encoding_error_policy_error: f.encoding_error_policy_error,
            encoding_error_policy_defined: f.encoding_error_policy_defined,
            ignore_case: f.ignore_case,
            // §12.1–§12.2 Framing & Delimiters
            alignment: f.alignment,
            alignment_units: f.alignment_units,
            alignment_kind: f.alignment_kind,
            leading_skip: f.leading_skip,
            trailing_skip: f.trailing_skip,
            fill_byte: f.fill_byte,
            fill_byte_defined: f.fill_byte_defined,
            initiator_prop: f.initiator_prop,
            terminator_prop: f.terminator_prop,
            document_final_terminator_can_be_missing: f.document_final_terminator_can_be_missing,
            empty_value_delimiter_policy: f.empty_value_delimiter_policy,
            empty_element_parse_policy: f.empty_element_parse_policy,
            // §12.3 Length Properties
            length_kind: l.length_kind,
            length: l.length,
            length_prop: l.length_prop,
            length_units: l.length_units,
            prefix_length_type: l.prefix_length_type.map(alloc::boxed::Box::new),
            prefix_includes_prefix_length: l.prefix_includes_prefix_length,
            // §13.1 Properties Common to All Simple Types
            representation: f.representation,
            // §13.2 Text Common & §13.2.1 EscapeScheme
            text_pad_kind: t.text_pad_kind,
            text_trim_kind: t.text_trim_kind,
            text_output_min_length: t.text_output_min_length,
            escape_scheme: t.escape_scheme.map(alloc::boxed::Box::new),
            // §13.4 Properties Specific to String
            text_string_justification: s.text_string_justification,
            text_pad_char: s.text_pad_char,
            truncate_specified_length_string: s.truncate_specified_length_string,
            // §13.5 Properties Specific to Number with Text or Binary Representation
            decimal_signed: nt.decimal_signed,
            // §13.6 Properties Specific to Number with Text Representation
            text_number_rep: nt.text_number_rep,
            text_number_check_policy: nt.text_number_check_policy,
            text_number_justification: nt.text_number_justification,
            text_standard_base: nt.text_standard_base,
            text_number_extras,
            // §13.7 Properties Specific to Number with Binary Representation
            binary_number_rep: nb.binary_number_rep,
            binary_decimal_virtual_point: nb.binary_decimal_virtual_point,
            // §13.9–§13.10 Properties Specific to Boolean Representation
            boolean,
            // §13.11–§13.13 Properties Specific to Calendar Representation
            calendar,
            // §13.15–§13.16 Properties for Nillable Elements
            nil_kind: n.nil_kind,
            nil_value_prop: n.nil_value_prop,
            nil_value_delimiter_policy: n.nil_value_delimiter_policy,
            // §14 Sequence Groups
            sequence_kind: g.sequence_kind,
            separator_prop: g.separator_prop,
            separator_position: g.separator_position,
            separator_suppression_policy: g.separator_suppression_policy,
            initiated_content: g.initiated_content,
            is_hidden: g.is_hidden,
            // §15 Choice Groups
            choice_length_kind: g.choice_length_kind,
            choice_length: g.choice_length,
            choice_dispatch_key: g.choice_dispatch_key,
            choice_dispatch_key_ast: choice_dispatch_key_ast.map(alloc::boxed::Box::new),
            choice_branch_key: g.choice_branch_key,
            choice_branch_key_ranges: g.choice_branch_key_ranges,
            // §16 Arrays and Optional Elements
            occurs_count_kind: g.occurs_count_kind,
            occurs_count_prop: g.occurs_count_prop,
            // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
            input_value_calc_prop: c.input_value_calc_prop,
            output_value_calc_prop: c.output_value_calc_prop,
            asserts: c.asserts,
            discriminator: c.discriminator,
            discriminator_ast: c.discriminator_ast.map(alloc::boxed::Box::new),
            discriminator_regex: c.discriminator_regex.map(alloc::boxed::Box::new),
            discriminator_test_kind: c.discriminator_test_kind,
            discriminator_message: c.discriminator_message,
            set_variables_compiled: c.set_variables_compiled,
            new_variable_instances_compiled: c.new_variable_instances_compiled,
            // Extensions & XSD Facets
            parse_unparse_policy: ext.parse_unparse_policy,
            facets: ext.facets,
            ext: cold_ext,
            in_scope_namespaces: ext.in_scope_namespaces,
            string_as_xml: ext.string_as_xml,
        })
    }
}
