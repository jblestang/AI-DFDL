//! HIR-to-SIR schema lowering (`SemanticLowerer`).

pub(crate) mod analysis;
pub mod calendar;
pub(crate) mod choice;
pub(crate) mod codec;
mod deferred_sdes;
pub(crate) mod expr_plan;
pub(crate) mod format;
pub(crate) mod framing;
pub(crate) mod group_ref;
pub(crate) mod sequence;
pub(crate) mod validation;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

use self::expr_plan::LoweredExprPlans;
use crate::ir::{CompiledSchema, CompiledTerm, CompiledType, ResolvedProperties, TermKind};
use alloc::vec;
use alloc::vec::Vec;
use dfdl_core::expr::variables::VariableMap;
use dfdl_sir::semantic::lowering::{
    codec_matches_simple_type, DISALLOWED_CONST_LEN_EFFECTS,
};
use dfdl_sir::semantic::{
    BitLengthBounds, ContentBoundary, DelimiterKind,
    EffectFlags, ExprId,
    FramingPlan, PhysicalCodecPlan, Presence, RuntimeTunables,
    RuntimeValue, SemanticSchema,
    SemanticTermKind, StatementFlags, TermAnalysis, TermExprPlan,
};
use dfdl_sir::types::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, DfdlProp, NodeId, OccursCountKind,
    SequenceKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_SCHEMA_TERMS};
use dfdl_types::UnqualifiedPathStepPolicy;

mod invariants;
mod passes;
mod pool_assembly;
mod promote;
mod sir_validation;
mod term_lowering;
mod wire_bounds;

pub use invariants::verify_invariants;
use term_lowering::{
    boolean_reps_valid_for_bits,
    group_ref_has_cycle,
};
use wire_bounds::{
    compute_complex_element_bounds, compute_simple_bounds_and_constant, min_eq_max_static,
};

/// Controls HIR-to-SIR static optimization passes so differential tests (`S8`) can lower
/// an unoptimized reference SIR and an optimized SIR from the same immutable `CompiledSchema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoweringOptions {
    /// Fold pure constant expressions and immutable static variables into `BoundExprOp::Literal`.
    pub enable_const_folding: bool,
    /// Promote folded `BoundExprOp::Literal` property expressions into static `DfdlProp::Constant`.
    pub enable_property_promotion: bool,
    /// Populate Lot S3 pre-encoded unparse delimiter, pad, and nil byte caches.
    pub enable_static_preencoding: bool,
    /// Populate static specialization hints (`static_outcome`, `static_branch`, pre-validated flags).
    pub enable_static_specialization: bool,
}

impl Default for LoweringOptions {
    fn default() -> Self {
        Self {
            enable_const_folding: true,
            enable_property_promotion: true,
            enable_static_preencoding: true,
            enable_static_specialization: true,
        }
    }
}

impl LoweringOptions {
    /// Returns an unoptimized reference configuration with every optional static pass disabled.
    #[must_use]
    pub const fn reference() -> Self {
        Self {
            enable_const_folding: false,
            enable_property_promotion: false,
            enable_static_preencoding: false,
            enable_static_specialization: false,
        }
    }
}

