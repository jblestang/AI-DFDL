//! Post-lowering [`SemanticSchema`] capability and self-invariant verification.

extern crate alloc;

use super::{
    expr_ast_uses_length_fn, SemanticSchema, SemanticTermKind, DISALLOWED_CONST_LEN_EFFECTS,
};
use crate::semantic::capability;
use crate::semantic::choice::ChoiceParseDispatch;
use crate::semantic::codec::PhysicalCodecPlan;
use crate::semantic::expr_plan::{BoundExprOp, ExprId, RuntimeValue, TermExprPlan};
use crate::semantic::framing::DelimiterKind;
use crate::semantic::validation::StatementFlags;
use crate::types::{LengthKind, LengthUnits, NodeId, Representation, SequenceKind};
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::{DFDLError, DFDLResult};

impl SemanticSchema {
    /// Evaluates backend capability compatibility from lowered Semantic IR for the root element.
    ///
    /// # Arguments
    ///
    /// - `profile`: Target execution backend profile (e.g., interpreter vs. JIT capabilities).
    ///
    /// # Returns
    ///
    /// `CapabilityReport` summarizing supported features and any unsupported constructs reachable
    /// from `self.root_element_id`.
    #[inline]
    #[must_use]
    pub fn check_capability(
        &self,
        profile: capability::BackendProfile,
    ) -> capability::CapabilityReport {
        capability::analyze_capability(self, self.root_element_id, profile)
    }

    /// Evaluates backend capability compatibility from lowered Semantic IR for subtree `root_id`.
    ///
    /// # Arguments
    ///
    /// - `root_id`: Subtree entry `NodeId` to inspect.
    /// - `profile`: Target execution backend profile.
    ///
    /// # Returns
    ///
    /// `CapabilityReport` scoped to the subtree rooted at `root_id`.
    #[inline]
    #[must_use]
    pub fn check_subtree_capability(
        &self,
        root_id: NodeId,
        profile: capability::BackendProfile,
    ) -> capability::CapabilityReport {
        capability::analyze_capability(self, root_id, profile)
    }

    /// Evaluates backend capability compatibility for a single `xs:choice` branch `branch_id`.
    ///
    /// # Arguments
    ///
    /// - `branch_id`: Choice branch term `NodeId`.
    /// - `profile`: Target execution backend profile.
    ///
    /// # Returns
    ///
    /// `CapabilityReport` scoped to `branch_id` without failing on sibling unsupported branches.
    #[inline]
    #[must_use]
    pub fn check_choice_branch_capability(
        &self,
        branch_id: NodeId,
        profile: capability::BackendProfile,
    ) -> capability::CapabilityReport {
        capability::analyze_choice_branch_capability(self, branch_id, profile)
    }

    /// Returns `true` when `id` maps to a declared term slot in this lowered schema.
    ///
    /// Note: checks slice bounds (`id.0 < self.terms.len()`); sparse slots inside bounds may
    /// still contain `None` unless checked via `semantic_term`.
    #[inline]
    #[must_use]
    pub fn has_term_slot(&self, id: NodeId) -> bool {
        (id.0 as usize) < self.terms.len()
    }

