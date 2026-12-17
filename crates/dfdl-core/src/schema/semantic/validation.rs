//! Precomputed validation constraint plans (`CompiledValidationPlan`), statement plans
//! (`StatementPlan`), and compact diagnostic descriptors lowered into
//! [`SemanticSchema`](super::lowering::SemanticSchema).
//!
//! Separates logical XSD validation constraints (`fixed`, facets, `stringAsXml`) from
//! normative processing-error representation mappings (`dfdlx:repType`) and statement
//! classification (`discriminator`, `assert`, `setVariable`, `newVariableInstance`) so
//! all backends share one authoritative source of truth.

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

/// Lowered XSD facet, fixed-value, and `dfdlx:repValues` payloads stored on [`CompiledValidationPlan`]
/// only when an element declares constraints (zero heap allocation for unconstrained elements).
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredValidationConstraints {
    /// Element declares XSD `pattern` (including `extra_patterns`).
    pub has_pattern: bool,
    /// Element declares XSD string length facets (`length`, `minLength`, `maxLength`).
    pub has_string_length_facets: bool,
    /// Element declares XSD decimal digit facets (`totalDigits`, `fractionDigits`).
    pub has_digit_facets: bool,
    /// Element declares XSD `xs:union` member restrictions.
    pub has_union_members: bool,
    /// Declared XSD `xs:element/@fixed` logical value.
    pub fixed_value: Option<DfdlValue>,
    /// Boxed XSD simple-type restriction facets and `dfdlx:repValues` mappings lowered when any
    /// facet or `repValues` entry is present.
    pub facets: Option<Box<SimpleTypeFacets>>,
}

impl LoweredValidationConstraints {
    /// Returns `true` if any non-enumeration/non-range complex facet or union restriction is present.
    #[inline]
    #[must_use]
    pub const fn has_unsupported_simple_facets(&self) -> bool {
        self.has_pattern
            || self.has_string_length_facets
            || self.has_digit_facets
            || self.has_union_members
    }

    /// Lowered `(logical, wire)` pairs for `dfdlx:repValues`.
    #[inline]
    #[must_use]
    pub fn rep_values(&self) -> &[(String, String)] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.rep_values.as_slice())
    }

    /// Pre-parsed numeric `(wire_int, logical)` pairs for `dfdlx:repValues`.
    #[inline]
    #[must_use]
    pub fn rep_values_numeric(&self) -> &[(i64, String)] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.rep_values_numeric.as_slice())
    }

    /// Declared XSD `enumeration` lexical values.
    #[inline]
    #[must_use]
    pub fn enumeration(&self) -> &[String] {
        self.facets
            .as_deref()
            .map_or(&[], |f| f.enumeration.as_slice())
    }

    /// Declared XSD `minInclusive` bound.
    #[inline]
    #[must_use]
    pub fn min_inclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.min_inclusive.as_deref())
    }

    /// Declared XSD `maxInclusive` bound.
    #[inline]
    #[must_use]
    pub fn max_inclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.max_inclusive.as_deref())
    }

    /// Declared XSD `minExclusive` bound.
    #[inline]
    #[must_use]
    pub fn min_exclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.min_exclusive.as_deref())
    }

    /// Declared XSD `maxExclusive` bound.
    #[inline]
    #[must_use]
    pub fn max_exclusive(&self) -> Option<&str> {
        self.facets
            .as_deref()
            .and_then(|f| f.max_exclusive.as_deref())
    }
}

/// Precomputed logical XSD validation and representation-mapping summary for a schema element.
#[derive(Debug, Clone, Default, PartialEq)]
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
    /// Lowered constraint values when facets, `fixed`, or `repValues` are declared; `None` otherwise.
    pub constraints: Option<Box<LoweredValidationConstraints>>,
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
        let has_fixed_constraint = is_element && props.fixed_value().is_some();
        let has_facet_constraints = is_element && props.facets.has_facets();
        let has_rep_type_mapping = is_simple_elem
            && (props.rep_type().is_some() || props.rep_simple_type().is_some())
            && !props.facets.rep_values.is_empty();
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
                fixed_value: if is_element {
                    props.fixed_value().cloned()
                } else {
                    None
                },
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
    #[inline]
    #[must_use]
    pub const fn has_any_logical_check(&self) -> bool {
        self.has_fixed_constraint || self.has_facet_constraints || self.string_as_xml
    }

    /// Returns the declared `xs:element/@fixed` canonical value when present.
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&DfdlValue> {
        self.constraints
            .as_deref()
            .and_then(|c| c.fixed_value.as_ref())
    }

    /// Evaluates XSD simple-type restriction facets against `val`.
    #[inline]
    #[must_use]
    pub fn validate_facets(&self, val: &DfdlValue) -> bool {
        if !self.has_facet_constraints {
            return true;
        }
        self.constraints
            .as_deref()
            .and_then(|c| c.facets.as_deref())
            .is_none_or(|f| f.validate_value(val))
    }
}

