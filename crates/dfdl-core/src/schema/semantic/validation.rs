//! Precomputed validation constraint plans (`CompiledValidationPlan`), statement plans
//! (`StatementPlan`), and compact diagnostic descriptors lowered into
//! [`SemanticSchema`](super::lowering::SemanticSchema).
//!
//! Separates logical XSD validation constraints (`fixed`, facets, `stringAsXml`) from
//! normative processing-error representation mappings (`dfdlx:repType`) and statement
//! classification (`discriminator`, `assert`, `setVariable`, `newVariableInstance`) so
//! all backends share one authoritative source of truth.

use crate::schema::ir::{CompiledTerm, CompiledType, NodeId, TermKind, TestKind};

/// Diagnostic severity policy for validation constraint failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationSeverity {
    /// Standard validation failure reported in `Validation` errors.
    Error,
    /// Advisory warning (e.g. monitoring profiles checking XSD `fixed` / enumerations).
    Warning,
}

/// Kind of logical validation constraint evaluated against a parsed or unparsed value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationCheckKind {
    /// XSD `xs:element/@fixed` canonical equality mismatch.
    FixedValue,
    /// XSD simple-type restriction facet mismatch (pattern, min/max, length, enum, fractionDigits).
    Facet,
    /// Simple-type string failed `dfdlx:runtimeProperties="stringAsXml=true"` check.
    StringAsXml,
}

/// Compact structured validation diagnostic descriptor suitable for non-allocating or deferred formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationIssue {
    /// Owning element term identifier.
    pub term_id: NodeId,
    /// Kind of logical validation constraint violated.
    pub kind: ValidationCheckKind,
    /// Configured severity policy under which this issue was emitted.
    pub severity: ValidationSeverity,
    /// Byte offset in the physical stream when available.
    pub byte_pos: Option<usize>,
}

/// Precomputed logical XSD validation and representation-mapping summary for a schema element.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompiledValidationPlan {
    /// Element declares `xs:element/@fixed`.
    pub has_fixed_constraint: bool,
    /// Element declares one or more XSD simple-type facets (`pattern`, `min/max`, `length`, `enumeration`, etc.).
    pub has_facet_constraints: bool,
    /// Element declares XSD `enumeration` values.
    pub has_enumeration: bool,
    /// Element enforces `dfdlx:runtimeProperties="stringAsXml=true"`.
    pub string_as_xml: bool,
    /// Element uses `dfdlx:repType` / `repValues` wire-to-logical mapping (normative processing error,
    /// distinct from optional logical XSD facet validation).
    pub has_rep_type_mapping: bool,
}

impl CompiledValidationPlan {
    /// Lowers a [`CompiledValidationPlan`] from a [`CompiledTerm`].
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Self {
        let props = &term.properties;
        let is_element = matches!(term.kind, TermKind::Element(_));
        let is_simple_elem = matches!(
            term.kind,
            TermKind::Element(ref el) if matches!(el.type_ir, CompiledType::Simple(_))
        );
        Self {
            has_fixed_constraint: is_simple_elem && props.fixed_value().is_some(),
            has_facet_constraints: is_element && props.facets.has_facets(),
            has_enumeration: is_element && !props.facets.enumeration.is_empty(),
            string_as_xml: is_element && props.string_as_xml,
            has_rep_type_mapping: is_simple_elem
                && (props.rep_type().is_some() || props.rep_simple_type().is_some())
                && !props.facets.rep_values.is_empty(),
        }
    }

    /// Returns `true` when the element carries any logical XSD validation check (`fixed`, facets, or `stringAsXml`).
    #[inline]
    #[must_use]
    pub const fn has_any_logical_check(&self) -> bool {
        self.has_fixed_constraint || self.has_facet_constraints || self.string_as_xml
    }
}

/// Precomputed statement presence and point-of-uncertainty classification for a schema term.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatementPlan {
    /// Term declares a `dfdl:discriminator` with `testKind="pattern"`.
    pub has_pattern_discriminator: bool,
    /// Term declares a `dfdl:discriminator` with `testKind="expression"`.
    pub has_expr_discriminator: bool,
    /// Term declares one or more `dfdl:assert` statements with `testKind="pattern"`.
    pub has_pattern_asserts: bool,
    /// Term declares one or more `dfdl:assert` statements with `testKind="expression"`.
    pub has_expr_asserts: bool,
    /// Term declares one or more `dfdl:setVariable` statements.
    pub has_set_variables: bool,
    /// Term declares one or more `dfdl:newVariableInstance` statements.
    pub has_new_variable_instances: bool,
}

impl StatementPlan {
    /// Lowers a [`StatementPlan`] from a [`CompiledTerm`].
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Self {
        let props = &term.properties;
        let has_disc = props.discriminator.is_some();
        Self {
            has_pattern_discriminator: has_disc
                && props.discriminator_test_kind == TestKind::Pattern,
            has_expr_discriminator: has_disc
                && props.discriminator_test_kind == TestKind::Expression,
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
        }
    }

    /// Returns `true` when the term carries any `testKind="pattern"` discriminator or assert (§9.5.1).
    #[inline]
    #[must_use]
    pub const fn has_pattern_statements(&self) -> bool {
        self.has_pattern_discriminator || self.has_pattern_asserts
    }

    /// Returns `true` when any discriminator on the term can resolve an enclosing point of uncertainty.
    #[inline]
    #[must_use]
    pub const fn affects_pou_commitment(&self) -> bool {
        self.has_pattern_discriminator || self.has_expr_discriminator
    }
}
