//! Pre-resolution static validation for element facets, occurrence constraints, and length/representation compatibility.
//!
//! This module coordinates static Schema Definition Error (SDE) checks executed during element
//! lowering before property expressions or `lengthKind` values are resolved into runtime IR.
//! By validating incompatible combinations early, diagnostics retain element-level context and
//! source locations.
//!
//! # Architecture
//!
//! Validation is split across four focused submodules invoked in deterministic order by
//! `SchemaCompiler::validate_element_pre_resolution`:
//! - `occurrence_checks`: XML Schema facet values and `occursCount`/bounds invariants.
//! - `framing_checks`: `dfdl:representation`, `dfdl:lengthKind`, `dfdl:lengthUnits`, delimiter
//!   entities, and symmetric `leadingSkip`/`trailingSkip` rules.
//! - `nil_checks`: `nillable`, `dfdl:nilKind`, and `dfdl:nilValue` static constraints.
//! - `calc_checks`: `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, and expression-driven occurs.
//!
//! # Normative References
//!
//! [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100),
//! [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143),
//! [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158),
//! [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198),
//! [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212).

/// Checks for `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, and dynamic occurrence expressions.
mod calc_checks;
/// Checks for representation, `lengthKind`, skip alignment, and delimiter framing properties.
mod framing_checks;
/// Checks for `nillable` elements, `dfdl:nilKind`, and `dfdl:nilValue` definitions.
mod nil_checks;
/// Checks for XML Schema facets and static occurrence bounds (`minOccurs`/`maxOccurs`).
mod occurrence_checks;

use dfdl_core::error::DFDLResult;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::{PropertyScope, PropertyStore};

use crate::compiler::InvalidRestrictionPolicy;

/// Minimal immutable configuration subset needed by pre-resolution element checks.
#[derive(Clone, Copy)]
pub(in super::super) struct PreResolutionConfig<'a> {
    pub(in super::super) disallow_expression_result_coercion: bool,
    pub(in super::super) source_name: Option<&'a str>,
    pub(in super::super) invalid_restriction_policy: InvalidRestrictionPolicy,
}
use crate::xsd_ast::{XsdElement, XsdSchema};

/// Validates static element properties and occurrence/framing constraints prior to IR resolution.
///
/// Runs every pre-resolution check in sequence for an `<xs:element>` declaration or element
/// reference (`is_ref = true`), surfacing the first Schema Definition Error encountered.
///
/// # Arguments
///
/// * `schema` - Parsed schema AST providing document-level formats and global definitions for diagnostics.
/// * `elem` - Element AST node being lowered, including its local annotation properties and source span.
/// * `is_ref` - Whether `elem` is an `<xs:element ref="..."/>` whose missing properties may resolve on the target.
/// * `compiled_type` - Resolved simple or complex IR type for `elem`.
/// * `effective_elem_props` - Merged non-default properties inherited across element, ref, and simpleType.
/// * `elem_scope` - Full scoped property lookup combining default formats with local overrides.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when any facet, framing, nil, calculation, or
/// required-property rule is violated.
///
/// # Normative References
///
/// [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100),
/// [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143),
/// [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158),
/// [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).
pub(in super::super) fn validate_element_pre_resolution(
    cfg: PreResolutionConfig<'_>,
    schema: &XsdSchema,
    elem: &XsdElement,
    is_ref: bool,
    compiled_type: &CompiledType,
    effective_elem_props: &PropertyStore,
    elem_scope: &PropertyScope<'_>,
) -> DFDLResult<()> {
    // 1. Validate XML Schema value facets and static minOccurs/maxOccurs constraints.
    occurrence_checks::validate_pre_resolution_facets_and_occurs(
        cfg.invalid_restriction_policy,
        
        elem,
        compiled_type,
        effective_elem_props,
        elem_scope,
    )?;
    // 2. Cache input/output calculation presence; `has_ivc` relaxes physical bitstream framing rules.
    let has_ivc = effective_elem_props
        .get_property("inputValueCalc")
        .is_some();
    let has_ovc = effective_elem_props
        .get_property("outputValueCalc")
        .is_some();
    // 3. Validate representation, lengthKind compatibility, delimiters, and hexBinary/BLOB constraints.
    framing_checks::validate_pre_resolution_representation_lengths(
        
        elem,
        compiled_type,
        effective_elem_props,
        elem_scope,
        has_ivc,
    )?;
    // 4. Validate nilKind/nilValue consistency when the element is nillable.
    nil_checks::validate_pre_resolution_nillable(
        elem,
        compiled_type,
        effective_elem_props,
        elem_scope,
        has_ivc,
    )?;
    // 5. Validate inputValueCalc/outputValueCalc constraints and dynamic occursCount expressions.
    calc_checks::validate_pre_resolution_calcs_and_occurs_expr(
        cfg.disallow_expression_result_coercion,
        
        schema,
        elem,
        compiled_type,
        effective_elem_props,
        has_ivc,
        has_ovc,
    )?;
    // 6. Enforce mandatory framing properties (`lengthKind`, `representation`, symmetric skips, `length`).
    framing_checks::validate_pre_resolution_required_lengths(
        cfg.source_name,
        
        schema,
        elem,
        is_ref,
        compiled_type,
        effective_elem_props,
        elem_scope,
    )?;
    Ok(())
}
