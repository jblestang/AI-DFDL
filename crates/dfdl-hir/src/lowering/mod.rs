//! HIR-to-SIR schema lowering (`SemanticLowerer`).

pub mod analysis;
pub mod calendar;
pub mod choice;
pub mod codec;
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

use alloc::vec;
use alloc::vec::Vec;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::expr::properties::PropertyKeyName;
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::schema::common::CompiledEscapeScheme;
use dfdl_core::schema::semantic::arena_eligibility;
use dfdl_core::schema::semantic::lowering::{
    codec_matches_simple_type, expr_ast_references_variable, expr_ast_uses_length_fn,
    intern_u16_pool, DISALLOWED_CONST_LEN_EFFECTS,
};
use dfdl_core::schema::semantic::{
    BinaryFormatPlan, BinaryFormatPlanId, BitLengthBounds, CalendarPlan, CalendarPlanId,
    ChoiceParseDispatch, ChoicePlan, CompiledStaticDelimiter, CompiledValidationPlan,
    ContentBoundary, DelimiterKind, EffectFlags, ExprId,
    EncodingId, EscapeSchemeId, ExtendedFramingId, ExtendedFramingPlan, FramingPlan,
    LoweredVarStmt, NamespaceEnvId, NilPlan, NilPlanId, OccurrencePlan, PhysicalCodecPlan,
    Presence, PropertyIntrospectionId, PropertyIntrospectionPlan, ResolvedGroupRef,
    RuntimeTunables, RuntimeValue, SchemaCapabilities, SemanticSchema, SemanticTerm, SemanticTermKind,
    SequencePlan, StatementFlags, StatementPlan, StatementPlanId, StaticDelimId, SuspensionPlan, SuspensionPlanId, TermAnalysis,
    TermExprPlan, TermExprPlanId, TextFormatPlan, TextFormatPlanId,
};
use dfdl_core::schema::types::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, DfdlProp, NodeId,
    OccursCountKind, SequenceKind,
};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_SCHEMA_TERMS};
use dfdl_types::UnqualifiedPathStepPolicy;
use self::expr_plan::LoweredExprPlans;
use crate::ir::{
    CompiledSchema, CompiledTerm, CompiledType, ResolvedProperties, TermKind,
};

