//! [`SemanticSchema`] metadata, tunable, term, expression, and suspension accessors.

extern crate alloc;
use alloc::vec::Vec;

use super::term::{DEFAULT_SUSPENSION_PLAN, EMPTY_STATEMENT_PLAN, EMPTY_TERM_EXPR_PLAN};
use super::{
    RuntimeTunables, SemanticSchema, SemanticTerm, SemanticTermKind, DEFAULT_UTF8_ENCODING,
};
use crate::semantic::analysis::{Requirement, TermAnalysis};
use crate::semantic::calendar::{CalendarPlan, CalendarPlanId};
use crate::semantic::choice::ChoicePlan;
use crate::semantic::codec::PhysicalCodecPlan;
use crate::semantic::expr_plan::{CompiledExprEntry, ExprId, SuspensionPlan, TermExprPlan};
use crate::semantic::framing::{EncodingId, FramingPlan};
use crate::semantic::group_ref::ResolvedGroupRef;
use crate::semantic::sequence::{OccurrencePlan, SequencePlan};
use crate::semantic::validation::{CompiledValidationPlan, StatementPlan};
use crate::types::NodeId;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::expr::variables::VariableMap;
use dfdl_types::types::UnqualifiedPathStepPolicy;

impl SemanticSchema {
    /// Attaches schema-level tunables, warnings, and source name during finalization.
    ///
    /// # Arguments
    ///
    /// - `tunables`: Runtime tunables extracted from HIR.
    /// - `warnings`: Diagnostic Schema Definition Warnings accumulated during compilation.
    /// - `source_name`: Optional source file or model identifier for error formatting.
    #[doc(hidden)]
    pub fn set_schema_metadata(
        &mut self,
        tunables: RuntimeTunables,
        warnings: Vec<alloc::string::String>,
        source_name: Option<alloc::string::String>,
    ) {
        self.tunables = tunables;
        self.warnings = warnings;
        self.source_name = source_name;
    }

    /// Returns the root entry element [`NodeId`].
    ///
    /// Every parse or unparse execution begins at this global element slot inside `self.terms`.
    ///
    /// # Returns
    ///
    /// `NodeId` of the global root element declared as the schema's entry point.
    #[inline]
    #[must_use]
    pub const fn root_element_id(&self) -> NodeId {
        self.root_element_id
    }

    /// Returns the root [`SemanticTerm`] of the schema graph.
    ///
    /// Resolves `self.root_element_id` through `self.semantic_term`, returning `None` only on
    /// default-constructed or corrupted test schemas.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` for `self.root_element_id`, or `None` if unpopulated (e.g. default
    /// empty schema).
    #[inline]
    #[must_use]
    pub fn root_term(&self) -> Option<&SemanticTerm> {
        self.semantic_term(self.root_element_id)
    }

    /// Iterates over every lowered [`SemanticTerm`] present in this schema.
    ///
    /// Skips sparse `None` slots while preserving `NodeId` slot order, allowing linear sweeps
    /// without checking `Option::is_some` at call sites.
    ///
    /// # Returns
    ///
    /// Iterator yielding shared `&SemanticTerm` references in ascending `NodeId` order.
    #[inline]
    pub fn terms_iter(&self) -> impl Iterator<Item = &SemanticTerm> {
        self.terms.iter().filter_map(Option::as_ref)
    }

    /// Returns the number of populated [`SemanticTerm`] slots in this schema.
    ///
    /// Useful for diagnostics, schema size assertions, and invariant test checks where sparse
    /// tombstones should not count as active terms.
    ///
    /// # Returns
    ///
    /// Count of `Some(SemanticTerm)` entries (excluding sparse `None` slots).
    #[inline]
    #[must_use]
    pub fn term_count(&self) -> usize {
        self.terms.iter().filter(|t| t.is_some()).count()
    }

    /// Returns the immutable, `Send + Sync` schema-level [`VariableDefinitions`](dfdl_core::expr::variables::VariableDefinitions) (§7.7, `AUD-H01`).
    ///
    /// # Returns
    ///
    /// Immutable template variable definitions instantiated by runtime engines only when
    /// `has_runtime_variables()` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    #[inline]
    #[must_use]
    pub const fn variable_definitions(&self) -> &dfdl_core::expr::variables::VariableDefinitions {
        &self.variable_defs
    }

