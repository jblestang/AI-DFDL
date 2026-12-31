//! Modular thematic invariant checks backing `SemanticSchema::verify_self_invariants`.

use super::super::{SemanticSchema, SemanticTermKind, DISALLOWED_CONST_LEN_EFFECTS};
use crate::semantic::choice::ChoiceParseDispatch;
use crate::semantic::expr_plan::{BoundExprOp, ExprId};
use crate::semantic::framing::DelimiterKind;
use crate::semantic::validation::StatementFlags;
use crate::types::{NodeId, SequenceKind};
use dfdl_types::error::DFDLResult;

use super::codec_matches_simple_type;

impl SemanticSchema {
    /// Validates pool handles, expression/statement bindings, and term-level invariants.
    pub(super) fn verify_term_invariants(
        &self,
        missing: &dyn Fn(&'static str) -> DFDLResult<()>,
    ) -> DFDLResult<()> {
        for sem in self.terms_iter() {
            // Check framing and format pool indices against each pool's length.
            // `EncodingId` must point to a valid interned `EncodingKind`.
            if (sem.framing.encoding_id.0 as usize) >= self.encodings.len() {
                return missing("Internal SIR invariant error: out-of-bounds EncodingId handle");
            }
            // If `EscapeSchemeId` is present, its index must be valid and `has_escape_scheme` set.
            if let Some(es_id) = sem.framing.escape_scheme_id {
                if (es_id.0 as usize) >= self.escape_schemes.len() || !sem.framing.has_escape_scheme
                {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds EscapeSchemeId handle",
                    );
                }
            }
            // `NilPlanId` must resolve in `self.nil_plans`.
            if let Some(np_id) = sem.framing.nil_plan_id {
                if (np_id.0 as usize) >= self.nil_plans.len() {
                    return missing("Internal SIR invariant error: out-of-bounds NilPlanId handle");
                }
            }
            // `CalendarPlanId` must resolve in `self.calendars`.
            if let Some(cal_id) = sem.framing.calendar_plan_id {
                if (cal_id.0 as usize) >= self.calendars.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds CalendarPlanId handle",
                    );
                }
            }
            // `TextFormatPlanId` must resolve in `self.text_formats`.
            if let Some(tf_id) = sem.framing.text_format_id {
                if (tf_id.0 as usize) >= self.text_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TextFormatPlanId handle",
                    );
                }
            }
            // `BinaryFormatPlanId` must resolve in `self.binary_formats`.
            if let Some(bf_id) = sem.framing.binary_format_id {
                if (bf_id.0 as usize) >= self.binary_formats.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds BinaryFormatPlanId handle",
                    );
                }
            }
            // `ExtendedFramingId` must resolve in `self.extended_framing`.
            if let Some(ef_id) = sem.framing.extended_framing_id {
                if ef_id.as_usize() >= self.extended_framing.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds ExtendedFramingId handle",
                    );
                }
            }
            // Check static delimiter pool indices on term framing and sequence separator.
            for delim in [
                sem.framing.initiator,
                sem.framing.terminator,
                sem.framing.separator,
            ] {
                if let DelimiterKind::Static(sd_id) = delim {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds StaticDelimId handle",
                        );
                    }
                }
            }
            if let SemanticTermKind::Sequence(ref seq) = sem.kind {
                if let DelimiterKind::Static(sd_id) = seq.separator {
                    if sd_id.as_usize() >= self.static_delims.len() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds SequencePlan StaticDelimId handle",
                        );
                    }
                }
            }
            // Check cold introspection, statement, expression, and suspension pool indices.
            // `PropertyIntrospectionId` is stored off-struct in `term_introspection_ids`.
            if let Some(Some(pi_id)) = self.term_introspection_ids.get(sem.id.0 as usize) {
                if pi_id.as_usize() >= self.property_introspection.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds PropertyIntrospectionId handle",
                    );
                }
            }
            // Non-empty statement plans must index within `self.statement_plans`.
            if let Some(sp_id) = sem.statement_plan_id {
                if sp_id.as_usize() >= self.statement_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds StatementPlanId handle",
                    );
                }
            }
            // Non-empty expression plans must index within `self.expr_plans`.
            if let Some(ep_id) = sem.expr_plan_id {
                if ep_id.as_usize() >= self.expr_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds TermExprPlanId handle",
                    );
                }
            }
            // Non-default suspension plans must index within `self.suspension_plans`.
            if let Some(susp_id) = sem.suspension_plan_id {
                if susp_id.as_usize() >= self.suspension_plans.len() {
                    return missing(
                        "Internal SIR invariant error: out-of-bounds SuspensionPlanId handle",
                    );
                }
            }
            // Verify inline `stmt_flags` summary matches the pooled `StatementPlan`, and verify
            // every `setVariable` / `newVariableInstance` `ExprId` belongs to `sem.id`.
            let Some(sem_stmts) = self.statement_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing StatementPlan for SemanticTerm",
                );
            };
            // Summary bitflags on hot `SemanticTerm` must agree with the cold `StatementPlan`.
            if sem.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            // Validate every expression handle attached to `setVariable` and `newVariableInstance`.
            for stmt in sem_stmts
                .set_vars
                .iter()
                .flat_map(|s| s.iter())
                .chain(sem_stmts.nvi_vars.iter().flat_map(|s| s.iter()))
            {
                // Validate `VarBindingTarget::Slot` bounds against `self.variable_defs`.
                if let crate::semantic::VarBindingTarget::Slot(slot) = stmt.target {
                    if self.variable_defs.get_by_slot(slot).is_none() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds variable stmt VarSlot handle",
                        );
                    }
                }
                if let crate::semantic::VarInitValue::Expr(eid) = stmt.init {
                    // Variable statement `ExprId` must resolve in `self.expr_inventory`.
                    let Some(entry) = self.expr_entry(eid) else {
                        return missing("Internal SIR invariant error: out-of-bounds variable stmt ExprId handle");
                    };
                    // Entry ID and owning term must match `sem.id`.
                    if entry.id != eid || entry.owner != sem.id {
                        return missing("Internal SIR invariant error: variable stmt ExprId entry id/owner mismatch");
                    }
                }
            }
            // Verify namespace environment index and `TermAnalysis` bit-length ordering (`min <= max`).
            if (sem.ns_env_id.0 as usize) >= self.namespace_envs.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds NamespaceEnvId handle",
                );
            }
            // Finite upper bit bounds must never be smaller than the lower bit bound.
            if let Some(max_bits) = sem.analysis.bit_length.max_bits() {
                if sem.analysis.bit_length.min_bits() > max_bits {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis bit_length min > max",
                    );
                }
            }
            // Pure-SIR constant-length soundness (`AUD-M02`): enforced unconditionally in release.
            if let Some(const_bits) = sem.analysis.constant_content_and_value_bits() {
                if sem
                    .analysis
                    .local_effects
                    .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                    || sem
                        .analysis
                        .subtree_effects
                        .intersects(DISALLOWED_CONST_LEN_EFFECTS)
                {
                    return missing(
                        "Internal SIR invariant error: constant_content_and_value_bits set despite disallowed effect flags",
                    );
                }
                if sem.analysis.bit_length.min_bits() > const_bits
                    || sem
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
            // Verify `TermExprPlan` expression IDs (general list + O(1) direct handles) and ownership.
            let Some(ep) = self.expr_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing TermExprPlan for SemanticTerm",
                );
            };
            let verify_owned_expr = |eid: ExprId| -> DFDLResult<()> {
                let Some(entry) = self.expr_entry(eid) else {
                    return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
                };
                if entry.id != eid || entry.owner != sem.id {
                    return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
                }
                Ok(())
            };
            for &eid in &ep.expr_ids {
                verify_owned_expr(eid)?;
            }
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
                verify_owned_expr(direct)?;
            }
            for &(test_eid, msg_eid) in &ep.assert_exprs {
                if let Some(eid) = test_eid {
                    verify_owned_expr(eid)?;
                }
                if let Some(eid) = msg_eid {
                    verify_owned_expr(eid)?;
                }
            }
            for &sv_eid in ep.set_var_exprs.iter().flatten() {
                verify_owned_expr(sv_eid)?;
            }
            for &nvi_eid in ep.nvi_exprs.iter().flatten() {
                verify_owned_expr(nvi_eid)?;
            }
            // Validate `OccurrencePlan` declared cardinality consistency (`M05`, §5.3.1).
            if let Some(occ) = sem.occurrence() {
                let expected_card = crate::semantic::sequence::CardinalityKind::from_bounds(
                    occ.min_occurs,
                    occ.max_occurs,
                );
                if occ.cardinality != expected_card {
                    return missing(
                        "Internal SIR invariant error: OccurrencePlan cardinality mismatch",
                    );
                }
            }
            // Validate `TermAnalysis::static_length_flags` via the single shared SIR helper (`M06`/`M07`).
            let expected_len_flags = match sem.simple_type() {
                Some(st) => {
                    let has_num_pat = sem
                        .text_format(self)
                        .and_then(|tf| tf.text_number_pattern.as_deref())
                        .is_some();
                    crate::semantic::analysis::StaticLengthFlags::compute_for_simple(
                        st,
                        &sem.framing,
                        has_num_pat,
                    )
                }
                None => crate::semantic::analysis::StaticLengthFlags::NONE,
            };
            if sem.analysis.static_length_flags != expected_len_flags {
                return missing(
                    "Internal SIR invariant error: TermAnalysis static_length_flags mismatch",
                );
            }
            // Validate topological child/member/branch slots, fusion, dispatch, and codec compatibility.
            match &sem.kind {
                // Simple elements must have a matching physical codec and bound dynamic props.
                SemanticTermKind::SimpleElement {
                    simple_type, codec, ..
                } => {
                    if !codec_matches_simple_type(codec, *simple_type) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    self.verify_codec_runtime_values(sem.id, codec, ep)?;
                }
                // Complex elements must point to an existing child model-group slot.
                SemanticTermKind::ComplexElement { child_id, .. } => {
                    if self.semantic_term(*child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                // Every sequence member `NodeId` must resolve in `self.terms`; validate fixed-binary fusion (`AUD-M02`).
                SemanticTermKind::Sequence(seq_plan) => {
                    for mp in &seq_plan.members {
                        if self.semantic_term(mp.member_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: SequencePlan member missing slot",
                            );
                        }
                    }
                    let has_floating = seq_plan.members.iter().any(|m| m.is_floating);
                    let expected_exec_kind = if seq_plan.kind == SequenceKind::Unordered {
                        crate::semantic::sequence::SequenceExecutionKind::Unordered
                    } else if seq_plan.members.is_empty() {
                        crate::semantic::sequence::SequenceExecutionKind::EmptyStatements
                    } else if has_floating {
                        if seq_plan
                            .members
                            .iter()
                            .all(|m| !m.has_representation || m.is_floating)
                        {
                            crate::semantic::sequence::SequenceExecutionKind::AllFloating
                        } else {
                            crate::semantic::sequence::SequenceExecutionKind::MixedFloating
                        }
                    } else {
                        crate::semantic::sequence::SequenceExecutionKind::Ordered
                    };
                    if seq_plan.execution_kind != expected_exec_kind {
                        return missing(
                            "Internal SIR invariant error: SequencePlan execution_kind mismatch",
                        );
                    }
                    if let Some(ref fb) = seq_plan.fixed_binary {
                        if fb.steps.is_empty() || fb.total_bits == 0 {
                            return missing(
                                "Internal SIR invariant error: FixedBinarySequencePlan must have at least one step and non-zero total_bits",
                            );
                        }
                        let mut sum_bits: usize = 0;
                        for step in &fb.steps {
                            let Some(step_sem) = self.semantic_term(step.term_id) else {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep term_id out of bounds",
                                );
                            };
                            if !matches!(step_sem.kind, SemanticTermKind::SimpleElement { .. }) {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep must reference SimpleElement",
                                );
                            }
                            if step.repeat_count == 0 || step.bits_per_occ == 0 {
                                return missing(
                                    "Internal SIR invariant error: FixedBinaryFieldStep repeat_count and bits_per_occ must be positive",
                                );
                            }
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
                        if sum_bits != fb.total_bits {
                            return missing(
                                "Internal SIR invariant error: FixedBinarySequencePlan total_bits mismatch",
                            );
                        }
                    }
                }
                // Every choice branch `NodeId` must resolve in `self.terms`; validate dispatch tables (`AUD-M02`).
                SemanticTermKind::Choice(ch_plan) => {
                    for bp in &ch_plan.branches {
                        if self.semantic_term(bp.branch_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan branch missing slot",
                            );
                        }
                    }
                    let has_branch =
                        |bid: NodeId| ch_plan.branches.iter().any(|bp| bp.branch_id == bid);
                    if let ChoiceParseDispatch::Direct {
                        exact_keys,
                        key_ranges,
                        lookahead,
                        ..
                    } = &ch_plan.parse_dispatch
                    {
                        for &bid in exact_keys.values() {
                            if !has_branch(bid) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan exact key references non-branch NodeId",
                                );
                            }
                        }
                        for kr in key_ranges {
                            if !has_branch(kr.branch_id) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan key range references non-branch NodeId",
                                );
                            }
                        }
                        if let Some(la) = lookahead {
                            if !(1..=64).contains(&la.bit_count) {
                                return missing(
                                    "Internal SIR invariant error: ChoicePlan lookahead bit_count out of range",
                                );
                            }
                            if let Some(ref lut) = la.byte_lut {
                                for &bid in lut.iter().flatten() {
                                    if !has_branch(bid) {
                                        return missing(
                                            "Internal SIR invariant error: ChoicePlan lookahead LUT references non-branch NodeId",
                                        );
                                    }
                                }
                            }
                            for &(_, bid) in &la.int_keys {
                                if !has_branch(bid) {
                                    return missing(
                                        "Internal SIR invariant error: ChoicePlan lookahead key references non-branch NodeId",
                                    );
                                }
                            }
                        }
                    }
                    if let Some(def_bid) = ch_plan.default_empty_branch {
                        if !has_branch(def_bid) {
                            return missing(
                                "Internal SIR invariant error: ChoicePlan default_empty_branch not in branches",
                            );
                        }
                    }
                }
                // Both immediate and ultimate targets of a `GroupRef` must resolve in `self.terms`.
                SemanticTermKind::GroupRef(gr_plan) => {
                    if self.semantic_term(gr_plan.immediate_target).is_none()
                        || self.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target missing slot",
                        );
                    }
                }
            }
        }

        Ok(())
    }

    /// Validates prebound fast-path ops across `expr_inventory` in all builds (`AUD-M02`).
    pub(super) fn verify_expr_inventory_invariants(
        &self,
        missing: &dyn Fn(&'static str) -> DFDLResult<()>,
    ) -> DFDLResult<()> {
        // Validate prebound fast-path ops across `expr_inventory` in all builds (`AUD-M02`).
        for entry in self.expr_inventory() {
            if let Some(ref bound) = entry.bound_op {
                if !entry.parsed || entry.ast.is_none() {
                    return missing(
                        "Internal SIR invariant error: BoundExprOp attached to unparsed or AST-less CompiledExprEntry",
                    );
                }
                if let BoundExprOp::LookAheadU64 { offset, bits, .. } = bound {
                    if *bits > 64 || offset.saturating_add(*bits) > 512 {
                        return missing(
                            "Internal SIR invariant error: BoundExprOp::LookAheadU64 exceeds 64-bit / 512-bit bounds",
                        );
                    }
                }
            }
            // SIR-GATE-06: unparsed entries without an AST must carry an explicit `DeferredExprError`.
            if !entry.parsed && entry.ast.is_none() && entry.deferred_error.is_none() {
                return missing(
                    "Internal SIR invariant error: unparsed CompiledExprEntry missing deferred_error",
                );
            }
            // SIR-GATE-06: every `PathStep` carrying `predicate_expr` must carry a precompiled `predicate_ast`.
            if let Some(ref ast) = entry.ast {
                if ast_has_uncompiled_predicate(ast) {
                    return missing(
                        "Internal SIR invariant error: PathStep predicate_expr missing precompiled predicate_ast",
                    );
                }
            }
            // M02: `CompiledExprEntry::needs_infoset_doc` must soundly cover AST infoset access
            // (and stay conservatively `true` when `!entry.parsed`).
            let must_need_doc = entry
                .ast
                .as_ref()
                .map_or(!entry.parsed, dfdl_core::expr::ExprAst::needs_infoset_doc);
            if must_need_doc && !entry.needs_infoset_doc {
                return missing(
                    "Internal SIR invariant error: CompiledExprEntry missing needs_infoset_doc",
                );
            }
        }

        Ok(())
    }

    /// Verifies that every dynamic framing or separator delimiter has a compiled inventory entry.
    pub(super) fn verify_dynamic_delimiter_invariants(
        &self,
        missing: &dyn Fn(&'static str) -> DFDLResult<()>,
    ) -> DFDLResult<()> {
        // SIR-GATE-06: every `DelimiterKind::Dynamic` on framing or sequence separator must have
        // a matching `CompiledExprEntry` (with either a compiled AST or a deferred error).
        for sem in self.terms_iter() {
            use crate::semantic::expr_plan::DynamicPropertyKey;
            let checks = [
                (DynamicPropertyKey::Initiator, sem.framing.initiator),
                (DynamicPropertyKey::Terminator, sem.framing.terminator),
                (DynamicPropertyKey::Separator, sem.framing.separator),
            ];
            for (prop_key, kind) in checks {
                if kind == DelimiterKind::Dynamic {
                    let origin = crate::semantic::expr_plan::ExprOrigin::DynamicProperty(prop_key);
                    let valid = self
                        .term_expr_entry(sem.id, origin)
                        .is_some_and(|e| e.ast.is_some() || e.deferred_error.is_some());
                    if !valid {
                        return missing(
                            "Internal SIR invariant error: DelimiterKind::Dynamic missing CompiledExprEntry",
                        );
                    }
                }
            }
            if let SemanticTermKind::Sequence(ref seq) = sem.kind {
                if seq.separator == DelimiterKind::Dynamic {
                    let origin = crate::semantic::expr_plan::ExprOrigin::DynamicProperty(
                        DynamicPropertyKey::Separator,
                    );
                    let valid = self
                        .term_expr_entry(sem.id, origin)
                        .is_some_and(|e| e.ast.is_some() || e.deferred_error.is_some());
                    if !valid {
                        return missing(
                            "Internal SIR invariant error: SequencePlan dynamic separator missing CompiledExprEntry",
                        );
                    }
                }
            }
        }

        Ok(())
    }

    /// Verifies `NilPlan`, `CalendarPlan`, `StaticDelim`, `ExtendedFraming`, and regex precompilation invariants.
    pub(super) fn verify_pool_and_pattern_invariants(
        &self,
        missing: &dyn Fn(&'static str) -> DFDLResult<()>,
    ) -> DFDLResult<()> {
        // SIR-GATE-06: `NilPlan` precomputed delimiter flags must match `nil_value_delimiter_policy`.
        for np in &self.nil_plans {
            use crate::types::NilValueDelimiterPolicy;
            let want_init = matches!(
                np.nil_value_delimiter_policy,
                NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Initiator
            );
            let want_term = matches!(
                np.nil_value_delimiter_policy,
                NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Terminator
            );
            if np.expect_initiator != want_init || np.expect_terminator != want_term {
                return missing(
                    "Internal SIR invariant error: NilPlan expect_initiator/expect_terminator mismatch",
                );
            }
        }
        // SIR-GATE-06: static explicit `CalendarPlan` patterns must be precompiled or carry `pattern_error`.
        for cal in &self.calendars {
            if cal.pattern_kind_explicit
                && cal
                    .pattern_raw
                    .as_deref()
                    .is_some_and(|p| !p.is_empty() && !dfdl_core::expr::is_expression(p))
                && cal.compiled_pattern.is_none()
                && cal.pattern_error.is_none()
            {
                return missing(
                    "Internal SIR invariant error: explicit static CalendarPlan missing compiled_pattern or pattern_error",
                );
            }
        }
        // SIR-GATE-06: pre-split `active_escape_alts` must contain neither empty nor `%ES;` tokens.
        for sd in &self.static_delims {
            if sd
                .active_escape_alts
                .iter()
                .any(|alt| alt.is_empty() || alt.as_ref() == "%ES;")
            {
                return missing(
                    "Internal SIR invariant error: CompiledStaticDelimiter active_escape_alts contains empty or %ES;",
                );
            }
        }
        // SIR-GATE-06: `%ES;` stop-value alternatives must always carry empty `decoded_text`,
        // and `allows_empty_string` must match the precomputed alternative scan (`M14`).
        for ef in &self.extended_framing {
            if let Some(ref svp) = ef.occurs_stop_value_plan {
                if svp
                    .alternatives
                    .iter()
                    .any(|alt| alt.is_es && !alt.decoded_text.is_empty())
                {
                    return missing(
                        "Internal SIR invariant error: StopValueAlt with is_es has non-empty decoded_text",
                    );
                }
                let expected_allows_es = svp
                    .alternatives
                    .iter()
                    .any(|alt| alt.is_es || alt.decoded_text.is_empty());
                if svp.allows_empty_string != expected_allows_es {
                    return missing(
                        "Internal SIR invariant error: StopValuePlan allows_empty_string mismatch",
                    );
                }
            }
        }
        // Lot S4: Verify all valid `xs:pattern` and `extra_patterns` regexes are precompiled.
        for term in self.terms.iter().flatten() {
            if let Some(facets) = term
                .validation()
                .and_then(|v| v.constraints.as_deref())
                .and_then(|c| c.facets.as_deref())
            {
                if facets_have_valid_uncompiled_pattern(facets) {
                    return missing(
                        "Internal SIR invariant error: valid xs:pattern reached SIR uncompiled",
                    );
                }
            }
        }

        Ok(())
    }
}

/// Recursively checks whether any valid `xs:pattern` lacks its precompiled `DfdlRegex` (`Lot S4`).
fn facets_have_valid_uncompiled_pattern(facets: &crate::common::SimpleTypeFacets) -> bool {
    if let Some(ref pat) = facets.pattern {
        if facets.compiled_pattern.is_none()
            && matches!(
                dfdl_core::pattern::compile_xsd_pattern_or_defer(pat),
                Ok(Some(_))
            )
        {
            return true;
        }
    }
    for (pat, compiled) in facets.extra_patterns.iter() {
        if compiled.is_none()
            && matches!(
                dfdl_core::pattern::compile_xsd_pattern_or_defer(pat),
                Ok(Some(_))
            )
        {
            return true;
        }
    }
    facets
        .union_members
        .iter()
        .any(facets_have_valid_uncompiled_pattern)
}

/// Recursively checks whether any `PathStep` in `ast` carries a raw `predicate_expr` without
/// its precompiled `predicate_ast` (`SIR-01` / `SIR-GATE-06`).
fn ast_has_uncompiled_predicate(ast: &dfdl_core::expr::ExprAst) -> bool {
    use dfdl_core::expr::ExprAst;
    match ast {
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            (s.predicate_expr.is_some() && s.predicate_ast.is_none())
                || s.predicate_ast
                    .as_deref()
                    .is_some_and(ast_has_uncompiled_predicate)
        }),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_has_uncompiled_predicate(cond)
                || ast_has_uncompiled_predicate(then_expr)
                || ast_has_uncompiled_predicate(else_expr)
        }
        ExprAst::Unary { expr, .. } => ast_has_uncompiled_predicate(expr),
        ExprAst::Binary { left, right, .. } => {
            ast_has_uncompiled_predicate(left) || ast_has_uncompiled_predicate(right)
        }
        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_uncompiled_predicate),
    }
}
