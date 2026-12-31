//! Post-lowering [`SemanticSchema`] capability and self-invariant verification.

extern crate alloc;

mod invariants;

use super::{expr_ast_uses_length_fn, SemanticSchema, SemanticTermKind};
use crate::semantic::capability;
use crate::semantic::codec::PhysicalCodecPlan;
use crate::semantic::expr_plan::{ExprId, RuntimeValue, TermExprPlan};
use crate::types::NodeId;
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
        // Check 4: Parse-time infoset-reading expressions or any `occursStopValue` plan require
        // an infoset-backed sink (`NEEDS_INFOSET_TREE`, M01). Purely unparse-time `outputValueCalc`
        // and non-infoset expressions (e.g. `dfdlx:lookAhead`) do not.
        let needs_tree = self
            .extended_framing
            .iter()
            .any(|ef| ef.occurs_stop_value_plan.is_some())
            || self.expr_inventory.iter().any(|entry| {
                entry.origin != crate::semantic::ExprOrigin::OutputValueCalc
                    && (!entry.parsed
                        || entry.deps.uses_length_fn
                        || entry.deps.uses_dynamic_property_fn
                        || entry.needs_infoset_doc)
            });
        if needs_tree && !self.capabilities.needs_infoset_tree() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing NEEDS_INFOSET_TREE",
            );
        }
        // Check 5: Unparse-time expressions/statements require `NEEDS_UNPARSE_PATH` and any
        // potential reader of an `outputValueCalc` element requires `HAS_OVC_READERS`.
        let is_parse_only_origin = |origin: crate::semantic::ExprOrigin| {
            matches!(
                origin,
                crate::semantic::ExprOrigin::InputValueCalc
                    | crate::semantic::ExprOrigin::OccursCount
                    | crate::semantic::ExprOrigin::Assert(_)
                    | crate::semantic::ExprOrigin::AssertMessage(_)
                    | crate::semantic::ExprOrigin::Discriminator
                    | crate::semantic::ExprOrigin::DiscriminatorMessage
                    | crate::semantic::ExprOrigin::ChoiceDispatchKey
            )
        };
        let needs_unparse_path = needs_length_fn
            || self.terms.iter().flatten().any(|t| {
                t.analysis.local_effects.intersects(
                    crate::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC
                        .union(crate::semantic::EffectFlags::HAS_SET_VARIABLE)
                        .union(crate::semantic::EffectFlags::HAS_NEW_VARIABLE_INSTANCE),
                )
            })
            || self
                .expr_inventory
                .iter()
                .any(|entry| !is_parse_only_origin(entry.origin));
        if needs_unparse_path && !self.capabilities.needs_unparse_path() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing NEEDS_UNPARSE_PATH",
            );
        }
        let ovc_local_names: alloc::vec::Vec<&str> = self
            .terms
            .iter()
            .flatten()
            .filter(|t| {
                t.analysis
                    .local_effects
                    .contains(crate::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
            })
            .map(|t| {
                let s = t.name.local_name.as_str();
                s.rsplit(':').next().unwrap_or(s)
            })
            .collect();
        let has_ovc_readers = !ovc_local_names.is_empty()
            && self.expr_inventory.iter().any(|entry| {
                if is_parse_only_origin(entry.origin) {
                    return false;
                }
                let match_self = entry.origin != crate::semantic::ExprOrigin::OutputValueCalc
                    && self
                        .terms
                        .get(entry.owner.0 as usize)
                        .and_then(Option::as_ref)
                        .is_some_and(|t| {
                            t.analysis
                                .local_effects
                                .contains(crate::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                        });
                !entry.parsed
                    || entry.deps.uses_dynamic_property_fn
                    || entry.ast.as_ref().is_some_and(|ast| {
                        super::expr_ast_may_read_any_local_name_or_self(
                            ast,
                            &ovc_local_names,
                            match_self,
                        )
                    })
            });
        if has_ovc_readers && !self.capabilities.has_ovc_readers() {
            return missing(
                "Internal SIR invariant error: SchemaCapabilities missing HAS_OVC_READERS",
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
        // Validate all per-term pool handles, expressions, statements, groups, and flags.
        self.verify_term_invariants(&missing)?;
        // Validate prebound fast-path ops across `expr_inventory` (`AUD-M02`).
        self.verify_expr_inventory_invariants(&missing)?;
        // Verify dynamic framing and separator delimiters map to inventory entries.
        self.verify_dynamic_delimiter_invariants(&missing)?;
        // Verify pool precomputation invariants (nil plans, calendars, delimiters, regexes).
        self.verify_pool_and_pattern_invariants(&missing)?;
        // Verify global `SchemaCapabilities` conservatively covers all present features.
        self.verify_capabilities()?;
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