/// Lowers a slice of HIR [`CompiledTerm`]s into a [`SemanticSchema`].
pub fn lower_schema_from_terms(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<SemanticSchema> {
    try_lower_with_context(root_element_id, terms, variable_map, unqualified_path_step_policy)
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
        // Compute dense `NodeId`-indexed table capacity so every term occupies slot `term.id.0`.
        let max_id = terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
        let slot_len = if terms.is_empty() {
            0
        } else {
            max_id.saturating_add(1)
        };
        // Reject oversized schemas or sparse `NodeId` tables before allocating per-slot vectors.
        if terms.len() > MAX_COMPILE_SCHEMA_TERMS || slot_len > MAX_COMPILE_SCHEMA_TERMS {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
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
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Internal HIR invariant error: conflicting constant length and length_prop",
                    ));
                }
            }
        }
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
        for term in terms {
            let slot = term.id.0 as usize;
            // Record term-local effect bitflags (variables, asserts, IVC/OVC, layers, dynamic props).
            if let Some(slot_eff) = local_effects.get_mut(slot) {
                *slot_eff = analysis::effect_flags_from_properties(&term.properties);
            }
            // Lower raw framing properties (`alignment`, `skip`, `lengthKind`, `bitOrder`, `fillByte`);
            // pool handles (`encoding_id`, delimiters, etc.) are bound later in Phase 10.
            if let Some(framing_slot) = framings.get_mut(slot) {
                *framing_slot = Some(framing::framing_plan_from_term(term));
            }
            // Extract `dfdl:assert`, `dfdl:discriminator`, `setVariable`, and `newVariableInstance` metadata.
            if let Some(stmt_slot) = statements.get_mut(slot) {
                *stmt_slot = Some(validation::statement_plan_from_term(term));
            }
            // Only `xs:element` terms carry validation plans; only simple elements carry wire codecs.
            if let TermKind::Element(ref elem) = term.kind {
                // Capture `@fixed`, XSD simple-type facets, `stringAsXml`, and `dfdlx:repType` metadata.
                if let Some(val_slot) = validations.get_mut(slot) {
                    *val_slot = Some(validation::validation_plan_from_term(term));
                }
                // Build the scalar physical wire codec for simple elements; complex elements delegate
                // physical encoding/decoding to their child model group.
                if let CompiledType::Simple(st) = elem.type_ir {
                    if let Some(codec_slot) = codecs.get_mut(slot) {
                        *codec_slot = Some(codec::codec_from_simple_type(st, &term.properties));
                    }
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
        let default_analysis = TermAnalysis::new(
            // `has_representation`: sparse unused slot has no representation.
            false,
            // `requires_representation`: sparse slot requires no wire consumption.
            false,
            // `has_required_zero_repr_work`: no mandatory IVC evaluation.
            false,
            // `can_suspend`: default non-suspending placeholder.
            false,
            // `presence`: default non-optional presence prior to lowering.
            Presence::RequiredSingle,
            // `bit_length`: conservative unbounded placeholder prior to traversal.
            BitLengthBounds::Range { min: 0, max: None },
            // `local_effects` and `subtree_effects`: initialized to empty.
            EffectFlags::NONE,
            EffectFlags::NONE,
            // `can_be_empty`: false until computed by DFS.
            false,
            // `constant_content_and_value_bits`: disabled until proven sound.
            None,
        );
        // Memoized per-slot `TermAnalysis` table populated bottom-up across the schema DAG.
        let mut analyses: Vec<TermAnalysis> = vec![default_analysis; slot_len];
        // Completion bitset indicating which slots hold finalized `TermAnalysis` results.
        let mut computed: Vec<bool> = vec![false; slot_len];
        // Active DFS guard bitset detecting malformed cyclic schemas during recursion.
        let mut visiting: Vec<bool> = vec![false; slot_len];

        for term in terms {
            // Each call memoizes `term.id` and any unvisited descendants in `analyses`.
            lower_term_recursive(
                terms,
                term.id,
                0,
                &codecs,
                &framings,
                &local_effects,
                &can_be_empty,
                &mut visiting,
                &mut computed,
                &mut analyses,
            )?;
        }

        // Phase 6: Lower all DFDL expressions, path bindings, and suspension reachability plans.
        // Produces the unified `ExprId` inventory, per-term `TermExprPlan` / `SuspensionPlan` tables,
        // and the schema-wide `unparsed_start_bits_req` conservative requirement.
        let LoweredExprPlans {
            expr_plans,
            suspensions,
            expr_inventory,
            unparsed_start_bits_req,
        } = expr_plan::lower_expr_and_suspension_plans(
            root_element_id,
            terms,
            variable_map,
            unqualified_path_step_policy,
            slot_len,
        )?;

        // Bind lowered `ExprId` handles for `dfdl:discriminator` and `dfdl:assert` onto each `StatementPlan`
        // so runtime statement evaluation reads pre-compiled expression entries directly.
        for entry in &expr_inventory {
            if let Some(Some(sp)) = statements.get_mut(entry.owner.0 as usize) {
                match entry.origin {
                    // Each term has at most one `dfdl:discriminator` expression.
                    dfdl_core::schema::semantic::expr_plan::ExprOrigin::Discriminator => {
                        sp.discriminator_expr = Some(entry.id);
                    }
                    // Preserve declaration order of `dfdl:assert` test expressions.
                    dfdl_core::schema::semantic::expr_plan::ExprOrigin::Assert(_) => {
                        sp.assert_exprs.push(entry.id);
                    }
                    // Non-statement expressions (length, occursCount, IVC/OVC, etc.) live on `TermExprPlan`.
                    _ => {}
                }
            }
        }

        // Phase 7: Lower `xs:choice` dispatch tables, attaching prebound `choiceDispatchKey` ops when available.
        let mut choices: Vec<Option<ChoicePlan>> = vec![None; slot_len];
        for term in terms {
            if let TermKind::Choice(ref ch) = term.kind {
                let slot = term.id.0 as usize;
                // Locate any zero-AST-walk `BoundExprOp` compiled for this choice's dispatch key expression.
                let dispatch_bound_op = expr_plans
                    .get(slot)
                    .and_then(|ep| {
                        ep.expr_ids
                            .iter()
                            .copied()
                            .filter_map(|eid| expr_inventory.get(eid.0 as usize))
                            .find(|e| e.origin == dfdl_core::schema::semantic::expr_plan::ExprOrigin::ChoiceDispatchKey)
                            .and_then(|e| e.bound_op.as_ref())
                    });
                if let Some(choice_slot) = choices.get_mut(slot) {
                    *choice_slot = Some(choice::lower_choice_plan(
                        terms,
                        term,
                        ch,
                        &can_be_empty,
                        &skippable,
                        dispatch_bound_op,
                    ));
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
            if let Some(plan) = calendar::calendar_plan_from_props_any(elem_simple_type, &term.properties) {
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
                        *occ_slot = Some(sequence::lower_occurrence_plan(term, elem, elem_can_be_empty));
                    }
                }
                // Sequence terms lower member ordering and attempt fixed-binary fusion within budget.
                TermKind::Sequence(seq) => {
                    if let Some(seq_slot) = sequences.get_mut(slot) {
                        *seq_slot = Some(sequence::sequence_plan_try_lower_with_budget(
                            terms,
                            &analyses,
                            &suspensions,
                            term,
                            seq,
                            &term_calendars,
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
        let mut has_length_fn_fallback_raw = false;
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
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: namespace environment pool index overflow",
                    )
                });
            }
            let idx = u32::try_from(pool.len()).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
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
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing TermAnalysis slot",
                ));
            };
            let Some(mut framing) = framings.get_mut(slot).and_then(Option::take) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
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
                Some(plan) => Some(intern_u16_pool(
                    &mut nil_plans,
                    plan,
                    NilPlanId,
                    "Implementation Limit Exceeded: nil plan pool index overflow",
                )?),
                None => None,
            };
            // Reuse calendar handle interned earlier in Phase 8.
            framing.calendar_plan_id = term_calendars.get(slot).copied().flatten();
            // Intern `TextFormatPlan` only when text formatting differs from defaults.
            framing.text_format_id = match format::text_format_plan_from_props(&term.properties) {
                Some(plan) => Some(intern_u16_pool(
                    &mut text_formats,
                    plan,
                    TextFormatPlanId,
                    "Implementation Limit Exceeded: text format pool index overflow",
                )?),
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

            // Intern cold extended framing and scan raw IVC/OVC fallbacks for length functions.
            let ext_framing_plan = format::extended_framing_plan_from_props(&term.properties);
            if let Some(ref ef) = ext_framing_plan {
                // Unparsed IVC/OVC fallback strings must still trigger `HAS_LENGTH_FN_EXPRS`
                // conservatively if they mention `valueLength` or `contentLength`.
                if ef.ivc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) || ef.ovc_fallback_raw.as_deref().is_some_and(|s| {
                    s.contains("valueLength") || s.contains("contentLength")
                }) {
                    has_length_fn_fallback_raw = true;
                }
            }
            framing.extended_framing_id = match ext_framing_plan {
                Some(plan) => Some(intern_u16_pool(
                    &mut extended_framing,
                    plan,
                    ExtendedFramingId,
                    "Implementation Limit Exceeded: extended framing pool index overflow",
                )?),
                None => None,
            };
            // Intern cold `dfdl:property()` introspection table separately from hot `SemanticTerm`.
            if let Some(pi_slot) = term_introspection_ids.get_mut(slot) {
                *pi_slot = match format::property_introspection_plan_from_term(term) {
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
            // Any dynamic byte order, dynamic encoding, or unsignaled UTF requires runtime BOM/encoding tracking.
            if framing.unsignaled_utf_bits != 0
                || framing.has_dynamic_byte_order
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
                        && (prop_key
                            .as_known()
                            .is_some_and(|pk| pk.allows_expression())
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
            let Some(mut statements) = statements.get_mut(slot).and_then(Option::take) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing StatementPlan slot",
                ));
            };
            let Some(expr_plan) = expr_plans.get(slot).cloned() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing TermExprPlan slot",
                ));
            };
            // Bind resolved `VarSlot` and `ExprId` handles onto `dfdl:setVariable` statements.
            if let Some(set_vars) = statements.set_vars.as_mut() {
                for (idx, dst) in set_vars.iter_mut().enumerate() {
                    // Attach the resolved target variable slot index.
                    dst.slot = expr_plan.set_var_slots.get(idx).copied().flatten();
                    // Only attach `expr_id` when the statement had a parsed expression AST.
                    if term
                        .properties
                        .set_variables_compiled
                        .get(idx)
                        .is_some_and(|(_, ast_opt, _)| ast_opt.is_some())
                    {
                        dst.expr_id = expr_plan.set_var_exprs.get(idx).copied().flatten();
                    }
                }
            } else if !expr_plan.set_var_slots.is_empty() {
                // Materialize `set_vars` when `StatementPlan::from_term` omitted it or slots were bound later.
                let set_var_lines = term
                    .properties
                    .ext
                    .as_deref()
                    .map(|e| e.set_variable_lines.as_slice())
                    .unwrap_or(&[]);
                statements.set_vars = Some(
                    term.properties
                        .set_variables_compiled
                        .iter()
                        .enumerate()
                        .map(|(idx, (qn, ast_opt, raw))| LoweredVarStmt {
                            // Target variable `QName`.
                            var_name: qn.clone(),
                            // Resolved `VariableMap` slot for this variable.
                            slot: expr_plan.set_var_slots.get(idx).copied().flatten(),
                            // Compiled `ExprId` only when dynamic expression syntax was parsed.
                            expr_id: if ast_opt.is_some() {
                                expr_plan.set_var_exprs.get(idx).copied().flatten()
                            } else {
                                None
                            },
                            // Store static string literal when no expression AST is present.
                            literal_value: ast_opt.is_none().then(|| raw.clone()),
                            // Original XSD line number for runtime error diagnostics.
                            source_line: set_var_lines.get(idx).copied().flatten(),
                        })
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                );
            }
            // Bind resolved `VarSlot` and `ExprId` handles onto `dfdl:newVariableInstance` statements.
            if let Some(nvi_vars) = statements.nvi_vars.as_mut() {
                for (idx, dst) in nvi_vars.iter_mut().enumerate() {
                    // Attach the resolved target variable slot index.
                    dst.slot = expr_plan.nvi_var_slots.get(idx).copied().flatten();
                    // Attach compiled default-value `ExprId` only when an AST exists.
                    if term
                        .properties
                        .new_variable_instances_compiled
                        .get(idx)
                        .is_some_and(|(_, ast_opt, _)| ast_opt.is_some())
                    {
                        dst.expr_id = expr_plan.nvi_exprs.get(idx).copied().flatten();
                    }
                }
            } else if !expr_plan.nvi_var_slots.is_empty() {
                // Materialize `nvi_vars` from compiled HIR declarations when `StatementPlan::from_term`
                // deferred allocation until `VarSlot` binding.
                let nvi_lines = term
                    .properties
                    .ext
                    .as_deref()
                    .map(|e| e.new_variable_instance_lines.as_slice())
                    .unwrap_or(&[]);
                statements.nvi_vars = Some(
                    term.properties
                        .new_variable_instances_compiled
                        .iter()
                        .enumerate()
                        .map(|(idx, (qn, ast_opt, raw_opt))| LoweredVarStmt {
                            // Scoped variable `QName`.
                            var_name: qn.clone(),
                            // Resolved `VariableMap` slot pushed/popped across this term's lifetime.
                            slot: expr_plan.nvi_var_slots.get(idx).copied().flatten(),
                            // Optional compiled `defaultValue` expression handle.
                            expr_id: if ast_opt.is_some() {
                                expr_plan.nvi_exprs.get(idx).copied().flatten()
                            } else {
                                None
                            },
                            // Optional static literal `defaultValue` when not an expression.
                            literal_value: if ast_opt.is_none() {
                                raw_opt.clone()
                            } else {
                                None
                            },
                            // Original XSD line number for runtime error diagnostics.
                            source_line: nvi_lines.get(idx).copied().flatten(),
                        })
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                );
            }
            let Some(suspension) = suspensions.get(slot).cloned() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR lowering error: missing SuspensionPlan slot",
                ));
            };
            // Construct kind-specific `SemanticTermKind`, binding expression IDs onto scalar codecs
            // and propagating interned separator handles onto `SequencePlan`.
            let kind = match &term.kind {
                TermKind::Element(elem) => {
                    // Take precomputed occurrence and validation plans for this element slot.
                    let Some(occurrence) = occurrences.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing OccurrencePlan slot",
                        ));
                    };
                    let Some(validation) = validations.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing CompiledValidationPlan slot",
                        ));
                    };
                    match elem.type_ir {
                        // Simple element: bind dynamic expression IDs onto its physical wire codec.
                        CompiledType::Simple(st) => {
                            let Some(mut codec) = codecs.get_mut(slot).and_then(Option::take) else {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::InternalInvariant,
                                    "Internal SIR lowering error: missing PhysicalCodecPlan for simple element",
                                ));
                            };
                            // Replace placeholder `RuntimeValue::Dynamic(None)` handles with bound `ExprId`s.
                            codec.bind_expr_ids(&expr_plan);
                            SemanticTermKind::SimpleElement {
                                simple_type: st,
                                is_nillable: elem.is_nillable,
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
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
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
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Internal SIR lowering error: missing ChoicePlan slot",
                        ));
                    };
                    SemanticTermKind::Choice(choice_plan)
                }
                TermKind::GroupRef(_) => {
                    // Take pre-resolved `ResolvedGroupRef` chain metadata.
                    let Some(gref_plan) = group_refs.get_mut(slot).and_then(Option::take) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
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
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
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
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: suspension plan pool index overflow",
                        )
                    })?;
                    Some(SuspensionPlanId(idx))
                } else {
                    let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: suspension plan pool index overflow",
                        )
                    })?;
                    pooled_suspensions.push(suspension);
                    Some(SuspensionPlanId(idx))
                }
            } else {
                // Pool exceeded 128 unique plans: append unconditionally without linear deduplication.
                let idx = u32::try_from(pooled_suspensions.len()).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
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
        let has_length_fn_exprs = has_length_fn_fallback_raw
            || expr_inventory.iter().any(|entry| {
                !entry.parsed
                    || entry.deps.uses_length_fn
                    || entry.deps.uses_dynamic_property_fn
                    || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
            });
        let capabilities = SchemaCapabilities::from_flags(
            has_hidden_groups,
            has_length_fn_exprs,
            has_dynamic_bo_enc_or_unsignaled_utf,
        );

        // Built-in `dfdl:*` predefined variables occupy the first 4 slots; user variables (`len > 4`),
        // variable-mutating statements, layers, or `$var` references require mutable runtime variable maps.
        let has_runtime_variables = variable_map.variables.len() > 4
            || local_effects.iter().any(|eff| {
                eff.intersects(
                    EffectFlags::HAS_SET_VARIABLE
                        .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
                        .union(EffectFlags::HAS_LAYER),
                )
            })
            || expr_inventory
                .iter()
                .any(|entry| entry.ast.as_ref().is_some_and(expr_ast_references_variable));

        // Assemble immutable `SemanticSchema` with default tunables/empty warnings (attached later
        // by `SemanticLowerer` via `set_schema_metadata`).
        let mut schema = SemanticSchema {
            // Schema entry-point element ID.
            root_element_id,
            // Dense `NodeId`-indexed table of lowered `SemanticTerm`s.
            terms: semantic_terms,
            // Unified compiled XPath expression inventory indexed by `ExprId`.
            expr_inventory,
            // Conservative schema-wide bit-offset tracking requirement for unparsing.
            unparsed_start_bits_req,
            // Read-only variable table template cloned at runtime only if needed.
            variable_map: variable_map.clone(),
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
        };
        let direct_parse = arena_eligibility::compute_direct_arena_parse(&schema);
        let direct_unparse = arena_eligibility::compute_direct_arena_unparse(&schema);
        schema.capabilities = schema
            .capabilities
            .with_direct_arena(direct_parse, direct_unparse);
        Ok(schema)
    }

    /// Verifies post-lowering Semantic IR structural completeness, graph correspondence,
    /// bound [`ExprId`] integrity, physical/logical type compatibility, and optimization invariants.
    ///
    /// Cross-checks every lowered `SemanticTerm` against the source HIR `CompiledTerm` slice
    /// to catch pool-interning mismatches, dangling handles, bit-length contradictions,
    /// invalid fixed-binary fusion steps, out-of-range choice dispatch targets, unresolved
    /// non-cyclic `GroupRef` targets, malformed `BoundExprOp` bounds, or missing capability bits.
    ///
    /// # Arguments
    ///
    /// - `terms`: Original HIR `CompiledTerm` slice used to produce `self`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all SIR-to-HIR correspondence and internal invariants hold.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` on the first violated invariant.
    pub fn verify_invariants(schema: &SemanticSchema, terms: &[CompiledTerm]) -> DFDLResult<()> {
        // Helper closure formatting internal invariant errors concisely.
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // Helper verifying that `eid` resolves in `expr_inventory` and belongs to `expected_owner`.
        let verify_expr_id = |eid: ExprId, expected_owner: NodeId| -> DFDLResult<()> {
            let Some(entry) = schema.expr_entry(eid) else {
                return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
            };
            if entry.id != eid || entry.owner != expected_owner {
                return missing(
                    "Internal SIR invariant error: ExprId entry id/owner mismatch",
                );
            }
            Ok(())
        };

        // Validate every HIR term slot against its lowered `SemanticTerm`.
        for term in terms {
            // Confirm dense `NodeId`-indexed lowering populated every HIR term slot.
            let Some(sem_term) = schema.semantic_term(term.id) else {
                return missing("Internal SIR invariant error: missing SemanticTerm slot");
            };
            // Verify interned framing and format pool handles match fresh HIR lowering.
            // Check 1: interned `EncodingId` resolves to the exact HIR encoding.
            if schema.encoding(sem_term.framing.encoding_id) != &term.properties.encoding {
                return missing(
                    "Internal SIR invariant error: FramingPlan encoding pool mismatch",
                );
            }
            // Check 2: interned `EscapeSchemeId` matches HIR `escape_scheme`.
            if schema.term_escape_scheme(term.id) != term.properties.escape_scheme.as_deref() {
                return missing(
                    "Internal SIR invariant error: FramingPlan escape scheme pool mismatch",
                );
            }
            // Check 3: interned `NilPlanId` matches freshly lowered `NilPlan::from_term`.
            if schema.term_nil_plan(term.id) != framing::nil_plan_from_term(term).as_ref() {
                return missing(
                    "Internal SIR invariant error: FramingPlan nil plan pool mismatch",
                );
            }
            // Resolve optional simple type so `CalendarPlan::from_props_any` checks date/time codecs accurately.
            let elem_simple_type = match term.kind {
                TermKind::Element(ref elem) => match elem.type_ir {
                    CompiledType::Simple(st) => Some(st),
                    CompiledType::Complex(_) => None,
                },
                _ => None,
            };
            // Check 4: interned `CalendarPlanId` matches `CalendarPlan::from_props_any`.
            if schema.term_calendar(term.id)
                != calendar::calendar_plan_from_props_any(elem_simple_type, &term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan calendar plan pool mismatch",
                );
            }
            // Check 5: interned `TextFormatPlanId` matches `TextFormatPlan::from_props`.
            if schema.term_text_format(term.id)
                != format::text_format_plan_from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan text format pool mismatch",
                );
            }
            // Check 6: interned `BinaryFormatPlanId` matches `BinaryFormatPlan::from_props`.
            if schema.term_binary_format(term.id)
                != format::binary_format_plan_from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan binary format pool mismatch",
                );
            }
            // Verify HIR `length` and `length_prop` remain consistent and match `explicit_length`.
            // Conflicting values indicate a broken HIR compilation invariant.
            if let (Some(len), Some(DfdlProp::Constant(prop_len))) =
                (term.properties.length, term.properties.length_prop.as_ref())
            {
                if len != *prop_len {
                    return missing(
                        "Internal HIR invariant error: conflicting constant length and length_prop",
                    );
                }
            }
            // Lowered `FramingPlan::explicit_length` must reflect the effective constant length.
            let expected_const_len = term
                .properties
                .length
                .or_else(|| term.properties.length_prop.as_ref().and_then(|p| p.as_constant().copied()));
            if sem_term.framing.explicit_length != expected_const_len {
                return missing(
                    "Internal SIR invariant error: FramingPlan explicit_length mismatch with HIR constant length",
                );
            }
            // Check 7: interned `ExtendedFramingId` matches fresh `ExtendedFramingPlan::from_props`.
            if schema.term_extended_framing(term.id)
                != format::extended_framing_plan_from_props(&term.properties).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: FramingPlan extended framing pool mismatch",
                );
            }
            // Check 8: interned `PropertyIntrospectionId` matches fresh `PropertyIntrospectionPlan::from_term`.
            if schema.term_property_introspection(term.id)
                != format::property_introspection_plan_from_term(term).as_ref()
            {
                return missing(
                    "Internal SIR invariant error: SemanticSchema property introspection pool mismatch",
                );
            }
            // Verify every interned static delimiter literal matches the HIR property/raw text.
            for (kind, prop, raw) in [
                (
                    sem_term.framing.initiator,
                    term.properties.initiator_prop.as_ref(),
                    term.properties.initiator_str(),
                ),
                (
                    sem_term.framing.terminator,
                    term.properties.terminator_prop.as_ref(),
                    term.properties.terminator_str(),
                ),
                (
                    sem_term.framing.separator,
                    term.properties.separator_prop.as_ref(),
                    term.properties.separator_str(),
                ),
            ] {
                if let DelimiterKind::Static(sd_id) = kind {
                    // Static delimiter handles must resolve to the exact literal source string.
                    let expected = match prop {
                        Some(DfdlProp::Constant(s)) => Some(s.as_str()),
                        Some(DfdlProp::Expression(_)) => None,
                        None => raw,
                    };
                    if schema.static_delim(sd_id).map(|sd| sd.raw.as_ref()) != expected {
                        return missing(
                            "Internal SIR invariant error: FramingPlan static delimiter pool mismatch",
                        );
                    }
                }
            }
            // Verify statement flags, assert/discriminator payloads, and namespace bindings.
            let expected_stmts = validation::statement_plan_from_term(term);
            let Some(sem_stmts) = schema.statement_plan(sem_term.id) else {
                return missing("Internal SIR invariant error: out-of-bounds StatementPlanId handle");
            };
            // Inline 1-byte `stmt_flags` must agree with the pooled `StatementPlan`.
            if sem_term.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            // Assert and discriminator lists must match HIR statement extraction verbatim.
            if sem_stmts.asserts != expected_stmts.asserts
                || sem_stmts.discriminator != expected_stmts.discriminator
            {
                return missing(
                    "Internal SIR invariant error: StatementPlan asserts/discriminator mismatch",
                );
            }
            // Interned `ns_env_id` must resolve to the exact in-scope namespace slice on HIR.
            if schema.namespaces(sem_term.ns_env_id) != term.properties.in_scope_namespaces.as_slice()
            {
                return missing(
                    "Internal SIR invariant error: SemanticTerm namespace environment pool mismatch",
                );
            }

            // Verify static bit-length bounds ordering (`min <= max`) and constant-length soundness.
            if let Some(max_bits) = sem_term.analysis.bit_length.max_bits() {
                if sem_term.analysis.bit_length.min_bits() > max_bits {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis bit_length min > max",
                    );
                }
            }
            if let Some(const_bits) = sem_term.analysis.constant_content_and_value_bits() {
                // Reject `constant_content_and_value_bits` whenever local or subtree effects
                // disallow O(1) constant measurement.
                if sem_term
                    .analysis
                    .local_effects
                    .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                    || sem_term
                        .analysis
                        .subtree_effects
                        .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                {
                    return missing(
                        "Internal SIR invariant error: constant_content_and_value_bits set despite disallowed effect flags",
                    );
                }
                // Constant bit count must fall inside `[min_bits, max_bits]`.
                if sem_term.analysis.bit_length.min_bits() > const_bits
                    || sem_term
                        .analysis
                        .bit_length
                        .max_bits()
                        .is_some_and(|max_b| max_b < const_bits)
                {
                    return missing(
                        "Internal SIR invariant error: constant_content_and_value_bits inconsistent with bit_length bounds",
                    );
                }
            }

            // Verify every `ExprId` referenced in `TermExprPlan` resolves and is owned by `term.id`.
            let Some(ep) = schema.expr_plan(sem_term.id) else {
                return missing("Internal SIR invariant error: out-of-bounds TermExprPlanId handle");
            };
            // Check general per-term expression list.
            for &eid in &ep.expr_ids {
                verify_expr_id(eid, term.id)?;
            }
            // Check O(1) direct expression handles.
            for direct in [
                ep.ivc_expr,
                ep.ovc_expr,
                ep.length_expr,
                ep.occurs_count_expr,
                ep.choice_dispatch_expr,
                ep.discriminator_expr,
                ep.discriminator_msg_expr,
                ep.initiator_expr,
                ep.terminator_expr,
                ep.separator_expr,
                ep.encoding_expr,
                ep.byte_order_expr,
                ep.binary_float_rep_expr,
            ]
            .into_iter()
            .flatten()
            {
                verify_expr_id(direct, term.id)?;
            }
            // Check paired `assert` test/message expressions and variable statement expressions.
            for &(test_eid, msg_eid) in &ep.assert_exprs {
                if let Some(eid) = test_eid {
                    verify_expr_id(eid, term.id)?;
                }
                if let Some(eid) = msg_eid {
                    verify_expr_id(eid, term.id)?;
                }
            }
            // Verify `setVariable` expression handles.
            for &sv_eid in ep.set_var_exprs.iter().flatten() {
                verify_expr_id(sv_eid, term.id)?;
            }
            // Verify `newVariableInstance` expression handles.
            for &nvi_eid in ep.nvi_exprs.iter().flatten() {
                verify_expr_id(nvi_eid, term.id)?;
            }

            // Verify kind-specific topological plans, codecs, and fusion/dispatch invariants.
            match (&term.kind, &sem_term.kind) {
                (TermKind::Element(elem), SemanticTermKind::SimpleElement { codec, .. }) => {
                    // Simple element must have `CompiledType::Simple`, matching codec, and bound dynamic props.
                    let CompiledType::Simple(st) = elem.type_ir else {
                        return missing(
                            "Internal SIR invariant error: SimpleElement plan attached to non-simple element",
                        );
                    };
                    if !codec_matches_simple_type(codec, st) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    schema.verify_codec_runtime_values(term.id, codec, ep)?;
                }
                (TermKind::Element(elem), SemanticTermKind::ComplexElement { .. }) => {
                    // Complex element must have `CompiledType::Complex` with a valid child slot.
                    let CompiledType::Complex(child_id) = elem.type_ir else {
                        return missing(
                            "Internal SIR invariant error: SemanticTerm kind mismatch for complex element",
                        );
                    };
                    if schema.semantic_term(child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                (TermKind::Sequence(seq), SemanticTermKind::Sequence(seq_plan)) => {
                    // Sequence member list must correspond 1-to-1 with HIR members and resolve in `terms`.
                    if seq_plan.members.len() != seq.members.len() {
                        return missing(
                            "Internal SIR invariant error: SequencePlan member count mismatch",
                        );
                    }
                    for (mp, &mid) in seq_plan.members.iter().zip(seq.members.iter()) {
                        if mp.member_id != mid || schema.semantic_term(mid).is_none() {
                            return missing(
                                "Internal SIR invariant error: SequencePlan member mismatch or missing slot",
                            );
                        }
                    }
            // Validate fused fixed-binary sequence steps: positive counts, valid element
            // targets, overflow-free bit arithmetic, and exact `total_bits` sum.
            if let Some(ref fb) = seq_plan.fixed_binary {
                // Empty step lists or zero total bits cannot drive fixed-binary fusion.
                if fb.steps.is_empty() || fb.total_bits == 0 {
                    return missing(
                        "Internal SIR invariant error: FixedBinarySequencePlan must have at least one step and non-zero total_bits",
                    );
                }
                let mut sum_bits: usize = 0;
                for step in &fb.steps {
                    // Each fused step must point to an existing HIR `Element` term.
                    let Some(step_term) = find_term(terms, step.term_id) else {
                        return missing(
                            "Internal SIR invariant error: FixedBinaryFieldStep term_id out of bounds",
                        );
                    };
                    // Fixed-binary fusion only supports leaf element reads/writes, not groups.
                    if !matches!(step_term.kind, TermKind::Element(_)) {
                        return missing(
                            "Internal SIR invariant error: FixedBinaryFieldStep must reference Element",
                        );
                    }
                    // Fused fields must have positive occurrence repeat count and bit width.
                    if step.repeat_count == 0 || step.bits_per_occ == 0 {
                        return missing(
                            "Internal SIR invariant error: FixedBinaryFieldStep repeat_count and bits_per_occ must be positive",
                        );
                    }
                    // Multiply `bits_per_occ * repeat_count` and accumulate using checked arithmetic
                    // so overflowing step totals fail validation instead of wrapping silently.
                    let Some(step_total) = usize::try_from(step.repeat_count)
                        .ok()
                        .and_then(|r| step.bits_per_occ.checked_mul(r))
                    else {
                        return missing(
                            "Internal SIR invariant error: FixedBinaryFieldStep bit count overflow",
                        );
                    };
                    let Some(next_sum) = sum_bits.checked_add(step_total) else {
                        return missing(
                            "Internal SIR invariant error: FixedBinarySequencePlan total_bits overflow",
                        );
                    };
                    sum_bits = next_sum;
                }
                // Total fused bits must equal the exact sum across all step spans.
                if sum_bits != fb.total_bits {
                    return missing(
                        "Internal SIR invariant error: FixedBinarySequencePlan total_bits mismatch",
                    );
                }
            }
                }
                (TermKind::Choice(ch), SemanticTermKind::Choice(ch_plan)) => {
                    // Choice branch list must correspond 1-to-1 with HIR branches and resolve in `terms`.
                    if ch_plan.branches.len() != ch.branches.len() {
                        return missing(
                            "Internal SIR invariant error: ChoicePlan branch count mismatch",
                        );
                    }
                    for (bp, &bid) in ch_plan.branches.iter().zip(ch.branches.iter()) {
                        if bp.branch_id != bid || schema.semantic_term(bid).is_none() {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan branch mismatch or missing slot",
                            );
                        }
                    }
                    // Ensure every direct dispatch map, range, and lookahead table entry points
                    // to an actual branch of this `xs:choice` and obeys `[1..=64]` bit bounds.
                    if let ChoiceParseDispatch::Direct {
                        exact_keys,
                        key_ranges,
                        lookahead,
                        ..
                    } = &ch_plan.parse_dispatch
                    {
                        // Every exact integer/string dispatch key must target a declared branch.
                        for &bid in exact_keys.values() {
                            if !ch.branches.contains(&bid) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan exact key references non-branch NodeId",
                                );
                            }
                        }
                        // Every `xs:choiceBranchKey` range must target a declared branch.
                        for kr in key_ranges {
                            if !ch.branches.contains(&kr.branch_id) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan key range references non-branch NodeId",
                                );
                            }
                        }
                        // Validate precomputed bit-lookahead dispatch tables (`byte_lut` and `int_keys`).
                        if let Some(la) = lookahead {
                            // Lookahead peeks fit in a single `u64` (`1..=64` bits).
                            if !(1..=64).contains(&la.bit_count) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan lookahead bit_count out of range",
                                );
                            }
                            // Every populated slot in the 256-entry byte LUT must belong to `ch.branches`.
                            if let Some(ref lut) = la.byte_lut {
                                for &bid in lut.iter().flatten() {
                                    if !ch.branches.contains(&bid) {
                                        return missing(
                                            "Internal SIR invariant error: ChoicePlan lookahead LUT references non-branch NodeId",
                                        );
                                    }
                                }
                            }
                            // Every fallback integer-key target must belong to `ch.branches`.
                            for &(_, bid) in &la.int_keys {
                                if !ch.branches.contains(&bid) {
                                    return missing(
                                        "Internal SIR invariant error: ChoicePlan lookahead key references non-branch NodeId",
                                    );
                                }
                            }
                        }
                    }
                    // Optional default-empty unparse branch must be a valid member of `ch.branches`.
                    if let Some(def_bid) = ch_plan.default_empty_branch {
                        if !ch.branches.contains(&def_bid) {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan default_empty_branch not in branches",
                            );
                        }
                    }
                }
                (TermKind::GroupRef(target_id), SemanticTermKind::GroupRef(gr_plan)) => {
                    // `ResolvedGroupRef` immediate target must match HIR, and both targets must exist.
                    if gr_plan.immediate_target != *target_id
                        || schema.semantic_term(gr_plan.immediate_target).is_none()
                        || schema.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target mismatch or missing slot",
                        );
                    }
                    // Non-cyclic chains shallower than `MAX_COMPILE_GRAPH_DEPTH` must resolve
                    // all the way to a non-`GroupRef` target (`Sequence` or `Choice`).
                    if let Some(target_sem) = schema.semantic_term(gr_plan.ultimate_target) {
                        if matches!(target_sem.kind, SemanticTermKind::GroupRef(_))
                            && !group_ref_has_cycle(terms, term.id)
                            && (gr_plan.chain_depth as usize)
                                < dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH
                        {
                            return missing(
                                "Internal SIR invariant error: non-cyclic GroupRef ultimate_target unresolved",
                            );
                        }
                    }
                }
                // Catch any variant mismatch between HIR `TermKind` and lowered `SemanticTermKind`.
                (TermKind::Element(elem), _)
                    if matches!(elem.type_ir, CompiledType::Simple(_)) =>
                {
                    return missing(
                        "Internal SIR invariant error: missing PhysicalCodecPlan for simple element",
                    );
                }
                (TermKind::Element(_), _) => {
                    return missing(
                        "Internal SIR invariant error: SemanticTerm kind mismatch for complex element",
                    );
                }
                (TermKind::Sequence(_), _) => {
                    return missing("Internal SIR invariant error: missing SequencePlan slot");
                }
                (TermKind::Choice(_), _) => {
                    return missing("Internal SIR invariant error: missing ChoicePlan slot");
                }
                (TermKind::GroupRef(_), _) => {
                    return missing("Internal SIR invariant error: missing ResolvedGroupRef slot");
                }
            }
        }
        // Collect `expr_inventory` handles into `BoundExprOp` checks and `ExprId` validation.
        for entry in &schema.expr_inventory {
            // Check 9: prebound fast-path ops only appear on valid parsed ASTs within lookahead limits.
            if let Some(ref bound) = entry.bound_op {
                // `BoundExprOp` may only be synthesized when the underlying expression parsed cleanly.
                if !entry.parsed || entry.ast.is_none() {
                    return missing(
                        "Internal SIR invariant error: BoundExprOp attached to unparsed or AST-less CompiledExprEntry",
                    );
                }
                // `LookAheadU64` reads at most 64 bits within a bounded 512-bit prefix window so
                // dispatch peeking never buffers unbounded input or shifts past `u64` width.
                if let dfdl_core::schema::semantic::expr_plan::BoundExprOp::LookAheadU64 { offset, bits, .. } = bound {
                    if *bits > 64 || offset.saturating_add(*bits) > 512 {
                        return missing(
                            "Internal SIR invariant error: BoundExprOp::LookAheadU64 exceeds 64-bit / 512-bit bounds",
                        );
                    }
                }
            }
        }
        // Check 10: Confirm schema-wide capability bits remain a sound over-approximation.
        schema.verify_capabilities()?;
        Ok(())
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
        RuntimeTunables {
            // Preserve signed 1-bit binary integer prohibition tunable.
            disallow_signed_integer_length_1bit: hir.disallow_signed_integer_length_1bit(),
            // Preserve parsed array `maxOccursBounds` limit (`None` = unlimited).
            max_occurs_bounds: hir.max_occurs_bounds(),
            // Preserve unqualified step namespace resolution mode (§18.4).
            unqualified_path_step_policy: hir.unqualified_path_step_policy(),
            // Preserve `xs:hexBinary` byte-length cap (`None` = unlimited).
            max_hex_binary_length_in_bytes: hir.max_hex_binary_length_in_bytes(),
            // Preserve skip-region safety cap for `leadingSkip` / `trailingSkip`.
            max_skip_length_in_bytes: hir.max_skip_length_in_bytes(),
            // Preserve strict XPath expression result coercion toggle.
            disallow_expression_result_coercion: hir.disallow_expression_result_coercion(),
        }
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
        // Step 2: Verify HIR-to-SIR structural correspondence and SIR-level semantic rules.
        verify_invariants(&semantic, hir.terms())?;
        crate::builder::validate_sir_semantic_parts(&hir, &semantic)?;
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
        // Step 1: Lower SIR from borrowed HIR terms and variable declarations.
        let mut semantic = try_lower_with_context(
            hir.root_element_id(),
            hir.terms(),
            hir.variable_map(),
            hir.unqualified_path_step_policy(),
        )?;
        // Step 2: Verify SIR invariants and SIR-level semantic constraints.
        verify_invariants(&semantic, hir.terms())?;
        crate::builder::validate_sir_semantic_parts(hir, &semantic)?;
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
        // Verify SIR structural invariants before running semantic or path validation.
        if let Err(err) = verify_invariants(&semantic, hir.terms()) {
            return Err((err, hir.into_warnings()));
        }
        // Validate SIR-level DFDL semantic rules.
        if let Err(err) = crate::builder::validate_sir_semantic_parts(&hir, &semantic) {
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
            return Err((err, semantic.warnings));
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
            return Err((err, semantic.warnings));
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



/// Detects whether following `TermKind::GroupRef` edges from `start` encounters a cycle.
///
/// Bounded by `terms.len()` so malformed cyclic graphs always terminate in `O(|terms|)` steps.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `start`: Starting `GroupRef` term `NodeId`.
///
/// # Returns
///
/// `true` if the `GroupRef` chain revisits a `NodeId` or exceeds `terms.len()` steps; `false`
/// when it reaches a non-`GroupRef` target or a missing `NodeId`.
fn group_ref_has_cycle(terms: &[CompiledTerm], start: NodeId) -> bool {
    // Track visited `GroupRef` IDs along the chain; any revisit proves a cycle.
    let mut visited = Vec::new();
    let mut cur = start;
    // Cap iterations at `terms.len()` as a secondary termination guard.
    while visited.len() <= terms.len() {
        if visited.contains(&cur) {
            return true;
        }
        visited.push(cur);
        // Advance along `GroupRef` links; reaching a non-`GroupRef` or missing node proves acyclic.
        match find_term(terms, cur).map(|t| &t.kind) {
            Some(TermKind::GroupRef(next)) => cur = *next,
            _ => return false,
        }
    }
    true
}

/// Resolves a term by `NodeId`, using O(1) index fast-path when IDs match indices.
///
/// Falls back to linear scan when `terms` is sparsely ordered or reindexed.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `id`: Target `NodeId` to look up.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a term with `t.id == id` exists in `terms`, or `None` otherwise.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // Fast path: HIR terms are normally densely indexed by `NodeId.0`.
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    // Fallback linear search for sparse or reordered test fixtures.
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when a term's own properties may trigger unparse suspension.
///
/// Checks `outputValueCalc`, `setVariable`, `newVariableInstance`, dynamic framing/format
/// expressions (`encoding`, `byteOrder`, `length`, `occursCount`, `initiator`, `terminator`,
/// `separator`, `outputNewLine`, numeric/boolean/calendar formatting expressions,
/// `binaryFloatRep`), and dynamic escape-scheme characters (`escapeCharacter`,
/// `escapeEscapeCharacter`).
///
/// # Arguments
///
/// - `props`: Resolved HIR properties for a single term.
///
/// # Returns
///
/// `true` if any local property or statement on `props` can suspend during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing & Suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
fn has_local_suspension_props(props: &ResolvedProperties) -> bool {
    // Match historical unparser suspension rules: `nil_value_prop` expressions do not trigger
    // separate unparse suspension entries unless another suspension-inducing property is present.
    let is_expr_str = |raw_opt: Option<&str>| -> bool {
        raw_opt.is_some_and(|s| {
            matches!(
                dfdl_core::expr::PropertySyntax::parse(s),
                dfdl_core::expr::PropertySyntax::Expression(_)
            )
        })
    };
    // Check calculated output values and variable-mutating statements first.
    // `outputValueCalc` may block on forward infoset paths or stream lengths; variable
    // statements mutate scoped variable slots that interact with suspension order.
    props.output_value_calc_prop.is_some()
        || !props.set_variables_compiled.is_empty()
        || !props.new_variable_instances_compiled.is_empty()
        // Dynamic framing, length, occurrence count, and delimiter expressions may reference
        // forward sibling elements or length functions requiring deferred unparse resolution.
        || props.encoding_prop.is_expression()
        || props.byte_order_prop.is_expression()
        || props.length_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.occurs_count_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.initiator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.terminator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.separator_prop.as_ref().is_some_and(DfdlProp::is_expression)
        || props.output_new_line_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic text numeric and boolean formatting properties can depend on runtime state.
        || props
            .text_standard_decimal_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_grouping_separator_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_standard_exponent_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_true_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        || props
            .text_boolean_false_rep_prop()
            .is_some_and(DfdlProp::is_expression)
        // Dynamic calendar pattern/locale/timezone and binary float representation properties.
        || props.calendar_pattern_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_language_prop().is_some_and(DfdlProp::is_expression)
        || props.calendar_time_zone_prop().is_some_and(DfdlProp::is_expression)
        || props.binary_float_rep_prop().is_some_and(DfdlProp::is_expression)
        // Dynamic escape-scheme character expressions (`escapeCharacter` / `escapeEscapeCharacter`).
        || props.escape_scheme.as_ref().is_some_and(|es| {
            is_expr_str(es.escape_character.as_deref())
                || is_expr_str(es.escape_escape_character.as_deref())
        })
}

/// Checks whether a term can legally produce zero infoset events during unparsing (§9.4.2, §15.1.3).
///
/// Memoized, cycle-safe recursive traversal over `terms`:
/// - Elements can be empty when `minOccurs == 0`, `outputValueCalc` is present, nillable with
///   `useNilForDefault`, or a `@default`/`@fixed` value exists, or for complex types when their
///   model group child can be empty (note: `inputValueCalc` and `occursCountKind="expression"`
///   return `false`).
/// - Sequences can be empty iff every member can be empty.
/// - Choices can be empty iff at least one branch can be empty.
/// - GroupRefs delegate to their target group.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Current `NodeId` to evaluate.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `visited`: Active DFS ancestor stack for cycle detection.
/// - `done`: Per-slot memoization completion flags.
/// - `out`: Per-slot memoized boolean result table.
///
/// # Returns
///
/// `Ok((can_be_empty, hit_cycle))` where `hit_cycle` suppresses memoizing incomplete cycle results.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Empty Element Parse Policies)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice & Empty Unparsing)
fn compute_can_be_empty(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    // Reject overly deep recursive schema graphs before overflowing the call stack.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during empty-footprint lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Return cached result immediately when this slot has already completed without cycles.
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    // Fail closed (`false`) on back-edges and mark `hit_cycle` so callers do not cache partial results.
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let empty_ok = match &term.kind {
        TermKind::Element(el) => {
            if el.min_occurs == 0 {
                // Optional/zero-minimum elements can validly emit zero occurrences.
                true
            } else if term.properties.input_value_calc_prop.is_some() {
                // `dfdl:inputValueCalc` elements are parse-only and never unparsed empty.
                false
            } else if term.properties.output_value_calc_prop.is_some() {
                // `dfdl:outputValueCalc` elements can be absent in the unparser input infoset.
                true
            } else if term.properties.occurs_count_kind == OccursCountKind::Expression {
                // Expression-counted arrays require evaluating `occursCount` and are not treated as empty.
                false
            } else {
                // Required elements can still be unparsed empty if defaulted, fixed, or nil-defaulted.
                let eff_def = el
                    .default_value
                    .as_ref()
                    .or_else(|| term.properties.fixed_value());
                if (el.is_nillable && term.properties.use_nil_for_default()) || eff_def.is_some() {
                    true
                } else {
                    match el.type_ir {
                        // A required complex element without default/nil is empty iff its group child is.
                        CompiledType::Complex(complex_id) => {
                            let (res, cyc) = compute_can_be_empty(
                                terms,
                                complex_id,
                                next_depth,
                                visited,
                                done,
                                out,
                            )?;
                            hit_cycle |= cyc;
                            res
                        }
                        // A required simple element with no default/OVC/nil-default requires a value.
                        CompiledType::Simple(_) => false,
                    }
                }
            }
        }
        TermKind::Sequence(seq) => {
            // A sequence can be empty only when all of its members can be empty.
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) =
                    compute_can_be_empty(terms, m_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        TermKind::Choice(ch) => {
            // A choice can be empty when at least one branch can be empty.
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) =
                    compute_can_be_empty(terms, b_id, next_depth, visited, done, out)?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        TermKind::GroupRef(target_id) => {
            // Group references inherit empty-unparse legality directly from their referenced group.
            let (res, cyc) =
                compute_can_be_empty(terms, *target_id, next_depth, visited, done, out)?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    // Memoize only when no cycle truncated the traversal.
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = empty_ok;
        }
    }
    Ok((empty_ok, hit_cycle))
}

/// Checks whether a term has zero visible infoset footprint when matching choice branch starts.
///
/// Hidden terms (`is_hidden == true`, §14.5) produce zero infoset events and are always skippable;
/// elements are never skippable; sequences are skippable iff all members are skippable; choices
/// are skippable iff any branch is skippable; group references delegate to their target.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Current `NodeId` to evaluate.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `visited`: Active DFS ancestor stack for cycle detection.
/// - `done`: Per-slot memoization completion flags.
/// - `out`: Per-slot memoized boolean result table.
///
/// # Returns
///
/// `Ok((is_skippable, hit_cycle))`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (Choice Unparsing)
fn compute_skippable_for_choice_match(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    done: &mut [bool],
    out: &mut [bool],
) -> DFDLResult<(bool, bool)> {
    // Bound recursion depth identically to `compute_can_be_empty`.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during choice-match lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Reuse memoized result when available.
    if done.get(slot).copied().unwrap_or(false) {
        return Ok((out.get(slot).copied().unwrap_or(false), false));
    }
    // Cycle back-edges fail closed (`false`) and avoid polluting memoization tables.
    if visited.contains(&term_id) {
        return Ok((false, true));
    }
    let Some(term) = find_term(terms, term_id) else {
        return Ok((false, false));
    };
    // Hidden terms emit no visible infoset events, so choice unparse matching can skip past them.
    if term.properties.is_hidden {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = true;
        }
        return Ok((true, false));
    }
    visited.push(term_id);
    let mut hit_cycle = false;
    let next_depth = depth.saturating_add(1);
    let skip = match &term.kind {
        // Non-hidden elements always produce infoset structure when present and cannot be skipped.
        TermKind::Element(_) => false,
        // A non-hidden sequence is skippable only when all its members are skippable.
        TermKind::Sequence(seq) => {
            let mut all = true;
            for &m_id in &seq.members {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms,
                    m_id,
                    next_depth,
                    visited,
                    done,
                    out,
                )?;
                hit_cycle |= cyc;
                if !res {
                    all = false;
                    break;
                }
            }
            all
        }
        // A non-hidden choice is skippable when at least one branch is skippable.
        TermKind::Choice(ch) => {
            let mut any = false;
            for &b_id in &ch.branches {
                let (res, cyc) = compute_skippable_for_choice_match(
                    terms,
                    b_id,
                    next_depth,
                    visited,
                    done,
                    out,
                )?;
                hit_cycle |= cyc;
                if res {
                    any = true;
                    break;
                }
            }
            any
        }
        // Non-hidden group references delegate to their referenced group.
        TermKind::GroupRef(g_id) => {
            let (res, cyc) = compute_skippable_for_choice_match(
                terms,
                *g_id,
                next_depth,
                visited,
                done,
                out,
            )?;
            hit_cycle |= cyc;
            res
        }
    };
    let _ = visited.pop();
    // Commit memoized result only when traversal remained acyclic.
    if !hit_cycle {
        if let Some(d) = done.get_mut(slot) {
            *d = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = skip;
        }
    }
    Ok((skip, hit_cycle))
}

