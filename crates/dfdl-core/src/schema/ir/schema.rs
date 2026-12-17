//! Compiled executable schema graph structures (`CompiledSchema`, `CompiledTerm`, etc.).
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131).

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::schema::common::NodeId;
use super::properties::ResolvedProperties;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::types::QName;

/// Compiled schema type definition (Simple or Complex).
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledType {
    /// Simple type with primitive DFDL scalar type.
    Simple(DfdlSimpleType),
    /// Complex container type referencing a child sequence or choice `NodeId`.
    Complex(NodeId),
}

/// Compiled Element Information Item declaration in IR graph.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledElement {
    /// Qualified name of the element.
    pub name: QName,
    /// Compiled type definition.
    pub type_ir: CompiledType,
    /// Minimum allowed occurrences (minOccurs).
    pub min_occurs: usize,
    /// Maximum allowed occurrences (maxOccurs, None = unbounded).
    pub max_occurs: Option<usize>,
    /// Whether element supports nillable state.
    pub is_nillable: bool,
    /// Optional element default value.
    pub default_value: Option<DfdlValue>,
}

/// Compiled sequence group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSequence {
    /// Ordered list of member term `NodeId` references.
    pub members: Vec<NodeId>,
}

/// Compiled choice group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledChoice {
    /// List of alternative branch term `NodeId` references.
    pub branches: Vec<NodeId>,
}

/// Executable schema term kind.
#[derive(Debug, Clone, PartialEq)]
pub enum TermKind {
    /// Element term.
    Element(CompiledElement),
    /// Sequence group term.
    Sequence(CompiledSequence),
    /// Choice group term.
    Choice(CompiledChoice),
    /// Group reference term.
    GroupRef(NodeId),
}

/// Executable schema term combining identifier, QName, term kind, and interned resolved properties.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTerm {
    /// Unique internal node identifier.
    pub id: NodeId,
    /// Qualified name of the term.
    pub name: QName,
    /// Specific term kind (Element, Sequence, Choice, GroupRef).
    pub kind: TermKind,
    /// Interned DFDL property set shared across identical property configurations.
    pub properties: Arc<ResolvedProperties>,
}

/// Immutable, fully validated High-Level IR (HIR) compiled DFDL schema.
///
/// Represents the resolved XSD/DFDL graph (terms, types, resolved properties, tunables, and
/// compilation warnings) prior to Semantic IR (SIR) lowering via
/// [`SemanticLowerer`](crate::schema::semantic::SemanticLowerer).
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledSchema {
    /// Root entry element `NodeId`.
    root_element_id: NodeId,
    /// Immutable graph arena storing compiled terms by `NodeId`.
    terms: Vec<CompiledTerm>,
    /// Table of DFDL variables defined in schema (§7).
    variable_map: crate::expr::variables::VariableMap,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable. Defaults to `false`, i.e. 1-bit
    /// signed binary integers are allowed (they behave as unsigned); when `true` they are an error.
    disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable: upper bound on array occurrences parsed; `None` means unlimited.
    max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for xs:hexBinary values.
    max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable: maximum allowed byte length for leadingSkip and trailingSkip.
    max_skip_length_in_bytes: usize,
    /// Inverse of the `allowExpressionResultCoercion` tunable. Defaults to `false`, i.e.
    /// expression result automatic coercion is allowed.
    disallow_expression_result_coercion: bool,
    /// Schema Definition Warnings accumulated during HIR construction.
    warnings: Vec<alloc::string::String>,
    /// Optional source file or model identifier associated with this compiled schema.
    source_name: Option<alloc::string::String>,
}

/// Configuration arguments used internally by [`SchemaBuilder`](crate::schema::builder::SchemaBuilder)
/// when finalizing an immutable [`CompiledSchema`].
pub(crate) struct CompiledSchemaParts {
    pub root_element_id: NodeId,
    pub terms: Vec<CompiledTerm>,
    pub variable_map: crate::expr::variables::VariableMap,
    pub disallow_signed_integer_length_1bit: bool,
    pub max_occurs_bounds: Option<usize>,
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    pub max_hex_binary_length_in_bytes: Option<usize>,
    pub max_skip_length_in_bytes: usize,
    pub disallow_expression_result_coercion: bool,
    pub warnings: Vec<alloc::string::String>,
    pub source_name: Option<alloc::string::String>,
}

impl CompiledSchema {
    /// Validates HIR structural parts and constructs an immutable HIR [`CompiledSchema`] without
    /// eagerly lowering Semantic IR.
    pub(crate) fn try_from_builder_parts(
        parts: CompiledSchemaParts,
    ) -> crate::error::DFDLResult<Self> {
        crate::schema::builder::validate_hir_structural_parts(&parts)?;
        Ok(Self {
            root_element_id: parts.root_element_id,
            terms: parts.terms,
            variable_map: parts.variable_map,
            disallow_signed_integer_length_1bit: parts.disallow_signed_integer_length_1bit,
            max_occurs_bounds: parts.max_occurs_bounds,
            unqualified_path_step_policy: parts.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: parts.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: parts.max_skip_length_in_bytes,
            disallow_expression_result_coercion: parts.disallow_expression_result_coercion,
            warnings: parts.warnings,
            source_name: parts.source_name,
        })
    }