    /// Verifies that every [`RuntimeValue::Dynamic`] property in `codec` carries a valid,
    /// owner-matching [`ExprId`] consistent with `ep` and the expected dynamic property origin.
    ///
    /// Prevents out-of-bounds or cross-term `ExprId` handles from escaping into runtime
    /// decoders/encoders. Recurses into `RepType::wire_plan`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Owning simple element `NodeId`.
    /// - `codec`: Lowered `PhysicalCodecPlan` to validate.
    /// - `ep`: Owning term's `TermExprPlan` whose direct expression handles must match.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any dynamic property `ExprId` is
    /// out of bounds, owned by another term/origin, or inconsistent with `ep`.
    #[doc(hidden)]
    pub fn verify_codec_runtime_values(
        &self,
        term_id: NodeId,
        codec: &PhysicalCodecPlan,
        ep: &TermExprPlan,
    ) -> DFDLResult<()> {
        use crate::semantic::expr_plan::DynamicPropertyKey;
        // Shared validator checking one `RuntimeValue::Dynamic(ExprId)` property against `expr_inventory` and `ep`.
        let check = |prop_key: DynamicPropertyKey,
                     eid: ExprId,
                     ep_expr: Option<ExprId>|
         -> DFDLResult<()> {
            // `ExprId` must resolve to an actual lowered entry in `self.expr_inventory`.
            let Some(entry) = self.expr_entry(eid) else {
                return Err(DFDLError::internal_invariant_static(
                    "Internal SIR invariant error: out-of-bounds codec RuntimeValue ExprId",
                ));
            };
            // Confirm `entry` belongs to `term_id` and matches `DynamicProperty(prop_key)`.
            if entry.id != eid
                || entry.owner != term_id
                || entry.origin != crate::semantic::expr_plan::ExprOrigin::DynamicProperty(prop_key)
            {
                return Err(DFDLError::internal_invariant_static("Internal SIR invariant error: codec RuntimeValue ExprId owner or origin mismatch",
                    ));
            }
            // Codec handle must agree with `TermExprPlan`'s cached O(1) expression handle.
            if ep_expr != Some(eid) {
                return Err(DFDLError::internal_invariant_static("Internal SIR invariant error: codec RuntimeValue ExprId disagrees with TermExprPlan",
                    ));
            }
            Ok(())
        };
        match codec {
            // Binary numeric/boolean/hex codecs carrying dynamic `byteOrder`.
            PhysicalCodecPlan::BinaryStandardInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryDecimalOrBigInt { byte_order, .. }
            | PhysicalCodecPlan::BinaryBoolean { byte_order, .. }
            | PhysicalCodecPlan::BinaryHex { byte_order, .. } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check(DynamicPropertyKey::ByteOrder, bo_eid, ep.byte_order_expr)?;
                }
            }
            // Binary float codecs carrying dynamic `byteOrder` and/or `binaryFloatRep`.
            PhysicalCodecPlan::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check(DynamicPropertyKey::ByteOrder, bo_eid, ep.byte_order_expr)?;
                }
                if let RuntimeValue::Dynamic(fr_eid) = *float_rep {
                    check(
                        DynamicPropertyKey::BinaryFloatRep,
                        fr_eid,
                        ep.binary_float_rep_expr,
                    )?;
                }
            }
            // Text codecs carrying dynamic `encoding`.
            PhysicalCodecPlan::TextString { encoding, .. }
            | PhysicalCodecPlan::TextNumber { encoding, .. }
            | PhysicalCodecPlan::TextBoolean { encoding, .. }
            | PhysicalCodecPlan::TextCalendar { encoding, .. }
            | PhysicalCodecPlan::TextHexBinary { encoding, .. } => {
                if let RuntimeValue::Dynamic(enc_eid) = *encoding {
                    check(DynamicPropertyKey::Encoding, enc_eid, ep.encoding_expr)?;
                }
            }
            // Codecs without dynamic `RuntimeValue` fields.
            PhysicalCodecPlan::BinaryPacked { .. }
            | PhysicalCodecPlan::BinaryBcd { .. }
            | PhysicalCodecPlan::BinaryCalendar { .. }
            | PhysicalCodecPlan::BinaryString { .. } => {}
            // Delegate recursively to the underlying wire codec for `dfdlx:repType`.
            PhysicalCodecPlan::RepType { wire_plan, .. } => {
                self.verify_codec_runtime_values(term_id, wire_plan, ep)?;
            }
        }
        Ok(())
    }

    /// Verifies that [`SchemaCapabilities`] conservatively reflects every semantic requirement
    /// present in terms, expressions, extended framing fallbacks, and suspension plans.
    ///
    /// Note: checks soundness (if a feature is present, its capability bit MUST be set), so a
    /// cleared bit guarantees absence while a set bit remains safe even if conservative.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any required capability flag is missing.
    #[doc(hidden)]
    pub fn verify_capabilities(&self) -> DFDLResult<()> {
        let missing =
            |msg: &'static str| DFDLResult::<()>::Err(DFDLError::internal_invariant_static(msg));
        // Check 1: Hidden groups or transitively hidden group references require clearing the
        // no-hidden-group infoset optimization (`HAS_HIDDEN_GROUPS`).
        let needs_hidden = self.terms.iter().flatten().any(|sem| {
            sem.framing.is_hidden
                || matches!(sem.kind, SemanticTermKind::GroupRef(ref gr) if gr.chain_is_hidden)
        });
        if needs_hidden && !self.capabilities.has_hidden_groups() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_HIDDEN_GROUPS",
            );
        }
        // Check 2: Dynamic `byteOrder`/`encoding` requires runtime override tracking
        // (`HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF`).
        let needs_dynamic_bo_enc = self
            .terms
            .iter()
            .flatten()
            .any(|sem| sem.framing.has_dynamic_byte_order || sem.framing.has_dynamic_encoding);
        if needs_dynamic_bo_enc && !self.capabilities.has_dynamic_bo_enc_or_unsignaled_utf() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF",
            );
        }
        // Check 3: Any `valueLength`/`contentLength` expression, dynamic `dfdl:property()` lookup,
        // unparsed expression, dynamic property length dep, or unparsed IVC/OVC fallback requires
        // maintaining element length spans (`HAS_LENGTH_FN_EXPRS`).
        let needs_length_fn = self.expr_inventory.iter().any(|entry| {
            !entry.parsed
                || entry.deps.uses_length_fn
                || entry.deps.uses_dynamic_property_fn
                || entry.ast.as_ref().is_some_and(expr_ast_uses_length_fn)
        }) || self.suspension_plans.iter().any(|sp| sp.uses_length_fn)
            || self
                .expr_plans
                .iter()
                .any(|ep| ep.dynamic_prop_has_length_fn);
        if needs_length_fn && !self.capabilities.has_length_fn_exprs() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_LENGTH_FN_EXPRS",
            );
        }
        // Check 4: Non-empty `expr_inventory` or any `occursStopValue` plan requires an
        // `InfosetBuilder` tree during general sink-based parsing (`NEEDS_INFOSET_TREE`, M01).
        let needs_tree = !self.expr_inventory.is_empty()
            || self
                .extended_framing
                .iter()
                .any(|ef| ef.occurs_stop_value_plan.is_some());
        if needs_tree && !self.capabilities.needs_infoset_tree() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing NEEDS_INFOSET_TREE",
            );
        }
        Ok(())
    }

    /// Verifies Semantic IR self-consistency directly against `SemanticSchema` without consulting HIR.
    ///
    /// Useful after standalone SIR mutations or deserialization/test construction to verify that
    /// `root_element_id` exists, every pool handle (`EncodingId`, `EscapeSchemeId`, `NilPlanId`,
    /// `CalendarPlanId`, `TextFormatPlanId`, `BinaryFormatPlanId`, `ExtendedFramingId`,
    /// `StaticDelimId`, `PropertyIntrospectionId`, `StatementPlanId`, `TermExprPlanId`,
    /// `SuspensionPlanId`, `NamespaceEnvId`, `ExprId`) is in bounds, bit-length bounds satisfy
    /// `min <= max`, codecs match simple types, child/member/branch `NodeId` targets exist, and
    /// `SchemaCapabilities` is sound.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any handle or structural invariant fails.
    #[doc(hidden)]
    pub fn verify_self_invariants(&self) -> DFDLResult<()> {
        let missing =
            |msg: &'static str| DFDLResult::<()>::Err(DFDLError::internal_invariant_static(msg));
        // Root element slot must be populated.
        if self.semantic_term(self.root_element_id).is_none() {
            return missing("Internal SIR invariant error: missing root SemanticTerm slot");
        }
        // Validate every populated `SemanticTerm` and its pool handles.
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
                if occ.cardinality != expected_card
                    || occ.is_scalar != expected_card.is_scalar()
                    || occ.is_array != expected_card.is_array()
                {
                    return missing(
                        "Internal SIR invariant error: OccurrencePlan cardinality/is_scalar/is_array mismatch",
                    );
                }
            }
            // Validate `TermAnalysis::static_length_flags` consistency against framing and codec (`M06`/`M07`).
            if let Some(st) = sem.simple_type() {
                let is_implicit_bin_fixed = sem.framing.representation == Representation::Binary
                    && crate::semantic::analysis::implicit_binary_bit_width(st).is_some();
                let flags = sem.analysis.static_length_flags;
                if flags.contains(
                    crate::semantic::analysis::StaticLengthFlags::IMPLICIT_BINARY_FIXED_WIDTH,
                ) != is_implicit_bin_fixed
                {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis IMPLICIT_BINARY_FIXED_WIDTH mismatch",
                    );
                }
                let is_reservable = sem.framing.representation == Representation::Binary
                    && sem.framing.initiator.is_none()
                    && sem.framing.terminator.is_none()
                    && ((sem.framing.length_kind == LengthKind::Explicit
                        && sem.framing.explicit_length.is_some())
                        || (sem.framing.length_kind == LengthKind::Implicit
                            && is_implicit_bin_fixed));
                if flags.is_fixed_binary_reservable() != is_reservable {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis FIXED_BINARY_RESERVABLE mismatch",
                    );
                }
                let has_text_num_pat = sem
                    .text_format(self)
                    .and_then(|tf| tf.text_number_pattern.as_deref())
                    .is_some();
                let is_text_cal = sem.framing.representation == Representation::Text
                    && matches!(
                        st,
                        dfdl_infoset::DfdlSimpleType::Date
                            | dfdl_infoset::DfdlSimpleType::Time
                            | dfdl_infoset::DfdlSimpleType::DateTime
                    );
                let is_text_num_pat =
                    sem.framing.representation == Representation::Text && has_text_num_pat;
                let has_explicit_const = sem.framing.length_kind == LengthKind::Explicit
                    && sem.framing.explicit_length.is_some();
                let expect_static_enc = has_explicit_const
                    && matches!(
                        sem.framing.length_units,
                        LengthUnits::Bits | LengthUnits::Bytes
                    )
                    && !is_text_cal
                    && !is_text_num_pat;
                let expect_char_enc = has_explicit_const
                    && sem.framing.length_units == LengthUnits::Characters
                    && st != dfdl_infoset::DfdlSimpleType::HexBinary
                    && !is_text_cal
                    && !is_text_num_pat;
                let expect_implicit_vi =
                    sem.framing.length_kind == LengthKind::Implicit && is_implicit_bin_fixed;
                if flags.contains(
                    crate::semantic::analysis::StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC,
                ) != expect_static_enc
                    || flags.contains(
                        crate::semantic::analysis::StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC,
                    ) != expect_char_enc
                    || flags.contains(
                        crate::semantic::analysis::StaticLengthFlags::IMPLICIT_VALUE_INDEPENDENT,
                    ) != expect_implicit_vi
                {
                    return missing(
                        "Internal SIR invariant error: TermAnalysis static value-independent flags mismatch",
                    );
                }
            } else if sem.analysis.static_length_flags
                != crate::semantic::analysis::StaticLengthFlags::NONE
            {
                return missing(
                    "Internal SIR invariant error: non-simple term must have empty static_length_flags",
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
                    let expected_exec_kind = if seq_plan.kind == SequenceKind::Unordered {
                        crate::semantic::sequence::SequenceExecutionKind::Unordered
                    } else if seq_plan.members.is_empty() {
                        crate::semantic::sequence::SequenceExecutionKind::EmptyStatements
                    } else if seq_plan.has_floating_members {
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
        // Verify global `SchemaCapabilities` conservatively covers all present features.
        self.verify_capabilities()?;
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

/// Returns `true` when `codec` validly encodes/decodes the logical `DfdlSimpleType` `st`.
#[doc(hidden)]
pub fn codec_matches_simple_type(codec: &PhysicalCodecPlan, st: DfdlSimpleType) -> bool {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt { simple_type, .. }
        | PhysicalCodecPlan::BinaryPacked { simple_type, .. }
        | PhysicalCodecPlan::BinaryBcd { simple_type, .. }
        | PhysicalCodecPlan::BinaryCalendar { simple_type, .. }
        | PhysicalCodecPlan::TextNumber { simple_type, .. }
        | PhysicalCodecPlan::TextCalendar { simple_type, .. } => *simple_type == st,
        PhysicalCodecPlan::BinaryFloat { is_double, .. } => {
            (*is_double && st == DfdlSimpleType::Double)
                || (!*is_double && st == DfdlSimpleType::Float)
        }
        PhysicalCodecPlan::BinaryBoolean { .. } | PhysicalCodecPlan::TextBoolean { .. } => {
            st == DfdlSimpleType::Boolean
        }
        PhysicalCodecPlan::BinaryHex { .. } | PhysicalCodecPlan::TextHexBinary { .. } => {
            st == DfdlSimpleType::HexBinary
        }
        PhysicalCodecPlan::BinaryString { .. } | PhysicalCodecPlan::TextString { .. } => {
            st == DfdlSimpleType::String
        }
        PhysicalCodecPlan::RepType {
            logical_type,
            rep_simple_type,
            wire_plan,
        } => {
            *logical_type == st
                && rep_simple_type.is_none_or(|rst| codec_matches_simple_type(wire_plan, rst))
        }
    }
}
