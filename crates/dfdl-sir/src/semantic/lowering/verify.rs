//! Post-lowering [`SemanticSchema`] capability and self-invariant verification.

extern crate alloc;

use super::{
    expr_ast_references_variable, expr_ast_uses_length_fn, SemanticSchema, SemanticTerm,
    SemanticTermKind, DISALLOWED_CONST_LEN_EFFECTS,
};
use crate::semantic::analysis::EffectFlags;
use crate::semantic::capability;
use crate::semantic::choice::{ChoiceParseDispatch, ChoicePlan};
use crate::semantic::codec::PhysicalCodecPlan;
use crate::semantic::expr_plan::{BoundExprOp, ExprId, ExprOrigin, RuntimeValue, TermExprPlan};
use crate::semantic::framing::DelimiterKind;
use crate::semantic::sequence::{
    FixedBinaryScalarCodec, FixedBinarySequencePlan, OccurrencePlan, SequencePlan,
};
use crate::semantic::validation::StatementFlags;
use crate::types::{CalendarCheckPolicy, NodeId, OccursCountKind, SequenceKind};
use dfdl_core::encoding::EncodingKind;
use dfdl_core::io::traits::BitOrder;
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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
        // Shared validator checking one `RuntimeValue::Dynamic(ExprId)` property against `expr_inventory` and `ep`.
        let check = |prop_name: &'static str,
                     eid: ExprId,
                     ep_expr: Option<ExprId>|
         -> DFDLResult<()> {
            // `ExprId` must resolve to an actual lowered entry in `self.expr_inventory`.
            let Some(entry) = self.expr_entry(eid) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: out-of-bounds codec RuntimeValue ExprId",
                ));
            };
            // Confirm `entry` belongs to `term_id` and matches `DynamicProperty(prop_name)`.
            if entry.id != eid
                || entry.owner != term_id
                || entry.origin
                    != crate::semantic::expr_plan::ExprOrigin::DynamicProperty(prop_name)
            {
                return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Internal SIR invariant error: codec RuntimeValue ExprId owner or origin mismatch",
                    ));
            }
            // Codec handle must agree with `TermExprPlan`'s cached O(1) expression handle.
            if ep_expr != Some(eid) {
                return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Internal SIR invariant error: codec RuntimeValue ExprId disagrees with TermExprPlan",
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
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
            }
            // Binary float codecs carrying dynamic `byteOrder` and/or `binaryFloatRep`.
            PhysicalCodecPlan::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                if let RuntimeValue::Dynamic(bo_eid) = *byte_order {
                    check("byteOrder", bo_eid, ep.byte_order_expr)?;
                }
                if let RuntimeValue::Dynamic(fr_eid) = *float_rep {
                    check("binaryFloatRep", fr_eid, ep.binary_float_rep_expr)?;
                }
            }
            // Text codecs carrying dynamic `encoding`.
            PhysicalCodecPlan::TextString { encoding, .. }
            | PhysicalCodecPlan::TextNumber { encoding, .. }
            | PhysicalCodecPlan::TextBoolean { encoding, .. }
            | PhysicalCodecPlan::TextCalendar { encoding, .. }
            | PhysicalCodecPlan::TextHexBinary { encoding, .. } => {
                if let RuntimeValue::Dynamic(enc_eid) = *encoding {
                    check("encoding", enc_eid, ep.encoding_expr)?;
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
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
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
                .any(|ep| ep.dynamic_prop_has_length_fn)
            || self.extended_framing.iter().any(|ef| {
                ef.ivc_fallback_raw
                    .as_deref()
                    .is_some_and(|s| s.contains("valueLength") || s.contains("contentLength"))
                    || ef
                        .ovc_fallback_raw
                        .as_deref()
                        .is_some_and(|s| s.contains("valueLength") || s.contains("contentLength"))
            });
        if needs_length_fn && !self.capabilities.has_length_fn_exprs() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_LENGTH_FN_EXPRS",
            );
        }
        // Check 4: Direct-arena eligibility bits must never claim eligibility when the
        // authoritative predicate disagrees (`supports => eligible`).
        if self.capabilities.supports_direct_arena_parse()
            && !crate::semantic::arena_eligibility::compute_direct_arena_parse(self)
        {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities DIRECT_ARENA_PARSE set on ineligible schema",
            );
        }
        if self.capabilities.supports_direct_arena_unparse()
            && !crate::semantic::arena_eligibility::compute_direct_arena_unparse(self)
        {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities DIRECT_ARENA_UNPARSE set on ineligible schema",
            );
        }
        // Check 5: `has_runtime_variables` must conservatively reflect user variables,
        // variable-mutating statements, layers, or `$var` references.
        let needs_runtime_vars = self.variable_map.variables.len() > 4
            || self.terms_iter().any(|sem| {
                sem.analysis.local_effects.intersects(
                    EffectFlags::HAS_SET_VARIABLE
                        .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
                        .union(EffectFlags::HAS_LAYER),
                )
            })
            || self.expr_inventory.iter().any(|entry| {
                !entry.deps.var_reads.is_empty()
                    || entry.deps.has_unresolved_var_read
                    || entry.ast.as_ref().is_some_and(expr_ast_references_variable)
            });
        if needs_runtime_vars && !self.has_runtime_variables {
            return missing(
                "Internal SIR invariant error: has_runtime_variables false despite runtime variable/layer usage",
            );
        }
        Ok(())
    }

    /// Validates schema-wide pool sentinels, dense `terms` slot identity,
    /// `term_introspection_ids` bounds, and `prop_ns_overrides` sort order.
    fn verify_schema_tables(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // Root slot must be populated.
        if self.semantic_term(self.root_element_id).is_none() {
            return missing("Internal SIR invariant error: missing root SemanticTerm slot");
        }
        // Sentinel slot 0 in `encodings` must be `EncodingKind::Utf8`.
        if self.encodings.first() != Some(&EncodingKind::Utf8) {
            return missing(
                "Internal SIR invariant error: encodings pool slot 0 must be EncodingKind::Utf8",
            );
        }
        // Sentinel slot 0 in `namespace_envs` (`NamespaceEnvId::EMPTY`) must be empty.
        if !self
            .namespace_envs
            .first()
            .is_some_and(alloc::vec::Vec::is_empty)
        {
            return missing(
                "Internal SIR invariant error: namespace_envs pool slot 0 must be empty",
            );
        }
        // Dense `NodeId`-indexed slot identity: every `Some(sem)` must sit at `sem.id.0`.
        for (slot_idx, slot) in self.terms.iter().enumerate() {
            if let Some(sem) = slot {
                if sem.id.0 as usize != slot_idx {
                    return missing(
                        "Internal SIR invariant error: SemanticTerm id does not match terms slot index",
                    );
                }
            }
        }
        // Every populated off-struct introspection handle must resolve in `property_introspection`.
        for pi_id in self.term_introspection_ids.iter().flatten() {
            if pi_id.as_usize() >= self.property_introspection.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds PropertyIntrospectionId handle",
                );
            }
        }
        // `prop_ns_overrides` must stay sorted by `NodeId.0` for `partition_point` lookup.
        if !self
            .prop_ns_overrides
            .windows(2)
            .all(|w| !matches!(w, [a, b] if a.0.0 > b.0.0))
        {
            return missing(
                "Internal SIR invariant error: prop_ns_overrides is not sorted by NodeId",
            );
        }
        // Every override entry must reference an existing term and valid namespace environment.
        for &(nid, _, env_id) in &self.prop_ns_overrides {
            if self.semantic_term(nid).is_none() || (env_id.0 as usize) >= self.namespace_envs.len()
            {
                return missing(
                    "Internal SIR invariant error: prop_ns_overrides references invalid term or NamespaceEnvId",
                );
            }
        }
        Ok(())
    }

    /// Validates dense `ExprId` identity, owner existence, `BoundExprOp` bounds, and
    /// dependency target validity across `self.expr_inventory`.
    fn verify_expr_inventory(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        for (idx, entry) in self.expr_inventory.iter().enumerate() {
            // Dense inventory index must match `entry.id`.
            if entry.id.0 as usize != idx {
                return missing(
                    "Internal SIR invariant error: CompiledExprEntry id does not match inventory index",
                );
            }
            // Owning schema term must exist.
            if self.semantic_term(entry.owner).is_none() {
                return missing(
                    "Internal SIR invariant error: CompiledExprEntry owner missing SemanticTerm slot",
                );
            }
            // Pre-bound fast-path ops may only exist on cleanly parsed ASTs within strict bounds.
            if let Some(ref bound) = entry.bound_op {
                if !entry.parsed || entry.ast.is_none() {
                    return missing(
                        "Internal SIR invariant error: BoundExprOp attached to unparsed or AST-less CompiledExprEntry",
                    );
                }
                match bound {
                    BoundExprOp::LookAheadU64 { offset, bits, .. } => {
                        // `bits == 0` is valid (`dfdlx:lookAhead(offset, 0)` yields `0`);
                        // width is capped at 64 and `offset + bits` at 512.
                        if *bits > 64 || offset.saturating_add(*bits) > 512 {
                            return missing(
                                "Internal SIR invariant error: BoundExprOp::LookAheadU64 exceeds 64-bit / 512-bit bounds",
                            );
                        }
                    }
                    BoundExprOp::VarSlotLoad(slot) => {
                        if self.variable_map.get_var_by_slot(*slot).is_none() {
                            return missing(
                                "Internal SIR invariant error: out-of-bounds BoundExprOp::VarSlotLoad handle",
                            );
                        }
                    }
                    BoundExprOp::Literal(_) | BoundExprOp::SelfEqLiteral(_) => {}
                    BoundExprOp::Bytecode(prog) => {
                        let ops_len = prog.ops.len();
                        if ops_len == 0 || prog.max_stack > 64 {
                            return missing(
                                "Internal SIR invariant error: invalid ExprProgram length or stack bound",
                            );
                        }
                        for op in prog.ops.iter() {
                            match *op {
                                crate::semantic::expr_plan::ExprOp::PushConst(idx) => {
                                    if usize::from(idx) >= prog.consts.len() {
                                        return missing(
                                            "Internal SIR invariant error: ExprOp::PushConst out of bounds",
                                        );
                                    }
                                }
                                crate::semantic::expr_plan::ExprOp::LoadVar(slot) => {
                                    if self.variable_map.get_var_by_slot(slot).is_none() {
                                        return missing(
                                            "Internal SIR invariant error: ExprOp::LoadVar out of bounds",
                                        );
                                    }
                                }
                                crate::semantic::expr_plan::ExprOp::LoadRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                }
                                | crate::semantic::expr_plan::ExprOp::CountRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                }
                                | crate::semantic::expr_plan::ExprOp::ExistsRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                }
                                | crate::semantic::expr_plan::ExprOp::EmptyRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                }
                                | crate::semantic::expr_plan::ExprOp::ValueLengthRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                }
                                | crate::semantic::expr_plan::ExprOp::ContentLengthRelPath {
                                    name_start,
                                    step_count,
                                    ..
                                } => {
                                    let end = usize::from(name_start)
                                        .saturating_add(usize::from(step_count));
                                    if end > prog.names.len() {
                                        return missing(
                                            "Internal SIR invariant error: ExprOp relative path name range out of bounds",
                                        );
                                    }
                                }
                                crate::semantic::expr_plan::ExprOp::LookAhead { offset, bits } => {
                                    if bits > 64
                                        || usize::from(offset).saturating_add(usize::from(bits))
                                            > 512
                                    {
                                        return missing(
                                            "Internal SIR invariant error: ExprOp::LookAhead exceeds bounds",
                                        );
                                    }
                                }
                                crate::semantic::expr_plan::ExprOp::Jump(target)
                                | crate::semantic::expr_plan::ExprOp::JumpIfFalse(target)
                                    if usize::from(target) > ops_len =>
                                {
                                    return missing(
                                        "Internal SIR invariant error: ExprOp jump target out of bounds",
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            // Dependency `var_reads` must reference valid `VariableMap` slots.
            for &slot in &entry.deps.var_reads {
                if self.variable_map.get_var_by_slot(slot).is_none() {
                    return missing(
                        "Internal SIR invariant error: ExprDependencies var_reads references invalid VarSlot",
                    );
                }
            }
            // Resolved dependency `target_nodes` must exist in `self.terms`.
            for path_ref in &entry.deps.path_refs {
                for &nid in &path_ref.target_nodes {
                    if self.semantic_term(nid).is_none() {
                        return missing(
                            "Internal SIR invariant error: ExprDependencies path_refs references missing NodeId",
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Validates framing pool handles, alignment/width invariants, namespace handle,
    /// and `TermAnalysis` bit-length / constant-length soundness for one term.
    fn verify_term_framing_and_analysis(&self, sem: &SemanticTerm) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // `EncodingId` must point to a valid interned `EncodingKind`.
        if (sem.framing.encoding_id.0 as usize) >= self.encodings.len() {
            return missing("Internal SIR invariant error: out-of-bounds EncodingId handle");
        }
        // `has_escape_scheme` must agree bidirectionally with `escape_scheme_id.is_some()`.
        if sem.framing.has_escape_scheme != sem.framing.escape_scheme_id.is_some() {
            return missing(
                "Internal SIR invariant error: FramingPlan has_escape_scheme disagrees with escape_scheme_id",
            );
        }
        if let Some(es_id) = sem.framing.escape_scheme_id {
            if (es_id.0 as usize) >= self.escape_schemes.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds EscapeSchemeId handle",
                );
            }
        }
        // Alignment and encoding unit widths must be strictly positive to prevent modulo/divide-by-zero.
        if sem.framing.alignment_bits == 0
            || sem.framing.encoding_unit_bits == 0
            || sem.framing.encoding_char_bits.is_some_and(|b| b == 0)
        {
            return missing(
                "Internal SIR invariant error: FramingPlan alignment_bits or encoding width is zero",
            );
        }
        // Optional framing/format pool handles must resolve inside their owning pools.
        if let Some(np_id) = sem.framing.nil_plan_id {
            if (np_id.0 as usize) >= self.nil_plans.len() {
                return missing("Internal SIR invariant error: out-of-bounds NilPlanId handle");
            }
        }
        if let Some(cal_id) = sem.framing.calendar_plan_id {
            if (cal_id.0 as usize) >= self.calendars.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds CalendarPlanId handle",
                );
            }
        }
        if let Some(tf_id) = sem.framing.text_format_id {
            if (tf_id.0 as usize) >= self.text_formats.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds TextFormatPlanId handle",
                );
            }
        }
        if let Some(bf_id) = sem.framing.binary_format_id {
            if (bf_id.0 as usize) >= self.binary_formats.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds BinaryFormatPlanId handle",
                );
            }
        }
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
        // Verify namespace environment handle and cold plan pool indices.
        if (sem.ns_env_id.0 as usize) >= self.namespace_envs.len() {
            return missing("Internal SIR invariant error: out-of-bounds NamespaceEnvId handle");
        }
        if let Some(sp_id) = sem.statement_plan_id {
            if sp_id.as_usize() >= self.statement_plans.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds StatementPlanId handle",
                );
            }
        }
        if let Some(ep_id) = sem.expr_plan_id {
            if ep_id.as_usize() >= self.expr_plans.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds TermExprPlanId handle",
                );
            }
        }
        if let Some(susp_id) = sem.suspension_plan_id {
            if susp_id.as_usize() >= self.suspension_plans.len() {
                return missing(
                    "Internal SIR invariant error: out-of-bounds SuspensionPlanId handle",
                );
            }
        }
        // Verify `TermAnalysis` bit-length ordering and constant-length soundness.
        if let Some(max_bits) = sem.analysis.bit_length.max_bits() {
            if sem.analysis.bit_length.min_bits() > max_bits {
                return missing("Internal SIR invariant error: TermAnalysis bit_length min > max");
            }
        }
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
        Ok(())
    }

    /// Validates every `ExprId`, direct O(1) origin handle, `VarSlot`, and enclosing
    /// context `NodeId` on `ep` for owning term `term_id`.
    fn verify_term_expr_plan(&self, term_id: NodeId, ep: &TermExprPlan) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        let check_expr = |eid: ExprId, expected_origin: Option<ExprOrigin>| -> DFDLResult<()> {
            let Some(entry) = self.expr_entry(eid) else {
                return missing("Internal SIR invariant error: out-of-bounds ExprId handle");
            };
            if entry.id != eid || entry.owner != term_id {
                return missing("Internal SIR invariant error: ExprId entry id/owner mismatch");
            }
            if let Some(origin) = expected_origin {
                if entry.origin != origin {
                    return missing(
                        "Internal SIR invariant error: TermExprPlan direct ExprId origin mismatch",
                    );
                }
            }
            Ok(())
        };
        for &eid in &ep.expr_ids {
            check_expr(eid, None)?;
        }
        // Verify all 13 direct O(1) expression handles agree on owner and exact `ExprOrigin`.
        for (handle, expected_origin) in [
            (ep.ivc_expr, ExprOrigin::InputValueCalc),
            (ep.ovc_expr, ExprOrigin::OutputValueCalc),
            (ep.length_expr, ExprOrigin::Length),
            (ep.occurs_count_expr, ExprOrigin::OccursCount),
            (ep.choice_dispatch_expr, ExprOrigin::ChoiceDispatchKey),
            (ep.discriminator_expr, ExprOrigin::Discriminator),
            (ep.discriminator_msg_expr, ExprOrigin::DiscriminatorMessage),
            (ep.initiator_expr, ExprOrigin::DynamicProperty("initiator")),
            (
                ep.terminator_expr,
                ExprOrigin::DynamicProperty("terminator"),
            ),
            (ep.separator_expr, ExprOrigin::DynamicProperty("separator")),
            (ep.encoding_expr, ExprOrigin::DynamicProperty("encoding")),
            (ep.byte_order_expr, ExprOrigin::DynamicProperty("byteOrder")),
            (
                ep.binary_float_rep_expr,
                ExprOrigin::DynamicProperty("binaryFloatRep"),
            ),
        ] {
            if let Some(eid) = handle {
                check_expr(eid, Some(expected_origin))?;
            }
        }
        for &(test_eid, msg_eid) in &ep.assert_exprs {
            if let Some(eid) = test_eid {
                check_expr(eid, None)?;
            }
            if let Some(eid) = msg_eid {
                check_expr(eid, None)?;
            }
        }
        for &eid in ep.set_var_exprs.iter().chain(ep.nvi_exprs.iter()).flatten() {
            check_expr(eid, None)?;
        }
        // Verify every cached `VarSlot` resolves in `self.variable_map`.
        for slot in ep
            .direct_length_var
            .iter()
            .chain(ep.set_var_slots.iter().flatten())
            .chain(ep.nvi_var_slots.iter().flatten())
            .chain(ep.dynamic_prop_var_reads.iter())
        {
            if self.variable_map.get_var_by_slot(*slot).is_none() {
                return missing(
                    "Internal SIR invariant error: TermExprPlan references invalid VarSlot",
                );
            }
        }
        // Verify enclosing element context stacks reference existing terms.
        for &nid in ep
            .primary_elem_context
            .iter()
            .chain(ep.elem_contexts.iter().flatten())
        {
            if self.semantic_term(nid).is_none() {
                return missing(
                    "Internal SIR invariant error: TermExprPlan context references missing NodeId",
                );
            }
        }
        Ok(())
    }

    /// Validates precomputed boolean summary flags on `OccurrencePlan`.
    fn verify_occurrence_plan(occ: &OccurrencePlan) -> DFDLResult<()> {
        let expected_scalar = occ.min_occurs == 1 && occ.max_occurs == Some(1);
        let expected_array = occ.max_occurs != Some(1);
        let expected_parsed = occ.occurs_count_kind == OccursCountKind::Parsed && !expected_scalar;
        let expected_stop = occ.occurs_count_kind == OccursCountKind::StopValue && !expected_scalar;
        if occ.is_scalar != expected_scalar
            || occ.is_array != expected_array
            || occ.is_parsed != expected_parsed
            || occ.is_stop_value != expected_stop
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal SIR invariant error: OccurrencePlan flags inconsistent with min/max/occursCountKind",
            ));
        }
        Ok(())
    }

    /// Validates `SequencePlan` metadata and optional fused `FixedBinarySequencePlan`.
    fn verify_sequence_plan(&self, seq_plan: &SequencePlan) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        if seq_plan.is_empty_statement_sequence != seq_plan.members.is_empty() {
            return missing(
                "Internal SIR invariant error: SequencePlan is_empty_statement_sequence disagrees with members",
            );
        }
        for mp in &seq_plan.members {
            if self.semantic_term(mp.member_id).is_none() {
                return missing("Internal SIR invariant error: SequencePlan member missing slot");
            }
        }
        if let Some(ref fb) = seq_plan.fixed_binary {
            if seq_plan.kind != SequenceKind::Ordered
                || !seq_plan.separator.is_none()
                || seq_plan.fixed_binary_ineligibility.is_some()
            {
                return missing(
                    "Internal SIR invariant error: FixedBinarySequencePlan invalid for sequence kind/separator/ineligibility",
                );
            }
            self.verify_fixed_binary_plan(fb)?;
        }
        Ok(())
    }

    /// Validates fused `FixedBinarySequencePlan` steps, codec widths/types, sums, and flags.
    fn verify_fixed_binary_plan(&self, fb: &FixedBinarySequencePlan) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        if fb.steps.is_empty()
            || fb.total_bits == 0
            || !(1..=64).contains(&fb.required_alignment_bits)
        {
            return missing(
                "Internal SIR invariant error: FixedBinarySequencePlan invalid steps, total_bits, or required_alignment_bits",
            );
        }
        let mut sum_bits: usize = 0;
        let mut sum_occs: usize = 0;
        let mut any_facets = false;
        let mut any_array = false;
        let mut all_bcd_strict = true;
        for step in &fb.steps {
            let Some(step_term) = self.semantic_term(step.term_id) else {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep term_id missing slot",
                );
            };
            let SemanticTermKind::SimpleElement { simple_type, .. } = step_term.kind else {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep must reference SimpleElement",
                );
            };
            if step.repeat_count == 0 || step.bits_per_occ == 0 {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep repeat_count and bits_per_occ must be positive",
                );
            }
            let codec_ok = match step.codec {
                FixedBinaryScalarCodec::Int {
                    simple_type: cst,
                    signed,
                    bits,
                    ..
                } => {
                    cst == simple_type
                        && (1..=64).contains(&bits)
                        && (!signed || bits >= 2)
                        && usize::from(bits) == step.bits_per_occ
                }
                FixedBinaryScalarCodec::Float32 { .. } => {
                    simple_type == DfdlSimpleType::Float && step.bits_per_occ == 32
                }
                FixedBinaryScalarCodec::Float64 { .. } => {
                    simple_type == DfdlSimpleType::Double && step.bits_per_occ == 64
                }
                FixedBinaryScalarCodec::Bool { bits, .. } => {
                    simple_type == DfdlSimpleType::Boolean
                        && (1..=32).contains(&bits)
                        && usize::from(bits) == step.bits_per_occ
                }
                FixedBinaryScalarCodec::FixedAsciiString {
                    byte_len,
                    trim_pad_byte,
                    pad_byte,
                    ..
                } => {
                    simple_type == DfdlSimpleType::String
                        && byte_len >= 1
                        && usize::try_from(byte_len)
                            .ok()
                            .and_then(|b| b.checked_mul(8))
                            == Some(step.bits_per_occ)
                        && trim_pad_byte.is_none_or(|b| b <= 0x7F)
                        && pad_byte.is_none_or(|b| b <= 0x7F)
                }
                FixedBinaryScalarCodec::BinaryBcdCalendar {
                    simple_type: cst,
                    byte_len,
                    calendar_id,
                } => {
                    let cal_opt = self.calendars.get(calendar_id.0 as usize);
                    if let Some(cal) = cal_opt {
                        if cal.bcd_layout.is_none()
                            || cal.check_policy != CalendarCheckPolicy::Strict
                        {
                            all_bcd_strict = false;
                        }
                    }
                    cst == simple_type
                        && byte_len >= 1
                        && usize::try_from(byte_len)
                            .ok()
                            .and_then(|b| b.checked_mul(8))
                            == Some(step.bits_per_occ)
                        && cal_opt.is_some()
                }
            };
            if !codec_ok {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep codec incompatible with simple type or width",
                );
            }
            let Some(rep_usize) = usize::try_from(step.repeat_count).ok() else {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep repeat_count overflows usize",
                );
            };
            let Some(step_total) = step.bits_per_occ.checked_mul(rep_usize) else {
                return missing(
                    "Internal SIR invariant error: FixedBinaryFieldStep bit count overflow",
                );
            };
            sum_bits = sum_bits.checked_add(step_total).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: FixedBinarySequencePlan total_bits overflow",
                )
            })?;
            sum_occs = sum_occs.checked_add(rep_usize).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Internal SIR invariant error: FixedBinarySequencePlan total_occurrences overflow",
                )
            })?;
            any_facets |= step.has_facets;
            any_array |= step.repeat_count > 1;
        }
        if sum_bits != fb.total_bits || sum_occs != fb.total_occurrences {
            return missing(
                "Internal SIR invariant error: FixedBinarySequencePlan total_bits or total_occurrences mismatch",
            );
        }
        if fb.any_step_has_facets != any_facets || fb.has_array_steps != any_array {
            return missing(
                "Internal SIR invariant error: FixedBinarySequencePlan aggregate facet/array flag mismatch",
            );
        }
        if fb.all_byte_aligned
            && (fb.bit_order != BitOrder::MostSignificantBitFirst
                || !fb.total_bits.is_multiple_of(8))
        {
            return missing(
                "Internal SIR invariant error: FixedBinarySequencePlan all_byte_aligned inconsistent with bit_order/total_bits",
            );
        }
        if fb.all_bcd_strict_compiled && !all_bcd_strict {
            return missing(
                "Internal SIR invariant error: FixedBinarySequencePlan all_bcd_strict_compiled set despite non-strict BCD step",
            );
        }
        Ok(())
    }

    /// Validates `ChoicePlan` branch targets, dispatch tables, sort order, and tag uniqueness.
    fn verify_choice_plan(&self, ch_plan: &ChoicePlan) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        let mut seen_tags = [false; 256];
        let mut dup_tag = false;
        for bp in &ch_plan.branches {
            if self.semantic_term(bp.branch_id).is_none() {
                return missing("Internal SIR invariant error: ChoicePlan branch missing slot");
            }
            if let Some(tag) = bp.single_byte_tag {
                if let Some(slot) = seen_tags.get_mut(usize::from(tag)) {
                    if *slot {
                        dup_tag = true;
                    }
                    *slot = true;
                }
            }
        }
        if dup_tag && !ch_plan.has_duplicate_single_byte_tags {
            return missing(
                "Internal SIR invariant error: ChoicePlan duplicate single_byte_tag not flagged",
            );
        }
        let has_branch = |bid: NodeId| ch_plan.branches.iter().any(|bp| bp.branch_id == bid);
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
                if la.byte_lut.is_some() && la.bit_count > 8 {
                    return missing(
                        "Internal SIR invariant error: ChoicePlan lookahead byte_lut present with bit_count > 8",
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
                if !la
                    .int_keys
                    .windows(2)
                    .all(|w| !matches!(w, [a, b] if a.0 > b.0))
                {
                    return missing(
                        "Internal SIR invariant error: ChoicePlan lookahead int_keys not sorted",
                    );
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
        // `unparse_first_elements` must stay strictly sorted for binary search in `select_unparse_branch`.
        if !ch_plan.unparse_first_elements.windows(2).all(|w| {
            !matches!(
                w,
                [a, b]
                    if (a.namespace.as_deref(), a.local_name.as_str())
                        >= (b.namespace.as_deref(), b.local_name.as_str())
            )
        }) {
            return missing(
                "Internal SIR invariant error: ChoicePlan unparse_first_elements not strictly sorted",
            );
        }
        for entry in &ch_plan.unparse_first_elements {
            if !has_branch(entry.target.first_branch()) {
                return missing(
                    "Internal SIR invariant error: ChoicePlan unparse_first_elements references non-branch NodeId",
                );
            }
        }
        Ok(())
    }

    /// Verifies Semantic IR self-consistency directly against `SemanticSchema` without consulting HIR.
    ///
    /// Checks pool sentinels, dense slot identities, sorted lookup tables, `expr_inventory`
    /// integrity, every pool handle, `TermAnalysis` bit-length/constant-length soundness,
    /// `TermExprPlan` handles/origins/`VarSlot`s/contexts, `OccurrencePlan` flags, codecs,
    /// `SequencePlan`/`FixedBinarySequencePlan`, `ChoicePlan` dispatch/sort invariants,
    /// `GroupRef` consistency, and global `SchemaCapabilities` / `has_runtime_variables`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::InternalInvariant` if any handle, plan, or structural invariant fails.
    #[doc(hidden)]
    pub fn verify_self_invariants(&self) -> DFDLResult<()> {
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        // 1. Validate schema-wide sentinels, slot identities, and sorted override tables.
        self.verify_schema_tables()?;
        // 2. Validate unified `expr_inventory` identities, owners, `BoundExprOp`, and deps.
        self.verify_expr_inventory()?;
        // 3. Validate every populated `SemanticTerm`.
        for sem in self.terms_iter() {
            self.verify_term_framing_and_analysis(sem)?;
            // Inline `stmt_flags` summary must match the pooled `StatementPlan`.
            let Some(sem_stmts) = self.statement_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing StatementPlan for SemanticTerm",
                );
            };
            if sem.stmt_flags != StatementFlags::from_plan(sem_stmts) {
                return missing(
                    "Internal SIR invariant error: SemanticTerm stmt_flags mismatch with StatementPlan",
                );
            }
            // Validate variable statement `VarSlot` and `ExprId` handles.
            for stmt in sem_stmts
                .set_vars
                .iter()
                .flat_map(|s| s.iter())
                .chain(sem_stmts.nvi_vars.iter().flat_map(|s| s.iter()))
            {
                if let crate::semantic::VarBindingTarget::Slot(slot) = stmt.target {
                    if self.variable_map.get_var_by_slot(slot).is_none() {
                        return missing(
                            "Internal SIR invariant error: out-of-bounds variable stmt VarSlot handle",
                        );
                    }
                }
                if let crate::semantic::VarInitValue::Expr(eid) = stmt.init {
                    let Some(entry) = self.expr_entry(eid) else {
                        return missing("Internal SIR invariant error: out-of-bounds variable stmt ExprId handle");
                    };
                    if entry.id != eid || entry.owner != sem.id {
                        return missing("Internal SIR invariant error: variable stmt ExprId entry id/owner mismatch");
                    }
                }
            }
            // Verify `TermExprPlan` expression IDs, direct origin handles, `VarSlot`s, and contexts.
            let Some(ep) = self.expr_plan(sem.id) else {
                return missing(
                    "Internal SIR invariant error: missing TermExprPlan for SemanticTerm",
                );
            };
            self.verify_term_expr_plan(sem.id, ep)?;
            // Validate kind-specific topological plans, occurrence flags, and scalar codecs.
            match &sem.kind {
                SemanticTermKind::SimpleElement {
                    simple_type,
                    codec,
                    occurrence,
                    ..
                } => {
                    Self::verify_occurrence_plan(occurrence)?;
                    if !codec_matches_simple_type(codec, *simple_type) {
                        return missing(
                            "Internal SIR invariant error: PhysicalCodecPlan incompatible with element simple type",
                        );
                    }
                    self.verify_codec_runtime_values(sem.id, codec, ep)?;
                }
                SemanticTermKind::ComplexElement {
                    child_id,
                    occurrence,
                    ..
                } => {
                    Self::verify_occurrence_plan(occurrence)?;
                    if self.semantic_term(*child_id).is_none() {
                        return missing(
                            "Internal SIR invariant error: ComplexElement child missing SemanticTerm slot",
                        );
                    }
                }
                SemanticTermKind::Sequence(seq_plan) => {
                    self.verify_sequence_plan(seq_plan)?;
                }
                SemanticTermKind::Choice(ch_plan) => {
                    self.verify_choice_plan(ch_plan)?;
                }
                SemanticTermKind::GroupRef(gr_plan) => {
                    if self.semantic_term(gr_plan.immediate_target).is_none()
                        || self.semantic_term(gr_plan.ultimate_target).is_none()
                    {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef target missing slot",
                        );
                    }
                    if gr_plan.chain_depth == 0 {
                        return missing(
                            "Internal SIR invariant error: ResolvedGroupRef chain_depth must be >= 1",
                        );
                    }
                    if sem.framing.is_hidden && !gr_plan.chain_is_hidden {
                        return missing(
                            "Internal SIR invariant error: hidden GroupRef missing chain_is_hidden flag",
                        );
                    }
                    if gr_plan.is_transparent && (gr_plan.chain_is_hidden || sem.framing.is_hidden)
                    {
                        return missing(
                            "Internal SIR invariant error: transparent GroupRef cannot be hidden",
                        );
                    }
                }
            }
        }
        // 4. Verify global `SchemaCapabilities` and `has_runtime_variables` soundness.
        self.verify_capabilities()?;
        // 5. Verify optional compiled linear bytecode plan bounds and termination.
        self.verify_linear_bytecode()?;
        Ok(())
    }

    /// Verifies instruction bounds, jump targets, QName/table/term indices, and `Halt`
    /// termination on `self.linear_bytecode` when present.
    fn verify_linear_bytecode(&self) -> DFDLResult<()> {
        use crate::semantic::bytecode::{ParseOp, UnparseOp};
        let Some(plan) = self.linear_bytecode.as_deref() else {
            return Ok(());
        };
        let missing = |msg: &'static str| {
            DFDLResult::<()>::Err(DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg))
        };
        let actual_has_pous = plan
            .parse_ops
            .iter()
            .any(|op| matches!(op, ParseOp::PushPoU { .. }));
        if plan.has_pous != actual_has_pous {
            return missing(
                "Internal SIR invariant error: LinearBytecodePlan has_pous disagrees with parse_ops",
            );
        }
        if plan.parse_eligible {
            let len = plan.parse_ops.len();
            if len == 0 || !matches!(plan.parse_ops.last(), Some(ParseOp::Halt)) {
                return missing("Internal SIR invariant error: parse bytecode must end with Halt");
            }
            for op in plan.parse_ops.iter() {
                match *op {
                    ParseOp::EnterComplex {
                        term_id,
                        qname_idx,
                        initiator,
                        ..
                    } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                            || initiator.is_some_and(|d| self.static_delim(d).is_none())
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp::EnterComplex index out of bounds",
                            );
                        }
                    }
                    ParseOp::ExitComplex { qname_idx, .. } => {
                        if usize::from(qname_idx) >= plan.qnames.len() {
                            return missing(
                                "Internal SIR invariant error: ParseOp::ExitComplex qname_idx out of bounds",
                            );
                        }
                    }
                    ParseOp::RunFixedBinarySeq {
                        seq_term_id: term_id,
                        name_table_idx,
                    } => {
                        let Some(ids) = plan.fixed_seq_name_ids.get(usize::from(name_table_idx))
                        else {
                            return missing(
                                "Internal SIR invariant error: ParseOp::RunFixedBinarySeq name_table_idx out of bounds",
                            );
                        };
                        if self.semantic_term(term_id).is_none()
                            || ids.iter().any(|&id| (id as usize) >= plan.qnames.len())
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp::RunFixedBinarySeq index out of bounds",
                            );
                        }
                    }
                    ParseOp::CallGeneral { term_id } => {
                        if self.semantic_term(term_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: ParseOp term_id out of bounds",
                            );
                        }
                    }
                    ParseOp::ParseSimpleElement { term_id, qname_idx } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp::ParseSimpleElement index out of bounds",
                            );
                        }
                    }
                    ParseOp::ConsumeInitiator { term_id, delim_id } => {
                        if self.semantic_term(term_id).is_none()
                            || self.static_delim(delim_id).is_none()
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp::ConsumeInitiator index out of bounds",
                            );
                        }
                    }
                    ParseOp::ChoiceLookAhead {
                        choice_term_id,
                        table_idx,
                    } => {
                        let Some(tbl) = plan.lookahead_tables.get(usize::from(table_idx)) else {
                            return missing(
                                "Internal SIR invariant error: ParseOp::ChoiceLookAhead table_idx out of bounds",
                            );
                        };
                        if tbl.choice_term_id != choice_term_id
                            || tbl.entries.iter().any(|e| {
                                self.semantic_term(e.branch_id).is_none()
                                    || (e.target_pc as usize) >= len
                            })
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp::ChoiceLookAhead entry invalid",
                            );
                        }
                    }
                    ParseOp::ParseDelimitedScalar {
                        term_id, qname_idx, ..
                    }
                    | ParseOp::ParseDynLenString {
                        term_id, qname_idx, ..
                    }
                    | ParseOp::EvalInputValueCalc {
                        term_id, qname_idx, ..
                    } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                        {
                            return missing(
                                "Internal SIR invariant error: ParseOp term/qname index out of bounds",
                            );
                        }
                        match *op {
                            ParseOp::EvalInputValueCalc { expr_id, .. }
                            | ParseOp::ParseDynLenString {
                                length_expr_id: expr_id,
                                ..
                            } if self.expr_entry(expr_id).is_none() => {
                                return missing(
                                    "Internal SIR invariant error: ParseOp expr_id out of bounds",
                                );
                            }
                            _ => {}
                        }
                    }
                    ParseOp::EvalDiscriminator { expr_id }
                        if self.expr_entry(expr_id).is_none() =>
                    {
                        return missing(
                            "Internal SIR invariant error: ParseOp::EvalDiscriminator expr_id out of bounds",
                        );
                    }
                    ParseOp::PushPoU { fail_pc } if (fail_pc as usize) >= len => {
                        return missing(
                            "Internal SIR invariant error: ParseOp::PushPoU fail_pc out of bounds",
                        );
                    }
                    ParseOp::FailChoice { choice_term_id }
                        if self.semantic_term(choice_term_id).is_none() =>
                    {
                        return missing(
                            "Internal SIR invariant error: ParseOp::FailChoice term_id out of bounds",
                        );
                    }
                    ParseOp::LoopFixedBegin { end_pc, .. }
                    | ParseOp::LoopExprBegin { end_pc, .. }
                    | ParseOp::LoopDotPatternBegin { end_pc, .. }
                        if (end_pc as usize) >= len =>
                    {
                        return missing(
                            "Internal SIR invariant error: ParseOp loop end_pc out of bounds",
                        );
                    }
                    ParseOp::LoopEnd { begin_pc } if (begin_pc as usize) >= len => {
                        return missing(
                            "Internal SIR invariant error: ParseOp::LoopEnd begin_pc out of bounds",
                        );
                    }
                    ParseOp::Jump(pc) if (pc as usize) >= len => {
                        return missing(
                            "Internal SIR invariant error: ParseOp::Jump target out of bounds",
                        );
                    }
                    _ => {}
                }
            }
        }
        if plan.unparse_eligible {
            let len = plan.unparse_ops.len();
            if len == 0 || !matches!(plan.unparse_ops.last(), Some(UnparseOp::Halt)) {
                return missing(
                    "Internal SIR invariant error: unparse bytecode must end with Halt",
                );
            }
            for op in plan.unparse_ops.iter() {
                match *op {
                    UnparseOp::EnterComplex {
                        term_id,
                        qname_idx,
                        initiator,
                        ..
                    } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                            || initiator.is_some_and(|d| self.static_delim(d).is_none())
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::EnterComplex index out of bounds",
                            );
                        }
                    }
                    UnparseOp::ExitComplex { qname_idx, .. } => {
                        if usize::from(qname_idx) >= plan.qnames.len() {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::ExitComplex qname_idx out of bounds",
                            );
                        }
                    }
                    UnparseOp::RunFixedBinarySeq {
                        seq_term_id: term_id,
                        name_table_idx,
                    } => {
                        let Some(ids) = plan.fixed_seq_name_ids.get(usize::from(name_table_idx))
                        else {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::RunFixedBinarySeq name_table_idx out of bounds",
                            );
                        };
                        if self.semantic_term(term_id).is_none()
                            || ids.iter().any(|&id| (id as usize) >= plan.qnames.len())
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::RunFixedBinarySeq index out of bounds",
                            );
                        }
                    }
                    UnparseOp::CallGeneral { term_id } => {
                        if self.semantic_term(term_id).is_none() {
                            return missing(
                                "Internal SIR invariant error: UnparseOp term_id out of bounds",
                            );
                        }
                    }
                    UnparseOp::UnparseSimpleElement { term_id, qname_idx } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::UnparseSimpleElement index out of bounds",
                            );
                        }
                    }
                    UnparseOp::WriteInitiator { term_id, delim_id } => {
                        if self.semantic_term(term_id).is_none()
                            || self.static_delim(delim_id).is_none()
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::WriteInitiator index out of bounds",
                            );
                        }
                    }
                    UnparseOp::ChoiceSelect {
                        choice_term_id,
                        table_idx,
                    } => {
                        let Some(tbl) = plan.unparse_choice_tables.get(usize::from(table_idx))
                        else {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::ChoiceSelect table_idx out of bounds",
                            );
                        };
                        if tbl.choice_term_id != choice_term_id
                            || tbl.entries.iter().any(|e| {
                                self.semantic_term(e.branch_id).is_none()
                                    || (e.target_pc as usize) >= len
                                    || e.first_qname_idx
                                        .is_some_and(|qid| usize::from(qid) >= plan.qnames.len())
                            })
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::ChoiceSelect entry invalid",
                            );
                        }
                    }
                    UnparseOp::UnparseDelimitedScalar {
                        term_id, qname_idx, ..
                    } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::UnparseDelimitedScalar index out of bounds",
                            );
                        }
                    }
                    UnparseOp::UnparseDynLenString {
                        term_id,
                        qname_idx,
                        length_expr_id,
                        ..
                    } => {
                        if self.semantic_term(term_id).is_none()
                            || usize::from(qname_idx) >= plan.qnames.len()
                            || self.expr_entry(length_expr_id).is_none()
                        {
                            return missing(
                                "Internal SIR invariant error: UnparseOp::UnparseDynLenString index out of bounds",
                            );
                        }
                    }
                    UnparseOp::SkipInputValueCalc { qname_idx }
                        if usize::from(qname_idx) >= plan.qnames.len() =>
                    {
                        return missing(
                            "Internal SIR invariant error: UnparseOp::SkipInputValueCalc qname_idx out of bounds",
                        );
                    }
                    UnparseOp::LoopFixedBegin { end_pc, .. }
                    | UnparseOp::LoopArenaCountBegin { end_pc, .. }
                        if (end_pc as usize) >= len =>
                    {
                        return missing(
                            "Internal SIR invariant error: UnparseOp loop end_pc out of bounds",
                        );
                    }
                    UnparseOp::LoopEnd { begin_pc } if (begin_pc as usize) >= len => {
                        return missing(
                            "Internal SIR invariant error: UnparseOp::LoopEnd begin_pc out of bounds",
                        );
                    }
                    UnparseOp::Jump(pc) if (pc as usize) >= len => {
                        return missing(
                            "Internal SIR invariant error: UnparseOp::Jump target out of bounds",
                        );
                    }
                    _ => {}
                }
            }
        }
        // Verify 16-byte `FusedAlignedOp` slices stay aligned 1:1 with `fixed_seq_name_ids`.
        if plan.fixed_seq_fused_ops.len() != plan.fixed_seq_name_ids.len() {
            return missing("Internal SIR invariant error: fixed_seq_fused_ops length mismatch");
        }
        for fused in plan.fixed_seq_fused_ops.iter() {
            for op in fused.iter() {
                if (op.name_id as usize) >= plan.qnames.len()
                    || op.step_bytes
                        != u32::from(op.byte_len).saturating_mul(u32::from(op.repeat_count))
                {
                    return missing(
                        "Internal SIR invariant error: FusedAlignedOp invariant violated",
                    );
                }
            }
        }
        // Verify `DirectFixedRootPlan` indices when present.
        if let Some(dfr) = plan.direct_fixed_root {
            if self.semantic_term(dfr.root_term_id).is_none()
                || self.semantic_term(dfr.seq_term_id).is_none()
                || usize::from(dfr.root_qname_idx) >= plan.qnames.len()
                || usize::from(dfr.name_table_idx) >= plan.fixed_seq_name_ids.len()
            {
                return missing(
                    "Internal SIR invariant error: DirectFixedRootPlan index out of bounds",
                );
            }
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::analysis::{BitLengthBounds, Presence, TermAnalysis, TermAnalysisParts};
    use crate::semantic::choice::{
        ChoiceBranchPlan, ChoiceUnparseMatch, CompiledLookAheadDispatch, UnparseBranchEntry,
    };
    use crate::semantic::expr_plan::{CompiledExprEntry, ExprDependencies, ResolvedPathRef};
    use crate::semantic::expr_plan::{DependencyDirection, PathDependencyKind, StaticExprType};
    use crate::semantic::framing::{ContentBoundary, EncodingId, FramingPlan};
    use crate::semantic::group_ref::ResolvedGroupRef;
    use crate::semantic::lowering::{NamespaceEnvId, SchemaCapabilities, SemanticSchemaParts};
    use crate::semantic::sequence::{
        DefaultSynthesisKind, FixedBinaryFieldStep, SequenceMemberPlan,
    };
    use crate::semantic::validation::{CompiledValidationPlan, StatementFlags};
    use crate::types::{
        AlignmentKind, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, LengthKind, LengthUnits,
        ParseUnparsePolicy, Representation, SeparatorPosition, SeparatorSuppressionPolicy,
        TextPadKind, TextTrimKind, Utf16Width,
    };
    use alloc::{boxed::Box, collections::BTreeMap, string::String, vec, vec::Vec};
    use dfdl_core::expr::variables::VarSlot;
    use dfdl_core::io::traits::ByteOrder;
    use dfdl_types::types::QName;

    fn base_framing() -> FramingPlan {
        FramingPlan {
            leading_skip_bits: 0,
            trailing_skip_bits: 0,
            alignment_bits: 8,
            alignment_kind: AlignmentKind::Automatic,
            has_explicit_multi_unit_alignment: false,
            bit_order: BitOrder::MostSignificantBitFirst,
            fill_byte: 0,
            fill_byte_defined: false,
            initiator: DelimiterKind::None,
            terminator: DelimiterKind::None,
            separator: DelimiterKind::None,
            has_escape_scheme: false,
            escape_scheme_id: None,
            nil_plan_id: None,
            text_pad_kind: TextPadKind::None,
            text_trim_kind: TextTrimKind::None,
            text_output_min_length: 0,
            calendar_plan_id: None,
            text_format_id: None,
            binary_format_id: None,
            extended_framing_id: None,
            fill_byte_unmappable: None,
            is_blob: false,
            initiator_defined: false,
            terminator_defined: false,
            separator_defined: false,
            content_boundary: ContentBoundary::FixedBits(8),
            length_kind: LengthKind::Explicit,
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            encoding_id: EncodingId(0),
            encoding_char_bits: None,
            encoding_unit_bits: 8,
            encoding_error_policy_error: false,
            ignore_case: false,
            utf16_width: Utf16Width::Fixed,
            length_units: LengthUnits::Bytes,
            explicit_length: Some(1),
            empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Both,
            empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
            document_final_terminator_can_be_missing: false,
            truncate_specified_length_string: false,
            is_hidden: false,
            parse_unparse_policy: ParseUnparsePolicy::Both,
            has_dynamic_length: false,
            has_dynamic_byte_order: false,
            has_dynamic_encoding: false,
        }
    }

    fn scalar_occurrence() -> OccurrencePlan {
        OccurrencePlan {
            min_occurs: 1,
            max_occurs: Some(1),
            occurs_count_kind: OccursCountKind::Fixed,
            occurs_count_constant: None,
            is_scalar: true,
            is_array: false,
            is_parsed: false,
            is_stop_value: false,
            is_simple_repr: true,
            has_eof_statements: false,
            nillable_allows_empty_at_eof: false,
            default_synthesis: DefaultSynthesisKind::None,
            empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
            use_nil_for_default: false,
            can_be_empty_on_unparse: false,
        }
    }

    fn base_analysis() -> TermAnalysis {
        TermAnalysis::from_parts(TermAnalysisParts {
            has_representation: true,
            requires_representation: true,
            has_required_zero_repr_work: false,
            can_suspend: false,
            presence: Presence::RequiredSingle,
            bit_length: BitLengthBounds::Exact(8),
            local_effects: EffectFlags::NONE,
            subtree_effects: EffectFlags::NONE,
            can_be_empty_on_unparse: false,
            constant_content_and_value_bits: Some(8),
        })
    }

    fn simple_u8_term(id: NodeId, name: &str) -> SemanticTerm {
        SemanticTerm {
            id,
            name: QName::local(name),
            ns_env_id: NamespaceEnvId::EMPTY,
            analysis: base_analysis(),
            framing: base_framing(),
            stmt_flags: StatementFlags::NONE,
            statement_plan_id: None,
            expr_plan_id: None,
            suspension_plan_id: None,
            kind: SemanticTermKind::SimpleElement {
                simple_type: DfdlSimpleType::UnsignedByte,
                is_nillable: false,
                default_value: None,
                codec: PhysicalCodecPlan::BinaryStandardInt {
                    simple_type: DfdlSimpleType::UnsignedByte,
                    signed: false,
                    implicit_bits: 8,
                    explicit_bits: Some(8),
                    dynamic_length: false,
                    byte_order: RuntimeValue::Static(ByteOrder::BigEndian),
                    bit_order: BitOrder::MostSignificantBitFirst,
                },
                occurrence: scalar_occurrence(),
                validation: CompiledValidationPlan::default(),
            },
        }
    }

    #[test]
    fn test_check_term_constraints_bounds_and_integrality() {
        use dfdl_infoset::DfdlValue;
        let t_u8 = simple_u8_term(NodeId(1), "u8");
        assert_eq!(t_u8.check_constraints(&DfdlValue::Int(0)), Ok(true));
        assert_eq!(t_u8.check_constraints(&DfdlValue::Int(255)), Ok(true));
        assert_eq!(t_u8.check_constraints(&DfdlValue::Int(256)), Ok(false));
        assert_eq!(t_u8.check_constraints(&DfdlValue::Int(-1)), Ok(false));

        let mut t_int = simple_u8_term(NodeId(2), "i");
        if let SemanticTermKind::SimpleElement {
            ref mut simple_type,
            ..
        } = t_int.kind
        {
            *simple_type = DfdlSimpleType::Integer;
        }
        assert_eq!(
            t_int.check_constraints(&DfdlValue::Decimal(String::from("42.00"))),
            Ok(true)
        );
        assert_eq!(
            t_int.check_constraints(&DfdlValue::Decimal(String::from("42.5"))),
            Ok(false)
        );

        let mut t_nn = simple_u8_term(NodeId(3), "nn");
        if let SemanticTermKind::SimpleElement {
            ref mut simple_type,
            ..
        } = t_nn.kind
        {
            *simple_type = DfdlSimpleType::NonNegativeInteger;
        }
        assert_eq!(
            t_nn.check_constraints(&DfdlValue::Decimal(String::from("-0.0"))),
            Ok(true)
        );
        assert_eq!(
            t_nn.check_constraints(&DfdlValue::Decimal(String::from("-1.0"))),
            Ok(false)
        );
        assert_eq!(t_nn.check_constraints(&DfdlValue::Int(-5)), Ok(false));
    }

    fn minimal_valid_parts() -> SemanticSchemaParts {
        SemanticSchemaParts {
            root_element_id: NodeId(0),
            terms: vec![Some(simple_u8_term(NodeId(0), "root"))],
            encodings: vec![EncodingKind::Utf8],
            namespace_envs: vec![Vec::new()],
            ..SemanticSchemaParts::default()
        }
    }

    fn assert_inv_err(res: DFDLResult<()>) {
        assert!(
            matches!(res, Err(ref e) if e.kind == DFDLErrorKind::InternalInvariant),
            "expected InternalInvariant error, got {res:?}"
        );
    }

    #[test]
    fn test_try_from_parts_and_schema_table_invariants() {
        // Default empty parts fail construction.
        assert!(matches!(
            SemanticSchema::try_from_parts(SemanticSchemaParts::default()),
            Err(ref e) if e.kind == DFDLErrorKind::InternalInvariant
        ));
        // Valid minimal parts pass construction.
        let valid = SemanticSchema::try_from_parts(minimal_valid_parts());
        assert!(valid.is_ok());

        // Missing UTF-8 sentinel at slot 0.
        let mut bad_enc = minimal_valid_parts();
        bad_enc.encodings = vec![EncodingKind::Ascii];
        assert!(SemanticSchema::try_from_parts(bad_enc).is_err());

        // Non-empty `namespace_envs[0]`.
        let mut bad_ns = minimal_valid_parts();
        bad_ns.namespace_envs = vec![vec![(String::from("ex"), String::from("urn:ex"))]];
        assert!(SemanticSchema::try_from_parts(bad_ns).is_err());

        // Mismatched `sem.id` vs `terms` slot index.
        let mut bad_slot = minimal_valid_parts();
        bad_slot.terms = vec![Some(simple_u8_term(NodeId(5), "root"))];
        assert!(SemanticSchema::try_from_parts(bad_slot).is_err());

        // Unsorted `prop_ns_overrides`.
        let mut bad_sort = minimal_valid_parts();
        bad_sort.terms.push(Some(simple_u8_term(NodeId(1), "b")));
        bad_sort.prop_ns_overrides = vec![
            (
                NodeId(1),
                dfdl_core::expr::PropertyKeyName::Known(dfdl_core::expr::PropertyKey::Length),
                NamespaceEnvId::EMPTY,
            ),
            (
                NodeId(0),
                dfdl_core::expr::PropertyKeyName::Known(dfdl_core::expr::PropertyKey::Length),
                NamespaceEnvId::EMPTY,
            ),
        ];
        assert!(SemanticSchema::try_from_parts(bad_sort).is_err());
    }

    #[test]
    fn test_expr_inventory_framing_analysis_and_expr_plan_invariants() {
        // 1. Mismatched `entry.id` vs inventory index.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(9),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: None,
            bound_op: None,
            deps: ExprDependencies::default(),
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert_inv_err(s.verify_self_invariants());

        // 2. `BoundExprOp` on unparsed entry and out-of-bounds `LookAheadU64` / `VarSlotLoad`.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: None,
            bound_op: Some(BoundExprOp::Literal(dfdl_infoset::DfdlValue::Int(1))),
            deps: ExprDependencies::default(),
            parsed: false,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        s.capabilities = SchemaCapabilities::from_flags(false, true, false);
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: Some(dfdl_core::expr::ast::ExprAst::Literal(
                dfdl_infoset::DfdlValue::Int(1),
            )),
            bound_op: Some(BoundExprOp::LookAheadU64 {
                offset: 500,
                bits: 64,
                cast_to_string: false,
            }),
            deps: ExprDependencies::default(),
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert_inv_err(s.verify_self_invariants());

        // `bits == 0` is explicitly permitted (`dfdlx:lookAhead(offset, 0)` evaluates to `0`).
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: Some(dfdl_core::expr::ast::ExprAst::Literal(
                dfdl_infoset::DfdlValue::Int(0),
            )),
            bound_op: Some(BoundExprOp::LookAheadU64 {
                offset: 0,
                bits: 0,
                cast_to_string: false,
            }),
            deps: ExprDependencies::default(),
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert!(s.verify_self_invariants().is_ok());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.has_runtime_variables = true;
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: Some(dfdl_core::expr::ast::ExprAst::Literal(
                dfdl_infoset::DfdlValue::Int(1),
            )),
            bound_op: Some(BoundExprOp::VarSlotLoad(VarSlot(999))),
            deps: ExprDependencies::default(),
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert_inv_err(s.verify_self_invariants());

        // 3. Invalid `deps.var_reads` and `path_refs.target_nodes`.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.has_runtime_variables = true;
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: None,
            bound_op: None,
            deps: ExprDependencies {
                var_reads: vec![VarSlot(777)],
                ..ExprDependencies::default()
            },
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: None,
            bound_op: None,
            deps: ExprDependencies {
                path_refs: vec![ResolvedPathRef {
                    target_nodes: vec![NodeId(42)],
                    target_type: StaticExprType::Unknown,
                    kind: PathDependencyKind::ValueRead,
                    direction: DependencyDirection::Backward,
                    has_predicate: false,
                }],
                ..ExprDependencies::default()
            },
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        assert_inv_err(s.verify_self_invariants());

        // 4. `FramingPlan` zero alignment and `has_escape_scheme` mismatch.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.alignment_bits = 0;
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.has_escape_scheme = true;
        }
        assert_inv_err(s.verify_self_invariants());

        // 5. `TermAnalysis` constant length with disallowed effect or outside bounds.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.analysis.local_effects = EffectFlags::HAS_INPUT_VALUE_CALC;
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.analysis.constant_content_and_value_bits = Some(16);
        }
        assert_inv_err(s.verify_self_invariants());

        // 6. `TermExprPlan` direct handle origin mismatch, invalid `direct_length_var`, missing context.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_inventory.push(CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::InputValueCalc,
            ast: None,
            bound_op: None,
            deps: ExprDependencies::default(),
            parsed: true,
            parse_error: None,
            ns_env: None,
            source_line: None,
        });
        s.expr_plans.push(TermExprPlan {
            length_expr: Some(ExprId(0)),
            ..TermExprPlan::default()
        });
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.expr_plan_id = Some(crate::semantic::expr_plan::TermExprPlanId(0));
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_plans.push(TermExprPlan {
            direct_length_var: Some(VarSlot(123)),
            ..TermExprPlan::default()
        });
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.expr_plan_id = Some(crate::semantic::expr_plan::TermExprPlanId(0));
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        s.expr_plans.push(TermExprPlan {
            primary_elem_context: vec![NodeId(99)],
            ..TermExprPlan::default()
        });
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.expr_plan_id = Some(crate::semantic::expr_plan::TermExprPlanId(0));
        }
        assert_inv_err(s.verify_self_invariants());
    }

    #[test]
    fn test_occurrence_sequence_choice_group_ref_and_capability_invariants() {
        // 1. `OccurrencePlan` flag mismatch.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(SemanticTerm {
            kind: SemanticTermKind::SimpleElement { occurrence, .. },
            ..
        })) = s.terms.get_mut(0)
        {
            occurrence.is_scalar = false;
        }
        assert_inv_err(s.verify_self_invariants());

        // 2. `FixedBinarySequencePlan` violations.
        let make_seq_schema = || {
            let child = simple_u8_term(NodeId(1), "f");
            let step = FixedBinaryFieldStep {
                term_id: NodeId(1),
                name: QName::local("f"),
                codec: FixedBinaryScalarCodec::Int {
                    simple_type: DfdlSimpleType::UnsignedByte,
                    signed: false,
                    bits: 8,
                    byte_order: ByteOrder::BigEndian,
                },
                bits_per_occ: 8,
                repeat_count: 1,
                has_facets: false,
            };
            let seq = SemanticTerm {
                id: NodeId(0),
                name: QName::local("seq"),
                ns_env_id: NamespaceEnvId::EMPTY,
                analysis: base_analysis(),
                framing: base_framing(),
                stmt_flags: StatementFlags::NONE,
                statement_plan_id: None,
                expr_plan_id: None,
                suspension_plan_id: None,
                kind: SemanticTermKind::Sequence(SequencePlan {
                    kind: SequenceKind::Ordered,
                    separator: DelimiterKind::None,
                    separator_position: SeparatorPosition::Infix,
                    separator_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    initiated_content: false,
                    is_empty_statement_sequence: false,
                    members: vec![SequenceMemberPlan {
                        member_id: NodeId(1),
                        has_representation: true,
                        is_empty_non_hidden_seq: false,
                        is_empty_statement_sequence: false,
                        can_suspend: false,
                        is_non_repr_ivc: false,
                        has_following_rep_in_seq: false,
                        group_has_sep_slot: true,
                        drop_trailing_infix_sep: false,
                        sibling_name_cap: None,
                    }],
                    fixed_binary: Some(FixedBinarySequencePlan {
                        bit_order: BitOrder::MostSignificantBitFirst,
                        required_alignment_bits: 8,
                        total_bits: 8,
                        total_occurrences: 1,
                        any_step_has_facets: false,
                        all_byte_aligned: true,
                        has_array_steps: false,
                        all_bcd_strict_compiled: true,
                        steps: vec![step],
                        aligned_ops: Box::new([]),
                    }),
                    fixed_binary_ineligibility: None,
                }),
            };
            SemanticSchema::from_parts(SemanticSchemaParts {
                root_element_id: NodeId(0),
                terms: vec![Some(seq), Some(child)],
                encodings: vec![EncodingKind::Utf8],
                namespace_envs: vec![Vec::new()],
                ..SemanticSchemaParts::default()
            })
        };
        assert!(make_seq_schema().verify_self_invariants().is_ok());

        let mut s = make_seq_schema();
        if let Some(Some(SemanticTerm {
            kind:
                SemanticTermKind::Sequence(SequencePlan {
                    fixed_binary: Some(ref mut fb),
                    ..
                }),
            ..
        })) = s.terms.get_mut(0)
        {
            fb.total_bits = 16;
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = make_seq_schema();
        if let Some(Some(SemanticTerm {
            kind:
                SemanticTermKind::Sequence(SequencePlan {
                    fixed_binary: Some(ref mut fb),
                    ..
                }),
            ..
        })) = s.terms.get_mut(0)
        {
            fb.total_occurrences = 2;
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = make_seq_schema();
        if let Some(Some(SemanticTerm {
            kind:
                SemanticTermKind::Sequence(SequencePlan {
                    fixed_binary: Some(ref mut fb),
                    ..
                }),
            ..
        })) = s.terms.get_mut(0)
        {
            fb.bit_order = BitOrder::LeastSignificantBitFirst;
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = make_seq_schema();
        if let Some(Some(SemanticTerm {
            kind: SemanticTermKind::Sequence(ref mut seq_plan),
            ..
        })) = s.terms.get_mut(0)
        {
            seq_plan.kind = SequenceKind::Unordered;
        }
        assert_inv_err(s.verify_self_invariants());

        // 3. `ChoicePlan` violations: unsorted `unparse_first_elements`, unsorted `int_keys`,
        //    `byte_lut` with `bit_count > 8`, duplicate `single_byte_tag`, non-branch target.
        let make_choice_schema = || {
            let b1 = simple_u8_term(NodeId(1), "a");
            let b2 = simple_u8_term(NodeId(2), "b");
            let ch = SemanticTerm {
                id: NodeId(0),
                name: QName::local("ch"),
                ns_env_id: NamespaceEnvId::EMPTY,
                analysis: base_analysis(),
                framing: base_framing(),
                stmt_flags: StatementFlags::NONE,
                statement_plan_id: None,
                expr_plan_id: None,
                suspension_plan_id: None,
                kind: SemanticTermKind::Choice(ChoicePlan {
                    parse_dispatch: ChoiceParseDispatch::Direct {
                        exact_keys: BTreeMap::from([(String::from("1"), NodeId(1))]),
                        key_ranges: Vec::new(),
                        is_constant_dispatch_key: false,
                        constant_dispatch_key_raw: None,
                        lookahead: Some(Box::new(CompiledLookAheadDispatch {
                            offset_bits: 0,
                            bit_count: 16,
                            bit_order: BitOrder::MostSignificantBitFirst,
                            byte_order: ByteOrder::BigEndian,
                            cast_to_string: false,
                            byte_lut: None,
                            int_keys: vec![(1, NodeId(1)), (2, NodeId(2))],
                        })),
                    },
                    branches: vec![
                        ChoiceBranchPlan {
                            branch_id: NodeId(1),
                            single_byte_tag: Some(1),
                            has_key_ranges: false,
                            can_be_empty_on_unparse: false,
                        },
                        ChoiceBranchPlan {
                            branch_id: NodeId(2),
                            single_byte_tag: Some(2),
                            has_key_ranges: false,
                            can_be_empty_on_unparse: false,
                        },
                    ],
                    has_duplicate_single_byte_tags: false,
                    unparse_first_elements: vec![
                        UnparseBranchEntry {
                            namespace: None,
                            local_name: String::from("a"),
                            target: ChoiceUnparseMatch::Unique(NodeId(1)),
                        },
                        UnparseBranchEntry {
                            namespace: None,
                            local_name: String::from("b"),
                            target: ChoiceUnparseMatch::Unique(NodeId(2)),
                        },
                    ],
                    default_empty_branch: None,
                    choice_length_kind: LengthKind::Implicit,
                    choice_length: None,
                    initiated_content: false,
                }),
            };
            SemanticSchema::from_parts(SemanticSchemaParts {
                root_element_id: NodeId(0),
                terms: vec![Some(ch), Some(b1), Some(b2)],
                encodings: vec![EncodingKind::Utf8],
                namespace_envs: vec![Vec::new()],
                ..SemanticSchemaParts::default()
            })
        };
        assert!(make_choice_schema().verify_self_invariants().is_ok());

        // Unsorted `unparse_first_elements`.
        let mut s = make_choice_schema();
        if let Some(Some(SemanticTerm {
            kind: SemanticTermKind::Choice(ref mut cp),
            ..
        })) = s.terms.get_mut(0)
        {
            cp.unparse_first_elements.swap(0, 1);
        }
        assert_inv_err(s.verify_self_invariants());

        // Unsorted `lookahead.int_keys` and `byte_lut` with `bit_count > 8`.
        let mut s = make_choice_schema();
        if let Some(Some(SemanticTerm {
            kind:
                SemanticTermKind::Choice(ChoicePlan {
                    parse_dispatch:
                        ChoiceParseDispatch::Direct {
                            lookahead: Some(ref mut la),
                            ..
                        },
                    ..
                }),
            ..
        })) = s.terms.get_mut(0)
        {
            la.int_keys.swap(0, 1);
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = make_choice_schema();
        if let Some(Some(SemanticTerm {
            kind:
                SemanticTermKind::Choice(ChoicePlan {
                    parse_dispatch:
                        ChoiceParseDispatch::Direct {
                            lookahead: Some(ref mut la),
                            ..
                        },
                    ..
                }),
            ..
        })) = s.terms.get_mut(0)
        {
            la.byte_lut = Some(Box::new([None; 256]));
        }
        assert_inv_err(s.verify_self_invariants());

        // Duplicate `single_byte_tag` not flagged, and non-branch `default_empty_branch`.
        let mut s = make_choice_schema();
        if let Some(Some(SemanticTerm {
            kind: SemanticTermKind::Choice(ref mut cp),
            ..
        })) = s.terms.get_mut(0)
        {
            if let Some(b) = cp.branches.get_mut(1) {
                b.single_byte_tag = Some(1);
            }
        }
        assert_inv_err(s.verify_self_invariants());

        let mut s = make_choice_schema();
        if let Some(Some(SemanticTerm {
            kind: SemanticTermKind::Choice(ref mut cp),
            ..
        })) = s.terms.get_mut(0)
        {
            cp.default_empty_branch = Some(NodeId(0));
        }
        assert_inv_err(s.verify_self_invariants());

        // 4. `GroupRef` violations: `chain_depth == 0` and transparent + hidden.
        let make_gr_schema = |gr: ResolvedGroupRef, is_hidden: bool| {
            let mut framing = base_framing();
            framing.is_hidden = is_hidden;
            let gr_term = SemanticTerm {
                id: NodeId(0),
                name: QName::local("gr"),
                ns_env_id: NamespaceEnvId::EMPTY,
                analysis: base_analysis(),
                framing,
                stmt_flags: StatementFlags::NONE,
                statement_plan_id: None,
                expr_plan_id: None,
                suspension_plan_id: None,
                kind: SemanticTermKind::GroupRef(gr),
            };
            SemanticSchema::from_parts(SemanticSchemaParts {
                root_element_id: NodeId(0),
                terms: vec![Some(gr_term), Some(simple_u8_term(NodeId(1), "t"))],
                encodings: vec![EncodingKind::Utf8],
                namespace_envs: vec![Vec::new()],
                ..SemanticSchemaParts::default()
            })
        };
        assert_inv_err(
            make_gr_schema(
                ResolvedGroupRef {
                    immediate_target: NodeId(1),
                    ultimate_target: NodeId(1),
                    is_transparent: false,
                    chain_is_hidden: false,
                    chain_depth: 0,
                },
                false,
            )
            .verify_self_invariants(),
        );
        assert_inv_err(
            make_gr_schema(
                ResolvedGroupRef {
                    immediate_target: NodeId(1),
                    ultimate_target: NodeId(1),
                    is_transparent: true,
                    chain_is_hidden: true,
                    chain_depth: 1,
                },
                true,
            )
            .verify_self_invariants(),
        );

        // 5. Capability soundness: false `DIRECT_ARENA_PARSE` on ineligible schema, and
        //    false `has_runtime_variables` when runtime variable effects exist.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.is_hidden = true;
        }
        s.capabilities =
            SchemaCapabilities::from_flags(true, false, false).with_direct_arena(true, false);
        assert_inv_err(s.verify_self_invariants());

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.analysis.local_effects = EffectFlags::HAS_SET_VARIABLE;
            t.analysis.constant_content_and_value_bits = None;
        }
        s.has_runtime_variables = false;
        assert_inv_err(s.verify_self_invariants());
    }

    #[test]
    fn test_direct_arena_rejects_dynamic_framing_flags() {
        use crate::semantic::arena_eligibility::{
            compute_direct_arena_parse, compute_direct_arena_unparse, static_ascii_initiator,
        };
        use crate::semantic::framing::{CompiledStaticDelimiter, StaticDelimId};

        // Baseline binary `UnsignedByte` element with no `TermExprPlan` is eligible both ways.
        let s = SemanticSchema::from_parts(minimal_valid_parts());
        assert!(compute_direct_arena_parse(&s));
        assert!(compute_direct_arena_unparse(&s));

        // `has_dynamic_encoding` must disqualify both directions even without an `expr_plan`.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.has_dynamic_encoding = true;
        }
        assert!(!compute_direct_arena_parse(&s));
        assert!(!compute_direct_arena_unparse(&s));

        // Forcing either direct-arena capability bit on a dynamic-encoding schema fails invariants.
        s.capabilities =
            SchemaCapabilities::from_flags(false, true, false).with_direct_arena(true, false);
        assert_inv_err(s.verify_self_invariants());
        s.capabilities =
            SchemaCapabilities::from_flags(false, true, false).with_direct_arena(false, true);
        assert_inv_err(s.verify_self_invariants());

        // `static_ascii_initiator` must reject placeholder `encoding_id` when encoding is dynamic.
        let mut parts = minimal_valid_parts();
        parts
            .static_delims
            .push(CompiledStaticDelimiter::compile("A"));
        if let Some(Some(t)) = parts.terms.get_mut(0) {
            t.framing.initiator = DelimiterKind::Static(StaticDelimId(0));
            t.framing.initiator_defined = true;
        }
        let mut s = SemanticSchema::from_parts(parts);
        assert_eq!(
            s.semantic_term(NodeId(0))
                .and_then(|term| static_ascii_initiator(&s, term)),
            Some(b"A".as_slice())
        );
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.has_dynamic_encoding = true;
        }
        assert_eq!(
            s.semantic_term(NodeId(0))
                .and_then(|term| static_ascii_initiator(&s, term)),
            None
        );

        // `has_dynamic_byte_order` and `has_dynamic_length` also disqualify both directions.
        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.has_dynamic_byte_order = true;
        }
        assert!(!compute_direct_arena_parse(&s));
        assert!(!compute_direct_arena_unparse(&s));

        let mut s = SemanticSchema::from_parts(minimal_valid_parts());
        if let Some(Some(t)) = s.terms.get_mut(0) {
            t.framing.has_dynamic_length = true;
        }
        assert!(!compute_direct_arena_parse(&s));
        assert!(!compute_direct_arena_unparse(&s));
    }
}