    /// Consumes this HIR schema into its raw [`CompiledSchemaParts`] for explicit lowering.
    pub(crate) fn into_parts(self) -> CompiledSchemaParts {
        CompiledSchemaParts {
            root_element_id: self.root_element_id,
            terms: self.terms,
            variable_map: self.variable_map,
            disallow_signed_integer_length_1bit: self.disallow_signed_integer_length_1bit,
            max_occurs_bounds: self.max_occurs_bounds,
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            max_skip_length_in_bytes: self.max_skip_length_in_bytes,
            disallow_expression_result_coercion: self.disallow_expression_result_coercion,
            warnings: self.warnings,
            source_name: self.source_name,
        }
    }

    /// Test-only constructor allowing unit tests inside `dfdl-core` to build synthetic HIR schemas
    /// (including intentionally malformed negative fixtures such as dangling root IDs or cyclic refs)
    /// without failing construction.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new_for_test(
        root_element_id: NodeId,
        terms: Vec<CompiledTerm>,
        variable_map: crate::expr::variables::VariableMap,
    ) -> Self {
        Self {
            root_element_id,
            terms,
            variable_map,
            disallow_signed_integer_length_1bit: false,
            max_occurs_bounds: None,
            unqualified_path_step_policy: Default::default(),
            max_hex_binary_length_in_bytes: None,
            max_skip_length_in_bytes: crate::limits::DEFAULT_MAX_SKIP_LENGTH_IN_BYTES,
            disallow_expression_result_coercion: false,
            warnings: Vec::new(),
            source_name: None,
        }
    }

    /// Returns the root entry element [`NodeId`].
    #[inline]
    #[must_use]
    pub const fn root_element_id(&self) -> NodeId {
        self.root_element_id
    }

    /// Returns the immutable slice of all compiled terms in the schema graph arena.
    #[inline]
    #[must_use]
    pub fn terms(&self) -> &[CompiledTerm] {
        &self.terms
    }

    /// Returns the read-only schema-level [`VariableMap`](crate::expr::variables::VariableMap) (§7).
    #[inline]
    #[must_use]
    pub fn variable_map(&self) -> &crate::expr::variables::VariableMap {
        &self.variable_map
    }

    /// Returns Schema Definition Warnings emitted during schema compilation.
    #[inline]
    #[must_use]
    pub fn warnings(&self) -> &[alloc::string::String] {
        &self.warnings
    }

    /// Returns the optional source file or model identifier associated with this schema.
    #[inline]
    #[must_use]
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Returns `true` when 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    #[inline]
    #[must_use]
    pub const fn disallow_signed_integer_length_1bit(&self) -> bool {
        self.disallow_signed_integer_length_1bit
    }

    /// Returns the configured `maxOccursBounds` tunable (`None` means unlimited).
    #[inline]
    #[must_use]
    pub const fn max_occurs_bounds(&self) -> Option<usize> {
        self.max_occurs_bounds
    }

    /// Returns the policy for resolving unqualified path steps in expressions (§18.4).
    #[inline]
    #[must_use]
    pub const fn unqualified_path_step_policy(&self) -> crate::types::UnqualifiedPathStepPolicy {
        self.unqualified_path_step_policy
    }

    /// Returns the configured `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    #[inline]
    #[must_use]
    pub const fn max_hex_binary_length_in_bytes(&self) -> Option<usize> {
        self.max_hex_binary_length_in_bytes
    }

    /// Returns the configured `maxSkipLengthInBytes` tunable.
    #[inline]
    #[must_use]
    pub const fn max_skip_length_in_bytes(&self) -> usize {
        self.max_skip_length_in_bytes
    }

    /// Returns `true` when automatic expression result coercion is disallowed.
    #[inline]
    #[must_use]
    pub const fn disallow_expression_result_coercion(&self) -> bool {
        self.disallow_expression_result_coercion
    }

    /// Consumes this schema and returns it with diagnostic warnings filtered by `keep`.
    ///
    /// Filtering warnings affects only diagnostic metadata and preserves all structural HIR invariants.
    #[must_use]
    pub fn with_filtered_warnings(mut self, mut keep: impl FnMut(&str) -> bool) -> Self {
        self.warnings.retain(|w| keep(w.as_str()));
        self
    }

    /// Consumes the schema and yields its collected compilation warnings.
    #[must_use]
    pub(crate) fn into_warnings(self) -> Vec<alloc::string::String> {
        self.warnings
    }

    /// Resolves a term by `NodeId` from the schema graph arena.
    #[inline]
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        let idx = id.0 as usize;
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the root `CompiledTerm` of the schema graph.
    #[must_use]
    pub fn root_term(&self) -> Option<&CompiledTerm> {
        self.get_term(self.root_element_id)
    }

    /// Finds a compiled element term NodeId by local name.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms
            .iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Finds a compiled element term by traversing an `InfosetPath` from schema root.
    #[must_use]
    pub fn find_term_by_path(&self, path: &crate::types::InfosetPath) -> Option<&CompiledTerm> {
        let steps = path.steps();
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        let mut stack: Vec<&CompiledTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                idx = idx.saturating_add(1);
                continue;
            }

            let curr_term = *stack.last()?;
            let mut match_ids: Vec<NodeId> = Vec::new();
            let mut visited: Vec<NodeId> = Vec::new();
            super::path_match::collect_direct_child_element_ids(
                self.terms(),
                curr_term.id,
                step,
                &[],
                self.unqualified_path_step_policy(),
                true,
                &mut visited,
                &mut match_ids,
            );
            let found_id = match_ids.first().copied()?;
            let found = self.get_term(found_id)?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        stack.last().copied()
    }
}
