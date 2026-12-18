//! Precomputed validation constraint plans (`CompiledValidationPlan`), statement plans
//! (`StatementPlan`), and compact diagnostic descriptors lowered into
//! `SemanticSchema`.
//!
//! Separates logical XSD validation constraints (`fixed`, facets, `stringAsXml`) from
//! normative processing-error representation mappings (`dfdlx:repType`) and statement
//! classification (`discriminator`, `assert`, `setVariable`, `newVariableInstance`) so
//! all backends share one authoritative source of truth.
//!
//! # Architecture Role
//!
//! During schema lowering (`SemanticSchema::from_schema`), each `CompiledTerm` in the
//! schema IR is distilled into two orthogonal semantic summaries:
//!
//! 1. **Validation & representation summary (`CompiledValidationPlan`)**: captures
//!    optional XML Schema validation rules (`xs:element/@fixed`, `xs:simpleType`
//!    facets, and `dfdlx:runtimeProperties="stringAsXml=true"`) separately from
//!    normative `dfdlx:repType` / `dfdlx:repValues` value-mapping metadata.
//! 2. **Statement summary (`StatementPlan`, `StatementFlags`, `StatementPlanId`)**:
//!    classifies `dfdl:assert`, `dfdl:discriminator`, `dfdl:setVariable`, and
//!    `dfdl:newVariableInstance` statements for parser/unparser control flow and
//!    point-of-uncertainty (PoU) commitment tracking.
//!
//! # Key Invariants
//!
//! - **Zero allocation for unconstrained elements**: `CompiledValidationPlan` stores
//!   `constraints: None` whenever an element declares no `fixed` value, no XSD facets,
//!   and no `dfdlx:repValues` pairs.
//! - **Deduplicated statement storage**: `StatementPlan` payloads are interned into a
//!   pool on `SemanticSchema` indexed by `StatementPlanId` (`u16`), while the 1-byte
//!   `StatementFlags` bitmask lives inline on `SemanticTerm` for branch-free hot-path
//!   queries without pool lookup.
//! - **Two-phase variable & expression resolution**: `StatementPlan::from_term` lowers
//!   statement structure from a single `CompiledTerm` with `slot: None` and
//!   `expr_id: None` on `LoweredVarStmt` (plus `discriminator_expr: None` and empty
//!   `assert_exprs`); a subsequent pass over `SemanticSchema` binds `VarSlot` and
//!   `ExprId` handles across the schema's variable table and expression inventory.
//! - **Shared diagnostic formatting**: `push_facet_validation_errors_with` and
//!   `push_fixed_value_validation_error_with` are shared by both SIR (`ResolvedProperties`)
//!   and HIR (`SemanticSchema`) to guarantee identical validation messages across layers.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Validation and infoset semantics)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and XSD facets in DFDL)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` statements)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator` statements)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL variables)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation of asserts and discriminators)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed` constraint)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type restriction facets)

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use super::expr_plan::{ExprId, VarSlot};
use crate::error::{DFDLError, DFDLErrorKind};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::pattern::DfdlRegex;
use crate::schema::ir::{
    CompiledTerm, CompiledType, FailureType, NodeId, SimpleTypeFacets, TermKind, TestKind,
};
use crate::types::QName;

/// Diagnostic severity policy for validation constraint failures.
///
/// Validation in DFDL is optional/configurable and does not drive parser backtracking
/// (unlike processing errors or recoverable assert failures). Callers use this policy
/// to distinguish hard validation errors from advisory monitoring warnings.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Validation errors vs. processing errors)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationSeverity {
    /// Standard validation failure reported as a `DFDLErrorKind::Validation` diagnostic.
    Error,
    /// Advisory warning (e.g., monitoring profiles checking XSD `fixed` values or enumerations).
    Warning,
}

/// Kind of logical validation constraint evaluated against a parsed or unparsed value.
///
/// Each variant identifies a distinct XML Schema or Daffodil extension check performed
/// outside normative parsing/unparsing control flow.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple-type facets)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationCheckKind {
    /// XSD `xs:element/@fixed` canonical logical equality mismatch.
    FixedValue,
    /// XSD simple-type restriction facet mismatch (`pattern`, `min/max`, `length`, `enumeration`, `totalDigits`, `fractionDigits`, or `xs:union`).
    Facet,
    /// Simple-type string failed `dfdlx:runtimeProperties="stringAsXml=true"` structural check.
    StringAsXml,
}

