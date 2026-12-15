//! Compiled executable schema graph structures (`CompiledSchema`, `CompiledTerm`, etc.).
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131).

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::enums::{LengthKind, NodeId};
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

/// Immutable, fully validated compiled DFDL schema intermediate representation.
///
/// All fields are encapsulated behind read-only accessors and constructed through
/// [`SchemaBuilder`](crate::schema::builder::SchemaBuilder) so HIR structure and precomputed
/// [`SemanticSchema`](crate::schema::semantic::SemanticSchema) analyses remain consistent by construction.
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
    /// Precomputed Semantic IR (SIR) containing per-term analyses and physical codec plans.
    semantic: crate::schema::semantic::SemanticSchema,
    /// Schema Definition Warnings emitted during schema compilation (not escalated to errors).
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
    /// Validates HIR parts first, lowers [`SemanticSchema`](crate::schema::semantic::SemanticSchema)
    /// under bounded compilation limits, verifies SIR invariants, and constructs [`CompiledSchema`].
    pub(crate) fn try_from_builder_parts(
        parts: CompiledSchemaParts,
    ) -> crate::error::DFDLResult<Self> {
        crate::schema::builder::validate_hir_parts(&parts)?;
        let semantic = crate::schema::semantic::SemanticSchema::try_lower_with_context(
            parts.root_element_id,
            &parts.terms,
            &parts.variable_map,
            parts.unqualified_path_step_policy,
        )?;
        semantic.verify_invariants(&parts.terms)?;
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
            semantic,
            warnings: parts.warnings,
            source_name: parts.source_name,
        })
    }

    /// Test-only constructor allowing unit tests inside `dfdl-core` to build synthetic schemas
    /// (including negative cases such as dangling root IDs) without failing construction.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new_for_test(
        root_element_id: NodeId,
        terms: Vec<CompiledTerm>,
        variable_map: crate::expr::variables::VariableMap,
    ) -> Self {
        let semantic = crate::schema::semantic::SemanticSchema::try_lower_with_context(
            root_element_id,
            &terms,
            &variable_map,
            Default::default(),
        )
        .unwrap_or_default();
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
            semantic,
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

    /// Returns the precomputed Semantic IR ([`SemanticSchema`](crate::schema::semantic::SemanticSchema)).
    #[inline]
    #[must_use]
    pub const fn semantic(&self) -> &crate::schema::semantic::SemanticSchema {
        &self.semantic
    }

    /// Returns the precomputed [`TermAnalysis`](crate::schema::semantic::TermAnalysis) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn term_analysis(&self, id: NodeId) -> Option<&crate::schema::semantic::TermAnalysis> {
        self.semantic.term_analysis(id)
    }

    /// Returns the precomputed [`PhysicalCodecPlan`](crate::schema::semantic::PhysicalCodecPlan) for `id`, if `id` is a simple element.
    #[inline]
    #[must_use]
    pub fn codec_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::PhysicalCodecPlan> {
        self.semantic.codec_plan(id)
    }

    /// Returns the precomputed DFDL §12 [`FramingPlan`](crate::schema::semantic::FramingPlan) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn framing_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::FramingPlan> {
        self.semantic.framing_plan(id)
    }

    /// Returns the precomputed [`ChoicePlan`](crate::schema::semantic::ChoicePlan) for `id`, if `id` is a choice.
    #[inline]
    #[must_use]
    pub fn choice_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::ChoicePlan> {
        self.semantic.choice_plan(id)
    }

    /// Returns the precomputed normalized [`ResolvedGroupRef`](crate::schema::semantic::ResolvedGroupRef) for `id`,
    /// if `id` is a `GroupRef`.
    #[inline]
    #[must_use]
    pub fn group_ref_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::ResolvedGroupRef> {
        self.semantic.group_ref_plan(id)
    }

    /// Returns the precomputed [`OccurrencePlan`](crate::schema::semantic::OccurrencePlan) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn occurrence_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::OccurrencePlan> {
        self.semantic.occurrence_plan(id)
    }

    /// Returns the precomputed [`SequencePlan`](crate::schema::semantic::SequencePlan) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn sequence_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::SequencePlan> {
        self.semantic.sequence_plan(id)
    }

    /// Returns the precomputed [`CompiledValidationPlan`](crate::schema::semantic::CompiledValidationPlan)
    /// for `id`, if present.
    #[inline]
    #[must_use]
    pub fn validation_plan(
        &self,
        id: NodeId,
    ) -> Option<&crate::schema::semantic::CompiledValidationPlan> {
        self.semantic.validation_plan(id)
    }

    /// Returns the precomputed [`StatementPlan`](crate::schema::semantic::StatementPlan)
    /// for `id`, if present.
    #[inline]
    #[must_use]
    pub fn statement_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::StatementPlan> {
        self.semantic.statement_plan(id)
    }

    /// Returns the unified [`ExprId`](crate::schema::semantic::ExprId) expression inventory for this schema.
    #[inline]
    #[must_use]
    pub fn expr_inventory(&self) -> &[crate::schema::semantic::CompiledExprEntry] {
        self.semantic.expr_inventory()
    }

    /// Looks up a compiled expression entry by [`ExprId`](crate::schema::semantic::ExprId).
    #[inline]
    #[must_use]
    pub fn expr_entry(
        &self,
        id: crate::schema::semantic::ExprId,
    ) -> Option<&crate::schema::semantic::CompiledExprEntry> {
        self.semantic.expr_entry(id)
    }

    /// Returns the 3-state [`Requirement`](crate::schema::semantic::Requirement) for unparsed
    /// start-bit tracking.
    #[inline]
    #[must_use]
    pub const fn unparsed_start_bits_requirement(&self) -> crate::schema::semantic::Requirement {
        self.semantic.unparsed_start_bits_requirement()
    }

    /// Returns `true` when the schema requires (or conservatively `Unknown`) tracking unparsed bit positions.
    #[inline]
    #[must_use]
    pub const fn needs_unparsed_start_bits(&self) -> bool {
        self.semantic.needs_unparsed_start_bits()
    }

    /// Verifies Semantic IR completeness invariants against this schema's HIR graph.
    #[inline]
    pub(crate) fn verify_sir_invariants(&self) -> crate::error::DFDLResult<()> {
        self.semantic.verify_invariants(&self.terms)
    }

    /// Consumes this schema and returns it with diagnostic warnings filtered by `keep`.
    ///
    /// Filtering warnings affects only diagnostic metadata and preserves all structural HIR/SIR invariants.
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

    /// Appends a diagnostic warning during compile-time path validation.
    pub(super) fn push_warning(&mut self, msg: alloc::string::String) {
        self.warnings.push(msg);
    }

    /// Returns the conservative 3-state suspension [`Requirement`](crate::schema::semantic::Requirement) for `term_id`.
    #[inline]
    #[must_use]
    pub fn term_suspension_requirement(
        &self,
        term_id: NodeId,
    ) -> crate::schema::semantic::Requirement {
        self.semantic.term_suspension_requirement(term_id)
    }

    /// Returns whether `term_id` (or any nested descendant) may suspend during unparsing (§9.7, §17, §18.6).
    #[inline]
    #[must_use]
    pub fn term_can_suspend(&self, term_id: NodeId) -> bool {
        self.semantic.term_can_suspend_refined(term_id)
    }

    /// Returns the precomputed [`TermExprPlan`](crate::schema::semantic::TermExprPlan) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn expr_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::TermExprPlan> {
        self.semantic.expr_plan(id)
    }

    /// Returns the precomputed [`SuspensionPlan`](crate::schema::semantic::SuspensionPlan) for `id`, if present.
    #[inline]
    #[must_use]
    pub fn suspension_plan(&self, id: NodeId) -> Option<&crate::schema::semantic::SuspensionPlan> {
        self.semantic.suspension_plan(id)
    }

    /// Returns refined dependency-aware suspension reachability for `term_id` (alias of [`Self::term_can_suspend`]).
    #[inline]
    #[must_use]
    pub fn term_can_suspend_refined(&self, term_id: NodeId) -> bool {
        self.term_can_suspend(term_id)
    }

    /// Returns whether `term_id` or its descendants depend on start bit offset for length measurement.
    #[inline]
    #[must_use]
    pub fn term_content_depends_on_bit_offset(&self, term_id: NodeId) -> bool {
        self.semantic.term_content_depends_on_bit_offset(term_id)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for the root element.
    #[inline]
    #[must_use]
    pub fn check_capability(
        &self,
        profile: crate::schema::semantic::BackendProfile,
    ) -> crate::schema::semantic::CapabilityReport {
        crate::schema::semantic::analyze_capability(self, self.root_element_id, profile)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for subtree `root_id`.
    #[inline]
    #[must_use]
    pub fn check_subtree_capability(
        &self,
        root_id: NodeId,
        profile: crate::schema::semantic::BackendProfile,
    ) -> crate::schema::semantic::CapabilityReport {
        crate::schema::semantic::analyze_capability(self, root_id, profile)
    }

    /// Evaluates backend capability compatibility for a single `xs:choice` branch `branch_id`.
    #[inline]
    #[must_use]
    pub fn check_choice_branch_capability(
        &self,
        branch_id: NodeId,
        profile: crate::schema::semantic::BackendProfile,
    ) -> crate::schema::semantic::CapabilityReport {
        crate::schema::semantic::analyze_choice_branch_capability(self, branch_id, profile)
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

    /// Determines whether a term has physical representation in the data stream (§9.2, §11.3).
    ///
    /// An element has representation if:
    /// - It does NOT have `dfdl:inputValueCalc` specified, AND
    /// - Either it has framing (`dfdl:initiator` / `dfdl:terminator`), OR
    /// - It is a simple element, OR
    /// - It is a complex element containing at least one child term that has representation.
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        self.semantic
            .term_analysis(term_id)
            .is_some_and(|a| a.has_representation)
    }

    /// Returns `true` if `term_id` strictly requires reading or consuming non-empty
    /// physical representation from the bitstream (mandatory element, delimiter, or all choice branches).
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_requires_representation_impl(term_id, &mut visited)
    }

    fn term_requires_representation_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let res = 'eval: {
            let term = match self.get_term(term_id) {
                Some(t) => t,
                None => break 'eval false,
            };

            // An inputValueCalc element never consumes data from the bitstream (§11.3).
            if term.properties.input_value_calc_prop.is_some() {
                break 'eval false;
            }

            if term.properties.leading_skip > 0
                || term.properties.trailing_skip > 0
                || term
                    .properties
                    .initiator_str()
                    .is_some_and(|s| !s.is_empty())
                || term
                    .properties
                    .terminator_str()
                    .is_some_and(|s| !s.is_empty())
            {
                break 'eval true;
            }

            match &term.kind {
                TermKind::Element(elem) => match &elem.type_ir {
                    CompiledType::Simple(_) => true,
                    CompiledType::Complex(child_id) => {
                        if matches!(
                            term.properties.length_kind,
                            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
                        ) {
                            true
                        } else {
                            self.term_requires_representation_impl(*child_id, visited)
                        }
                    }
                },
                TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                    // Skip optional element members; only mandatory children require representation.
                    if let Some(m_term) = self.get_term(member_id) {
                        if let TermKind::Element(ref m_el) = m_term.kind {
                            if m_el.min_occurs == 0 {
                                return false;
                            }
                        }
                    }
                    self.term_requires_representation_impl(member_id, visited)
                }),
                TermKind::Choice(choice) => {
                    !choice.branches.is_empty()
                        && choice.branches.iter().all(|&branch_id| {
                            if let Some(b_term) = self.get_term(branch_id) {
                                if let TermKind::Element(ref b_el) = b_term.kind {
                                    if b_el.min_occurs == 0 {
                                        return false;
                                    }
                                }
                            }
                            self.term_requires_representation_impl(branch_id, visited)
                        })
                }
                TermKind::GroupRef(ref_id) => {
                    self.term_requires_representation_impl(*ref_id, visited)
                }
            }
        };

        visited.pop();
        res
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work
    /// (such as a required `dfdl:inputValueCalc` element) that can still fail or succeed at EOF.
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_has_required_zero_repr_work_impl(term_id, &mut visited)
    }

    fn term_has_required_zero_repr_work_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let res = 'eval: {
            let term = match self.get_term(term_id) {
                Some(t) => t,
                None => break 'eval false,
            };

            if term.properties.input_value_calc_prop.is_some() {
                break 'eval true;
            }

            match &term.kind {
                TermKind::Element(elem) => match &elem.type_ir {
                    CompiledType::Simple(_) => false,
                    CompiledType::Complex(child_id) => {
                        self.term_has_required_zero_repr_work_impl(*child_id, visited)
                    }
                },
                TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                    if let Some(m_term) = self.get_term(member_id) {
                        if let TermKind::Element(ref m_el) = m_term.kind {
                            if m_el.min_occurs == 0 {
                                return false;
                            }
                        }
                    }
                    self.term_has_required_zero_repr_work_impl(member_id, visited)
                }),
                TermKind::Choice(choice) => {
                    !choice.branches.is_empty()
                        && choice.branches.iter().all(|&branch_id| {
                            if let Some(b_term) = self.get_term(branch_id) {
                                if let TermKind::Element(ref b_el) = b_term.kind {
                                    if b_el.min_occurs == 0 {
                                        return false;
                                    }
                                }
                            }
                            self.term_has_required_zero_repr_work_impl(branch_id, visited)
                        })
                }
                TermKind::GroupRef(ref_id) => {
                    self.term_has_required_zero_repr_work_impl(*ref_id, visited)
                }
            }
        };

        visited.pop();
        res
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
