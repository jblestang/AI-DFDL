//! HIR-to-SIR lowering for `CompiledValidationPlan` and `StatementPlan`.

use crate::ir::{CompiledTerm, CompiledType, TermKind};
use alloc::boxed::Box;
use alloc::vec::Vec;
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_sir::common::SimpleTypeFacets;
use dfdl_sir::semantic::{
    CompiledValidationPlan, LoweredAssert, LoweredDiscriminator, LoweredFacetConst,
    LoweredNumericRange, LoweredTypedFacets, LoweredValidationConstraints, LoweredVarStmt,
    StatementPlan, TermExprPlan, VarBindingTarget, VarInitValue,
};
use dfdl_sir::types::TestKind;

/// Pre-parses XSD inclusive/exclusive numeric range facets for `st` into [`LoweredNumericRange`].
fn lower_typed_range(st: DfdlSimpleType, f: &SimpleTypeFacets) -> Option<LoweredNumericRange> {
    if f.min_inclusive.is_none()
        && f.max_inclusive.is_none()
        && f.min_exclusive.is_none()
        && f.max_exclusive.is_none()
    {
        return None;
    }
    let mut r = LoweredNumericRange::default();
    match st {
        DfdlSimpleType::Byte
        | DfdlSimpleType::Short
        | DfdlSimpleType::Int
        | DfdlSimpleType::Long
        | DfdlSimpleType::UnsignedByte
        | DfdlSimpleType::UnsignedShort
        | DfdlSimpleType::UnsignedInt
        | DfdlSimpleType::UnsignedLong
        | DfdlSimpleType::Integer
        | DfdlSimpleType::NonNegativeInteger => {
            if let Some(v) = f.min_inclusive.as_deref() {
                r.min_i128_inc = Some(v.trim().parse::<i128>().ok()?);
            }
            if let Some(v) = f.max_inclusive.as_deref() {
                r.max_i128_inc = Some(v.trim().parse::<i128>().ok()?);
            }
            if let Some(v) = f.min_exclusive.as_deref() {
                r.min_i128_exc = Some(v.trim().parse::<i128>().ok()?);
            }
            if let Some(v) = f.max_exclusive.as_deref() {
                r.max_i128_exc = Some(v.trim().parse::<i128>().ok()?);
            }
            Some(r)
        }
        // Parse `xs:float` bounds through `parse_bound_f32` so `"INF"`/`"-INF"` and binary32 rounding match wire values.
        DfdlSimpleType::Float => {
            if let Some(v) = f.min_inclusive.as_deref() {
                r.min_f64_inc = Some(f64::from(dfdl_sir::common::parse_bound_f32(v)?));
            }
            if let Some(v) = f.max_inclusive.as_deref() {
                r.max_f64_inc = Some(f64::from(dfdl_sir::common::parse_bound_f32(v)?));
            }
            if let Some(v) = f.min_exclusive.as_deref() {
                r.min_f64_exc = Some(f64::from(dfdl_sir::common::parse_bound_f32(v)?));
            }
            if let Some(v) = f.max_exclusive.as_deref() {
                r.max_f64_exc = Some(f64::from(dfdl_sir::common::parse_bound_f32(v)?));
            }
            Some(r)
        }
        DfdlSimpleType::Double => {
            if let Some(v) = f.min_inclusive.as_deref() {
                r.min_f64_inc = Some(dfdl_sir::common::parse_bound_f64(v)?);
            }
            if let Some(v) = f.max_inclusive.as_deref() {
                r.max_f64_inc = Some(dfdl_sir::common::parse_bound_f64(v)?);
            }
            if let Some(v) = f.min_exclusive.as_deref() {
                r.min_f64_exc = Some(dfdl_sir::common::parse_bound_f64(v)?);
            }
            if let Some(v) = f.max_exclusive.as_deref() {
                r.max_f64_exc = Some(dfdl_sir::common::parse_bound_f64(v)?);
            }
            Some(r)
        }
        _ => None,
    }
}