/// Compact structured validation diagnostic descriptor suitable for non-allocating or deferred formatting.
///
/// Implements `Copy` with no heap-allocated strings so hot validation paths or JIT
/// runtimes can record constraint violations cheaply and format messages lazily.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationIssue {
    /// Owning element term identifier (`NodeId`) in the compiled schema.
    pub term_id: NodeId,
    /// Kind of logical validation constraint violated by the element value.
    pub kind: ValidationCheckKind,
    /// Configured severity policy under which this issue was emitted.
    pub severity: ValidationSeverity,
    /// Optional 0-based byte offset in the physical data stream when available; `None` for non-streamed values.
    pub byte_pos: Option<usize>,
}

/// Lowered XSD facet, fixed-value, and `dfdlx:repValues` payloads stored on `CompiledValidationPlan`
/// only when an element declares constraints (zero heap allocation for unconstrained elements).
///
/// Precomputes boolean capability flags (`has_pattern`, `has_string_length_facets`,
/// `has_digit_facets`, `has_union_members`) alongside boxed facet/fixed data so
/// fast-path validators and JIT backends can detect unsupported facets in O(1) time.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and facets)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type constraining facets)
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredValidationConstraints {
    /// `true` when the element's simple type declares an XSD `pattern` facet (including inherited `extra_patterns`).
    pub has_pattern: bool,
    /// `true` when the element declares XSD string/hexBinary length facets (`length`, `minLength`, or `maxLength`).
    pub has_string_length_facets: bool,
    /// `true` when the element declares XSD decimal digit facets (`totalDigits` or `fractionDigits`).
    pub has_digit_facets: bool,
    /// `true` when the element's type is an XSD `xs:union` with member simple-type restrictions.
    pub has_union_members: bool,
    /// Declared XSD `xs:element/@fixed` logical value for element equality validation, or `None` if absent.
    pub fixed_value: Option<DfdlValue>,
    /// Boxed XSD simple-type restriction facets and `dfdlx:repValues` mappings lowered when any
    /// facet or `repValues` entry is present; `None` if only `fixed_value` was declared.
    pub facets: Option<Box<SimpleTypeFacets>>,
}

impl LoweredValidationConstraints {
    /// Returns `true` if any non-enumeration/non-range complex facet or union restriction is present.
    ///
    /// Fast-path validators (such as JIT kernels) that handle only `enumeration` and
    /// numeric/lexical range bounds (`minInclusive`/`maxInclusive`/`minExclusive`/`maxExclusive`)
    /// use this predicate to decide whether full `SimpleTypeFacets` evaluation is required.
    ///
    /// # Returns
    ///
    /// `true` if any `pattern`, length, digit, or `xs:union` facet is declared; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn has_unsupported_simple_facets(&self) -> bool {
        self.has_pattern
            || self.has_string_length_facets
            || self.has_digit_facets
            || self.has_union_members
    }

    /// Lowered `(logical, wire)` string pairs for `dfdlx:repValues`.
    ///
    /// # Returns
    ///
    /// Slice of `(logical_value, wire_value)` string pairs, or an empty slice if `facets` is `None`.
    #[inline]
    #[must_use]
    pub fn rep_values(&self) -> &[(String, String)] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.rep_values.as_slice())
    }

    /// Pre-parsed numeric `(wire_int, logical)` pairs for `dfdlx:repValues`.
    ///
    /// Used when the `dfdlx:repType` has an integer physical representation so lookup
    /// compares `i64` wire integers directly instead of formatting strings.
    ///
    /// # Returns
    ///
    /// Slice of `(wire_int, logical_value)` pairs, or an empty slice if `facets` is `None`.
    #[inline]
    #[must_use]
    pub fn rep_values_numeric(&self) -> &[(i64, String)] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.rep_values_numeric.as_slice())
    }

    /// Declared XSD `enumeration` lexical values.
    ///
    /// # Returns
    ///
    /// Slice of allowed lexical representation strings, or an empty slice if none are declared.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`enumeration` facet)
    #[inline]
    #[must_use]
    pub fn enumeration(&self) -> &[String] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.enumeration.as_slice())
    }

    /// Declared XSD `minInclusive` lower bound (inclusive: `value >= bound`).
    ///
    /// # Returns
    ///
    /// Lexical bound string when `minInclusive` is set; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minInclusive` facet)
    #[inline]
    #[must_use]
    pub fn min_inclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.min_inclusive.as_deref())
    }

    /// Declared XSD `maxInclusive` upper bound (inclusive: `value <= bound`).
    ///
    /// # Returns
    ///
    /// Lexical bound string when `maxInclusive` is set; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`maxInclusive` facet)
    #[inline]
    #[must_use]
    pub fn max_inclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.max_inclusive.as_deref())
    }

    /// Declared XSD `minExclusive` lower bound (strict: `value > bound`).
    ///
    /// # Returns
    ///
    /// Lexical bound string when `minExclusive` is set; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minExclusive` facet)
    #[inline]
    #[must_use]
    pub fn min_exclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.min_exclusive.as_deref())
    }

    /// Declared XSD `maxExclusive` upper bound (strict: `value < bound`).
    ///
    /// # Returns
    ///
    /// Lexical bound string when `maxExclusive` is set; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`maxExclusive` facet)
    #[inline]
    #[must_use]
    pub fn max_exclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.max_exclusive.as_deref())
    }
}