/// Lowered `dfdl:setVariable` / `dfdl:newVariableInstance` descriptor carrying variable [`QName`],
/// pre-resolved [`VarSlot`], initialization expression handle or literal, and XML source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoweredVarStmt {
    /// Variable qualified name declared on the statement.
    pub var_name: QName,
    /// Pre-resolved variable table slot when statically known.
    pub slot: Option<VarSlot>,
    /// Unified expression inventory handle when initialized by a precompiled expression AST.
    pub expr_id: Option<ExprId>,
    /// Static literal value string when initialized by a constant literal (not an expression).
    pub literal_value: Option<String>,
    /// Optional 1-based XML source line number for diagnostics.
    pub source_line: Option<usize>,
}

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s deduplicated [`StatementPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatementPlanId(pub u16);

impl StatementPlanId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Compact 1-byte inline bitflags tracking statement presence on a [`SemanticTerm`](super::lowering::SemanticTerm)
/// without dereferencing the pooled [`StatementPlan`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StatementFlags(u8);

impl StatementFlags {
    /// No statements declared on this term.
    pub const NONE: Self = Self(0);
    /// Term declares a `dfdl:discriminator` with `testKind="pattern"`.
    pub const HAS_PATTERN_DISCRIMINATOR: Self = Self(1 << 0);
    /// Term declares a `dfdl:discriminator` with `testKind="expression"`.
    pub const HAS_EXPR_DISCRIMINATOR: Self = Self(1 << 1);
    /// Term declares one or more `dfdl:assert` statements with `testKind="pattern"`.
    pub const HAS_PATTERN_ASSERTS: Self = Self(1 << 2);
    /// Term declares one or more `dfdl:assert` statements with `testKind="expression"`.
    pub const HAS_EXPR_ASSERTS: Self = Self(1 << 3);
    /// Term declares one or more `dfdl:setVariable` statements.
    pub const HAS_SET_VARIABLES: Self = Self(1 << 4);
    /// Term declares one or more `dfdl:newVariableInstance` statements.
    pub const HAS_NEW_VARIABLE_INSTANCES: Self = Self(1 << 5);

    /// Extracts [`StatementFlags`] from a [`StatementPlan`].
    #[must_use]
    pub const fn from_plan(plan: &StatementPlan) -> Self {
        let mut bits = 0u8;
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

    /// Returns `true` when the term carries a pattern `discriminator`.
    #[inline]
    #[must_use]
    pub const fn has_pattern_discriminator(self) -> bool {
        (self.0 & Self::HAS_PATTERN_DISCRIMINATOR.0) != 0
    }

    /// Returns `true` when the term carries an expression `discriminator`.
    #[inline]
    #[must_use]
    pub const fn has_expr_discriminator(self) -> bool {
        (self.0 & Self::HAS_EXPR_DISCRIMINATOR.0) != 0
    }

    /// Returns `true` when the term carries any pattern `assert`.
    #[inline]
    #[must_use]
    pub const fn has_pattern_asserts(self) -> bool {
        (self.0 & Self::HAS_PATTERN_ASSERTS.0) != 0
    }

    /// Returns `true` when the term carries any expression `assert`.
    #[inline]
    #[must_use]
    pub const fn has_expr_asserts(self) -> bool {
        (self.0 & Self::HAS_EXPR_ASSERTS.0) != 0
    }

    /// Returns `true` when the term carries any `dfdl:setVariable` statement.
    #[inline]
    #[must_use]
    pub const fn has_set_variables(self) -> bool {
        (self.0 & Self::HAS_SET_VARIABLES.0) != 0
    }

    /// Returns `true` when the term carries any `dfdl:newVariableInstance` statement.
    #[inline]
    #[must_use]
    pub const fn has_new_variable_instances(self) -> bool {
        (self.0 & Self::HAS_NEW_VARIABLE_INSTANCES.0) != 0
    }

    /// Returns `true` when the term carries any `testKind="pattern"` discriminator or assert (§9.5.1).
    #[inline]
    #[must_use]
    pub const fn has_pattern_statements(self) -> bool {
        self.has_pattern_discriminator() || self.has_pattern_asserts()
    }

    /// Returns `true` when any discriminator on the term can resolve an enclosing point of uncertainty.
    #[inline]
    #[must_use]
    pub const fn affects_pou_commitment(self) -> bool {
        self.has_pattern_discriminator() || self.has_expr_discriminator()
    }

    /// Returns `true` when the term carries any DFDL statement (discriminator, assert, `setVariable`, or NVI).
    #[inline]
    #[must_use]
    pub const fn has_any(self) -> bool {
        self.0 != 0
    }
}

/// Lowered `dfdl:assert` descriptor stored on [`StatementPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredAssert {
    /// Kind of test (`Expression` or `Pattern`).
    pub test_kind: TestKind,
    /// Test expression or pattern string.
    pub test_expr: String,
    /// Pre-compiled DFDL regular expression when `test_kind` is `Pattern`.
    pub compiled_regex: Option<DfdlRegex>,
    /// Failure severity (`ProcessingError` or `RecoverableError`).
    pub failure_type: FailureType,
    /// Optional raw failure diagnostic message string.
    pub message: Option<String>,
}

/// Lowered `dfdl:discriminator` descriptor stored on [`StatementPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredDiscriminator {
    /// Test kind (`Expression` or `Pattern`).
    pub test_kind: TestKind,
    /// Raw discriminator expression or pattern string.
    pub raw: String,
    /// Pre-compiled DFDL regular expression when `test_kind` is `Pattern`.
    pub regex: Option<DfdlRegex>,
    /// Optional raw failure diagnostic message string.
    pub message: Option<String>,
}