/// Checks if every `BinaryBoolean` rep value fits in `bits` and does not collide (avoiding hidden SDEs).
///
/// Ensures `BinaryBooleanRep::Value(v)` lies in `[0, min(u32::MAX, (1 << bits) - 1)]` and that
/// when both `true_rep` and `false_rep` specify numeric values, they are distinct.
///
/// # Arguments
///
/// - `true_rep`: Lowered `dfdl:binaryBooleanTrueRep`.
/// - `false_rep`: Lowered `dfdl:binaryBooleanFalseRep`.
/// - `bits`: Bit width of the binary boolean field (`1..=32`).
///
/// # Returns
///
/// `true` when both representations fit in `bits` bits without colliding.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
fn boolean_reps_valid_for_bits(
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
    bits: usize,
) -> bool {
    // Validates one rep value against `bits`-bit unsigned range; returns `None` on overflow.
    let fits = |rep: BinaryBooleanRep| -> Option<Option<u64>> {
        match rep {
            BinaryBooleanRep::Value(v) => {
                // DFDL binary boolean reps are unsigned 32-bit quantities.
                if v < 0 || v > i64::from(u32::MAX) {
                    return None;
                }
                let u = v as u64;
                // Sub-32-bit fields restrict the maximum representable unsigned integer to `2^bits - 1`.
                if bits < 32 {
                    let limit = 1u64.checked_shl(bits as u32)?;
                    if u >= limit {
                        return None;
                    }
                }
                Some(Some(u))
            }
            BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty => Some(None),
        }
    };
    let (Some(t), Some(f)) = (fits(true_rep), fits(false_rep)) else {
        return false;
    };
    // Distinct numeric reps (or wildcard/empty) are required to avoid runtime ambiguity.
    !matches!((t, f), (Some(tv), Some(fv)) if tv == fv)
}