/// Precomputed logical XSD validation and representation-mapping summary for a schema element.
///
/// Inline boolean flags allow parser/unparser hot paths to skip validation entirely when
/// an element has no logical checks, while `constraints` holds the boxed facet/fixed/`repValues`
/// payload only when needed.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Validation semantics)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and facets)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompiledValidationPlan {
    /// `true` when the term is an element declaring `xs:element/@fixed`.
    pub has_fixed_constraint: bool,
    /// `true` when the term is an element declaring one or more XSD simple-type facets (`pattern`, `min/max`, `length`, `enumeration`, etc.).
    pub has_facet_constraints: bool,
    /// `true` when the term is an element declaring XSD `enumeration` values.
    pub has_enumeration: bool,
    /// `true` when the term is an element enforcing `dfdlx:runtimeProperties="stringAsXml=true"`.
    pub string_as_xml: bool,
    /// `true` when a simple element uses `dfdlx:repType` / `dfdlx:repValues` wire-to-logical mapping
    /// (a normative processing error on unmapped values, distinct from optional logical XSD facet validation).
    pub has_rep_type_mapping: bool,
    /// Lowered constraint values when facets, `fixed`, or `repValues` are declared; `None` otherwise.
    pub constraints: Option<Box<LoweredValidationConstraints>>,
}

impl CompiledValidationPlan {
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
    pub fn from_term(term: &CompiledTerm) -> Self {
        let props = &term.properties;
        // Logical XSD validation (`fixed`, facets, `stringAsXml`) applies only to element terms,
        // not model groups (`Sequence`, `Choice`, `GroupRef`).
        let is_element = matches!(term.kind, TermKind::Element(_));
        // Representation-type (`dfdlx:repType`) wire-to-logical mapping is valid only on simple elements.
        let is_simple_elem = matches!(
            term.kind,
            TermKind::Element(ref el) if matches!(el.type_ir, CompiledType::Simple(_))
        );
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
        Self {
            has_fixed_constraint,
            has_facet_constraints,
            has_enumeration: is_element && !props.facets.enumeration.is_empty(),
            string_as_xml: is_element && props.string_as_xml,
            has_rep_type_mapping,
            constraints,
        }
    }

    /// Returns `true` when the element carries any logical XSD validation check (`fixed`, facets, or `stringAsXml`).
    ///
    /// Note that `has_rep_type_mapping` is intentionally excluded because `dfdlx:repType`
    /// mismatches raise normative processing errors rather than optional validation errors.
    ///
    /// # Returns
    ///
    /// `true` if any optional validation check must be run when validation is enabled.
    #[inline]
    #[must_use]
    pub const fn has_any_logical_check(&self) -> bool {
        self.has_fixed_constraint || self.has_facet_constraints || self.string_as_xml
    }

    /// Returns the declared `xs:element/@fixed` canonical value when present.
    ///
    /// # Returns
    ///
    /// Reference to the lowered `DfdlValue` for `@fixed`, or `None` if no fixed value is declared.
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&DfdlValue> {
        self.constraints
            .as_deref()
            .and_then(|c| c.fixed_value.as_ref())
    }

    /// Evaluates XSD simple-type restriction facets against `val`.
    ///
    /// Short-circuits to `true` when `has_facet_constraints` is `false`, avoiding pointer
    /// dereferencing on unconstrained elements.
    ///
    /// # Arguments
    ///
    /// - `val`: Logical `DfdlValue` to validate against the element's simple-type facets.
    ///
    /// # Returns
    ///
    /// `true` if `val` satisfies all declared facets (or no facets are active); `false` if any facet fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (XSD facets in DFDL)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet validation rules)
    #[inline]
    #[must_use]
    pub fn validate_facets(&self, val: &DfdlValue) -> bool {
        // Fast path: skip constraint dereference when no XSD facets were lowered.
        if !self.has_facet_constraints {
            return true;
        }
        // Treat missing `facets` payload defensively as vacuously valid.
        self.constraints
            .as_deref()
            .and_then(|c| c.facets.as_deref())
            .is_none_or(|f| f.validate_value(val))
    }
}