/// Lowers a slice of HIR [`CompiledTerm`]s into a [`SemanticSchema`].
pub fn lower_schema_from_terms(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<SemanticSchema> {
    try_lower_with_context(
        root_element_id,
        terms,
        variable_map,
        unqualified_path_step_policy,
    )
}

/// Test-only helper lowering a slice of compiled IR terms with an empty variable map
/// and default root element `NodeId(0)`.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms representing the schema graph.
///
/// # Returns
///
/// Lowered `SemanticSchema` rooted at `NodeId(0)`. Panics if lowering fails.
#[cfg(test)]
#[must_use]
#[allow(clippy::unwrap_used)]
pub fn lower_terms(terms: &[CompiledTerm]) -> SemanticSchema {
    lower_with_context(NodeId(0), terms, &VariableMap::new())
}

/// Test-only helper lowering compiled IR terms with root and [`VariableMap`] context.
///
/// Uses `UnqualifiedPathStepPolicy::NoNamespace`. Panics if `try_lower_with_context` returns
/// an error.
///
/// # Arguments
///
/// - `root_element_id`: Entry-point root element `NodeId`.
/// - `terms`: Slice of compiled HIR terms.
/// - `variable_map`: Initial schema-level variable declarations.
#[cfg(test)]
#[must_use]
#[allow(clippy::unwrap_used)]
pub fn lower_with_context(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
) -> SemanticSchema {
    try_lower_with_context(
        root_element_id,
        terms,
        variable_map,
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap()
}

/// Fallible, bounded Semantic-IR lowering pass converting compiled IR terms into [`SemanticSchema`].
///
/// Executes the full multi-phase HIR-to-SIR compilation pipeline: slot allocation, HIR
/// consistency checks, local plan extraction, group-reference chain resolution, empty/skippable
/// reachability, recursive `TermAnalysis` synthesis, expression/suspension plan lowering,
/// choice/calendar/sequence lowering, pool deduplication, and global capability summarization.
///
/// # Arguments
///
/// - `root_element_id`: Entry-point root element `NodeId`.
/// - `terms`: Slice of compiled HIR `CompiledTerm` nodes.
/// - `variable_map`: Schema-level `VariableMap` containing initial variable bindings.
/// - `unqualified_path_step_policy`: Path resolution policy for unqualified steps (§18.4).
///
/// # Returns
///
/// A populated `SemanticSchema` with all pools, `SemanticTerm` slots, expression inventory,
/// and capability bitflags ready for verification and runtime execution.
///
/// # Errors
///
/// - `DFDLErrorKind::ImplementationLimit`: If term count, `NodeId` slot span, traversal
///   depth, or any `u16`/`u32` pool index exceeds implementation limits (§24).
/// - `DFDLErrorKind::InternalInvariant`: If HIR has conflicting `length`/`length_prop` or a
///   lowering phase fails to populate an expected term slot.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Implementation-Defined Limits)
pub fn try_lower_with_context(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<SemanticSchema> {
    try_lower_with_options(
        root_element_id,
        terms,
        variable_map,
        unqualified_path_step_policy,
        LoweringOptions::default(),
    )
}

/// Lowers compiled HIR terms into [`SemanticSchema`] with explicit [`LoweringOptions`] (`S8`).
pub fn try_lower_with_options(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
    opts: LoweringOptions,
) -> DFDLResult<SemanticSchema> {
    // Compute dense `NodeId`-indexed table capacity so every term occupies slot `term.id.0`.
    let max_id = terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
    let slot_len = if terms.is_empty() {
        0
    } else {
        max_id.saturating_add(1)
    };
    // Reject oversized schemas or sparse `NodeId` tables before allocating per-slot vectors.
    if terms.len() > MAX_COMPILE_SCHEMA_TERMS || slot_len > MAX_COMPILE_SCHEMA_TERMS {
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::SchemaBytes,
                "Implementation Limit Exceeded: compiled schema term count exceeded MAX_COMPILE_SCHEMA_TERMS",
            ));
    }

    // Phase 1: Validate HIR length consistency and preallocate per-slot temporary tables.
    // `codecs` only gets populated for simple elements; complex elements and groups remain `None`.
    let codecs: Vec<Option<PhysicalCodecPlan>> = vec![None; slot_len];
    for term in terms {
        // Ensure HIR's cached constant `length` agrees with `DfdlProp::Constant` when both exist.
        // Divergent values indicate a broken HIR compiler invariant before lowering starts.
        if let (Some(len), Some(DfdlProp::Constant(prop_len))) =
            (term.properties.length, term.properties.length_prop.as_ref())
        {
            if len != *prop_len {
                return Err(DFDLError::internal_invariant_static(
                    "Internal HIR invariant error: conflicting constant length and length_prop",
                ));
            }
        }
    }
    // Phase 1B: Lower all DFDL expressions, path bindings, and suspension reachability plans
    // before Phase 2 so codecs and statements receive concrete `ExprId` and `VarSlot` handles
    // in a single pass without placeholder backpatching.
    let LoweredExprPlans {
        expr_plans,
        suspensions,
        expr_inventory,
        unparsed_start_bits_req,
    } = expr_plan::lower_expr_and_suspension_plans_with_options(&expr_plan::ExprPlanLowerCtx {
        root_element_id,
        terms,
        variable_map,
        unqualified_path_step_policy,
        slot_len,
        enable_const_folding: opts.enable_const_folding,
    })?;

    // Phase 1C (Lot S1): Promote constant-folded `BoundExprOp::Literal` property expressions
    // into static `DfdlProp::Constant` entries on a sparse clone, keeping `orig_terms` intact
    // for `dfdl:property()` introspection.
    let orig_terms = terms;
    let promoted = if opts.enable_property_promotion {
        promote::promote_folded_terms(orig_terms, &expr_plans, &expr_inventory, slot_len)
    } else {
        promote::PromotedTerms {
            terms: None,
            promoted_keys: vec![dfdl_sir::semantic::DynamicPropMask::EMPTY; slot_len],
        }
    };
    let terms: &[CompiledTerm] = promoted.terms.as_deref().unwrap_or(orig_terms);

    // Phases 2–9: Extract term-local plans, resolve group refs, compute memoized analyses,
    // and lower choices, calendars, occurrences, and sequences.
    let scratch = passes::run_lowering_passes(
        terms,
        slot_len,
        &expr_plans,
        &expr_inventory,
        &suspensions,
        codecs,
        opts,
    )?;

    // Phase 10: Intern deduplicated pools, precompile delimiters, compute capabilities, and build
    // the immutable `SemanticSchema`.
    pool_assembly::assemble_semantic_schema(pool_assembly::PoolAssemblyInput {
        root_element_id,
        orig_terms,
        terms,
        slot_len,
        variable_map,
        unqualified_path_step_policy,
        expr_plans,
        suspensions,
        expr_inventory,
        unparsed_start_bits_req,
        promoted_keys: &promoted.promoted_keys,
        opts,
        scratch,
    })
}

/// Extracts [`RuntimeTunables`] from an HIR [`CompiledSchema`].
///
/// Copies every runtime-relevant tunable flag onto `SemanticSchema` so downstream engines
/// never depend on `CompiledSchema` after lowering completes.
///
/// # Arguments
///
/// - `hir`: Source compiled HIR schema.
///
/// # Returns
///
/// Snapshot of all global tunables copied onto `SemanticSchema`.
#[inline]
fn tunables_from_hir(hir: &CompiledSchema) -> RuntimeTunables {
    hir.tunables()
}

/// Explicit HIR-to-SIR lowering driver converting an HIR [`CompiledSchema`] into a standalone
/// [`SemanticSchema`].
pub struct SemanticLowerer;

impl SemanticLowerer {
    /// Consumes an HIR `CompiledSchema`, lowers all SIR plans, verifies SIR invariants and
    /// SIR-level semantic rules, transfers metadata/warnings, and returns [`SemanticSchema`].
    ///
    /// # Arguments
    ///
    /// - `hir`: Compiled HIR schema consumed after lowering so metadata (`warnings`,
    ///   `source_name`) can be moved without cloning.
    ///
    /// # Returns
    ///
    /// Verified standalone `SemanticSchema`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if lowering limits are exceeded, internal invariants fail, or
    /// `validate_sir_semantic_parts` detects a schema definition error.
    pub fn lower(hir: CompiledSchema) -> DFDLResult<SemanticSchema> {
        // Step 1: Run bounded multi-phase HIR-to-SIR lowering.
        let mut semantic = try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )?;
        // Step 2: Verify self-invariants in all builds (`AUD-M13`), and full HIR-to-SIR
        // correspondence in debug/test builds, followed by SIR-level semantic validation.
        semantic.verify_self_invariants()?;
        #[cfg(any(debug_assertions, test))]
        verify_invariants(&semantic, hir.terms())?;
        sir_validation::validate_sir_semantic_parts(&hir, &semantic)?;
        // Step 3: Extract tunables before consuming `hir` into parts for zero-copy warning transfer.
        let tunables = tunables_from_hir(&hir);
        let parts = hir.into_parts();
        semantic.set_schema_metadata(tunables, parts.warnings, parts.source_name);
        Ok(semantic)
    }

    /// Borrows an HIR `CompiledSchema`, lowers all SIR plans, verifies SIR invariants and
    /// SIR-level semantic rules, and returns a standalone [`SemanticSchema`].
    ///
    /// # Arguments
    ///
    /// - `hir`: Shared reference to a compiled HIR schema (retained intact for the caller).
    ///
    /// # Returns
    ///
    /// Verified standalone `SemanticSchema` with cloned `warnings` and `source_name`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if lowering limits, SIR invariants, or SIR semantic validation fail.
    pub fn lower_ref(hir: &CompiledSchema) -> DFDLResult<SemanticSchema> {
        Self::lower_ref_with_options(hir, LoweringOptions::default())
    }

    /// Borrows an HIR `CompiledSchema` and lowers it with explicit [`LoweringOptions`] (`S8`).
    pub fn lower_ref_with_options(
        hir: &CompiledSchema,
        opts: LoweringOptions,
    ) -> DFDLResult<SemanticSchema> {
        // Step 1: Lower SIR from borrowed HIR terms and variable declarations.
        let mut semantic = try_lower_with_options(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
            opts,
        )?;
        // Step 2: Verify self-invariants in all builds (`AUD-M13`), full cross-IR invariants
        // when lowering with default options in debug/test.
        semantic.verify_self_invariants()?;
        #[cfg(any(debug_assertions, test))]
        if opts == LoweringOptions::default() {
            verify_invariants(&semantic, hir.terms())?;
        }
        sir_validation::validate_sir_semantic_parts(hir, &semantic)?;
        // Step 3: Copy tunables and clone warnings/source metadata from borrowed HIR.
        semantic.set_schema_metadata(
            tunables_from_hir(hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        Ok(semantic)
    }

    /// Consumes an HIR `CompiledSchema`, lowers to [`SemanticSchema`], and executes static XPath
    /// query-style path and expression-signature validation across all enclosing contexts (`SIR-04`).
    ///
    /// # Arguments
    ///
    /// - `hir`: Compiled HIR schema to lower and validate.
    ///
    /// # Returns
    ///
    /// `Ok(SemanticSchema)` including any Schema Definition Warnings emitted during path
    /// validation.
    ///
    /// # Errors
    ///
    /// Returns `Err((DFDLError, warnings))` preserving accumulated warnings alongside the first
    /// fatal lowering, invariant, semantic, or XPath path-validation error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
    pub fn lower_with_path_validation(
        hir: CompiledSchema,
    ) -> Result<SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        // Lower SIR; preserve HIR warnings if lowering itself fails.
        let mut semantic = match try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        ) {
            Ok(s) => s,
            Err(err) => return Err((err, hir.into_warnings())),
        };
        // Verify SIR self-invariants in all builds (`AUD-M13`) and cross-IR invariants in debug/test.
        if let Err(err) = semantic.verify_self_invariants() {
            return Err((err, hir.into_warnings()));
        }
        #[cfg(any(debug_assertions, test))]
        if let Err(err) = verify_invariants(&semantic, hir.terms()) {
            return Err((err, hir.into_warnings()));
        }
        // Validate SIR-level DFDL semantic rules.
        if let Err(err) = sir_validation::validate_sir_semantic_parts(&hir, &semantic) {
            return Err((err, hir.into_warnings()));
        }
        // Transfer initial metadata before path validation so new path warnings append cleanly.
        semantic.set_schema_metadata(
            tunables_from_hir(&hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        // Run query-style static path validation; return any accumulated warnings on failure.
        if let Err(err) = hir.validate_query_style_paths(&mut semantic) {
            return Err((err, semantic.into_warnings()));
        }
        Ok(semantic)
    }

    /// Borrows an HIR `CompiledSchema`, lowers to [`SemanticSchema`], and executes static XPath
    /// query-style path and expression-signature validation without consuming `hir`.
    ///
    /// # Arguments
    ///
    /// - `hir`: Borrowed compiled HIR schema.
    ///
    /// # Returns
    ///
    /// `Ok(SemanticSchema)` with path-validation warnings attached.
    ///
    /// # Errors
    ///
    /// Returns `Err((DFDLError, warnings))` on lowering or static path-validation failure.
    pub fn lower_ref_with_path_validation(
        hir: &CompiledSchema,
    ) -> Result<SemanticSchema, (DFDLError, Vec<alloc::string::String>)> {
        // Reuse `lower_ref` for lowering + invariant/semantic checks, mapping errors with HIR warnings.
        let mut semantic = Self::lower_ref(hir).map_err(|err| (err, hir.warnings().to_vec()))?;
        // Run static query-style XPath path validation across all contexts.
        if let Err(err) = hir.validate_query_style_paths(&mut semantic) {
            return Err((err, semantic.into_warnings()));
        }
        Ok(semantic)
    }

    /// Test-only lenient lowering for synthetic or intentionally malformed fixtures created via
    /// [`CompiledSchema::new_for_test`].
    ///
    /// Skips `verify_invariants` and `validate_sir_semantic_parts` and falls back to
    /// `SemanticSchema::default()` on lowering errors so negative test fixtures can inspect
    /// metadata without panicking.
    ///
    /// # Arguments
    ///
    /// - `hir`: Synthetic or intentionally malformed test `CompiledSchema`.
    ///
    /// # Returns
    ///
    /// Lowered `SemanticSchema` (or `SemanticSchema::default()` on lowering error) with HIR
    /// tunables, warnings, and source name attached.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    #[must_use]
    pub fn lower_for_test(hir: &CompiledSchema) -> SemanticSchema {
        // Fall back to an empty default schema if the synthetic test fixture violates lowering limits.
        let mut semantic = try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )
        .unwrap_or_default();
        semantic.set_schema_metadata(
            tunables_from_hir(hir),
            hir.warnings().to_vec(),
            hir.source_name().map(alloc::string::String::from),
        );
        semantic
    }
}