/// Cycle-safe, depth-bounded memoized lowering for `term_id` and its descendants.
///
/// Synthesizes a complete `TermAnalysis` record containing `has_representation`,
/// `requires_representation`, `has_required_zero_repr_work`, `can_suspend`, `presence`,
/// `bit_length`, `local_effects`, `subtree_effects`, `can_be_empty`, and
/// `constant_content_and_value_bits`.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms.
/// - `term_id`: Target term `NodeId` to analyze.
/// - `depth`: Current recursion depth bounded by `MAX_COMPILE_GRAPH_DEPTH`.
/// - `codecs`: Precomputed per-slot `PhysicalCodecPlan` table.
/// - `framings`: Precomputed per-slot `FramingPlan` table.
/// - `local_effects`: Precomputed per-slot `EffectFlags` table.
/// - `can_be_empty`: Precomputed per-slot empty-unparse flags.
/// - `visiting`: Active DFS cycle guard table indexed by `NodeId`.
/// - `computed`: Memoization completion flags indexed by `NodeId`.
/// - `analyses`: Output table storing computed `TermAnalysis` per `NodeId` slot.
///
/// # Returns
///
/// Computed (or memoized) `TermAnalysis` for `term_id`. On cycles or missing `NodeId`s,
/// fails closed with `VariableOrNillable`, unbounded `[0..None]` length, and `false`
/// representation flags.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if `depth` exceeds `MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Representation)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Content & Value Regions)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
#[allow(clippy::too_many_arguments)]
fn lower_term_recursive(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    codecs: &[Option<PhysicalCodecPlan>],
    framings: &[Option<FramingPlan>],
    local_effects: &[EffectFlags],
    can_be_empty: &[bool],
    visiting: &mut [bool],
    computed: &mut [bool],
    analyses: &mut [TermAnalysis],
) -> DFDLResult<TermAnalysis> {
    // Bound traversal depth to prevent stack overflow on pathological schema graphs.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during term lowering",
        ));
    }
    let slot = term_id.0 as usize;
    // Return memoized result if this slot was already lowered.
    if computed.get(slot).copied().unwrap_or(false) {
        if let Some(a) = analyses.get(slot) {
            return Ok(a.clone());
        }
    }
    if visiting.get(slot).copied().unwrap_or(false) {
        // Recursive schema cycle (only possible in malformed/manually mutated graphs): fail closed
        // with no representation, variable presence, unbounded `[0..None]` length, and no constants.
        return Ok(TermAnalysis::new(
            // `has_representation`: cannot rely on wire representation inside a cycle.
            false,
            // `requires_representation`: do not assume stream bytes are consumed.
            false,
            // `has_required_zero_repr_work`: no guaranteed zero-repr evaluation.
            false,
            // `can_suspend`: fail-closed conservative default.
            false,
            // `presence`: treat cyclic terms conservatively as optional/variable.
            Presence::VariableOrNillable,
            // `bit_length`: unbounded `[0..None]` prevents false fixed-length optimizations.
            BitLengthBounds::Range { min: 0, max: None },
            // `local_effects` and `subtree_effects`: cleared placeholder flags.
            EffectFlags::NONE,
            EffectFlags::NONE,
            // `can_be_empty`: cyclic target cannot be safely collapsed away.
            false,
            // `constant_content_and_value_bits`: none.
            None,
        ));
    }
    // Missing `NodeId` slot (possible in malformed test fixtures): fail closed identically.
    let Some(term) = find_term(terms, term_id) else {
        return Ok(TermAnalysis::new(
            false,
            false,
            false,
            false,
            Presence::VariableOrNillable,
            BitLengthBounds::Range { min: 0, max: None },
            EffectFlags::NONE,
            EffectFlags::NONE,
            false,
            None,
        ));
    };

    // Mark slot active on the DFS recursion stack to detect back-edges.
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    // Read precomputed slot metadata (falling back cleanly to locally lowered framing if absent).
    let props = &term.properties;
    let default_framing = framing::framing_plan_from_term(term);
    let framing = framings
        .get(slot)
        .and_then(Option::as_ref)
        .unwrap_or(&default_framing);
    let local_eff = local_effects.get(slot).copied().unwrap_or(EffectFlags::NONE);
    let can_be_empty_flag = can_be_empty.get(slot).copied().unwrap_or(false);
    // Classify presence: `Calculated` for IVC, `RequiredSingle` for mandatory non-nillable
    // singletons and groups, or `VariableOrNillable` for arrays/optional/nillable elements.
    let presence = if props.input_value_calc_prop.is_some() {
        // Parse-only computed elements consume no physical representation.
        Presence::Calculated
    } else if let TermKind::Element(ref elem) = term.kind {
        // Strictly `[1..1]` non-nillable elements always serialize/parse an instance.
        if elem.min_occurs == 1 && elem.max_occurs == Some(1) && !elem.is_nillable {
            Presence::RequiredSingle
        } else {
            // Optional (`minOccurs == 0`), repeating (`maxOccurs > 1`), or nillable elements vary.
            Presence::VariableOrNillable
        }
    } else {
        // Sequences, choices, and group refs always execute once at their lexical position.
        Presence::RequiredSingle
    };

    // Initialize accumulators before descending into children/members/branches.
    let framing_implies_rep = framing.implies_representation();
    let local_suspends = has_local_suspension_props(props);
    let mut subtree_eff = local_eff;
    let mut child_has_rep = false;
    let mut child_requires_rep = false;
    let mut child_has_zero_repr_work = false;
    let mut child_suspends = false;
    let next_depth = depth.saturating_add(1);

    // Aggregate child/member/branch bounds, representation flags, suspension, and subtree effects.
    let (bit_length, constant_bits) = match &term.kind {
        TermKind::Element(elem) => match elem.type_ir {
            CompiledType::Simple(_) => {
                // Non-IVC simple elements always possess physical wire representation.
                child_has_rep = true;
                child_requires_rep = true;
                let codec_opt = codecs.get(slot).and_then(Option::as_ref);
                compute_simple_bounds_and_constant(props, framing, local_eff, codec_opt)
            }
            CompiledType::Complex(child_id) => {
                let child = lower_term_recursive(
                    terms,
                    child_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                subtree_eff = subtree_eff.union(child.subtree_effects);
                child_suspends = child.can_suspend;
                // Explicit/prefixed/pattern complex lengths establish representation even if the
                // underlying model group itself is empty.
                let explicit_complex_len = matches!(
                    framing.content_boundary,
                    ContentBoundary::ExplicitExpr(_)
                        | ContentBoundary::ExplicitUnspecified
                        | ContentBoundary::FixedBits(_)
                        | ContentBoundary::FixedChars(_)
                        | ContentBoundary::Prefixed
                        | ContentBoundary::Pattern
                );
                child_has_rep = explicit_complex_len || child.has_representation;
                child_requires_rep = explicit_complex_len || child.requires_representation;
                child_has_zero_repr_work = child.has_required_zero_repr_work;

                compute_complex_element_bounds(
                    terms,
                    props,
                    framing,
                    framings,
                    elem.is_nillable,
                    child_id,
                    &child,
                    local_eff,
                    subtree_eff,
                )
            }
        },
        TermKind::Sequence(seq) => {
            // Ordered sequences with implicit length, clean framing, and no disallowed effects
            // accumulate exact `const_sum` bit widths across required single-occurrence members.
            let mut sum_min = 0usize;
            let mut sum_max: Option<usize> = Some(0);
            let mut const_sum: Option<usize> = if props.sequence_kind == SequenceKind::Ordered
                && framing.has_no_delimiter_or_skip_framing()
                && !local_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && framing.content_boundary == ContentBoundary::Implicit
            {
                Some(0)
            } else {
                None
            };

            // Sum lower/upper bounds across sequence members and check `const_sum` eligibility.
            for &member_id in &seq.members {
                // Recursively lower member term first to obtain its bit bounds and effects.
                let member = lower_term_recursive(
                    terms,
                    member_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                // Propagate subtree effects, representation presence, and unparse suspension flag.
                subtree_eff = subtree_eff.union(member.subtree_effects);
                child_has_rep |= member.has_representation;
                child_suspends |= member.can_suspend;

                // Optional (`minOccurs == 0`) members can be omitted and therefore do not force
                // `requires_representation` or `has_required_zero_repr_work` on the enclosing sequence.
                let member_term = find_term(terms, member_id);
                let member_is_optional_elem = matches!(
                    member_term,
                    Some(CompiledTerm {
                        kind: TermKind::Element(me),
                        ..
                    }) if me.min_occurs == 0
                );
                if !member_is_optional_elem {
                    child_requires_rep |= member.requires_representation;
                    child_has_zero_repr_work |= member.has_required_zero_repr_work;
                }

                // Compute static occurrence multipliers and offset-invariance for this member.
                let member_term = find_term(terms, member_id);
                let member_framing = framings.get(member_id.0 as usize).and_then(Option::as_ref);
                let (min_mult, max_mult, member_offset_ok) = if let Some(mt) = member_term {
                    // Offset invariance guarantees member alignment cannot inject dynamic padding
                    // depending on the sequence's runtime starting bit offset.
                    let ok = member_framing.is_some_and(|mf| {
                        mf.is_offset_invariant_aligned() && mf.has_no_delimiter_or_skip_framing()
                    });
                    match mt.kind {
                        // Elements scale by declared `(min_occurs, max_occurs)` occurrence bounds.
                        TermKind::Element(ref me) => (me.min_occurs, me.max_occurs, ok),
                        // Model groups inside a sequence execute once (`[1..1]`).
                        _ => (1, Some(1), ok),
                    }
                } else {
                    // Missing member fallback conservatively yields `[0..None]` and non-invariant offset.
                    (0, None, false)
                };

                // Accumulate lower/upper bit bounds using saturating/checked arithmetic.
                sum_min = sum_min.saturating_add(member.bit_length.min_bits().saturating_mul(min_mult));
                sum_max = match (sum_max, member.bit_length.max_bits(), max_mult) {
                    (Some(cur), Some(m_max), Some(mult)) => {
                        m_max.checked_mul(mult).and_then(|v| cur.checked_add(v))
                    }
                    _ => None,
                };

                // Preserve constant bit sum only when every member is a non-suspending
                // `RequiredSingle` with offset-invariant alignment and no delimiters/skips.
                const_sum = if let (Some(acc), Some(m_const), true) = (
                    const_sum,
                    member.constant_content_and_value_bits(),
                    member.presence == Presence::RequiredSingle
                        && member_offset_ok
                        && !member.can_suspend,
                ) {
                    acc.checked_add(m_const)
                } else {
                    None
                };
            }

            // Invalidate constant/max bounds if sequence framing, alignment, or dynamic expressions
            // could introduce variable skips, alignment padding, or dynamic lengths.
            if !framing.has_no_delimiter_or_skip_framing()
                || !framing.is_offset_invariant_aligned()
                || analysis::has_dynamic_expression_props(props)
            {
                const_sum = None;
                sum_max = None;
            }
            // Any disallowed side-effect within the sequence subtree disqualifies constant-length bypass.
            if subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS) {
                const_sum = None;
            }
            // Collapse `[min, max]` to `Exact` when `const_sum` holds or static `min == max`.
            let bounds = match (const_sum, sum_max) {
                // Exact sum of constant non-suspending singletons.
                (Some(exact), _) => BitLengthBounds::Exact(exact),
                // Exact static bounds when every member has `min == max` under clean framing.
                (None, Some(max))
                    if min_eq_max_static(props, framing, &seq.members, framings, analyses)
                        && sum_min == max =>
                {
                    BitLengthBounds::Exact(max)
                }
                // Otherwise retain conservative `[sum_min..sum_max]` bounds.
                (None, max) => BitLengthBounds::Range { min: sum_min, max },
            };
            (bounds, const_sum)
        }
        TermKind::Choice(choice) => {
            // Choices take `min` across branches and `max` across branches; `Exact` applies only
            // when all branches share the identical exact width under clean implicit framing.
            let mut min_bits = usize::MAX;
            let mut max_bits: Option<usize> = Some(0);
            let mut common_exact: Option<usize> = None;
            let mut all_exact_same = !choice.branches.is_empty();
            let mut all_branches_require_rep = !choice.branches.is_empty();
            let mut all_branches_zero_repr_work = !choice.branches.is_empty();

            for (idx, &branch_id) in choice.branches.iter().enumerate() {
                let br = lower_term_recursive(
                    terms,
                    branch_id,
                    next_depth,
                    codecs,
                    framings,
                    local_effects,
                    can_be_empty,
                    visiting,
                    computed,
                    analyses,
                )?;
                subtree_eff = subtree_eff.union(br.subtree_effects);
                child_has_rep |= br.has_representation;
                child_suspends |= br.can_suspend;

                // Optional (`minOccurs == 0`) branch elements mean the choice can take that
                // branch with zero wire representation or zero-repr work.
                let branch_is_optional_elem = matches!(
                    find_term(terms, branch_id),
                    Some(CompiledTerm {
                        kind: TermKind::Element(be),
                        ..
                    }) if be.min_occurs == 0
                );
                if branch_is_optional_elem {
                    all_branches_require_rep = false;
                    all_branches_zero_repr_work = false;
                } else {
                    all_branches_require_rep &= br.requires_representation;
                    all_branches_zero_repr_work &= br.has_required_zero_repr_work;
                }

                // Narrow min and widen max across all branches.
                min_bits = min_bits.min(br.bit_length.min_bits());
                max_bits = match (max_bits, br.bit_length.max_bits()) {
                    (Some(cur), Some(bmax)) => Some(cur.max(bmax)),
                    _ => None,
                };
                // Track whether every branch has the exact same constant bit width.
                match (idx, br.bit_length.exact(), common_exact) {
                    (0, Some(b), _) => common_exact = Some(b),
                    (_, Some(b), Some(prev)) if b == prev => {}
                    _ => all_exact_same = false,
                }
            }
            // Empty choice (`branches.is_empty()`) has 0 minimum bits instead of `usize::MAX`.
            if choice.branches.is_empty() {
                min_bits = 0;
            }
            let bounds = if all_exact_same
                && framing.has_no_delimiter_or_skip_framing()
                && framing.content_boundary == ContentBoundary::Implicit
            {
                if let Some(exact) = common_exact {
                    BitLengthBounds::Exact(exact)
                } else {
                    BitLengthBounds::Range {
                        min: min_bits,
                        max: max_bits,
                    }
                }
            } else {
                BitLengthBounds::Range {
                    min: min_bits,
                    max: max_bits,
                }
            };
            child_requires_rep = all_branches_require_rep;
            child_has_zero_repr_work = all_branches_zero_repr_work;
            // Choices never claim `constant_content_and_value_bits` directly.
            (bounds, None)
        }
        TermKind::GroupRef(target_id) => {
            // Group references forward target properties when local framing/alignment are clean.
            let target = lower_term_recursive(
                terms,
                *target_id,
                next_depth,
                codecs,
                framings,
                local_effects,
                can_be_empty,
                visiting,
                computed,
                analyses,
            )?;
            // Merge target effects, representation flags, and suspension status into the ref node.
            subtree_eff = subtree_eff.union(target.subtree_effects);
            child_has_rep = target.has_representation;
            child_requires_rep = target.requires_representation;
            child_has_zero_repr_work = target.has_required_zero_repr_work;
            child_suspends = target.can_suspend;

            // Preserve target constant bit width and exact bounds only when neither the group ref
            // nor the target introduces alignment shifts, delimiters, skips, or suspensions.
            let framing_clean =
                framing.has_no_delimiter_or_skip_framing() && framing.is_offset_invariant_aligned();
            let target_offset_ok = framings
                .get(target_id.0 as usize)
                .and_then(Option::as_ref)
                .is_some_and(FramingPlan::is_offset_invariant_aligned);
            // Constant length requires clean framing on both ends, no suspensions/effects, and
            // mandatory single-occurrence target presence.
            let const_bits = if framing_clean
                && target_offset_ok
                && !local_suspends
                && !subtree_eff.intersects(DISALLOWED_CONST_LEN_EFFECTS)
                && target.presence == Presence::RequiredSingle
            {
                target.constant_content_and_value_bits()
            } else {
                None
            };
            // Degrade exact bounds to an open upper range if `GroupRef` framing adds skips/delims.
            let bounds = if framing_clean {
                target.bit_length
            } else {
                BitLengthBounds::Range {
                    min: target.bit_length.min_bits(),
                    max: None,
                }
            };
            (bounds, const_bits)
        }
    };

    // Derive final representation flags: IVC elements consume zero wire bits yet still require
    // zero-representation evaluation work at runtime.
    let has_representation = if props.input_value_calc_prop.is_some() {
        // `dfdl:inputValueCalc` never reads or writes physical bitstream data (§17).
        false
    } else if framing_implies_rep {
        // Framing constructs (skips, delimiters, explicit/prefixed length) establish physical presence.
        true
    } else {
        // Otherwise inherit representation presence from child/members/branches/target.
        child_has_rep
    };

    // Strict representation requirement triggers if local skips/delimiters exist or children require it.
    let requires_representation = if props.input_value_calc_prop.is_some() {
        false
    } else if framing.leading_skip_bits > 0
        || framing.trailing_skip_bits > 0
        || !framing.initiator.is_none()
        || !framing.terminator.is_none()
    {
        // Local skip or delimiter framing mandates consuming/emitting physical framing bytes/bits.
        true
    } else {
        child_requires_rep
    };

    // IVC elements always require runtime calculation even though they consume zero wire bits.
    let has_required_zero_repr_work = if props.input_value_calc_prop.is_some() {
        true
    } else {
        child_has_zero_repr_work
    };

    // Term can suspend if either its own properties or any descendant can trigger suspension.
    let can_suspend = local_suspends || child_suspends;

    // IVC elements occupy `0` physical bits and have no constant wire measurement.
    let final_bounds = if props.input_value_calc_prop.is_some() {
        BitLengthBounds::Exact(0)
    } else {
        bit_length
    };
    let final_const = if props.input_value_calc_prop.is_some() {
        None
    } else {
        constant_bits
    };

    // Construct the finalized `TermAnalysis` record from aggregated flags, bounds, and effects.
    let analysis = TermAnalysis::new(
        has_representation,
        requires_representation,
        has_required_zero_repr_work,
        can_suspend,
        presence,
        final_bounds,
        local_eff,
        subtree_eff,
        can_be_empty_flag,
        final_const,
    );

    // Clear active DFS visit flag and memoize the finalized `TermAnalysis`.
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = analyses.get_mut(slot) {
        *dst = analysis.clone();
    }
    Ok(analysis)
}