/// Lowered `dfdl:setVariable` / `dfdl:newVariableInstance` descriptor carrying variable `QName`,
/// pre-resolved `VarSlot`, initialization expression handle or literal, and XML source line.
///
/// Created by `StatementPlan::from_term` with `slot: None` and `expr_id: None`, then
/// patched by `SemanticSchema` lowering once variable slots and expression inventory IDs
/// are assigned. When initialized by a DFDL expression, `expr_id` is `Some` and
/// `literal_value` is `None`; when initialized by a constant literal, `literal_value`
/// is `Some` and `expr_id` is `None`; for `dfdl:newVariableInstance` without `defaultValue`,
/// both `expr_id` and `literal_value` remain `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:newVariableInstance`)
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:setVariable`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredVarStmt {
    /// Variable qualified name (`ref` attribute on the annotation) declared on the statement.
    pub var_name: QName,
    /// Pre-resolved 0-based variable table slot when statically known in the schema's variable inventory.
    pub slot: Option<VarSlot>,
    /// Unified expression inventory handle when initialized by a precompiled `{ ... }` expression AST.
    pub expr_id: Option<ExprId>,
    /// Static literal value string when initialized by a constant literal (never set alongside `expr_id`).
    pub literal_value: Option<String>,
    /// Optional 1-based XML source line number for schema/runtime error diagnostics.
    pub source_line: Option<usize>,
}

/// Compact index into `SemanticSchema`'s deduplicated `StatementPlan` pool.
///
/// Stores a 0-based `u16` index into `SemanticSchema::statement_plans`, supporting up to
/// 65,536 distinct statement plans per schema while keeping `SemanticTerm` compact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatementPlanId(pub u16);

impl StatementPlanId {
    /// Converts this pool identifier to a 0-based slice index.
    ///
    /// # Returns
    ///
    /// Zero-based `usize` slot index into `SemanticSchema::statement_plans`.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Compact 1-byte inline bitflags tracking statement presence on a `SemanticTerm`
/// without dereferencing the pooled `StatementPlan`.
///
/// Uses bits `0..=5` of a `u8` (bits `6..=7` reserved), enabling `const` O(1) checks for
/// discriminators, pattern assertions, and variable statements directly on the term header.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StatementFlags(u8);

impl StatementFlags {
    /// Empty bitmask indicating no statements are declared on this term.
    pub const NONE: Self = Self(0);
    /// Bit 0: term declares a `dfdl:discriminator` with `testKind="pattern"`.
    pub const HAS_PATTERN_DISCRIMINATOR: Self = Self(1 << 0);
    /// Bit 1: term declares a `dfdl:discriminator` with `testKind="expression"`.
    pub const HAS_EXPR_DISCRIMINATOR: Self = Self(1 << 1);
    /// Bit 2: term declares one or more `dfdl:assert` statements with `testKind="pattern"`.
    pub const HAS_PATTERN_ASSERTS: Self = Self(1 << 2);
    /// Bit 3: term declares one or more `dfdl:assert` statements with `testKind="expression"`.
    pub const HAS_EXPR_ASSERTS: Self = Self(1 << 3);
    /// Bit 4: term declares one or more `dfdl:setVariable` statements.
    pub const HAS_SET_VARIABLES: Self = Self(1 << 4);
    /// Bit 5: term declares one or more `dfdl:newVariableInstance` statements.
    pub const HAS_NEW_VARIABLE_INSTANCES: Self = Self(1 << 5);

    /// Extracts `StatementFlags` from a `StatementPlan`.
    ///
    /// Maps each boolean presence flag in `plan` to its corresponding bit in the 1-byte
    /// `StatementFlags` bitmask.
    ///
    /// # Arguments
    ///
    /// - `plan`: Lowered `StatementPlan` whose boolean statement flags are summarized.
    ///
    /// # Returns
    ///
    /// Compact `StatementFlags` bitmask matching `plan`.
    #[must_use]
    pub const fn from_plan(plan: &StatementPlan) -> Self {
        let mut bits = 0u8;
        // Pack each boolean statement-presence field into its dedicated bit position.
        if plan.has_pattern_discriminator {
            bits |= Self::HAS_PATTERN_DISCRIMINATOR.0;
        }
        if plan.has_expr_discriminator {
            bits |= Self::HAS_EXPR_DISCRIMINATOR.0;
        }
        if plan.has_pattern_asserts {
            bits |= Self::HAS_PATTERN_ASSERTS.0;
        }
        if plan.has_expr_asserts {
            bits |= Self::HAS_EXPR_ASSERTS.0;
        }
        if plan.has_set_variables {
            bits |= Self::HAS_SET_VARIABLES.0;
        }
        if plan.has_new_variable_instances {
            bits |= Self::HAS_NEW_VARIABLE_INSTANCES.0;
        }
        Self(bits)
    }

    /// Returns `true` when the term carries a pattern `dfdl:discriminator` (`testKind="pattern"`).
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_PATTERN_DISCRIMINATOR` is set.
    #[inline]
    #[must_use]
    pub const fn has_pattern_discriminator(self) -> bool {
        (self.0 & Self::HAS_PATTERN_DISCRIMINATOR.0) != 0
    }

    /// Returns `true` when the term carries an expression `dfdl:discriminator` (`testKind="expression"`).
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_EXPR_DISCRIMINATOR` is set.
    #[inline]
    #[must_use]
    pub const fn has_expr_discriminator(self) -> bool {
        (self.0 & Self::HAS_EXPR_DISCRIMINATOR.0) != 0
    }

    /// Returns `true` when the term carries any pattern `dfdl:assert` (`testKind="pattern"`).
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_PATTERN_ASSERTS` is set.
    #[inline]
    #[must_use]
    pub const fn has_pattern_asserts(self) -> bool {
        (self.0 & Self::HAS_PATTERN_ASSERTS.0) != 0
    }

    /// Returns `true` when the term carries any expression `dfdl:assert` (`testKind="expression"`).
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_EXPR_ASSERTS` is set.
    #[inline]
    #[must_use]
    pub const fn has_expr_asserts(self) -> bool {
        (self.0 & Self::HAS_EXPR_ASSERTS.0) != 0
    }

    /// Returns `true` when the term carries any `dfdl:setVariable` statement.
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_SET_VARIABLES` is set.
    #[inline]
    #[must_use]
    pub const fn has_set_variables(self) -> bool {
        (self.0 & Self::HAS_SET_VARIABLES.0) != 0
    }

    /// Returns `true` when the term carries any `dfdl:newVariableInstance` statement.
    ///
    /// # Returns
    ///
    /// `true` if bit `HAS_NEW_VARIABLE_INSTANCES` is set.
    #[inline]
    #[must_use]
    pub const fn has_new_variable_instances(self) -> bool {
        (self.0 & Self::HAS_NEW_VARIABLE_INSTANCES.0) != 0
    }

    /// Returns `true` when the term carries any `testKind="pattern"` discriminator or assert.
    ///
    /// Pattern statements are evaluated against the physical input stream *before* parsing
    /// the term's representation, unlike expression statements which run *after* parsing.
    ///
    /// # Returns
    ///
    /// `true` if either a pattern discriminator or a pattern assert is present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Pattern vs. expression evaluation order)
    #[inline]
    #[must_use]
    pub const fn has_pattern_statements(self) -> bool {
        self.has_pattern_discriminator() || self.has_pattern_asserts()
    }

    /// Returns `true` when any discriminator on the term can resolve an enclosing point of uncertainty (PoU).
    ///
    /// # Returns
    ///
    /// `true` if either a pattern or expression discriminator is present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
    #[inline]
    #[must_use]
    pub const fn affects_pou_commitment(self) -> bool {
        self.has_pattern_discriminator() || self.has_expr_discriminator()
    }

    /// Returns `true` when the term carries any DFDL statement (discriminator, assert, `setVariable`, or NVI).
    ///
    /// # Returns
    ///
    /// `true` if any bit in the mask is non-zero; `false` for statement-free terms.
    #[inline]
    #[must_use]
    pub const fn has_any(self) -> bool {
        self.0 != 0
    }
}

