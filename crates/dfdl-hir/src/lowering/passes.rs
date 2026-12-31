//! Phases 2–9 of HIR-to-SIR lowering (`run_lowering_passes`).
//!
//! Extracted from `lowering::mod` so `try_lower_with_options` stays a concise orchestrator.

use alloc::vec;
use alloc::vec::Vec;
use dfdl_sir::semantic::lowering::intern_u16_pool;
use dfdl_sir::semantic::{
    CalendarPlan, CalendarPlanId, ChoicePlan,
    CompiledExprEntry, CompiledValidationPlan, EffectFlags, FramingPlan, OccurrencePlan,
    PhysicalCodecPlan, Presence, ResolvedGroupRef, SequencePlan,
    StatementPlan, SuspensionPlan,
    TermAnalysis, TermExprPlan,
};
use dfdl_sir::types::NodeId;
use dfdl_types::error::DFDLResult;

use crate::ir::{CompiledTerm, CompiledType, TermKind};

use super::term_lowering::{
    compute_can_be_empty, compute_skippable_for_choice_match, lower_term_recursive,
    TermLoweringCtx,
};
use super::{
    analysis, calendar, choice, codec, framing, group_ref, sequence, validation, LoweringOptions,
};

/// Per-slot intermediate tables produced by Phases 2–9 and consumed by Phase 10 pool assembly.
pub(super) struct LoweringScratch {
    pub(super) codecs: Vec<Option<PhysicalCodecPlan>>,
    pub(super) framings: Vec<Option<FramingPlan>>,
    pub(super) validations: Vec<Option<CompiledValidationPlan>>,
    pub(super) statements: Vec<Option<StatementPlan>>,
    pub(super) local_effects: Vec<EffectFlags>,
    pub(super) group_refs: Vec<Option<ResolvedGroupRef>>,
    pub(super) analyses: Vec<TermAnalysis>,
    pub(super) choices: Vec<Option<ChoicePlan>>,
    pub(super) calendars: Vec<CalendarPlan>,
    pub(super) term_calendars: Vec<Option<CalendarPlanId>>,
    pub(super) occurrences: Vec<Option<OccurrencePlan>>,
    pub(super) sequences: Vec<Option<SequencePlan>>,
}

/// Runs Phases 2–9 over `terms`, populating every per-slot scratch table before Phase 10.
pub(super) fn run_lowering_passes(
    terms: &[CompiledTerm],
    slot_len: usize,
    expr_plans: &[TermExprPlan],
    expr_inventory: &[CompiledExprEntry],
    suspensions: &[SuspensionPlan],
    mut codecs: Vec<Option<PhysicalCodecPlan>>,
    opts: LoweringOptions,
) -> DFDLResult<LoweringScratch> {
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
    for entry in expr_inventory {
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
                    &choice::ChoiceLowerCtx {
                        terms,
                        can_be_empty: &can_be_empty,
                        skippable: &skippable,
                        dispatch_bound_op,
                    },
                    term,
                    ch,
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
                        suspensions,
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


    Ok(LoweringScratch {
        codecs,
        framings,
        validations,
        statements,
        local_effects,
        group_refs,
        analyses,
        choices,
        calendars,
        term_calendars,
        occurrences,
        sequences,
    })
}
