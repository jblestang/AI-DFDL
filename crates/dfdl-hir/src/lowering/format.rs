//! HIR-to-SIR lowering for format & property introspection plans.

use alloc::boxed::Box;
use alloc::string::String;
use dfdl_core::schema::semantic::{
    BinaryFormatPlan, ExtendedFramingPlan, PropertyIntrospectionPlan, TextFormatPlan,
};
use dfdl_core::schema::types::{
    LengthKind, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
};
use crate::ir::ResolvedProperties;

    /// Lowers text-formatting fields from HIR `props`, returning `None` when all match defaults.
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term, including optional `text_number_extras`,
    ///   `boolean`, and `ext` cold blocks.
    ///
    /// # Returns
    ///
    /// `Some(TextFormatPlan)` if at least one lowered field differs from `TextFormatPlan::default()`,
    /// or `None` when the term relies exclusively on DFDL defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text simple types)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text booleans)
    #[must_use]
    pub fn text_format_plan_from_props(props: &ResolvedProperties) -> Option<TextFormatPlan> {
        // Borrow optional HIR extension blocks once to avoid repeated Option deref lookups.
        let extras = props.text_number_extras.as_deref();
        let boolean = props.boolean.as_deref();
        let text_bidi = props.ext.as_deref().and_then(|e| e.text_bidi.clone());
        // Construct the candidate plan, boxing heap-allocated pattern and literal fields.
        let plan = TextFormatPlan {
            text_pad_char: props.text_pad_char.clone(),
            text_string_justification: props.text_string_justification,
            text_number_rep: props.text_number_rep,
            text_number_check_policy: props.text_number_check_policy,
            text_number_justification: props.text_number_justification,
            text_standard_base: props.text_standard_base,
            decimal_signed: props.decimal_signed,
            text_number_pattern: extras
                .and_then(|e| e.text_number_pattern.as_deref())
                .map(Box::from),
            compiled_number_pattern: extras
                .and_then(|e| e.compiled_number_pattern.clone())
                .map(Box::new),
            text_standard_decimal_separator: String::from(
                props.text_standard_decimal_separator_str(),
            ),
            text_standard_decimal_separator_explicit: extras
                .is_some_and(|e| e.text_standard_decimal_separator_explicit),
            text_standard_grouping_separator: String::from(
                props.text_standard_grouping_separator_str(),
            ),
            text_standard_grouping_separator_explicit: extras
                .is_some_and(|e| e.text_standard_grouping_separator_explicit),
            text_standard_exponent_rep: props.text_standard_exponent_rep_str().map(Box::from),
            text_number_pad_character: extras
                .and_then(|e| e.text_number_pad_character.as_deref())
                .map(Box::from),
            text_standard_nan_rep: extras
                .and_then(|e| e.text_standard_nan_rep.as_deref())
                .map(Box::from),
            text_standard_infinity_rep: extras
                .and_then(|e| e.text_standard_infinity_rep.as_deref())
                .map(Box::from),
            text_standard_zero_rep: extras
                .and_then(|e| e.text_standard_zero_rep.as_deref())
                .map(Box::from),
            text_number_rounding_mode: props.text_number_rounding_mode(),
            text_number_rounding_explicit: props.text_number_rounding_explicit(),
            text_number_rounding_increment: extras
                .and_then(|e| e.text_number_rounding_increment.as_deref())
                .map(Box::from),
            text_zoned_sign_style: props.text_zoned_sign_style(),
            text_boolean_true_rep: props.text_boolean_true_rep_str().map(Box::from),
            text_boolean_false_rep: props.text_boolean_false_rep_str().map(Box::from),
            text_boolean_justification: props.text_boolean_justification(),
            text_boolean_pad_character: boolean
                .and_then(|b| b.text_boolean_pad_character.as_deref())
                .map(Box::from),
            text_bidi,
        };
        // Elide all-default plans so common terms do not allocate a pool slot.
        if plan == TextFormatPlan::default() {
            None
        } else {
            Some(plan)
        }
    }

    /// Lowers binary formatting fields from HIR `props`, returning `None` when all match defaults.
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term.
    ///
    /// # Returns
    ///
    /// `Some(BinaryFormatPlan)` when at least one binary number or boolean property differs from
    /// `BinaryFormatPlan::default()`, or `None` when all fields match defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
    #[must_use]
    pub fn binary_format_plan_from_props(props: &ResolvedProperties) -> Option<BinaryFormatPlan> {
        // Preserve raw `{ expr }` text if `binaryFloatRep` is dynamically evaluated.
        let binary_float_rep_raw = props
            .binary_float_rep_prop()
            .and_then(|p| p.raw_expr())
            .map(String::from);
        let plan = BinaryFormatPlan {
            binary_number_rep: props.binary_number_rep,
            binary_decimal_virtual_point: props.binary_decimal_virtual_point,
            decimal_signed: props.decimal_signed,
            binary_float_rep: props.binary_float_rep(),
            binary_float_rep_raw,
            binary_number_check_policy: props.binary_number_check_policy(),
            binary_packed_sign_codes: props.binary_packed_sign_codes().map(String::from),
            binary_boolean_true_rep: props.binary_boolean_true_rep(),
            binary_boolean_false_rep: props.binary_boolean_false_rep(),
        };
        // Elide all-default plans so default terms consume no pool space.
        if plan == BinaryFormatPlan::default() {
            None
        } else {
            Some(plan)
        }
    }

    /// Lowers rare runtime framing properties from `props`, returning `None` when every field is default.
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term.
    ///
    /// # Returns
    ///
    /// `Some(ExtendedFramingPlan)` if any rare framing field or non-AST IVC/OVC fallback is present,
    /// or `None` when all fields equal `ExtendedFramingPlan::default()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthPattern`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:prefixLengthType`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
    #[must_use]
    pub fn extended_framing_plan_from_props(props: &ResolvedProperties) -> Option<ExtendedFramingPlan> {
        // Capture raw `inputValueCalc` only when no lowered `ExprAst` was produced (e.g. literal or malformed expr).
        let ivc_fallback_raw = props
            .input_value_calc_prop
            .as_ref()
            .filter(|p| p.expr_ast().is_none())
            .and_then(|_| props.input_value_calc_str())
            .map(Box::from);
        // Capture raw `outputValueCalc` only when no lowered `ExprAst` was produced.
        let ovc_fallback_raw = props
            .output_value_calc_prop
            .as_ref()
            .filter(|p| p.expr_ast().is_none())
            .and_then(|_| props.output_value_calc_str())
            .map(Box::from);

        let plan = ExtendedFramingPlan {
            length_pattern: props.length_pattern().map(Box::from),
            length_pattern_regex: props.length_pattern_regex().cloned(),
            prefix_length_type: props.prefix_length_type.clone(),
            prefix_includes_prefix_length: props.prefix_includes_prefix_length,
            layer: props.layer().map(Box::from),
            output_new_line: props.output_new_line_str().map(Box::from),
            occurs_stop_value: props.occurs_stop_value().map(Box::from),
            ivc_fallback_raw,
            ovc_fallback_raw,
        };
        // Elide all-default plans to keep the extended framing pool sparse.
        if plan == ExtendedFramingPlan::default() {
            None
        } else {
            Some(plan)
        }
    }

    /// Lowers cold `dfdl:property()` introspection fields from `term`, omitting fields already
    /// stored on canonical owning plans (`SequencePlan`, `ChoicePlan`, `OccurrencePlan`, and
    /// `StaticDelimId`) and returning `None` when every field matches its DFDL default.
    ///
    /// # Arguments
    ///
    /// - `term`: Compiled HIR term (`CompiledTerm`) whose resolved properties and `TermKind`
    ///   determine which introspection fields must be retained.
    ///
    /// # Returns
    ///
    /// `Some(PropertyIntrospectionPlan)` when any non-redundant reflection field differs from
    /// `PropertyIntrospectionPlan::default()`, or `None` when all fields match defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` introspection)
    #[must_use]
    pub fn property_introspection_plan_from_term(term: &crate::ir::CompiledTerm) -> Option<PropertyIntrospectionPlan> {
        // Classify term kind to avoid duplicating properties already owned by specialized SIR plans.
        let props = &term.properties;
        let is_elem = matches!(term.kind, crate::ir::TermKind::Element(_));
        let is_seq = matches!(term.kind, crate::ir::TermKind::Sequence(_));
        let is_choice = matches!(term.kind, crate::ir::TermKind::Choice(_));

        let ext = props.ext.as_deref();
        // Retain `dfdl:length` raw text only for dynamic expressions; constants live in `FramingPlan`.
        let length_raw = match props.length_prop.as_ref() {
            Some(crate::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
            _ => None,
        };
        // Elements store constant `occursCount` on `OccurrencePlan`; non-elements retain it here.
        let (occurs_count_constant, occurs_count_raw) = match props.occurs_count_prop.as_ref() {
            Some(crate::ir::DfdlProp::Constant(n)) if !is_elem => (Some(*n), None),
            Some(crate::ir::DfdlProp::Expression(e)) => {
                (None, Some(e.raw.as_str().into()))
            }
            _ => (None, None),
        };
        // Extract raw `{ expr }` text for dynamic delimiters (static delimiters use `StaticDelimId`).
        let dyn_delim_raw = |prop: Option<&crate::ir::DfdlProp<String>>| -> Option<Box<str>> {
            match prop {
                Some(crate::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
                _ => None,
            }
        };

        // Populate cold reflection fields, resetting fields owned by `NilPlan`, `SequencePlan`,
        // `ChoicePlan`, or `OccurrencePlan` back to defaults on their respective owner term kinds.
        let plan = PropertyIntrospectionPlan {
            alignment: props.alignment,
            alignment_units: props.alignment_units,
            alignment_is_implicit: props.is_alignment_implicit(),
            leading_skip: props.leading_skip,
            trailing_skip: props.trailing_skip,
            encoding_error_policy_defined: props.encoding_error_policy_defined,
            defined_properties: props.defined_properties,
            byte_order_raw: props.byte_order_expr_str().map(Box::from),
            encoding_raw: props.encoding_prop.raw_expr().map(Box::from),
            fill_byte_raw: props.fill_byte_raw().map(Box::from),
            initiator_dyn_raw: dyn_delim_raw(props.initiator_prop.as_ref()),
            terminator_dyn_raw: dyn_delim_raw(props.terminator_prop.as_ref()),
            separator_dyn_raw: dyn_delim_raw(props.separator_prop.as_ref()),
            length_raw,
            hidden_group_ref: props.hidden_group_ref().map(Box::from),
            escape_scheme_ref: ext.and_then(|e| e.escape_scheme_ref.as_deref()).map(Box::from),
            choice_dispatch_key: props.choice_dispatch_key.as_deref().map(Box::from),
            choice_branch_key: props.choice_branch_key.as_deref().map(Box::from),
            occurs_count_raw,
            input_value_calc_raw: props.input_value_calc_str().map(Box::from),
            input_value_calc_is_expr: props
                .input_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            output_value_calc_raw: props.output_value_calc_str().map(Box::from),
            output_value_calc_is_expr: props
                .output_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            use_nil_for_default: if is_elem { false } else { props.use_nil_for_default() },
            sequence_kind: if is_seq { SequenceKind::default() } else { props.sequence_kind },
            separator_position: if is_seq {
                SeparatorPosition::default()
            } else {
                props.separator_position
            },
            separator_suppression_policy: if is_seq {
                SeparatorSuppressionPolicy::default()
            } else {
                props.separator_suppression_policy
            },
            initiated_content: if is_seq || is_choice {
                false
            } else {
                props.initiated_content
            },
            choice_length_kind: if is_choice {
                LengthKind::Implicit
            } else {
                props.choice_length_kind
            },
            choice_length: if is_choice { None } else { props.choice_length },
            occurs_count_kind: if is_elem {
                OccursCountKind::default()
            } else {
                props.occurs_count_kind
            },
            occurs_count_constant,
        };
        // Elide all-default introspection plans so standard terms occupy no cold pool slot.
        if plan == PropertyIntrospectionPlan::default() {
            None
        } else {
            Some(plan)
        }
    }
