//! Cross-IR invariant verification between compiled HIR and lowered SIR.

use super::*;

/// Verifies cross-IR structural correspondence between compiled HIR and lowered SIR.
///
/// Cross-checks every lowered `SemanticTerm` against the source HIR `CompiledTerm` slice
/// to catch pool-interning mismatches, dangling handles, codec/logical type mismatches,
/// and statement/expression ownership inconsistencies. Pure-SIR invariants (constant-length
/// soundness, direct `TermExprPlan` handles, `FixedBinarySequencePlan`, choice dispatch
/// tables, `BoundExprOp` bounds, and capability coverage) are enforced unconditionally in
/// release builds by `SemanticSchema::verify_self_invariants()` (`AUD-M02`).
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
    let missing =
        |msg: &'static str| DFDLResult::<()>::Err(DFDLError::internal_invariant_static(msg));
    // Pure-SIR checks (constant_content_and_value_bits, TermExprPlan handles, FixedBinarySequencePlan,
    // ChoiceParseDispatch tables, BoundExprOp bounds, and verify_capabilities) are now enforced
    // unconditionally in release builds by `SemanticSchema::verify_self_invariants()` (`AUD-M02`).
    let verify_expr_id = |eid: ExprId, expected_owner: NodeId| -> DFDLResult<()> {
        let Some(entry) = schema.expr_entry(eid) else {
            return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
        };
        if entry.id != eid || entry.owner != expected_owner {
            return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
        }
        Ok(())
    };

    // Reconstruct exact promoted terms (Lot S1) so cross-IR verification stays strict.
    let slot_len = terms
        .iter()
        .map(|t| t.id.0 as usize)
        .max()
        .map_or(0, |m| m.saturating_add(1));
    let orig_terms = terms;
    let promoted = promote::promote_folded_terms(
        orig_terms,
        schema.expr_plans(),
        schema.expr_inventory(),
        slot_len,
    );
    let terms: &[CompiledTerm] = promoted.terms.as_deref().unwrap_or(orig_terms);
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
        // Check 7: interned `ExtendedFramingId` matches fresh `extended_framing_plan_from_term`.
        if schema.term_extended_framing(term.id)
            != format::extended_framing_plan_from_term(term).as_ref()
        {
            return missing(
                "Internal SIR invariant error: FramingPlan extended framing pool mismatch",
            );
        }
        // Check 8: interned `PropertyIntrospectionId` matches fresh `PropertyIntrospectionPlan::from_term`
        // against the original unpromoted HIR term (`dfdl:property()` preserves authored expressions).
        let orig_term = orig_terms.iter().find(|t| t.id == term.id).unwrap_or(term);
        if schema.term_property_introspection(term.id)
            != format::property_introspection_plan_from_term(orig_term).as_ref()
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
        // Assert and discriminator lists must match HIR statement extraction (ignoring computed `static_outcome`).
        let asserts_match = match (&sem_stmts.asserts, &expected_stmts.asserts) {
            (Some(a), Some(b)) => {
                a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|(x, y)| {
                        x.test_kind == y.test_kind
                            && x.test_expr == y.test_expr
                            && x.compiled_regex == y.compiled_regex
                            && x.failure_type == y.failure_type
                            && x.message == y.message
                    })
            }
            (None, None) => true,
            _ => false,
        };
        let disc_match = match (&sem_stmts.discriminator, &expected_stmts.discriminator) {
            (Some(x), Some(y)) => {
                x.test_kind == y.test_kind
                    && x.raw == y.raw
                    && x.regex == y.regex
                    && x.message == y.message
            }
            (None, None) => true,
            _ => false,
        };
        if !asserts_match || !disc_match {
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

        // Verify HIR-to-SIR correspondence for term kinds, codecs, members, branches, and GroupRefs.
        // Pure-SIR invariants are enforced unconditionally by `SemanticSchema::verify_self_invariants()`.
        let Some(ep) = schema.expr_plan(sem_term.id) else {
            return missing("Internal SIR invariant error: out-of-bounds TermExprPlanId handle");
        };
        for &eid in &ep.expr_ids {
            verify_expr_id(eid, term.id)?;
        }

        // Verify kind-specific topological plans and HIR-to-SIR correspondence.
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
    Ok(())
}