/// Lowered `dfdl:assert` descriptor stored on `StatementPlan`.
///
/// Captures the test mode (`Expression` vs `Pattern`), pre-compiled regex for pattern
/// assertions, DFDL failure severity (`ProcessingError` vs `RecoverableError`), and optional
/// diagnostic message template.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation of asserts)
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredAssert {
    /// Evaluation mechanism (`TestKind::Expression` or `TestKind::Pattern`).
    pub test_kind: TestKind,
    /// Raw DFDL expression string (when `Expression`) or regex pattern string (when `Pattern`).
    pub test_expr: String,
    /// Pre-compiled DFDL regular expression when `test_kind` is `TestKind::Pattern`; `None` for expression tests.
    pub compiled_regex: Option<DfdlRegex>,
    /// Failure severity raised when the assertion evaluates to `false` (`ProcessingError` or `RecoverableError`).
    pub failure_type: FailureType,
    /// Optional raw failure diagnostic message (literal string or `{ ... }` expression).
    pub message: Option<String>,
}

/// Lowered `dfdl:discriminator` descriptor stored on `StatementPlan`.
///
/// When a discriminator evaluates to `true`, it commits the innermost enclosing point of
/// uncertainty (PoU); when `false`, it raises a processing error and triggers backtracking.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation of discriminators)
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredDiscriminator {
    /// Evaluation mechanism (`TestKind::Expression` or `TestKind::Pattern`).
    pub test_kind: TestKind,
    /// Raw discriminator expression or regex pattern string.
    pub raw: String,
    /// Pre-compiled DFDL regular expression when `test_kind` is `TestKind::Pattern`; `None` for expression tests.
    pub regex: Option<DfdlRegex>,
    /// Optional raw failure diagnostic message (literal string or `{ ... }` expression).
    pub message: Option<String>,
}

