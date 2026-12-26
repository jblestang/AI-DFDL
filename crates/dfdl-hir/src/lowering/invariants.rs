//! Cross-IR invariant verification between compiled HIR and lowered SIR.

use super::*;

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
            return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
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
            return missing("Internal SIR invariant error: FramingPlan encoding pool mismatch");
        }
        // Check 2: interned `EscapeSchemeId` matches HIR `escape_scheme`.
        if schema.term_escape_scheme(term.id) != term.properties.escape_scheme.as_deref() {
            return missing(
                "Internal SIR invariant error: FramingPlan escape scheme pool mismatch",
            );
        }
        // Check 3: interned `NilPlanId` matches freshly lowered `NilPlan::from_term`.
        if schema.term_nil_plan(term.id) != framing::nil_plan_from_term(term).as_ref() {
            return missing("Internal SIR invariant error: FramingPlan nil plan pool mismatch");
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
            return missing("Internal SIR invariant error: FramingPlan text format pool mismatch");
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
        let expected_const_len = term.properties.length.or_else(|| {
            term.properties
                .length_prop
                .as_ref()
                .and_then(|p| p.as_constant().copied())
        });
        if sem_term.framing.explicit_length != expected_const_len {
            return missing(
                    "Internal SIR invariant error: FramingPlan explicit_length mismatch with HIR constant length",
                );
        }
        // Check 7: interned `ExtendedFramingId` matches fresh `ExtendedFramingPlan::for_term`.
        let stop_pos = term.properties.facets.min_exclusive.as_deref() == Some("0");
        if schema.term_extended_framing(term.id)
            != format::extended_framing_plan_for_term(elem_simple_type, stop_pos, &term.properties)
                .as_ref()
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
        let empty_ep = TermExprPlan::EMPTY;
        let ep = schema.expr_plan(sem_term.id).unwrap_or(&empty_ep);
        let expected_stmts = validation::statement_plan_from_term(term, ep);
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
        if schema.namespaces(sem_term.ns_env_id) != term.properties.in_scope_namespaces.as_slice() {
            return missing(
                "Internal SIR invariant error: SemanticTerm namespace environment pool mismatch",
            );
        }

        // Verify static bit-length bounds ordering (`min <= max`) and constant-length soundness.
        if let Some(max_bits) = sem_term.analysis.bit_length.max_bits() {
            if sem_term.analysis.bit_length.min_bits() > max_bits {
                return missing("Internal SIR invariant error: TermAnalysis bit_length min > max");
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
            (TermKind::Element(elem), _) if matches!(elem.type_ir, CompiledType::Simple(_)) => {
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
    for entry in schema.expr_inventory() {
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
            match bound {
                dfdl_sir::semantic::expr_plan::BoundExprOp::LookAheadU64 {
                    offset, bits, ..
                } => {
                    if *bits > 64 || offset.saturating_add(*bits) > 512 {
                        return missing(
                            "Internal SIR invariant error: BoundExprOp::LookAheadU64 exceeds 64-bit / 512-bit bounds",
                        );
                    }
                }
                dfdl_sir::semantic::expr_plan::BoundExprOp::Bytecode(prog) => {
                    let ops_len = prog.ops.len();
                    if ops_len == 0 || prog.max_stack > 64 {
                        return missing(
                            "Internal SIR invariant error: invalid ExprProgram length or stack bound",
                        );
                    }
                    for op in prog.ops.iter() {
                        if let dfdl_sir::semantic::expr_plan::ExprOp::Jump(t)
                        | dfdl_sir::semantic::expr_plan::ExprOp::JumpIfFalse(t) = *op
                        {
                            if usize::from(t) > ops_len {
                                return missing(
                                    "Internal SIR invariant error: ExprOp jump target out of bounds",
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // Check 10: Confirm schema-wide capability bits remain a sound over-approximation.
    schema.verify_capabilities()?;
    Ok(())
}
