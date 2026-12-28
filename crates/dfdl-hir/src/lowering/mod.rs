//! HIR-to-SIR schema lowering (`SemanticLowerer`).

pub mod analysis;
pub mod calendar;
pub mod choice;
pub mod codec;
mod deferred_sdes;
pub mod expr_plan;
pub mod format;
pub mod framing;
pub mod group_ref;
pub mod sequence;
pub mod validation;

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
use dfdl_core::encoding::EncodingKind;
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::properties::PropertyKeyName;
use dfdl_sir::common::CompiledEscapeScheme;
use dfdl_sir::semantic::lowering::{
    codec_matches_simple_type, expr_ast_references_variable, expr_ast_uses_length_fn,
    intern_u16_pool, DISALLOWED_CONST_LEN_EFFECTS,
};
use dfdl_sir::semantic::{
    BinaryFormatPlan, BinaryFormatPlanId, BitLengthBounds, CalendarPlan, CalendarPlanId,
    ChoicePlan, CompiledStaticDelimiter, CompiledValidationPlan, ContentBoundary, DelimiterKind,
    EffectFlags, EncodingId, EscapeSchemeId, ExprId, ExtendedFramingId, ExtendedFramingPlan,
    FramingPlan, NamespaceEnvId, NilPlan, NilPlanId, OccurrencePlan, PhysicalCodecPlan, Presence,
    PropertyIntrospectionId, PropertyIntrospectionPlan, ResolvedGroupRef, RuntimeTunables,
    RuntimeValue, SchemaCapabilities, SemanticSchema, SemanticSchemaParts, SemanticTerm,
    SemanticTermKind, SequencePlan, StatementFlags, StatementPlan, StatementPlanId, StaticDelimId,
    SuspensionPlan, SuspensionPlanId, TermAnalysis, TermExprPlan, TermExprPlanId, TextFormatPlan,
    TextFormatPlanId,
};
use dfdl_sir::types::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, DfdlProp, NodeId, OccursCountKind,
    SequenceKind,
};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_SCHEMA_TERMS};
use dfdl_types::UnqualifiedPathStepPolicy;

mod invariants;
mod promote;
mod term_lowering;
mod wire_bounds;