/// Shared `facet` and `stringAsXml` validation diagnostic formatter used by both SIR and HIR.
///
/// Centralizing formatting here ensures `ResolvedProperties::push_facet_validation_errors` (SIR)
/// and `SemanticSchema::push_facet_validation_errors` (HIR) emit identical
/// `DFDLErrorKind::Validation` diagnostics. When `string_as_xml` is `true`, emits the
/// simple-type XML-element rejection immediately and skips facet checks.
///
/// # Arguments
///
/// - `qname`: Formatted element qualified name for error messages.
/// - `string_as_xml`: `true` if `dfdlx:runtimeProperties="stringAsXml=true"` triggered a simple-type child error.
/// - `facets`: Optional `SimpleTypeFacets` to evaluate against `val` when `string_as_xml` is `false`.
/// - `val`: Logical `DfdlValue` being validated.
/// - `byte_pos`: Optional 0-based physical stream byte offset appended to facet error messages.
/// - `out`: Destination diagnostic buffer receiving `DFDLErrorKind::Validation` entries.
///
/// # Returns
///
/// Number of validation diagnostics dropped because `crate::util::try_push` failed to allocate
/// capacity in `out` (`0` when all diagnostics were recorded).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (XSD facets in DFDL)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type constraining facets)
pub(crate) fn push_facet_validation_errors_with(
    qname: &str,
    string_as_xml: bool,
    facets: Option<&SimpleTypeFacets>,
    val: &DfdlValue,
    byte_pos: Option<usize>,
    out: &mut Vec<DFDLError>,
) -> usize {
    let mut dropped = 0usize;
    // `stringAsXml=true` on a simple element is checked prior to facet validation and
    // short-circuits because the value represents disallowed XML element structure.
    if string_as_xml {
        let msg = alloc::format!(
            "Validation Error: Element '{}' is a simple type and cannot contain XML element children (stringAsXml)",
            qname
        );
        // Track allocation failures without panicking on bounded or OOM environments.
        if crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_err() {
            dropped = dropped.saturating_add(1);
        }
        return dropped;
    }
    // No facets lowered on this element -> nothing to validate.
    let Some(facets) = facets else {
        return 0;
    };
    let val_disp = alloc::format!("{}", val);
    // Collect every failing facet rather than stopping at the first mismatch so callers
    // receive complete validation diagnostics.
    for detail in facets.validate_value_all(val) {
        let msg = match byte_pos {
            Some(bp) => alloc::format!(
                "Validation Error: element '{}' {} (Value '{}' of element '{}' is not valid) (at byte {})",
                qname, detail, val_disp, qname, bp
            ),
            None => alloc::format!(
                "Validation Error: element '{}' {} (Value '{}' of element '{}' is not valid)",
                qname, detail, val_disp, qname
            ),
        };
        if crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_err() {
            dropped = dropped.saturating_add(1);
        }
    }
    dropped
}

