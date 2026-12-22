//! HIR-to-SIR lowering for `TermAnalysis` / `EffectFlags`.

use dfdl_core::schema::semantic::EffectFlags;
use dfdl_core::schema::types::{AlignmentKind, DfdlProp, LengthKind};
use crate::ir::ResolvedProperties;

    /// Extracts local `EffectFlags` from a term's `ResolvedProperties`.
    ///
    /// Inspects only properties attached directly to this term (child term effects are
    /// propagated separately into `TermAnalysis::subtree_effects` during SIR lowering).
    ///
    /// # Arguments
    ///
    /// - `props`: Scoped HIR property bundle for a single schema term.
    ///
    /// # Returns
    ///
    /// Bitmask summarizing all local statements, dynamic properties, layers, and non-trivial framing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statements: `assert`, `discriminator`, variables)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Delimiters & Prefix Lengths)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` extension)
    #[must_use]
    pub fn effect_flags_from_properties(props: &ResolvedProperties) -> EffectFlags {
        let mut bits = 0u16;
        // Variable scoping statements (`newVariableInstance`, `setVariable`).
        if !props.new_variable_instances_compiled.is_empty() {
            bits |= EffectFlags::HAS_NEW_VARIABLE_INSTANCE.0;
        }
        if !props.set_variables_compiled.is_empty() {
            bits |= EffectFlags::HAS_SET_VARIABLE.0;
        }
        // Check all discriminator forms (expression, compiled AST, or regex pattern) alongside asserts.
        if !props.asserts.is_empty()
            || props.discriminator.is_some()
            || props.discriminator_ast.is_some()
            || props.discriminator_regex.is_some()
        {
            bits |= EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS.0;
        }
        // Calculated value expressions for parsing (`inputValueCalc`) and unparsing (`outputValueCalc`).
        if props.input_value_calc_prop.is_some() {
            bits |= EffectFlags::HAS_INPUT_VALUE_CALC.0;
        }
        if props.output_value_calc_prop.is_some() {
            bits |= EffectFlags::HAS_OUTPUT_VALUE_CALC.0;
        }
        // Dynamic `{ ... }` XPath properties affecting parsing, unparsing, or length calculation.
        if has_dynamic_expression_props(props) {
            bits |= EffectFlags::HAS_DYNAMIC_EXPRESSION.0;
        }
        // Daffodil `dfdlx:layer` stream transformation.
        if props.layer().is_some() {
            bits |= EffectFlags::HAS_LAYER.0;
        }
        // Prefixed lengths introduce an inner prefix element ahead of content.
        if props.length_kind == LengthKind::Prefixed {
            bits |= EffectFlags::HAS_PREFIX_LENGTH.0;
        }
        // `dfdlx:repType` separates physical wire representation from logical enum/simple type.
        if props.rep_type().is_some() || props.rep_simple_type().is_some() {
            bits |= EffectFlags::HAS_REP_TYPE.0;
        }
        // Non-empty delimiters, leading/trailing skips, automatic >1-bit alignment, or escape schemes.
        if props.initiator_str().is_some_and(|s| !s.is_empty())
            || props.terminator_str().is_some_and(|s| !s.is_empty())
            || props.separator_str().is_some_and(|s| !s.is_empty())
            || props.leading_skip > 0
            || props.trailing_skip > 0
            || (props.alignment > 1 && props.alignment_kind == AlignmentKind::Automatic)
            || props.escape_scheme.is_some()
        {
            bits |= EffectFlags::HAS_CUSTOM_FRAMING.0;
        }
        // Dynamic scalar codec overrides that prevent pure static scalar decoding.
        if has_simple_dynamic_override_props(props) {
            bits |= EffectFlags::HAS_SIMPLE_DYNAMIC_OVERRIDES.0;
        }
        EffectFlags(bits)
    }

/// Returns `true` when `props` contains any dynamic override affecting simple value decoding.
///
/// Covers runtime-evaluated encoding/byte-order properties, unsignaled UTF widths (e.g., UTF-16
/// without explicit BOM/endianness resolved statically), dynamic boolean/exponent/calendar
/// tokens, and dynamic `dfdl:binaryFloatRep`.
///
/// # Arguments
///
/// - `props`: Scoped HIR property bundle for a schema term.
///
/// # Returns
///
/// `true` if simple scalar codec execution must inspect runtime overrides rather than relying
/// solely on static format plans.
#[inline]
#[must_use]
pub fn has_simple_dynamic_override_props(props: &ResolvedProperties) -> bool {
    props.encoding_prop.is_expression()
        || props.unsignaled_utf_bits() != 0
        || props.byte_order_prop.is_expression()
        || props
            .text_boolean_true_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_false_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_exponent_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .calendar_language_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .calendar_time_zone_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .binary_float_rep_prop()
            .is_some_and(DfdlProp::is_expression)
}

/// Returns `true` if `props` contains any dynamic `{ ... }` expression property that can
/// influence parsing, unparsing, or length measurement.
///
/// # Arguments
///
/// - `props`: Scoped HIR property bundle for a schema term.
///
/// # Returns
///
/// `true` if any representation, length, occurrence, delimiter, nil, text-number, calendar,
/// float-rep, or escape-scheme property uses a dynamic `{ ... }` DFDL expression.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expression Syntax `{ ... }`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expressions)
pub fn has_dynamic_expression_props(props: &ResolvedProperties) -> bool {
    // Escape scheme characters are stored as raw strings rather than `DfdlProp<_>`, so inspect
    // them via `PropertySyntax::parse` to distinguish `{ expr }` from escaped `{{` literals.
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                dfdl_core::expr::PropertySyntax::parse(s),
                dfdl_core::expr::PropertySyntax::Expression(_)
            )
        })
    };
    // Core encoding, byte order, explicit length, and occurrence count expressions.
    props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        // Framing delimiters, nil values, and output newline sequences.
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.nil_value_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.output_new_line_prop().is_some_and(DfdlProp::is_expression)
        // Text number separators, exponent markers, and boolean representations.
        || props
            .text_standard_decimal_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_grouping_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_exponent_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_true_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_false_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        // Calendar pattern, locale language, time zone, and binary float format expressions.
        || props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
        || props.binary_float_rep_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic escape character / escape-escape character inside an attached escape scheme.
        || props.escape_scheme.as_ref().is_some_and(|es| {
            is_expr_str(es.escape_character.as_deref())
                || is_expr_str(es.escape_escape_character.as_deref())
        })
}