/// Pre-parses XSD `xs:enumeration` members for `st` into typed [`LoweredFacetConst`] entries.
fn lower_typed_enum(st: DfdlSimpleType, f: &SimpleTypeFacets) -> Option<Box<[LoweredFacetConst]>> {
    if f.enumeration.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(f.enumeration.len());
    for raw in &f.enumeration {
        let s = raw.trim();
        let entry = match st {
            DfdlSimpleType::Byte
            | DfdlSimpleType::Short
            | DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => LoweredFacetConst::Int(s.parse::<i128>().ok()?),
            DfdlSimpleType::Float => {
                LoweredFacetConst::Float(f64::from(dfdl_sir::common::parse_bound_f32(s)?))
            }
            DfdlSimpleType::Double => LoweredFacetConst::Float(dfdl_sir::common::parse_bound_f64(s)?),
            DfdlSimpleType::Boolean => match s {
                "true" | "1" => LoweredFacetConst::Bool(true),
                "false" | "0" => LoweredFacetConst::Bool(false),
                _ => return None,
            },
            DfdlSimpleType::HexBinary => {
                LoweredFacetConst::Bytes(dfdl_types::util::decode_hex_bytes(s).ok()?.into_boxed_slice())
            }
            DfdlSimpleType::String => LoweredFacetConst::Text(Box::from(raw.as_bytes())),
            _ => return None,
        };
        out.push(entry);
    }
    Some(out.into_boxed_slice())
}

/// Lowers a `CompiledValidationPlan` from a `CompiledTerm`.
///
/// Inspects `term.kind` and `term.properties` to classify element-only logical
/// constraints (`fixed`, XSD facets, `stringAsXml`) and simple-element `dfdlx:repType`
/// mappings, boxing `LoweredValidationConstraints` only when at least one payload exists.
///
/// # Arguments
///
/// - `term`: Compiled schema IR term (`Element`, `Sequence`, `Choice`, or `GroupRef`).
///
/// # Returns
///
/// A populated `CompiledValidationPlan` with `constraints: None` for unconstrained terms
/// and non-element model groups.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type facets)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
#[must_use]
pub fn validation_plan_from_term(term: &CompiledTerm) -> CompiledValidationPlan {
    let props = &term.properties;
    // Logical XSD validation (`fixed`, facets, `stringAsXml`) applies only to element terms,
    // not model groups (`Sequence`, `Choice`, `GroupRef`).
    let is_element = matches!(term.kind, TermKind::Element(_));
    // Representation-type (`dfdlx:repType`) wire-to-logical mapping is valid only on simple elements.
    let simple_type = match term.kind {
        TermKind::Element(ref el) => match el.type_ir {
            CompiledType::Simple(st) => Some(st),
            CompiledType::Complex(_) => None,
        },
        _ => None,
    };
    let is_simple_elem = simple_type.is_some();
    let has_fixed_constraint = is_element && props.fixed_value().is_some();
    let has_facet_constraints = is_element && props.facets.has_facets();
    // Normative `repType` lookup requires a simple element, a resolved repType/repSimpleType,
    // and at least one declared `dfdlx:repValues` entry.
    let has_rep_type_mapping = is_simple_elem
        && (props.rep_type().is_some() || props.rep_simple_type().is_some())
        && !props.facets.rep_values.is_empty();
    // Allocate boxed constraint payload only if fixed, facets, or repValues are present;
    // elements with only `string_as_xml` or no constraints stay heap-free (`None`).
    let constraints = if has_fixed_constraint
        || has_facet_constraints
        || !props.facets.rep_values.is_empty()
        || !props.facets.rep_values_numeric.is_empty()
    {
        let f = &props.facets;
        let typed_range = simple_type.and_then(|st| lower_typed_range(st, f));
        let typed_enum = simple_type.and_then(|st| lower_typed_enum(st, f));
        let typed_facets = if typed_range.is_some() || typed_enum.is_some() {
            Some(Box::new(LoweredTypedFacets {
                range: typed_range,
                enumeration: typed_enum,
            }))
        } else {
            None
        };
        Some(Box::new(LoweredValidationConstraints {
            has_pattern: f.pattern.is_some() || !f.extra_patterns.is_empty(),
            has_string_length_facets: f.min_length.is_some()
                || f.max_length.is_some()
                || f.length.is_some(),
            has_digit_facets: f.total_digits.is_some() || f.fraction_digits.is_some(),
            has_union_members: !f.union_members.is_empty(),
            // Preserve `fixed` only on element terms.
            fixed_value: if is_element {
                props.fixed_value().cloned()
            } else {
                None
            },
            typed_facets,
            // Clone `SimpleTypeFacets` if any facet constraint or `repValues` mapping is stored;
            // an element with only `@fixed` keeps `facets: None`.
            facets: if has_facet_constraints
                || !f.rep_values.is_empty()
                || !f.rep_values_numeric.is_empty()
            {
                Some(Box::new(f.clone()))
            } else {
                None
            },
        }))
    } else {
        None
    };
    CompiledValidationPlan {
        has_fixed_constraint,
        has_facet_constraints,
        has_enumeration: is_element && !props.facets.enumeration.is_empty(),
        string_as_xml: is_element && props.string_as_xml,
        has_rep_type_mapping,
        constraints,
    }
}