    /// Instantiates a fresh per-invocation mutable [`VariableMap`] from [`Self::variable_definitions`].
    #[inline]
    #[must_use]
    pub fn instantiate_variable_map(&self) -> VariableMap {
        self.variable_defs.instantiate()
    }

    /// Returns `true` when the schema declares user variables, variable statements, layers,
    /// or expressions referencing `$var`, requiring an engine-local mutable `VariableMap`.
    ///
    /// # Returns
    ///
    /// `false` when engines can safely skip instantiating a per-run `VariableMap`.
    #[inline]
    #[must_use]
    pub const fn has_runtime_variables(&self) -> bool {
        self.has_runtime_variables
    }

    /// Returns global runtime tunables carried on this schema.
    ///
    /// # Returns
    ///
    /// Copy of `RuntimeTunables` governing limits, coercion, and path resolution.
    #[inline]
    #[must_use]
    pub const fn tunables(&self) -> RuntimeTunables {
        self.tunables
    }

    /// Test-only helper copying runtime tunables onto a synthetic lowered test schema.
    ///
    /// # Arguments
    ///
    /// - `tunables`: Replacement `RuntimeTunables` applied to `self`.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[inline]
    pub fn set_tunables_for_test(&mut self, tunables: RuntimeTunables) {
        self.tunables = tunables;
    }

    /// Returns `true` when 1-bit signed binary integers are disallowed (`allowSignedIntegerLength1Bit=false`).
    ///
    /// # Returns
    ///
    /// `true` to reject 1-bit signed binary integers; `false` to allow them.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Integer Properties)
    #[inline]
    #[must_use]
    pub const fn disallow_signed_integer_length_1bit(&self) -> bool {
        self.tunables.disallow_signed_integer_length_1bit
    }

    /// Returns the configured `maxOccursBounds` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// Optional upper bound on parsed array occurrences.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    #[must_use]
    pub const fn max_occurs_bounds(&self) -> Option<usize> {
        self.tunables.max_occurs_bounds
    }

    /// Returns the policy for resolving unqualified path steps in expressions (§18.4).
    ///
    /// # Returns
    ///
    /// Configured `UnqualifiedPathStepPolicy` (`NoNamespace` or `DefaultNamespace`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
    #[inline]
    #[must_use]
    pub const fn unqualified_path_step_policy(&self) -> UnqualifiedPathStepPolicy {
        self.tunables.unqualified_path_step_policy
    }

    /// Returns the configured `maxHexBinaryLengthInBytes` tunable (`None` means unlimited).
    ///
    /// # Returns
    ///
    /// Optional maximum byte length allowed when decoding `xs:hexBinary` elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
    #[inline]
    #[must_use]
    pub const fn max_hex_binary_length_in_bytes(&self) -> Option<usize> {
        self.tunables.max_hex_binary_length_in_bytes
    }

    /// Returns the configured `maxSkipLengthInBytes` tunable.
    ///
    /// # Returns
    ///
    /// Maximum byte length permitted for `dfdl:leadingSkip` and `dfdl:trailingSkip`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skip Regions)
    #[inline]
    #[must_use]
    pub const fn max_skip_length_in_bytes(&self) -> usize {
        self.tunables.max_skip_length_in_bytes
    }

    /// Returns `true` when automatic expression result coercion is disallowed.
    ///
    /// # Returns
    ///
    /// `true` to enforce strict XPath expression result types; `false` to allow coercion.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Language & Conversions)
    #[inline]
    #[must_use]
    pub const fn disallow_expression_result_coercion(&self) -> bool {
        self.tunables.disallow_expression_result_coercion
    }

    /// Returns `true` when parsed `xs:dateTime` values truncate sub-millisecond digits.
    #[inline]
    #[must_use]
    pub const fn truncate_datetime_to_millis(&self) -> bool {
        self.tunables.truncate_datetime_to_millis
    }

    /// Returns `true` when proprietary `dfdlx:*` / `daf:*` extensions are disallowed at runtime (`AUD-H05`).
    #[inline]
    #[must_use]
    pub const fn disallow_extensions(&self) -> bool {
        self.tunables.disallow_extensions
    }