/// Checks if every sequence member is `RequiredSingle` with no delimiters or dynamic expressions.
///
/// Used as a refinement check when a `Sequence` lacks a constant `const_sum` yet every
/// member has `min_bits == max_bits`, allowing `sum_min == max` to collapse to `Exact(max)`.
///
/// # Arguments
///
/// - `seq_props`: Resolved properties of the owning sequence.
/// - `seq_framing`: Framing plan of the owning sequence.
/// - `members`: Slice of member `NodeId`s inside the sequence.
/// - `framings`: Per-slot `FramingPlan` table.
/// - `analyses`: Per-slot `TermAnalysis` table.
///
/// # Returns
///
/// `true` when the sequence is ordered, has clean offset-invariant framing, and every member
/// is a `RequiredSingle` with clean offset-invariant framing.
fn min_eq_max_static(
    seq_props: &ResolvedProperties,
    seq_framing: &FramingPlan,
    members: &[NodeId],
    framings: &[Option<FramingPlan>],
    analyses: &[TermAnalysis],
) -> bool {
    // Sequence must be ordered, cleanly framed, and offset-invariant, and every member must
    // occur exactly once without delimiters, skips, or alignment shifts.
    seq_props.sequence_kind == SequenceKind::Ordered
        && seq_framing.has_no_delimiter_or_skip_framing()
        && seq_framing.is_offset_invariant_aligned()
        && members.iter().all(|&mid| {
            analyses
                .get(mid.0 as usize)
                .is_some_and(|a| a.presence == Presence::RequiredSingle)
                && framings
                    .get(mid.0 as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|mf| {
                        mf.has_no_delimiter_or_skip_framing() && mf.is_offset_invariant_aligned()
                    })
        })
}