/// Lowers a `StatementPlan` from a `CompiledTerm` and its precomputed `TermExprPlan`.
///
/// Copies pre-compiled regexes, statement descriptors, and optional 1-based XML source
/// line numbers from `term.properties`, and binds variable targets (`VarBindingTarget`)
/// and initializers (`VarInitValue`) directly in a single pass. `discriminator_expr` and
/// `assert_exprs` are attached by the caller from the unified expression inventory.
///
/// # Arguments
///
/// - `term`: Compiled schema IR term whose `properties` carry raw statement definitions.
/// - `expr_plan`: Precomputed `TermExprPlan` carrying resolved `VarSlot` and `ExprId` handles.
///
/// # Returns
///
/// A finalized `StatementPlan` ready for `discriminator_expr`/`assert_exprs` binding and
/// pool deduplication.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation)
#[must_use]
pub fn statement_plan_from_term(term: &CompiledTerm, expr_plan: &TermExprPlan) -> StatementPlan {
    let props = &term.properties;
    let has_disc = props.discriminator.is_some();
    // Optional 1-based XML source line numbers are stored in cold `ext` properties and
    // aligned positionally with `set_variables_compiled`.
    let set_var_lines = props
        .ext
        .as_deref()
        .map(|e| e.set_variable_lines.as_slice())
        .unwrap_or(&[]);
    // Lower `dfdl:setVariable` entries directly with typed target and initializer variants.
    let set_vars = if props.set_variables_compiled.is_empty() {
        None
    } else {
        Some(
            props
                .set_variables_compiled
                .iter()
                .enumerate()
                .map(|(idx, (qn, ast_opt, raw))| {
                    let target = expr_plan
                        .set_var_slots
                        .get(idx)
                        .copied()
                        .flatten()
                        .map_or(VarBindingTarget::DynamicByName, VarBindingTarget::Slot);
                    let init = if ast_opt.is_some() {
                        expr_plan
                            .set_var_exprs
                            .get(idx)
                            .copied()
                            .flatten()
                            .map_or(VarInitValue::None, VarInitValue::Expr)
                    } else {
                        VarInitValue::Literal(raw.clone())
                    };
                    LoweredVarStmt {
                        var_name: qn.clone(),
                        target,
                        init,
                        source_line: set_var_lines.get(idx).copied().flatten(),
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    };
    // Similarly extract positional source lines for `dfdl:newVariableInstance` entries.
    let nvi_lines = props
        .ext
        .as_deref()
        .map(|e| e.new_variable_instance_lines.as_slice())
        .unwrap_or(&[]);
    // Lower `dfdl:newVariableInstance` entries; unlike `setVariable`, `defaultValue` is
    // optional (`raw_opt`), so `init` may be `VarInitValue::None`.
    let nvi_vars = if props.new_variable_instances_compiled.is_empty() {
        None
    } else {
        Some(
            props
                .new_variable_instances_compiled
                .iter()
                .enumerate()
                .map(|(idx, (qn, ast_opt, raw_opt))| {
                    let target = expr_plan
                        .nvi_var_slots
                        .get(idx)
                        .copied()
                        .flatten()
                        .map_or(VarBindingTarget::DynamicByName, VarBindingTarget::Slot);
                    let init = if ast_opt.is_some() {
                        expr_plan
                            .nvi_exprs
                            .get(idx)
                            .copied()
                            .flatten()
                            .map_or(VarInitValue::None, VarInitValue::Expr)
                    } else {
                        raw_opt
                            .clone()
                            .map_or(VarInitValue::None, VarInitValue::Literal)
                    };
                    LoweredVarStmt {
                        var_name: qn.clone(),
                        target,
                        init,
                        source_line: nvi_lines.get(idx).copied().flatten(),
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    };
    // Lower `dfdl:assert` statements, preserving evaluation kind, pre-compiled pattern
    // regex, failure severity, and optional message.
    let asserts = if props.asserts.is_empty() {
        None
    } else {
        Some(
            props
                .asserts
                .iter()
                .map(|a| LoweredAssert {
                    test_kind: a.test_kind,
                    test_expr: a.test_expr.clone(),
                    compiled_regex: a.compiled_regex.clone(),
                    is_dot_pattern: a.test_kind == TestKind::Pattern
                        && matches!(a.test_expr.as_str(), "." | "^."),
                    failure_type: a.failure_type,
                    message: a.message.clone(),
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )
    };
    // Lower optional `dfdl:discriminator` with its pre-compiled pattern regex if present.
    let discriminator = props.discriminator.as_ref().map(|raw| {
        Box::new(LoweredDiscriminator {
            test_kind: props.discriminator_test_kind,
            raw: raw.clone(),
            regex: props.discriminator_regex.as_deref().cloned(),
            message: props.discriminator_message.clone(),
        })
    });
    StatementPlan {
        has_pattern_discriminator: has_disc && props.discriminator_test_kind == TestKind::Pattern,
        has_expr_discriminator: has_disc && props.discriminator_test_kind == TestKind::Expression,
        has_pattern_asserts: props
            .asserts
            .iter()
            .any(|a| a.test_kind == TestKind::Pattern),
        has_expr_asserts: props
            .asserts
            .iter()
            .any(|a| a.test_kind == TestKind::Expression),
        has_set_variables: !props.set_variables_compiled.is_empty(),
        has_new_variable_instances: !props.new_variable_instances_compiled.is_empty(),
        // Expression IDs are bound after term lowering when the expression inventory is built.
        discriminator_expr: None,
        assert_exprs: Vec::new(),
        set_vars,
        nvi_vars,
        asserts,
        discriminator,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;

    /// Verifies `NonNegativeInteger` range/enum lowering, `"INF"`/`"-INF"` float bounds, and `HexBinary` enums.
    #[test]
    fn test_lower_typed_facets_extended_cases() {
        let nn = SimpleTypeFacets {
            min_inclusive: Some(String::from("0")),
            max_inclusive: Some(String::from("42")),
            enumeration: vec![String::from("0"), String::from("10")],
            ..SimpleTypeFacets::default()
        };
        let r = lower_typed_range(DfdlSimpleType::NonNegativeInteger, &nn);
        assert_eq!(r.and_then(|v| v.min_i128_inc), Some(0));
        assert_eq!(r.and_then(|v| v.max_i128_inc), Some(42));
        let e = lower_typed_enum(DfdlSimpleType::NonNegativeInteger, &nn);
        assert_eq!(
            e.as_deref(),
            Some(&[LoweredFacetConst::Int(0), LoweredFacetConst::Int(10)][..])
        );

        let fl = SimpleTypeFacets {
            min_inclusive: Some(String::from("-INF")),
            max_inclusive: Some(String::from("INF")),
            ..SimpleTypeFacets::default()
        };
        let fr = lower_typed_range(DfdlSimpleType::Float, &fl);
        assert_eq!(fr.and_then(|v| v.min_f64_inc), Some(f64::NEG_INFINITY));
        assert_eq!(fr.and_then(|v| v.max_f64_inc), Some(f64::INFINITY));

        let hx = SimpleTypeFacets {
            enumeration: vec![String::from("0aFF")],
            ..SimpleTypeFacets::default()
        };
        let he = lower_typed_enum(DfdlSimpleType::HexBinary, &hx);
        assert_eq!(
            he.as_deref(),
            Some(&[LoweredFacetConst::Bytes(Box::from([0x0au8, 0xffu8]))][..])
        );
    }
}