/// Shared `xs:element/@fixed` validation diagnostic formatter used by both SIR and HIR.
///
/// Compares `val` against `fixed_opt` using case-sensitive logical equality
/// (`dfdl_values_logically_equal` with `ignore_case = false`) governed by `st`, and
/// appends a `DFDLErrorKind::Validation` diagnostic into `out` on mismatch.
///
/// # Arguments
///
/// - `qname`: Formatted element qualified name for error messages.
/// - `fixed_opt`: Lowered `xs:element/@fixed` canonical value, or `None` if unconstrained.
/// - `val`: Parsed or unparsed logical `DfdlValue` to validate.
/// - `st`: Element's `DfdlSimpleType` controlling typed logical equality (e.g., decimal canonicalization, NaN equality).
/// - `byte_pos`: Optional 0-based physical stream byte offset appended when available.
/// - `out`: Destination diagnostic buffer receiving the `Validation` error on mismatch.
///
/// # Returns
///
/// `true` if `fixed_opt` is `None`, `val` logically equals the fixed value, or the mismatch
/// diagnostic was pushed to `out`; `false` if a mismatch occurred and `try_push` failed to
/// reserve capacity in `out`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed` value constraint)
pub(crate) fn push_fixed_value_validation_error_with(
    qname: &str,
    fixed_opt: Option<&DfdlValue>,
    val: &DfdlValue,
    st: DfdlSimpleType,
    byte_pos: Option<usize>,
    out: &mut Vec<DFDLError>,
) -> bool {
    // Unconstrained element (`@fixed` not declared) passes immediately.
    let Some(fixed) = fixed_opt else {
        return true;
    };
    // XSD `@fixed` comparison is case-sensitive (`ignore_case = false`) and uses type-aware
    // logical equality (e.g., canonical decimal/float comparison).
    if crate::kernel::shared::coercion::dfdl_values_logically_equal(val, fixed, st, false) {
        return true;
    }
    // Include 0-based byte position when provided by a streaming parser/unparser.
    let msg = match byte_pos {
        Some(bp) => alloc::format!(
            "Validation Error: element '{}' value '{}' does not match fixed value '{}' (at byte {})",
            qname, val, fixed, bp
        ),
        None => alloc::format!(
            "Validation Error: element '{}' value '{}' does not match fixed value '{}'",
            qname, val, fixed
        ),
    };
    // Return `false` only if pushing the diagnostic into `out` failed due to allocation limits.
    crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_ok()
}

/// Precomputed statement presence and point-of-uncertainty classification for a schema term.
///
/// Aggregates all DFDL statements attached to a single term (`dfdl:discriminator`,
/// `dfdl:assert`, `dfdl:setVariable`, `dfdl:newVariableInstance`) along with quick
/// boolean presence flags and pre-compiled pattern regexes / expression IDs.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatementPlan {
    /// `true` if the term declares a `dfdl:discriminator` with `testKind="pattern"`.
    pub has_pattern_discriminator: bool,
    /// `true` if the term declares a `dfdl:discriminator` with `testKind="expression"`.
    pub has_expr_discriminator: bool,
    /// `true` if the term declares one or more `dfdl:assert` statements with `testKind="pattern"`.
    pub has_pattern_asserts: bool,
    /// `true` if the term declares one or more `dfdl:assert` statements with `testKind="expression"`.
    pub has_expr_asserts: bool,
    /// `true` if the term declares one or more `dfdl:setVariable` statements.
    pub has_set_variables: bool,
    /// `true` if the term declares one or more `dfdl:newVariableInstance` statements.
    pub has_new_variable_instances: bool,
    /// Unified expression inventory ID for `dfdl:discriminator` when `testKind="expression"`, populated after term lowering.
    pub discriminator_expr: Option<ExprId>,
    /// Unified expression inventory IDs for `dfdl:assert` statements with `testKind="expression"`, populated after term lowering.
    pub assert_exprs: Vec<ExprId>,
    /// Precomputed `dfdl:setVariable` descriptors with resolved slots and init specs (`None` when empty).
    pub set_vars: Option<Box<[LoweredVarStmt]>>,
    /// Precomputed `dfdl:newVariableInstance` descriptors with resolved slots and init specs (`None` when empty).
    pub nvi_vars: Option<Box<[LoweredVarStmt]>>,
    /// Lowered `dfdl:assert` statement payloads (`None` when empty).
    pub asserts: Option<Box<[LoweredAssert]>>,
    /// Lowered `dfdl:discriminator` payload (`None` when absent).
    pub discriminator: Option<Box<LoweredDiscriminator>>,
}

impl StatementPlan {
    /// Const empty `StatementPlan` returned when a valid schema term declares no statements.
    ///
    /// Shared by `SemanticSchema::statement_plan` when `SemanticTerm::statement_plan_id`
    /// is `None`, avoiding allocating a pool slot for statement-free terms.
    pub const EMPTY: Self = Self {
        has_pattern_discriminator: false,
        has_expr_discriminator: false,
        has_pattern_asserts: false,
        has_expr_asserts: false,
        has_set_variables: false,
        has_new_variable_instances: false,
        discriminator_expr: None,
        assert_exprs: Vec::new(),
        set_vars: None,
        nvi_vars: None,
        asserts: None,
        discriminator: None,
    };