/// Computes bit-length bounds from a wire [`PhysicalCodecPlan`] and element [`FramingPlan`].
///
/// Measures the content region width in bits (excluding any outer `dfdl:prefixLength` header).
/// Fixed-width binary codecs with static lengths yield `BitLengthBounds::Exact(bits)`, while
/// dynamic-length, variable-width packed/BCD, and text numeric/boolean/calendar/hex codecs
/// yield bounded or unbounded `BitLengthBounds::Range`.
///
/// # Arguments
///
/// - `codec`: Lowered physical wire codec plan for a simple element.
/// - `framing`: Lowered `FramingPlan` providing explicit length and content boundary info.
///
/// # Returns
///
/// Static `BitLengthBounds` in bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Physical Representations)
fn compute_wire_codec_bounds(
    codec: &PhysicalCodecPlan,
    framing: &FramingPlan,
) -> BitLengthBounds {
    match codec {
        // Binary standard integers: dynamic lengths cap at `implicit_bits`; static use explicit or natural width.
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                // Dynamic length expressions evaluate to `[0..implicit_bits]` at runtime.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(*implicit_bits as usize),
                }
            } else {
                // Static length resolves to `explicit_bits` if set, otherwise `implicit_bits`.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(*implicit_bits as usize))
            }
        }
        // IEEE/IBM binary floats: 64 bits for `xs:double`, 32 bits for `xs:float`.
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            // IEEE 754 and IBM float natural widths are 64 bits (`double`) or 32 bits (`float`).
            let natural = if *is_double { 64 } else { 32 };
            if *dynamic_length {
                // Dynamic float width is bounded above by the type's natural precision width.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(natural),
                }
            } else {
                // Static float width uses explicit `dfdl:length` when specified or natural width.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(natural))
            }
        }
        // Binary booleans default to 32 bits unless explicitly sized.
        PhysicalCodecPlan::BinaryBoolean {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                // Dynamic boolean width is capped at the 32-bit default boolean word size.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(32),
                }
            } else {
                // Static binary boolean width uses explicit bits if given, otherwise 32 bits.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(32))
            }
        }
        // Binary hexBinary and arbitrary-precision decimal/integer require explicit length for exactness.
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if !*dynamic_length {
                if let Some(bits) = explicit_bits {
                    // Explicit bit length fixes arbitrary-size binary integer/decimal/hex fields.
                    BitLengthBounds::Exact(*bits)
                } else {
                    // Unbounded without explicit length (e.g. delimited or implicit arbitrary integer).
                    BitLengthBounds::Range { min: 0, max: None }
                }
            } else {
                // Dynamic length expressions produce unbounded `[0..None]` static bounds.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Binary calendars have fixed implicit widths for `BinarySeconds` (32) and `BinaryMilliseconds` (64).
        PhysicalCodecPlan::BinaryCalendar { rep, .. } => {
            if let Some(bits) = framing.explicit_bits() {
                // Explicit `dfdl:length` fixes the calendar representation bit width.
                BitLengthBounds::Exact(bits)
            } else if framing.content_boundary == ContentBoundary::Implicit {
                match rep {
                    // Epoch seconds occupy 32 bits; epoch milliseconds occupy 64 bits.
                    BinaryCalendarRep::BinarySeconds => BitLengthBounds::Exact(32),
                    BinaryCalendarRep::BinaryMilliseconds => BitLengthBounds::Exact(64),
                    // Packed/BCD calendars have variable digit lengths under implicit sizing.
                    BinaryCalendarRep::Packed
                    | BinaryCalendarRep::Bcd
                    | BinaryCalendarRep::Ibm4690Packed => BitLengthBounds::Range { min: 0, max: None },
                }
            } else {
                // Delimited, prefixed, or pattern-framed binary calendars are unbounded statically.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Packed/BCD decimals and binary strings are exact only when explicit bit width is fixed.
        PhysicalCodecPlan::BinaryPacked { .. } | PhysicalCodecPlan::BinaryBcd { .. } => {
            if let Some(bits) = framing.explicit_bits() {
                // Packed/BCD explicit bit width fixes exact wire size.
                BitLengthBounds::Exact(bits)
            } else {
                // Implicit or variable-length packed/BCD fields remain statically unbounded.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // `xs:string` with `binary` representation is exact only under explicit fixed length.
        PhysicalCodecPlan::BinaryString { explicit_bits } => {
            if let Some(bits) = explicit_bits {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Text strings are exact only for fixed-width single-byte encodings (`fixed_bit_length`).
        PhysicalCodecPlan::TextString {
            fixed_bit_length, ..
        } => {
            if let Some(bits) = fixed_bit_length {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Variable-length text representations cannot guarantee static bit bounds.
        PhysicalCodecPlan::TextNumber { .. }
        | PhysicalCodecPlan::TextBoolean { .. }
        | PhysicalCodecPlan::TextCalendar { .. }
        | PhysicalCodecPlan::TextHexBinary { .. } => BitLengthBounds::Range { min: 0, max: None },
        // `dfdlx:repType` inherits physical wire bounds from its underlying `wire_plan`.
        PhysicalCodecPlan::RepType { wire_plan, .. } => {
            compute_wire_codec_bounds(wire_plan, framing)
        }
    }
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a simple element.
///
/// `inputValueCalc` elements return `(Exact(0), None)`. Non-IVC simple elements compute wire
/// bounds via `compute_wire_codec_bounds`, and only qualify for `Some(constant_bits)` when:
/// - No `DISALLOWED_CONST_LEN_EFFECTS` flag is set locally,
/// - No delimiters or leading/trailing skips are present,
/// - `content_boundary` is `FixedBits` or `Implicit`, and
/// - The codec is a fixed-width scalar (`BinaryStandardInt`, IEEE `BinaryFloat` at natural
///   32/64-bit width, or `BinaryBoolean` in `1..=32` bits with valid non-colliding reps).
///
/// # Arguments
///
/// - `props`: Resolved HIR properties of the simple element.
/// - `framing`: Lowered `FramingPlan` for the element.
/// - `local_effects`: Term-local `EffectFlags`.
/// - `codec_opt`: Precomputed `PhysicalCodecPlan`, if available.
///
/// # Returns
///
/// `(bit_length_bounds, optional_constant_content_and_value_bits)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthUnits`)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
fn compute_simple_bounds_and_constant(
    props: &ResolvedProperties,
    framing: &FramingPlan,
    local_effects: EffectFlags,
    codec_opt: Option<&PhysicalCodecPlan>,
) -> (BitLengthBounds, Option<usize>) {
    // Calculated IVC elements consume zero physical wire bits and have no wire length constant.
    if props.input_value_calc_prop.is_some() {
        return (BitLengthBounds::Exact(0), None);
    }
    // Missing codec (defensive fallback) cannot guarantee tight bounds.
    let Some(codec) = codec_opt else {
        return (BitLengthBounds::Range { min: 0, max: None }, None);
    };

    // Derive physical wire content bit-length bounds from the scalar codec.
    let bounds = compute_wire_codec_bounds(codec, framing);

    // Only binary fixed-width scalar codecs where `valueLength == contentLength` without padding,
    // delimiters, effects, or suppressed range checks qualify for O(1) constant measurement.
    let effects_ok = !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && matches!(
            framing.content_boundary,
            ContentBoundary::FixedBits(_) | ContentBoundary::Implicit
        );

    let constant_bits = if effects_ok {
        match codec {
            // Fixed-width binary standard integers in `[1..=implicit_bits]`, excluding 1-bit signed.
            PhysicalCodecPlan::BinaryStandardInt {
                signed,
                implicit_bits,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let n = explicit_bits.unwrap_or(*implicit_bits as usize);
                // Reject 0-bit, over-wide (> `implicit_bits`), and 1-bit signed integers.
                if n > 0 && n <= (*implicit_bits as usize) && !(*signed && n == 1) {
                    Some(n)
                } else {
                    None
                }
            }
            // IEEE 754 binary floats at exact natural width (32-bit `xs:float` or 64-bit `xs:double`).
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                float_rep: RuntimeValue::Static(BinaryFloatRep::Ieee),
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let natural = if *is_double { 64 } else { 32 };
                let n = explicit_bits.unwrap_or(natural);
                // Non-standard IEEE widths cannot be decoded/measured without validation errors.
                (n == natural).then_some(n)
            }
            // Binary booleans in `[1..=32]` bits whose true/false reps fit and do not collide.
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                // Default boolean wire width is 32 bits when `explicit_bits` is absent.
                let n = explicit_bits.unwrap_or(32);
                ((1..=32).contains(&n) && boolean_reps_valid_for_bits(*true_rep, *false_rep, n))
                    .then_some(n)
            }
            // Text, packed, BCD, calendar, hex, string, and repType codecs are excluded because
            // trimming/padding or variable representation prevents `valueLength == contentLength`.
            _ => None,
        }
    } else {
        None
    };

    (bounds, constant_bits)
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a complex element.
///
/// When the complex element carries an explicit constant bit width (`framing.explicit_bits()`),
/// returns `(Exact(bits), None)` because unused trailing padding or framing can cause
/// `valueLength != contentLength`. Otherwise propagates `child.bit_length` under clean
/// implicit/prefixed framing and propagates `child.constant_content_and_value_bits()` only
/// when non-nillable, non-suspending, free of disallowed local/subtree effects, and backed by
/// a `RequiredSingle` child with offset-invariant alignment.
///
/// # Arguments
///
/// - `_terms`: HIR term slice (reserved for symmetry with sibling helpers).
/// - `_props`: Resolved HIR properties of the complex element.
/// - `framing`: Lowered `FramingPlan` of the complex element.
/// - `framings`: Per-slot `FramingPlan` table for inspecting child alignment.
/// - `is_nillable`: Whether `nillable="true"` is declared on the complex element.
/// - `child_id`: `NodeId` of the complex type's model group child.
/// - `child`: Already-lowered `TermAnalysis` of `child_id`.
/// - `local_effects`: Term-local `EffectFlags`.
/// - `subtree_effects`: Aggregated subtree `EffectFlags`.
///
/// # Returns
///
/// `(bit_length_bounds, optional_constant_content_and_value_bits)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind`)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
#[allow(clippy::too_many_arguments)]
fn compute_complex_element_bounds(
    _terms: &[CompiledTerm],
    _props: &ResolvedProperties,
    framing: &FramingPlan,
    framings: &[Option<FramingPlan>],
    is_nillable: bool,
    child_id: NodeId,
    child: &TermAnalysis,
    local_effects: EffectFlags,
    subtree_effects: EffectFlags,
) -> (BitLengthBounds, Option<usize>) {
    // Explicit bit width fixes content bounds, but cannot guarantee `valueLength == contentLength`
    // because unused trailing unused-bits/padding inside the explicit container are excluded from `valueLength`.
    if let Some(bits) = framing.explicit_bits() {
        return (BitLengthBounds::Exact(bits), None);
    }

    // Inherit child's tight bit-length bounds only when framing is implicit/prefixed,
    // delimiter/skip-free, and alignment does not depend on the starting bit offset.
    let bounds = if framing.has_no_delimiter_or_skip_framing()
        && framing.is_offset_invariant_aligned()
        && matches!(
            framing.content_boundary,
            ContentBoundary::Implicit | ContentBoundary::Prefixed
        ) {
        // Clean child boundary preserves exact/tight bounds directly.
        child.bit_length
    } else {
        // Unknown padding, delimiters, skips, or dynamic alignment loosen the upper bound.
        BitLengthBounds::Range {
            min: child.bit_length.min_bits(),
            max: None,
        }
    };

    // Only propagate child's constant content/value bits when no nillability, suspension,
    // alignment shift, delimiter/skip, or side-effect can alter the wrapped group width.
    let child_offset_ok = framings
        .get(child_id.0 as usize)
        .and_then(Option::as_ref)
        .is_some_and(FramingPlan::is_offset_invariant_aligned);
    // All 7 preconditions must hold simultaneously for complex content+value length invariance.
    let can_const_prefix = !is_nillable
        && !child.can_suspend
        && !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && !subtree_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && child_offset_ok
        && matches!(
            framing.content_boundary,
            ContentBoundary::Implicit | ContentBoundary::Prefixed
        )
        && child.presence == Presence::RequiredSingle;

    // Forward child's constant width only when all soundness preconditions hold.
    let const_bits = if can_const_prefix {
        child.constant_content_and_value_bits()
    } else {
        None
    };

    (bounds, const_bits)
}