pub use invariants::verify_invariants;
use term_lowering::{
    boolean_reps_valid_for_bits, compute_can_be_empty, compute_skippable_for_choice_match,
    group_ref_has_cycle, lower_term_recursive, TermLoweringCtx,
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
    let mut codecs: Vec<Option<PhysicalCodecPlan>> = vec![None; slot_len];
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
    } = expr_plan::lower_expr_and_suspension_plans_with_options(
        root_element_id,
        terms,
        variable_map,
        unqualified_path_step_policy,
        slot_len,
        opts.enable_const_folding,
    )?;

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

    // Allocate `NodeId`-indexed scratch tables populated in Phases 2–9 and consumed in Phase 10.
    // Per-slot framing properties (alignment, skips, lengthKind, encoding, delims).
    let mut framings: Vec<Option<FramingPlan>> = vec![None; slot_len];
    // Per-slot element validation metadata (`fixed`, facets, `stringAsXml`, `repType`).
    let mut validations: Vec<Option<CompiledValidationPlan>> = vec![None; slot_len];
    // Per-slot lowered asserts, discriminators, and variable statement plans.
    let mut statements: Vec<Option<StatementPlan>> = vec![None; slot_len];
    // Per-slot conservative local effect bitmask summarizing side effects on this term alone.
    let mut local_effects: Vec<EffectFlags> = vec![EffectFlags::NONE; slot_len];

    // Phase 2: Extract term-local effects, framing, statements, validation, and scalar codecs.
    let empty_expr_plan = TermExprPlan::EMPTY;
    for term in terms {
        let slot = term.id.0 as usize;
        let expr_plan = expr_plans.get(slot).unwrap_or(&empty_expr_plan);
        // Record term-local effect bitflags (variables, asserts, IVC/OVC, layers, dynamic props).
        if let Some(slot_eff) = local_effects.get_mut(slot) {
            *slot_eff = analysis::effect_flags_from_properties(&term.properties);
        }
        // Lower raw framing properties (`alignment`, `skip`, `lengthKind`, `bitOrder`, `fillByte`);
        // pool handles (`encoding_id`, delimiters, etc.) are bound later in Phase 10.
        if let Some(framing_slot) = framings.get_mut(slot) {
            *framing_slot = Some(framing::framing_plan_from_term(term));
        }
        // Extract `dfdl:assert`, `dfdl:discriminator`, `setVariable`, and `newVariableInstance`
        // metadata with typed `VarBindingTarget` and `VarInitValue` bindings from `expr_plan`.
        if let Some(stmt_slot) = statements.get_mut(slot) {
            *stmt_slot = Some(validation::statement_plan_from_term(term, expr_plan));
        }
        // Only `xs:element` terms carry validation plans; only simple elements carry wire codecs.
        if let TermKind::Element(ref elem) = term.kind {
            // Capture `@fixed`, XSD simple-type facets, `stringAsXml`, and `dfdlx:repType` metadata.
            if let Some(val_slot) = validations.get_mut(slot) {
                *val_slot = Some(validation::validation_plan_from_term(term));
            }
            // Build the scalar physical wire codec for simple elements with concrete `ExprId`
            // handles; complex elements delegate physical encoding/decoding to their child group.
            if let CompiledType::Simple(st) = elem.type_ir {
                if let Some(codec_slot) = codecs.get_mut(slot) {
                    *codec_slot = Some(codec::codec_from_simple_type(
                        st,
                        &term.properties,
                        expr_plan,
                    )?);
                }
            }
        }
    }

    // Bind lowered `ExprId` handles for `dfdl:discriminator` and `dfdl:assert` onto each `StatementPlan`
    // so runtime statement evaluation reads pre-compiled expression entries directly.
    // Also attach `static_outcome` when a statement expression constant-folded to a boolean EBV (Lot S1).
    let const_ebv = |entry: &dfdl_sir::semantic::CompiledExprEntry| -> Option<bool> {
        match entry.bound_op {
            Some(dfdl_sir::semantic::BoundExprOp::Literal(ref v)) => match v {
                dfdl_infoset::DfdlValue::Boolean(b) => Some(*b),
                dfdl_infoset::DfdlValue::String(s) => Some(!s.is_empty()),
                _ => None,
            },
            _ => None,
        }
    };
    for entry in &expr_inventory {
        if let Some(Some(sp)) = statements.get_mut(entry.owner.0 as usize) {
            match entry.origin {
                // Each term has at most one `dfdl:discriminator` expression.
                dfdl_sir::semantic::expr_plan::ExprOrigin::Discriminator => {
                    sp.discriminator_expr = Some(entry.id);
                    if let Some(ref mut disc) = sp.discriminator {
                        disc.static_outcome = opts
                            .enable_static_specialization
                            .then(|| const_ebv(entry))
                            .flatten();
                    }
                }
                // Preserve declaration order of `dfdl:assert` test expressions.
                dfdl_sir::semantic::expr_plan::ExprOrigin::Assert(idx) => {
                    sp.assert_exprs.push(entry.id);
                    if let Some(ref mut asserts) = sp.asserts {
                        if let Some(a) = asserts.get_mut(idx) {
                            a.static_outcome = opts
                                .enable_static_specialization
                                .then(|| const_ebv(entry))
                                .flatten();
                        }
                    }
                }
                // Non-statement expressions (length, occursCount, IVC/OVC, etc.) live on `TermExprPlan`.
                _ => {}
            }
        }
    }

    // Phase 3: Normalize `xs:group` reference chains (`immediate_target`, `ultimate_target`, hiddenness).
    // Must run after Phase 2 so `framings` and `local_effects` are populated for target chains.
    let mut group_refs: Vec<Option<ResolvedGroupRef>> = vec![None; slot_len];
    for term in terms {
        if let TermKind::GroupRef(target_id) = term.kind {
            let slot = term.id.0 as usize;
            // Flatten nested group-ref chains and propagate `chain_is_hidden` / framing overrides.
            if let Some(gref_slot) = group_refs.get_mut(slot) {
                *gref_slot = Some(group_ref::resolve_group_ref(
                    terms,
                    &framings,
                    &local_effects,
                    term.id,
                    target_id,
                ));
            }
        }
    }

    // Phase 4: Compute memoized empty-unparse legality and choice-match skippability across terms.
    // Shared `visited` vector is cleared on return from each non-cached DFS branch.
    // Per-slot memoized `can_be_empty` result flags.
    let mut can_be_empty: Vec<bool> = vec![false; slot_len];
    // Per-slot completion markers preventing cycle results from poisoning memoization.
    let mut can_be_empty_done: Vec<bool> = vec![false; slot_len];
    // Per-slot memoized hidden/zero-infoset choice-match skippability flags.
    let mut skippable: Vec<bool> = vec![false; slot_len];
    // Per-slot completion markers for skippability traversal.
    let mut skippable_done: Vec<bool> = vec![false; slot_len];
    // Reused active-ancestor stack for cycle detection across both DFS passes.
    let mut visited: Vec<NodeId> = Vec::new();
    for term in terms {
        let slot = term.id.0 as usize;
        // Compute whether `term.id` can legally emit zero infoset events when unparsing.
        if !can_be_empty_done.get(slot).copied().unwrap_or(false) {
            let _ = compute_can_be_empty(
                terms,
                term.id,
                0,
                &mut visited,
                &mut can_be_empty_done,
                &mut can_be_empty,
            )?;
        }
        // Compute whether `term.id` has zero visible infoset footprint for choice branch matching.
        if !skippable_done.get(slot).copied().unwrap_or(false) {
            let _ = compute_skippable_for_choice_match(
                terms,
                term.id,
                0,
                &mut visited,
                &mut skippable_done,
                &mut skippable,
            )?;
        }
    }

    // Phase 5: Bottom-up cycle-safe `TermAnalysis` computation (bounds, effects, representation, suspension).
    // Seed `analyses` with conservative defaults for any sparse/unvisited slots.
    let default_analysis = TermAnalysis::conservative(Presence::RequiredSingle);
    // Memoized per-slot `TermAnalysis` table populated bottom-up across the schema DAG.
    let mut analyses: Vec<TermAnalysis> = vec![default_analysis; slot_len];
    // Completion bitset indicating which slots hold finalized `TermAnalysis` results.
    let mut computed: Vec<bool> = vec![false; slot_len];
    // Active DFS guard bitset detecting malformed cyclic schemas during recursion.
    let mut visiting: Vec<bool> = vec![false; slot_len];

    let mut lower_ctx = TermLoweringCtx {
        terms,
        codecs: &codecs,
        framings: &framings,
        local_effects: &local_effects,
        can_be_empty: &can_be_empty,
        visiting: &mut visiting,
        computed: &mut computed,
        analyses: &mut analyses,
    };

    for term in terms {
        // Each call memoizes `term.id` and any unvisited descendants in `analyses`.
        lower_term_recursive(&mut lower_ctx, term.id, 0)?;
    }

    // Phase 7: Lower `xs:choice` dispatch tables, attaching prebound `choiceDispatchKey` ops when available.
    let mut choices: Vec<Option<ChoicePlan>> = vec![None; slot_len];
    for term in terms {
        if let TermKind::Choice(ref ch) = term.kind {
            let slot = term.id.0 as usize;
            // Locate any zero-AST-walk `BoundExprOp` compiled for this choice's dispatch key expression.
            let dispatch_bound_op = expr_plans.get(slot).and_then(|ep| {
                ep.expr_ids
                    .iter()
                    .copied()
                    .filter_map(|eid| expr_inventory.get(eid.0 as usize))
                    .find(|e| {
                        e.origin == dfdl_sir::semantic::expr_plan::ExprOrigin::ChoiceDispatchKey
                    })
                    .and_then(|e| e.bound_op.as_ref())
            });
            if let Some(choice_slot) = choices.get_mut(slot) {
                let mut ch_plan = choice::lower_choice_plan(
                    terms,
                    term,
                    ch,
                    &can_be_empty,
                    &skippable,
                    dispatch_bound_op,
                )?;
                if !opts.enable_static_specialization {
                    if let dfdl_sir::semantic::choice::ChoiceParseDispatch::Direct {
                        ref mut static_branch,
                        ..
                    } = ch_plan.parse_dispatch
                    {
                        *static_branch = None;
                    }
                }
                *choice_slot = Some(ch_plan);
            }
        }
    }

    // Phase 8: Lower and intern deduplicated calendar formatting plans across all terms.
    // Interned before Phase 9 so `SequencePlan` fusion can inspect `term_calendars`.
    let mut calendars: Vec<CalendarPlan> = Vec::new();
    let mut term_calendars: Vec<Option<CalendarPlanId>> = vec![None; slot_len];
    for term in terms {
        // Only simple elements carry a logical calendar type; groups/complex elements pass `None`.
        let elem_simple_type = match term.kind {
            TermKind::Element(ref elem) => match elem.type_ir {
                CompiledType::Simple(st) => Some(st),
                CompiledType::Complex(_) => None,
            },
            _ => None,
        };
        // Intern non-empty calendar plans so binary/text dateTime codecs share identical configs.
        if let Some(mut plan) =
            calendar::calendar_plan_from_props_any(elem_simple_type, &term.properties)
        {
            if !opts.enable_static_preencoding {
                plan.compiled_calendar_pad = None;
            }
            let cal_id = intern_u16_pool(
                &mut calendars,
                plan,
                CalendarPlanId,
                "Implementation Limit Exceeded: calendar pool index overflow",
            )?;
            if let Some(slot_ref) = term_calendars.get_mut(term.id.0 as usize) {
                *slot_ref = Some(cal_id);
            }
        }
    }

    // Phase 9: Lower `OccurrencePlan` for elements and budget-bounded `SequencePlan` for sequences.
    let mut occurrences: Vec<Option<OccurrencePlan>> = vec![None; slot_len];
    let mut sequences: Vec<Option<SequencePlan>> = vec![None; slot_len];
    // Shared global cap on total fused fixed-binary steps across all sequences in the schema.
    let mut fixed_binary_budget = dfdl_types::limits::MAX_FIXED_BINARY_TOTAL_STEPS;
    for term in terms {
        let slot = term.id.0 as usize;
        match &term.kind {
            // Element terms lower occurrence bounds, defaulting policy, and nil/empty behavior.
            TermKind::Element(elem) => {
                let elem_can_be_empty = can_be_empty.get(slot).copied().unwrap_or(false);
                if let Some(occ_slot) = occurrences.get_mut(slot) {
                    *occ_slot = Some(sequence::lower_occurrence_plan(
                        term,
                        elem,
                        elem_can_be_empty,
                    ));
                }
            }
            // Sequence terms lower member ordering and attempt fixed-binary fusion within budget.
            TermKind::Sequence(seq) => {
                if let Some(seq_slot) = sequences.get_mut(slot) {
                    let seq_lower_ctx = sequence::SequenceLowerContext {
                        terms,
                        analyses: &analyses,
                        suspensions: &suspensions,
                        term_calendars: &term_calendars,
                        calendars: &calendars,
                    };
                    *seq_slot = Some(sequence::sequence_plan_try_lower_with_budget(
                        seq_lower_ctx,
                        term,
                        seq,
                        &mut fixed_binary_budget,
                    )?);
                }
            }
            // Choices were lowered in Phase 7 and GroupRefs in Phase 3.
            TermKind::Choice(_) | TermKind::GroupRef(_) => {}
        }
    }

    // Phase 10: Initialize deduplicated pools (`encodings[0] = Utf8`, `namespace_envs[0] = []`)
    // and assemble the final `SemanticTerm` vector.
    // Slot 0 of `encodings` is reserved for UTF-8 so default-encoded terms share handle `0`.
    let mut encodings: Vec<EncodingKind> = alloc::vec![EncodingKind::Utf8];
    // Pool for terms declaring non-empty `assert`, `discriminator`, `setVariable`, or `newVariableInstance`.
    let mut statement_plans: Vec<StatementPlan> = Vec::new();
    // Pool for terms declaring at least one compiled expression (`TermExprPlan != EMPTY`).
    let mut pooled_expr_plans: Vec<TermExprPlan> = Vec::new();
    // Pool for terms whose suspension/bit-offset requirement differs from `DEFAULT_CONST`.
    let mut pooled_suspensions: Vec<SuspensionPlan> = Vec::new();
    // Deduplicated `dfdl:escapeSchemeRef` definitions.
    let mut escape_schemes: Vec<CompiledEscapeScheme> = Vec::new();
    // Deduplicated nil representation plans (`NilPlan`).
    let mut nil_plans: Vec<NilPlan> = Vec::new();
    // Deduplicated non-default text formatting plans (`TextFormatPlan`).
    let mut text_formats: Vec<TextFormatPlan> = Vec::new();
    // Deduplicated non-default binary formatting plans (`BinaryFormatPlan`).
    let mut binary_formats: Vec<BinaryFormatPlan> = Vec::new();
    // Deduplicated precompiled static delimiter literals (`CompiledStaticDelimiter`).
    let mut static_delims: Vec<CompiledStaticDelimiter> = Vec::new();
    // Deduplicated cold extended framing metadata (`ExtendedFramingPlan`).
    let mut extended_framing: Vec<ExtendedFramingPlan> = Vec::new();
    // Deduplicated cold `dfdl:property()` introspection tables (`PropertyIntrospectionPlan`).
    let mut property_introspection: Vec<PropertyIntrospectionPlan> = Vec::new();
    // Parallel `NodeId`-indexed table holding optional introspection pool IDs off `SemanticTerm`.
    let mut term_introspection_ids: Vec<Option<PropertyIntrospectionId>> = vec![None; slot_len];
    // Capability accumulators updated as each term's framing and overrides are finalized.
    let mut has_hidden_groups = false;
    let mut has_dynamic_bo_enc_or_unsignaled_utf = false;
    // Slot 0 of `namespace_envs` (`NamespaceEnvId::EMPTY`) is always the empty binding slice `&[]`.
    let mut namespace_envs: Vec<Vec<(alloc::string::String, alloc::string::String)>> =
        alloc::vec![Vec::new()];
    // Records property-level namespace bindings only where an inherited property differs from
    // its owning term's primary `ns_env_id`.
    let mut prop_ns_overrides: Vec<(NodeId, PropertyKeyName, NamespaceEnvId)> = Vec::new();
    // Local deduplicating interner for `Vec<(prefix, uri)>` namespace environments (`u32` IDs).
    let intern_ns = |pool: &mut Vec<Vec<(alloc::string::String, alloc::string::String)>>,
                     ns: &[(alloc::string::String, alloc::string::String)]|
     -> DFDLResult<NamespaceEnvId> {
        // Reuse slot 0 (`&[]`) or any identical previously interned namespace binding list.
        if let Some(pos) = pool.iter().position(|existing| existing.as_slice() == ns) {
            return u32::try_from(pos).map(NamespaceEnvId).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::CompileGraphCap,
                    "Implementation Limit Exceeded: namespace environment pool index overflow",
                )
            });
        }
        let idx = u32::try_from(pool.len()).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::TunableLimit,
                "Implementation Limit Exceeded: namespace environment pool index overflow",
            )
        })?;
        pool.push(ns.to_vec());
        Ok(NamespaceEnvId(idx))
    };

    let mut semantic_terms: Vec<Option<SemanticTerm>> = vec![None; slot_len];
    for term in terms {
        let slot = term.id.0 as usize;
        // Take or clone precomputed per-slot analysis and framing plans; missing slots are bugs.
        let Some(analysis) = analyses.get(slot).cloned() else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR lowering error: missing TermAnalysis slot",
            ));
        };
        let Some(mut framing) = framings.get_mut(slot).and_then(Option::take) else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR lowering error: missing FramingPlan slot",
            ));
        };
        // Intern encoding, escape scheme, nil plan, calendar, text format, and binary format handles.
        // Default/absent sub-plans remain `None` on `FramingPlan` to keep hot-path terms compact.
        // Slot 0 of `encodings` is pre-seeded with UTF-8, so UTF-8 terms reuse handle `0`.
        framing.encoding_id = intern_u16_pool(
            &mut encodings,
            term.properties.encoding,
            EncodingId,
            "Implementation Limit Exceeded: encoding pool index overflow",
        )?;
        // Intern `CompiledEscapeScheme` only when `escapeSchemeRef` is declared.
        framing.escape_scheme_id = match term.properties.escape_scheme.as_deref() {
            Some(scheme) => Some(intern_u16_pool(
                &mut escape_schemes,
                scheme.clone(),
                EscapeSchemeId,
                "Implementation Limit Exceeded: escape scheme pool index overflow",
            )?),
            None => None,
        };
        // Intern `NilPlan` only for nillable elements or terms declaring explicit nil properties.
        framing.nil_plan_id = match framing::nil_plan_from_term(term) {
            Some(mut plan) => {
                if !opts.enable_static_preencoding {
                    plan.encoded_extras = None;
                }
                Some(intern_u16_pool(
                    &mut nil_plans,
                    plan,
                    NilPlanId,
                    "Implementation Limit Exceeded: nil plan pool index overflow",
                )?)
            }
            None => None,
        };
        // Reuse calendar handle interned earlier in Phase 8.
        framing.calendar_plan_id = term_calendars.get(slot).copied().flatten();
        // Intern `TextFormatPlan` only when text formatting differs from defaults.
        framing.text_format_id = match format::text_format_plan_from_props(&term.properties) {
            Some(mut plan) => {
                if let Some(ref mut extras) = plan.static_extras {
                    if !opts.enable_static_preencoding {
                        extras.encoded_string_pad = None;
                        extras.encoded_number_pad = None;
                        extras.encoded_boolean_pad = None;
                    }
                    if !opts.enable_static_specialization {
                        extras.static_number_sep_validated = false;
                        extras.static_number_sep_error = None;
                        extras.static_bool_rep_validated = false;
                        extras.static_bool_rep_error = None;
                    }
                    if **extras == dfdl_sir::semantic::StaticTextFormatExtras::default() {
                        plan.static_extras = None;
                    }
                }
                Some(intern_u16_pool(
                    &mut text_formats,
                    plan,
                    TextFormatPlanId,
                    "Implementation Limit Exceeded: text format pool index overflow",
                )?)
            }
            None => None,
        };
        // Intern `BinaryFormatPlan` only when binary formatting differs from defaults.
        framing.binary_format_id = match format::binary_format_plan_from_props(&term.properties) {
            Some(plan) => Some(intern_u16_pool(
                &mut binary_formats,
                plan,
                BinaryFormatPlanId,
                "Implementation Limit Exceeded: binary format pool index overflow",
            )?),
            None => None,
        };
        // Precompile non-empty static delimiter literals; dynamic expressions map to `Dynamic`.
        // Empty delimiter literals normalize to `DelimiterKind::None` (no delimiter active).
        let mut intern_static_delim = |prop: Option<&DfdlProp<alloc::string::String>>,
                                       raw: Option<&str>|
         -> DFDLResult<DelimiterKind> {
            // Distinguish constant literal, dynamic XPath expression, and raw legacy fallback.
            let lit_opt = match prop {
                Some(DfdlProp::Constant(s)) => (!s.is_empty()).then_some(s.as_str()),
                Some(DfdlProp::Expression(_)) => return Ok(DelimiterKind::Dynamic),
                None => raw.filter(|s| !s.is_empty()),
            };
            match lit_opt {
                // Compile and deduplicate static delimiter specifications into `static_delims`.
                Some(s) => {
                    let id = intern_u16_pool(
                        &mut static_delims,
                        CompiledStaticDelimiter::compile(s),
                        StaticDelimId,
                        "Implementation Limit Exceeded: static delimiter pool index overflow",
                    )?;
                    Ok(DelimiterKind::Static(id))
                }
                // Empty or unspecified delimiter means no delimiter matching occurs at runtime.
                None => Ok(DelimiterKind::None),
            }
        };
        // Lower `initiator`, `terminator`, and `separator` into `DelimiterKind` handles.
        framing.initiator = intern_static_delim(
            term.properties.initiator_prop.as_ref(),
            term.properties.initiator_str(),
        )?;
        framing.terminator = intern_static_delim(
            term.properties.terminator_prop.as_ref(),
            term.properties.terminator_str(),
        )?;
        framing.separator = intern_static_delim(
            term.properties.separator_prop.as_ref(),
            term.properties.separator_str(),
        )?;

        // Intern cold extended framing (`lengthPattern`, `prefixLengthType`, `layer`, `StopValuePlan`).
        let ext_framing_plan = format::extended_framing_plan_from_term(term);
        framing.extended_framing_id = match ext_framing_plan {
            Some(plan) => Some(intern_u16_pool(
                &mut extended_framing,
                plan,
                ExtendedFramingId,
                "Implementation Limit Exceeded: extended framing pool index overflow",
            )?),
            None => None,
        };
        // Intern cold `dfdl:property()` introspection table from original `orig_terms` so
        // `dfdl:property()` preserves schema-authored expressions even when constant-folded (Lot S1).
        let orig_term = orig_terms.iter().find(|t| t.id == term.id).unwrap_or(term);
        if let Some(pi_slot) = term_introspection_ids.get_mut(slot) {
            *pi_slot = match format::property_introspection_plan_from_term(orig_term) {
                Some(plan) => Some(intern_u16_pool(
                    &mut property_introspection,
                    plan,
                    PropertyIntrospectionId,
                    "Implementation Limit Exceeded: property introspection pool index overflow",
                )?),
                None => None,
            };
        }
        // Accumulate schema-wide fast-path capability triggers.
        // Any hidden term or hidden group reference disables the no-hidden-group fast path.
        if framing.is_hidden || term.properties.hidden_group_ref().is_some() {
            has_hidden_groups = true;
        }
        // Any dynamic byte order or dynamic encoding requires runtime override tracking.
        if framing.has_dynamic_byte_order
            || framing.has_dynamic_encoding
            || !term.properties.byte_order_prop.is_constant()
            || !term.properties.encoding_prop.is_constant()
        {
            has_dynamic_bo_enc_or_unsignaled_utf = true;
        }
        // Intern the term's primary namespace environment and any distinct per-property overrides.
        let ns_env_id = intern_ns(&mut namespace_envs, &term.properties.in_scope_namespaces)?;
        if let Some(ref ext) = term.properties.ext {
            // Only record overrides for expression-bearing properties or discriminator/escape
            // properties whose lexical XML scope may originate from an imported `dfdl:format`.
            for (prop_key, ns) in &ext.binding_ns_envs {
                if !ns.is_empty()
                    && (prop_key.as_known().is_some_and(|pk| pk.allows_expression())
                        || matches!(
                            prop_key.as_str(),
                            "discriminator"
                                | "discriminatorMessage"
                                | "escapeCharacter"
                                | "escapeEscapeCharacter"
                        ))
                {
                    let override_id = intern_ns(&mut namespace_envs, ns)?;
                    if override_id != ns_env_id {
                        prop_ns_overrides.push((term.id, prop_key.clone(), override_id));
                    }
                }
            }
        }
        // Extract the precomputed `StatementPlan` and `TermExprPlan` for this `NodeId` slot.
        // Variable bindings and codec `ExprId`s were already finalized in Phase 2.
        let Some(statements) = statements.get_mut(slot).and_then(Option::take) else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR lowering error: missing StatementPlan slot",
            ));
        };
        let Some(expr_plan) = expr_plans.get(slot).cloned() else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR lowering error: missing TermExprPlan slot",
            ));
        };
        // Populate O(1) 16-bit mask of live (non-promoted) `DynamicPropertyKey` expressions on `framing`.
        let pmask = promoted
            .promoted_keys
            .get(slot)
            .copied()
            .unwrap_or(dfdl_sir::semantic::DynamicPropMask::EMPTY);
        for &eid in &expr_plan.expr_ids {
            if let Some(entry) = expr_inventory.get(eid.0 as usize) {
                if let dfdl_sir::semantic::expr_plan::ExprOrigin::DynamicProperty(key) =
                    entry.origin
                {
                    if !pmask.contains(key)
                        && (entry.ast.is_some() || entry.deferred_error.is_some())
                    {
                        framing.dynamic_props.insert(key);
                    }
                }
            }
        }
        let Some(suspension) = suspensions.get(slot).cloned() else {
            return Err(DFDLError::internal_invariant_static(
                "Internal SIR lowering error: missing SuspensionPlan slot",
            ));
        };
        // Construct kind-specific `SemanticTermKind`, binding expression IDs onto scalar codecs
        // and propagating interned separator handles onto `SequencePlan`.
        let kind = match &term.kind {
            TermKind::Element(elem) => {
                // Take precomputed occurrence and validation plans for this element slot.
                let Some(occurrence) = occurrences.get_mut(slot).and_then(Option::take) else {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR lowering error: missing OccurrencePlan slot",
                    ));
                };
                let Some(validation) = validations.get_mut(slot).and_then(Option::take) else {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR lowering error: missing CompiledValidationPlan slot",
                    ));
                };
                match elem.type_ir {
                    // Simple element: physical wire codec already carries concrete `ExprId` handles.
                    CompiledType::Simple(st) => {
                        let Some(codec) = codecs.get_mut(slot).and_then(Option::take) else {
                            return Err(DFDLError::internal_invariant_static("Internal SIR lowering error: missing PhysicalCodecPlan for simple element",
                                ));
                        };
                        SemanticTermKind::SimpleElement {
                            simple_type: st,
                            is_nillable: elem.is_nillable,
                            effective_trim_kind: framing.text_trim_kind,
                            effective_justification: dfdl_sir::types::TextJustification::Left,
                            default_value: elem.default_value.clone().map(alloc::boxed::Box::new),
                            codec,
                            occurrence,
                            validation,
                        }
                    }
                    // Complex element: link to its lowered model-group child `NodeId`.
                    CompiledType::Complex(child_id) => SemanticTermKind::ComplexElement {
                        child_id,
                        is_nillable: elem.is_nillable,
                        default_value: elem.default_value.clone().map(alloc::boxed::Box::new),
                        occurrence,
                        validation,
                    },
                }
            }
            TermKind::Sequence(_) => {
                // Take pre-lowered `SequencePlan` (including any fused `FixedBinarySequencePlan`).
                let Some(mut seq_plan) = sequences.get_mut(slot).and_then(Option::take) else {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR lowering error: missing SequencePlan slot",
                    ));
                };
                // Sync sequence separator handle with the deduplicated `StaticDelimId` interned above.
                seq_plan.separator = framing.separator;
                SemanticTermKind::Sequence(seq_plan)
            }
            TermKind::Choice(_) => {
                // Take pre-lowered `ChoicePlan` dispatch table.
                let Some(choice_plan) = choices.get_mut(slot).and_then(Option::take) else {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR lowering error: missing ChoicePlan slot",
                    ));
                };
                SemanticTermKind::Choice(choice_plan)
            }
            TermKind::GroupRef(_) => {
                // Take pre-resolved `ResolvedGroupRef` chain metadata.
                let Some(gref_plan) = group_refs.get_mut(slot).and_then(Option::take) else {
                    return Err(DFDLError::internal_invariant_static(
                        "Internal SIR lowering error: missing ResolvedGroupRef slot",
                    ));
                };
                SemanticTermKind::GroupRef(gref_plan)
            }
        };
        // Pool non-empty `StatementPlan`, `TermExprPlan`, and non-default `SuspensionPlan` payloads;
        // default/empty plans remain `None` to avoid extra pool allocations.
        let stmt_flags = StatementFlags::from_plan(&statements);
        // Empty statement plans resolve to `&EMPTY_STATEMENT_PLAN` via `None`.
        let statement_plan_id = if statements == StatementPlan::EMPTY {
            None
        } else {
            Some(intern_u16_pool(
                &mut statement_plans,
                statements,
                StatementPlanId,
                "Implementation Limit Exceeded: statement plan pool index overflow",
            )?)
        };
        // Empty expression plans resolve to `&EMPTY_TERM_EXPR_PLAN` via `None`.
        let expr_plan_id = if expr_plan == TermExprPlan::EMPTY {
            None
        } else {
            // `TermExprPlan` uses `u32` pool indices directly without linear equality scan.
            let idx = u32::try_from(pooled_expr_plans.len()).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::ExpressionWork,
                    "Implementation Limit Exceeded: expression plan pool index overflow",
                )
            })?;
            pooled_expr_plans.push(expr_plan);
            Some(TermExprPlanId(idx))
        };
        // Deduplicate `SuspensionPlan` while the pool is small (`< 128` entries) to bound O(N^2) scan cost;
        // beyond 128 unique entries, append directly in O(1).
        let suspension_plan_id = if suspension == SuspensionPlan::DEFAULT_CONST {
            None
        } else if pooled_suspensions.len() < 128 {
            // Reuse an existing identical `SuspensionPlan` entry when found within the first 128 slots.
            if let Some(pos) = pooled_suspensions.iter().position(|e| e == &suspension) {
                let idx = u32::try_from(pos).map_err(|_| {
                    DFDLError::limit_static(
                        dfdl_types::LimitKind::SuspensionReplays,
                        "Implementation Limit Exceeded: suspension plan pool index overflow",
                    )
                })?;
                Some(SuspensionPlanId(idx))
            } else {
                let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                    DFDLError::limit_static(
                        dfdl_types::LimitKind::SuspensionReplays,
                        "Implementation Limit Exceeded: suspension plan pool index overflow",
                    )
                })?;
                pooled_suspensions.push(suspension);
                Some(SuspensionPlanId(idx))
            }
        } else {
            // Pool exceeded 128 unique plans: append unconditionally without linear deduplication.
            let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_types::LimitKind::SuspensionReplays,
                    "Implementation Limit Exceeded: suspension plan pool index overflow",
                )
            })?;
            pooled_suspensions.push(suspension);
            Some(SuspensionPlanId(idx))
        };
        // Store the completed `SemanticTerm` at its `NodeId` slot.
        if let Some(dst) = semantic_terms.get_mut(slot) {
            *dst = Some(SemanticTerm {
                // Preserve original HIR `NodeId` slot identity.
                id: term.id,
                // Preserve element/group `QName` for infoset emission and diagnostics.
                name: term.name.clone(),
                // Interned lexical XML namespace environment for path/prefix resolution.
                ns_env_id,
                // Bottom-up representation, length-bounds, effects, and empty analysis.
                analysis,
                // DFDL §12 framing descriptor with bound `u16` pool handles.
                framing,
                // Compact 1-byte statement presence bitmask for fast hot-path dispatch.
                stmt_flags,
                // Pooled statement payload handle (`None` when `StatementPlan::EMPTY`).
                statement_plan_id,
                // Pooled expression handle table (`None` when `TermExprPlan::EMPTY`).
                expr_plan_id,
                // Pooled unparse suspension/bit-offset handles (`None` when default constant).
                suspension_plan_id,
                // Lowered element/sequence/choice/group-ref topology and codec/plan payload.
                kind,
            });
        }
    }
    // Sort overrides by `NodeId` so `lookup_prop_ns_override` can use binary search.
    prop_ns_overrides.sort_by_key(|(nid, _, _)| nid.0);

    // Finalize conservative schema capabilities and runtime variable tracking requirements.
    // Any unparsed expression, `valueLength`/`contentLength` call, or `dfdl:property()` call
    // conservatively enables `HAS_LENGTH_FN_EXPRS`.
    let has_length_fn_exprs = expr_inventory.iter().any(|entry| {
        !entry.parsed
            || entry.deps.uses_length_fn
            || entry.deps.uses_dynamic_property_fn
            || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
    });
    let has_occurs_stop_value = extended_framing
        .iter()
        .any(|ef| ef.occurs_stop_value_plan.is_some());
    let needs_infoset_tree = has_occurs_stop_value
        || expr_inventory.iter().any(|entry| {
            entry.origin != dfdl_sir::semantic::ExprOrigin::OutputValueCalc
                && (!entry.parsed
                    || entry.deps.uses_length_fn
                    || entry.deps.uses_dynamic_property_fn
                    || entry.needs_infoset_doc)
        });
    let is_parse_only_origin = |origin: dfdl_sir::semantic::ExprOrigin| {
        matches!(
            origin,
            dfdl_sir::semantic::ExprOrigin::InputValueCalc
                | dfdl_sir::semantic::ExprOrigin::OccursCount
                | dfdl_sir::semantic::ExprOrigin::Assert(_)
                | dfdl_sir::semantic::ExprOrigin::AssertMessage(_)
                | dfdl_sir::semantic::ExprOrigin::Discriminator
                | dfdl_sir::semantic::ExprOrigin::DiscriminatorMessage
                | dfdl_sir::semantic::ExprOrigin::ChoiceDispatchKey
        )
    };
    let needs_unparse_path = has_length_fn_exprs
        || local_effects.iter().any(|eff| {
            eff.intersects(
                EffectFlags::HAS_OUTPUT_VALUE_CALC
                    .union(EffectFlags::HAS_SET_VARIABLE)
                    .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE),
            )
        })
        || expr_inventory
            .iter()
            .any(|entry| !is_parse_only_origin(entry.origin));
    let ovc_local_names: Vec<&str> = semantic_terms
        .iter()
        .flatten()
        .filter(|t| {
            t.analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
        })
        .map(|t| {
            let s = t.name.local_name.as_str();
            s.rsplit(':').next().unwrap_or(s)
        })
        .collect();
    let has_ovc_readers = !ovc_local_names.is_empty()
        && expr_inventory.iter().any(|entry| {
            if is_parse_only_origin(entry.origin) {
                return false;
            }
            !entry.parsed
                || entry.deps.uses_dynamic_property_fn
                || entry.ast.as_ref().is_some_and(|ast| {
                    dfdl_sir::semantic::lowering::expr_ast_may_read_any_local_name(
                        ast,
                        &ovc_local_names,
                    )
                })
        });
    let capabilities = SchemaCapabilities::from_flags(
        has_hidden_groups,
        has_length_fn_exprs,
        has_dynamic_bo_enc_or_unsignaled_utf,
    )
    .with_needs_infoset_tree(needs_infoset_tree)
    .with_needs_unparse_path(needs_unparse_path)
    .with_has_ovc_readers(has_ovc_readers);

    // Built-in `dfdl:*` predefined variables occupy the first 4 slots; user variables (`len > 4`),
    // variable-mutating statements, layers, unparsed expressions, or `$var` references
    // conservatively require mutable runtime variable maps (`AUD-H01`).
    let has_runtime_variables = variable_map.variables.len() > 4
        || local_effects.iter().any(|eff| {
            eff.intersects(
                EffectFlags::HAS_SET_VARIABLE
                    .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
                    .union(EffectFlags::HAS_LAYER),
            )
        })
        || expr_inventory.iter().any(|entry| {
            !entry.parsed || entry.ast.as_ref().is_some_and(expr_ast_references_variable)
        });

    // Assemble immutable `SemanticSchema` with default tunables/empty warnings (attached later
    // by `SemanticLowerer` via `set_schema_metadata`). `from_parts` computes direct-arena
    // P1: Precompile every static `(StaticDelimId, EncodingId)` pair used across all terms once.
    let mut encoded_delim_keys: Vec<(StaticDelimId, EncodingId)> = Vec::new();
    for term_opt in &semantic_terms {
        let Some(st) = term_opt.as_ref() else {
            continue;
        };
        let enc_id = st.framing.encoding_id;
        for kind in [st.framing.initiator, st.framing.terminator] {
            if let Some(d_id) = kind.static_id() {
                encoded_delim_keys.push((d_id, enc_id));
            }
        }
        if let SemanticTermKind::Sequence(ref seq) = st.kind {
            if let Some(d_id) = seq.separator.static_id() {
                encoded_delim_keys.push((d_id, enc_id));
            }
        }
    }
    encoded_delim_keys.sort_unstable();
    encoded_delim_keys.dedup();
    let mut encoded_delims: Vec<(
        (StaticDelimId, EncodingId),
        alloc::sync::Arc<dfdl_sir::common::CompiledDelimiter>,
    )> = Vec::with_capacity(encoded_delim_keys.len());
    for (d_id, e_id) in encoded_delim_keys {
        let Some(sd) = static_delims.get(d_id.as_usize()) else {
            continue;
        };
        let Some(enc) = encodings.get(e_id.0 as usize) else {
            continue;
        };
        if let Some(cd) = dfdl_sir::common::CompiledDelimiter::compile(sd.raw.as_ref(), enc) {
            encoded_delims.push(((d_id, e_id), alloc::sync::Arc::new(cd)));
        }
    }

    // Lot S3: Pre-encode static unparse delimiter bytes for static byte-aligned encodings.
    let mut encoded_unparse_delim_keys: Vec<dfdl_sir::semantic::EncodedUnparseDelimKey> =
        Vec::new();
    for term_opt in semantic_terms
        .iter()
        .take(if opts.enable_static_preencoding {
            semantic_terms.len()
        } else {
            0
        })
    {
        let Some(st) = term_opt.as_ref() else {
            continue;
        };
        if st
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
        {
            continue;
        }
        let enc_id = st.framing.encoding_id;
        let Some(enc) = encodings.get(enc_id.0 as usize) else {
            continue;
        };
        if dfdl_core::encoding::encoding_char_bits(*enc).is_some() {
            continue;
        }
        let ext = st
            .framing
            .extended_framing_id
            .and_then(|id| extended_framing.get(id.as_usize()));
        let nl_kind_opt: Option<dfdl_sir::semantic::OutputNewLineKind> = if st
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::OutputNewLine)
        {
            None
        } else {
            let ext_opt = ext;
            match ext_opt.and_then(|e| e.output_new_line.as_deref()) {
                None => Some(dfdl_sir::semantic::OutputNewLineKind::Lf),
                Some(_) => ext_opt.and_then(|e| e.output_new_line_kind),
            }
        };
        let strict_policy = st.framing.encoding_error_policy_error;
        let mut push_delim = |kind: DelimiterKind| {
            let Some(d_id) = kind.static_id() else {
                return;
            };
            let Some(sd) = static_delims.get(d_id.as_usize()) else {
                return;
            };
            let needs_nl = sd.unparse_decoded_text.is_none()
                && dfdl_sir::common::contains_unescaped_nl_entity(&sd.unparse_first_alt);
            let nl_kind = if needs_nl {
                let Some(nk) = nl_kind_opt else {
                    return;
                };
                nk
            } else {
                dfdl_sir::semantic::OutputNewLineKind::Lf
            };
            encoded_unparse_delim_keys.push(dfdl_sir::semantic::EncodedUnparseDelimKey {
                delim_id: d_id,
                encoding_id: enc_id,
                nl_kind,
                strict_policy,
            });
        };
        push_delim(st.framing.initiator);
        push_delim(st.framing.terminator);
        if let SemanticTermKind::Sequence(ref seq) = st.kind {
            push_delim(seq.separator);
        }
    }
    encoded_unparse_delim_keys.sort_unstable();
    encoded_unparse_delim_keys.dedup();
    let mut encoded_unparse_delims: Vec<(
        dfdl_sir::semantic::EncodedUnparseDelimKey,
        dfdl_sir::semantic::EncodedUnparseDelimResult,
    )> = Vec::with_capacity(encoded_unparse_delim_keys.len());
    for key in encoded_unparse_delim_keys {
        let Some(sd) = static_delims.get(key.delim_id.as_usize()) else {
            continue;
        };
        let Some(enc) = encodings.get(key.encoding_id.0 as usize) else {
            continue;
        };
        let nl = key.nl_kind.as_str();
        let mut out = Vec::new();
        let mut ok = true;
        for piece in dfdl_sir::common::decode_unparse_delimiter_pieces(&sd.unparse_first_alt, nl) {
            match piece {
                dfdl_sir::common::UnparseDelimPiece::RawByte(b) => out.push(b),
                dfdl_sir::common::UnparseDelimPiece::Text(t) if !t.is_empty() => {
                    if key.strict_policy
                        && dfdl_core::encoding::find_unmappable_char(&t, enc).is_some()
                    {
                        // Leave unparse-time encoding errors to the runtime unparser.
                        ok = false;
                        break;
                    }
                    match dfdl_core::encoding::try_encode_text_string(&t, enc) {
                        Ok(bytes) => out.extend_from_slice(&bytes),
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                dfdl_sir::common::UnparseDelimPiece::Text(_) => {}
            }
        }
        if ok {
            encoded_unparse_delims.push((key, out.into_boxed_slice()));
        }
    }

    // Lot S5: Lift `is_empty_statement_sequence` through `GroupRef::ultimate_target` onto
    // `TermAnalysis`, and precompute effective trim/justification on simple elements.
    let empty_stmt_seq_flags: Vec<bool> = (0..semantic_terms.len())
        .map(|idx| {
            let Some(st) = semantic_terms.get(idx).and_then(Option::as_ref) else {
                return false;
            };
            let target_idx = match st.kind {
                SemanticTermKind::GroupRef(ref gr) => gr.ultimate_target.0 as usize,
                _ => idx,
            };
            semantic_terms
                .get(target_idx)
                .and_then(Option::as_ref)
                .is_some_and(|t| match t.kind {
                    SemanticTermKind::Sequence(ref seq) => seq.is_empty_statement_sequence,
                    _ => false,
                })
        })
        .collect();
    for (idx, term_opt) in semantic_terms.iter_mut().enumerate() {
        let Some(st) = term_opt.as_mut() else {
            continue;
        };
        if let Some(&is_empty_seq) = empty_stmt_seq_flags.get(idx) {
            st.analysis.is_empty_statement_sequence = is_empty_seq;
        }
        if let SemanticTermKind::SimpleElement {
            simple_type,
            ref mut effective_trim_kind,
            ref mut effective_justification,
            ..
        } = st.kind
        {
            let tf = st
                .framing
                .text_format_id
                .and_then(|id| text_formats.get(id.as_usize()));
            let cal = st
                .framing
                .calendar_plan_id
                .and_then(|id| calendars.get(id.0 as usize));
            *effective_trim_kind = dfdl_sir::semantic::TextFormatPlan::effective_trim_kind(
                st.framing.text_trim_kind,
                tf,
                cal,
                simple_type,
            );
            *effective_justification = if simple_type.is_numeric() {
                tf.map_or(dfdl_sir::types::TextJustification::Right, |t| {
                    t.text_number_justification
                })
            } else if simple_type == dfdl_infoset::DfdlSimpleType::Boolean {
                tf.map_or(dfdl_sir::types::TextJustification::Left, |t| {
                    t.text_boolean_justification
                })
            } else if matches!(
                simple_type,
                dfdl_infoset::DfdlSimpleType::Date
                    | dfdl_infoset::DfdlSimpleType::Time
                    | dfdl_infoset::DfdlSimpleType::DateTime
            ) {
                cal.map_or(dfdl_sir::types::TextJustification::Left, |c| {
                    c.text_calendar_justification
                })
            } else {
                tf.map_or(dfdl_sir::types::TextJustification::Left, |t| {
                    t.text_string_justification
                })
            };
        }
    }

    // P2: Precompute reachable non-hidden element QNames for container groups so unparsing
    // avoids recursive schema graph walks on sibling QName collision checks.
    let term_reachable_qnames = compute_term_reachable_qnames(&semantic_terms);

    // P5: Collect purely static deferred SDEs from original unpromoted `orig_terms` so authored
    // dynamic `{ expr }` properties keep runtime Processing Error classification (Lot S1 / TDML).
    let term_deferred_sdes = deferred_sdes::collect_deferred_sdes(&deferred_sdes::DeferredSdeCtx {
        hir_terms: orig_terms,
        semantic_terms: &semantic_terms,
        encodings: &encodings,
        text_formats: &text_formats,
        binary_formats: &binary_formats,
        calendars: &calendars,
    });

    // capability bits by construction.
    let schema = SemanticSchema::from_parts(SemanticSchemaParts {
        // Schema entry-point element ID.
        root_element_id,
        // Dense `NodeId`-indexed table of lowered `SemanticTerm`s.
        terms: semantic_terms,
        // Unified compiled XPath expression inventory indexed by `ExprId`.
        expr_inventory,
        // Conservative schema-wide bit-offset tracking requirement for unparsing.
        unparsed_start_bits_req,
        // Immutable, `Send + Sync` variable declarations (`AUD-H01`).
        variable_defs: dfdl_core::expr::variables::VariableDefinitions::from_variable_map(
            variable_map,
        ),
        // Whether engines must maintain a mutable per-run `VariableMap`.
        has_runtime_variables,
        // Initialize path step policy from lowering context; remaining tunables follow later.
        tunables: RuntimeTunables {
            unqualified_path_step_policy,
            ..Default::default()
        },
        // Warnings and source name are transferred from HIR by `SemanticLowerer`.
        warnings: Vec::new(),
        source_name: None,
        // Deduplicated framing, formatting, delimiter, and introspection pools.
        encodings,
        escape_schemes,
        nil_plans,
        calendars,
        text_formats,
        binary_formats,
        static_delims,
        encoded_delims,
        encoded_unparse_delims,
        extended_framing,
        property_introspection,
        term_introspection_ids,
        // Pooled per-term statements, expression plans, and suspension plans.
        statement_plans,
        expr_plans: pooled_expr_plans,
        suspension_plans: pooled_suspensions,
        // Schema-wide static fast-path capability bitflags.
        capabilities,
        // Deduplicated namespace environments and sorted property-level overrides.
        namespace_envs,
        prop_ns_overrides,
        term_reachable_qnames,
        term_deferred_sdes,
    });
    Ok(schema)
}

/// Computes deduplicated reachable non-hidden element `QName`s for every `Sequence`, `Choice`,
/// and `GroupRef` term in `semantic_terms` (`P2`).
fn compute_term_reachable_qnames(
    terms: &[Option<SemanticTerm>],
) -> Vec<Option<alloc::boxed::Box<[dfdl_types::types::QName]>>> {
    fn visit(
        terms: &[Option<SemanticTerm>],
        id: NodeId,
        visited: &mut Vec<NodeId>,
        out: &mut Vec<dfdl_types::types::QName>,
    ) {
        if visited.contains(&id) {
            return;
        }
        visited.push(id);
        let Some(term) = terms.get(id.0 as usize).and_then(|o| o.as_ref()) else {
            return;
        };
        match &term.kind {
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                if !term.framing.is_hidden
                    && !out.iter().any(|qn| {
                        qn.local_name == term.name.local_name && qn.namespace == term.name.namespace
                    })
                {
                    out.push(term.name.clone());
                }
            }
            SemanticTermKind::Sequence(seq) => {
                for m in &seq.members {
                    visit(terms, m.member_id, visited, out);
                }
            }
            SemanticTermKind::Choice(ch) => {
                for b in &ch.branches {
                    visit(terms, b.branch_id, visited, out);
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                visit(terms, gref.immediate_target, visited, out);
            }
        }
    }

    let mut table = Vec::with_capacity(terms.len());
    let mut visited = Vec::new();
    for term_opt in terms {
        let entry = match term_opt.as_ref() {
            Some(term)
                if matches!(
                    term.kind,
                    SemanticTermKind::Sequence(_)
                        | SemanticTermKind::Choice(_)
                        | SemanticTermKind::GroupRef(_)
                ) =>
            {
                visited.clear();
                let mut out = Vec::new();
                visit(terms, term.id, &mut visited, &mut out);
                Some(out.into_boxed_slice())
            }
            _ => None,
        };
        table.push(entry);
    }
    table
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
        crate::ir::validation::validate_sir_semantic_parts(&hir, &semantic)?;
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
        crate::ir::validation::validate_sir_semantic_parts(hir, &semantic)?;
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
        if let Err(err) = crate::ir::validation::validate_sir_semantic_parts(&hir, &semantic) {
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