    /// Returns `true` when `inputValueCalc` and `dfdl:assert` missing-node / OOB infoset errors
    /// are promoted to RSDE (`R2-M04`, `AUD-B05`).
    #[inline]
    #[must_use]
    pub const fn compat_ivc_infoset_rsde(&self) -> bool {
        self.tunables.compat_ivc_infoset_rsde
    }

    /// Returns Schema Definition Warnings emitted during schema compilation.
    ///
    /// # Returns
    ///
    /// Slice of non-fatal warning diagnostic strings.
    #[inline]
    #[must_use]
    pub fn warnings(&self) -> &[alloc::string::String] {
        &self.warnings
    }

    /// Appends a non-fatal Schema Definition Warning emitted during compilation or validation.
    ///
    /// # Arguments
    ///
    /// - `warning`: Diagnostic warning message to record on this schema.
    #[doc(hidden)]
    #[inline]
    pub fn push_warning(&mut self, warning: alloc::string::String) {
        self.warnings.push(warning);
    }

    /// Consumes this schema and returns its accumulated Schema Definition Warnings.
    ///
    /// # Returns
    ///
    /// Owned vector of warning strings collected during lowering and path validation.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub fn into_warnings(self) -> Vec<alloc::string::String> {
        self.warnings
    }

    /// Returns `self` with compilation warnings filtered by `keep`.
    ///
    /// # Arguments
    ///
    /// - `keep`: Predicate receiving each warning string; warnings returning `false` are removed.
    ///
    /// # Returns
    ///
    /// `self` with only matching warnings retained.
    #[must_use]
    pub fn with_filtered_warnings(mut self, mut keep: impl FnMut(&str) -> bool) -> Self {
        self.warnings.retain(|w| keep(w.as_str()));
        self
    }

    /// Returns the optional source file or model identifier associated with this schema.
    ///
    /// # Returns
    ///
    /// `Some(&str)` when schema metadata recorded a source name; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn source_name(&self) -> Option<&str> {
        self.source_name.as_deref()
    }

    /// Finds a term [`NodeId`] by local name.
    ///
    /// Strips any optional `prefix:` qualifier before matching against each term's `local_name`,
    /// returning the first matching term in slot order.
    ///
    /// # Arguments
    ///
    /// - `name`: Unqualified local name or `prefix:localName` QName string.
    ///
    /// # Returns
    ///
    /// `Some(NodeId)` for the first matching term, or `None` if absent.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        // Strip any namespace prefix so callers may query either `foo` or `tns:foo`.
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms_iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Determines whether `term_id` has physical representation in the data stream (§9.2, §11.3).
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` if the term exists and its `TermAnalysis::has_representation` is `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation)
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_representation)
    }

    /// Returns `true` if `term_id` strictly requires consuming non-empty physical representation.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` when framing skips/delimiters or required descendants consume data stream bits.
    #[inline]
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.requires_representation)
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target term slot `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` when `term_id` is an `inputValueCalc` element or encloses required zero-repr work
    /// (e.g. mandatory IVC children evaluated even at end-of-stream).
    #[inline]
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        self.term_analysis(term_id)
            .is_some_and(|a| a.has_required_zero_repr_work)
    }

    /// Returns the complete [`SemanticTerm`] bundle for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` when `id` is within `self.terms` and populated; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn semantic_term(&self, id: NodeId) -> Option<&SemanticTerm> {
        self.terms.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// Returns the precomputed [`TermAnalysis`] for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TermAnalysis)` carrying representation, bit-length, presence, and effect facts.
    #[inline]
    #[must_use]
    pub fn term_analysis(&self, id: NodeId) -> Option<&TermAnalysis> {
        self.semantic_term(id).map(|t| &t.analysis)
    }

    /// Returns the precomputed [`PhysicalCodecPlan`] for `id` (present for simple elements).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&PhysicalCodecPlan)` when `id` is a `SimpleElement`, or `None` for complex elements
    /// and model groups.
    #[inline]
    #[must_use]
    pub fn codec_plan(&self, id: NodeId) -> Option<&PhysicalCodecPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { codec, .. } => Some(codec),
            _ => None,
        })
    }

    /// Returns the precomputed [`FramingPlan`] for `id`, if present.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&FramingPlan)` describing alignment, skip regions, delimiters, and content boundary.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
    #[inline]
    #[must_use]
    pub fn framing_plan(&self, id: NodeId) -> Option<&FramingPlan> {
        self.semantic_term(id).map(|t| &t.framing)
    }

    /// Returns the precomputed [`ChoicePlan`] for `id`, if `id` is a `Choice`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ChoicePlan)` when `id` lowers to `SemanticTermKind::Choice`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    #[inline]
    #[must_use]
    pub fn choice_plan(&self, id: NodeId) -> Option<&ChoicePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Choice(choice) => Some(choice),
            _ => None,
        })
    }

    /// Returns the precomputed [`ResolvedGroupRef`] for `id`, if `id` is a `GroupRef`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&ResolvedGroupRef)` when `id` lowers to `SemanticTermKind::GroupRef`, or `None`
    /// otherwise.
    #[inline]
    #[must_use]
    pub fn group_ref_plan(&self, id: NodeId) -> Option<&ResolvedGroupRef> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::GroupRef(gref) => Some(gref),
            _ => None,
        })
    }

    /// Returns the precomputed [`OccurrencePlan`] for `id`, if `id` is an `Element`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&OccurrencePlan)` for `SimpleElement` or `ComplexElement`, or `None` for groups.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Occurrence)
    #[inline]
    #[must_use]
    pub fn occurrence_plan(&self, id: NodeId) -> Option<&OccurrencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => Some(occurrence),
            _ => None,
        })
    }

    /// Returns the precomputed [`SequencePlan`] for `id`, if `id` is a `Sequence`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SequencePlan)` when `id` lowers to `SemanticTermKind::Sequence`, or `None`
    /// otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    #[inline]
    #[must_use]
    pub fn sequence_plan(&self, id: NodeId) -> Option<&SequencePlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::Sequence(seq) => Some(seq),
            _ => None,
        })
    }

    /// Returns the precomputed [`CompiledValidationPlan`] for `id`, if `id` is an `Element`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledValidationPlan)` for element terms, or `None` for groups.
    #[inline]
    #[must_use]
    pub fn validation_plan(&self, id: NodeId) -> Option<&CompiledValidationPlan> {
        self.semantic_term(id).and_then(|t| match &t.kind {
            SemanticTermKind::SimpleElement { validation, .. }
            | SemanticTermKind::ComplexElement { validation, .. } => Some(validation),
            _ => None,
        })
    }

    /// Returns the precomputed [`StatementPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&EMPTY_STATEMENT_PLAN` so callers receive a valid reference
    /// whenever `id` itself exists in `self.terms`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&StatementPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn statement_plan(&self, id: NodeId) -> Option<&StatementPlan> {
        self.semantic_term(id)
            .and_then(|t| match t.statement_plan_id {
                Some(pid) => self.statement_plans.get(pid.as_usize()),
                None => Some(&EMPTY_STATEMENT_PLAN),
            })
    }

    /// Returns the precomputed [`TermExprPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&EMPTY_TERM_EXPR_PLAN` so expression-free terms need no
    /// entry in `self.expr_plans`.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&TermExprPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn expr_plan(&self, id: NodeId) -> Option<&TermExprPlan> {
        self.semantic_term(id).and_then(|t| match t.expr_plan_id {
            Some(pid) => self.expr_plans.get(pid.as_usize()),
            None => Some(&EMPTY_TERM_EXPR_PLAN),
        })
    }

    /// Returns the precomputed [`SuspensionPlan`] for `id`, if present.
    ///
    /// Resolves `None` handles to `&DEFAULT_SUSPENSION_PLAN` (`NotRequired` for both suspension
    /// and bit-offset tracking).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&SuspensionPlan)` when `id` exists and its pool handle is valid; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn suspension_plan(&self, id: NodeId) -> Option<&SuspensionPlan> {
        self.semantic_term(id)
            .and_then(|t| match t.suspension_plan_id {
                Some(pid) => self.suspension_plans.get(pid.as_usize()),
                None => Some(&DEFAULT_SUSPENSION_PLAN),
            })
    }

    /// Returns the complete unified [`ExprId`] expression inventory for this schema.
    ///
    /// # Returns
    ///
    /// Dense slice indexed by `ExprId.0`.
    #[inline]
    #[must_use]
    pub fn expr_inventory(&self) -> &[CompiledExprEntry] {
        &self.expr_inventory
    }

    /// Returns the dense slice of per-term [`TermExprPlan`] entries indexed by `NodeId.0`.
    #[inline]
    #[must_use]
    pub fn expr_plans(&self) -> &[TermExprPlan] {
        &self.expr_plans
    }

    /// Looks up a [`CompiledExprEntry`] by [`ExprId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Dense `ExprId` index into `self.expr_inventory`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledExprEntry)` if `id.0` is in bounds, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn expr_entry(&self, id: ExprId) -> Option<&CompiledExprEntry> {
        self.expr_inventory.get(id.0 as usize)
    }

    /// Looks up the [`CompiledExprEntry`] owned by `term_id` matching `origin`, using O(1)
    /// direct [`ExprId`] handles on [`TermExprPlan`] whenever indexed.
    ///
    /// Falls back to scanning `ep.expr_ids` for multi-instance origins (such as individual
    /// `Assert(idx)`, `SetVariable(idx)`, or `NewVariableInstance(idx)` entries).
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag (`InputValueCalc`, `Length`, `Assert(i)`, etc.).
    ///
    /// # Returns
    ///
    /// `Some(&CompiledExprEntry)` for the matching expression, or `None` if not declared.
    #[inline]
    #[must_use]
    pub fn term_expr_entry(
        &self,
        term_id: NodeId,
        origin: crate::semantic::expr_plan::ExprOrigin,
    ) -> Option<&CompiledExprEntry> {
        let ep = self.expr_plan(term_id)?;
        // Use O(1) direct handle lookup when `TermExprPlan` caches a dedicated slot for `origin`.
        if let Some(direct) = ep.direct_expr_id(origin) {
            return direct.and_then(|eid| self.expr_entry(eid));
        }
        // Fallback linear scan over the term's expression IDs for non-direct origins.
        ep.expr_ids
            .iter()
            .filter_map(|&eid| self.expr_entry(eid))
            .find(|entry| entry.origin == origin)
    }

    /// Looks up the pre-parsed [`ExprAst`](dfdl_core::expr::ExprAst) owned by `term_id` matching `origin`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning term `NodeId`.
    /// - `origin`: Expression origin tag.
    ///
    /// # Returns
    ///
    /// `Some(&ExprAst)` if an entry exists and parsed cleanly; `None` if absent or unparsed.
    #[inline]
    #[must_use]
    pub fn term_expr_ast(
        &self,
        term_id: NodeId,
        origin: crate::semantic::expr_plan::ExprOrigin,
    ) -> Option<&dfdl_core::expr::ExprAst> {
        self.term_expr_entry(term_id, origin)?.ast.as_ref()
    }

    /// Resolves the lowered expression entry for `(term_id, origin)`, surfacing any deferred
    /// lowering-time [`DeferredExprError`](crate::semantic::DeferredExprError) as a `DFDLError` (`SIR-01`).
    ///
    /// # Returns
    ///
    /// - `Ok(Some(entry))` when a compiled AST exists on the entry.
    /// - `Ok(None)` when absent or when the entry represents a static literal (no AST, no error).
    /// - `Err(err)` when lowering recorded a deferred SDE for this expression binding.
    #[inline]
    pub fn resolve_term_expr(
        &self,
        term_id: NodeId,
        origin: crate::semantic::expr_plan::ExprOrigin,
    ) -> dfdl_types::error::DFDLResult<Option<&CompiledExprEntry>> {
        let Some(entry) = self.term_expr_entry(term_id, origin) else {
            return Ok(None);
        };
        if let Some(ref err) = entry.deferred_error {
            return Err(err.to_dfdl_error());
        }
        if entry.ast.is_some() {
            Ok(Some(entry))
        } else {
            Ok(None)
        }
    }

    /// Returns any deferred lowering-time error attached to `(term_id, origin)` without
    /// converting it into a `DFDLError` (used for statement `@message` formatting).
    #[inline]
    #[must_use]
    pub fn term_expr_deferred_error(
        &self,
        term_id: NodeId,
        origin: crate::semantic::expr_plan::ExprOrigin,
    ) -> Option<&crate::semantic::DeferredExprError> {
        self.term_expr_entry(term_id, origin)?
            .deferred_error
            .as_deref()
    }

    /// Returns the conservative 3-state suspension [`Requirement`] for `id`.
    ///
    /// Defaults to `Requirement::Unknown` if `id` is missing so callers never skip suspension
    /// tracking erroneously.
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
    #[inline]
    #[must_use]
    pub fn term_suspension_requirement(&self, id: NodeId) -> Requirement {
        self.suspension_plan(id)
            .map_or(Requirement::Unknown, |p| p.suspension_req)
    }

    /// Returns the authoritative suspension reachability for `id` (true for `Required` or `Unknown`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `true` whenever unparse suspension tracking must remain active for `id`.
    #[inline]
    #[must_use]
    pub fn term_can_suspend_refined(&self, id: NodeId) -> bool {
        self.term_suspension_requirement(id).is_needed()
    }

    /// Returns `true` when `id` or any descendant depends on the start bit offset for
    /// `dfdl:contentLength` / `dfdl:valueLength` measurement (including `Unknown` uncertainty).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
    #[inline]
    #[must_use]
    pub fn term_content_depends_on_bit_offset(&self, id: NodeId) -> bool {
        self.suspension_plan(id)
            .is_none_or(|p| p.bit_offset_req.is_needed())
    }

    /// Returns the 3-state [`Requirement`] governing whether unparsed start bit offsets must be tracked.
    ///
    /// # Returns
    ///
    /// Schema-wide `Requirement` (`NotRequired`, `Unknown`, or `Required`).
    #[inline]
    #[must_use]
    pub const fn unparsed_start_bits_requirement(&self) -> Requirement {
        self.unparsed_start_bits_req
    }

    /// Returns `true` when unparsed start bit tracking is required or conservatively `Unknown`.
    ///
    /// Only returns `false` when `unparsed_start_bits_req == Requirement::NotRequired` is proven.
    #[inline]
    #[must_use]
    pub const fn needs_unparsed_start_bits(&self) -> bool {
        self.unparsed_start_bits_req.is_needed()
    }

    /// Resolves an interned [`EncodingId`] from this schema's encoding pool.
    ///
    /// Falls back to `&DEFAULT_UTF8_ENCODING` if `id` is out of bounds. Slot `0` is always
    /// pre-populated with UTF-8 so standard UTF-8 schemas pay zero encoding allocation overhead.
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `EncodingId` handle.
    ///
    /// # Returns
    ///
    /// Reference to the interned `EncodingKind`, or `&DEFAULT_UTF8_ENCODING` on out-of-bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Character Encodings)
    #[inline]
    #[must_use]
    pub fn encoding(&self, id: EncodingId) -> &EncodingKind {
        self.encodings
            .get(id.0 as usize)
            .unwrap_or(&DEFAULT_UTF8_ENCODING)
    }

    /// Resolves a pooled [`CalendarPlan`] referenced by [`CalendarPlanId`].
    ///
    /// # Arguments
    ///
    /// - `id`: Interned `CalendarPlanId` handle.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when `id` is in bounds of `self.calendars`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn calendar(&self, id: CalendarPlanId) -> Option<&CalendarPlan> {
        self.calendars.get(usize::from(id.0))
    }

    /// Returns the lowered [`CalendarPlan`] bound to term `id`, if any.
    ///
    /// Performs two O(1) slice lookups (`semantic_term(id)` then `calendars[cal_id]`).
    ///
    /// # Arguments
    ///
    /// - `id`: Target term `NodeId`.
    ///
    /// # Returns
    ///
    /// `Some(&CalendarPlan)` when `id` carries a `calendar_plan_id` handle.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
    #[inline]
    #[must_use]
    pub fn term_calendar(&self, id: NodeId) -> Option<&CalendarPlan> {
        self.semantic_term(id)
            .and_then(|t| t.framing.calendar_plan_id)
            .and_then(|cal_id| self.calendar(cal_id))
    }
}