/// Shared facet/stringAsXml validation diagnostic formatter used by both SIR and HIR.
pub(crate) fn push_facet_validation_errors_with(
    qname: &str,
    string_as_xml: bool,
    facets: Option<&SimpleTypeFacets>,
    val: &DfdlValue,
    byte_pos: Option<usize>,
    out: &mut Vec<DFDLError>,
) -> usize {
    let mut dropped = 0usize;
    if string_as_xml {
        let msg = alloc::format!(
            "Validation Error: Element '{}' is a simple type and cannot contain XML element children (stringAsXml)",
            qname
        );
        if crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_err() {
            dropped = dropped.saturating_add(1);
        }
        return dropped;
    }
    let Some(facets) = facets else {
        return 0;
    };
    let val_disp = alloc::format!("{}", val);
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
pub(crate) fn push_fixed_value_validation_error_with(
    qname: &str,
    fixed_opt: Option<&DfdlValue>,
    val: &DfdlValue,
    st: DfdlSimpleType,
    byte_pos: Option<usize>,
    out: &mut Vec<DFDLError>,
) -> bool {
    let Some(fixed) = fixed_opt else {
        return true;
    };
    if crate::kernel::shared::coercion::dfdl_values_logically_equal(val, fixed, st, false) {
        return true;
    }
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
    crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_ok()
}

/// Precomputed statement presence and point-of-uncertainty classification for a schema term.
#[derive(Debug, Clone, Default, PartialEq)]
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
    /// Unified expression inventory ID for `dfdl:discriminator` when `testKind="expression"`.
    pub discriminator_expr: Option<ExprId>,
    /// Unified expression inventory IDs for `dfdl:assert` statements with `testKind="expression"`.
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
    /// Const empty [`StatementPlan`] returned when a valid schema term declares no statements.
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

    /// Lowers a [`StatementPlan`] from a [`CompiledTerm`].
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Self {
        let props = &term.properties;
        let has_disc = props.discriminator.is_some();
        let set_var_lines = props
            .ext
            .as_deref()
            .map(|e| e.set_variable_lines.as_slice())
            .unwrap_or(&[]);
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
                        literal_value: ast_opt.is_none().then(|| raw.clone()),
                        source_line: set_var_lines.get(idx).copied().flatten(),
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            )
        };
        let nvi_lines = props
            .ext
            .as_deref()
            .map(|e| e.new_variable_instance_lines.as_slice())
            .unwrap_or(&[]);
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
            discriminator_expr: None,
            assert_exprs: Vec::new(),
            set_vars,
            nvi_vars,
            asserts,
            discriminator,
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

    /// Returns `true` when the term carries any DFDL statement (discriminator, assert, `setVariable`, or NVI).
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