    /// Lowers a `StatementPlan` from a `CompiledTerm`.
    ///
    /// Copies pre-compiled regexes, statement descriptors, and optional 1-based XML source
    /// line numbers from `term.properties`. Variable slots (`LoweredVarStmt::slot`) and
    /// expression handles (`LoweredVarStmt::expr_id`, `discriminator_expr`, `assert_exprs`)
    /// are initialized to `None`/empty and populated in a subsequent `SemanticSchema` pass.
    ///
    /// # Arguments
    ///
    /// - `term`: Compiled schema IR term whose `properties` carry raw statement definitions.
    ///
    /// # Returns
    ///
    /// A `StatementPlan` ready for expression/slot binding and pool deduplication.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation)
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Self {
        let props = &term.properties;
        let has_disc = props.discriminator.is_some();
        // Optional 1-based XML source line numbers are stored in cold `ext` properties and
        // aligned positionally with `set_variables_compiled`.
        let set_var_lines = props
            .ext
            .as_deref()
            .map(|e| e.set_variable_lines.as_slice())
            .unwrap_or(&[]);
        // Lower `dfdl:setVariable` entries into boxed slice only when non-empty; `slot` and
        // `expr_id` are deferred until `SemanticSchema` resolves the variable/expression tables.
        let set_vars = if props.set_variables_compiled.is_empty() {
            None
        } else {
            Some(
                props
                    .set_variables_compiled
                    .iter()
                    .enumerate()
                    .map(|(idx, (qn, ast_opt, raw))| LoweredVarStmt {
                        var_name: qn.clone(),
                        slot: None,
                        expr_id: None,
                        // Retain raw literal only when no expression AST was parsed.
                        literal_value: ast_opt.is_none().then(|| raw.clone()),
                        source_line: set_var_lines.get(idx).copied().flatten(),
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
        // optional (`raw_opt`), so both `expr_id` and `literal_value` may be `None`.
        let nvi_vars = if props.new_variable_instances_compiled.is_empty() {
            None
        } else {
            Some(
                props
                    .new_variable_instances_compiled
                    .iter()
                    .enumerate()
                    .map(|(idx, (qn, ast_opt, raw_opt))| LoweredVarStmt {
                        var_name: qn.clone(),
                        slot: None,
                        expr_id: None,
                        literal_value: if ast_opt.is_none() {
                            raw_opt.clone()
                        } else {
                            None
                        },
                        source_line: nvi_lines.get(idx).copied().flatten(),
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
            // Expression IDs are bound after term lowering when the expression inventory is built.
            discriminator_expr: None,
            assert_exprs: Vec::new(),
            set_vars,
            nvi_vars,
            asserts,
            discriminator,
        }
    }

    /// Returns `true` when the term carries any `testKind="pattern"` discriminator or assert.
    ///
    /// Pattern statements inspect the raw bitstream before the element/group body is parsed.
    ///
    /// # Returns
    ///
    /// `true` if `has_pattern_discriminator` or `has_pattern_asserts` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)
    #[inline]
    #[must_use]
    pub const fn has_pattern_statements(&self) -> bool {
        self.has_pattern_discriminator || self.has_pattern_asserts
    }

    /// Returns `true` when any discriminator on the term can resolve an enclosing point of uncertainty (PoU).
    ///
    /// # Returns
    ///
    /// `true` if `has_pattern_discriminator` or `has_expr_discriminator` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
    #[inline]
    #[must_use]
    pub const fn affects_pou_commitment(&self) -> bool {
        self.has_pattern_discriminator || self.has_expr_discriminator
    }

    /// Returns `true` when the term carries any DFDL statement (discriminator, assert, `setVariable`, or NVI).
    ///
    /// Used during `SemanticSchema` lowering to decide whether to allocate/deduplicate a
    /// `StatementPlan` pool entry or leave `statement_plan_id` as `None`.
    ///
    /// # Returns
    ///
    /// `true` if any statement presence flag is set; `false` when equivalent to `StatementPlan::EMPTY`.
    #[inline]
    #[must_use]
    pub const fn has_any(&self) -> bool {
        self.has_pattern_discriminator
            || self.has_expr_discriminator
            || self.has_pattern_asserts
            || self.has_expr_asserts
            || self.has_set_variables
            || self.has_new_variable_instances
    }
}
