//! Bounded DFS capability walker and mutable diagnostic accumulator.

use alloc::string::String;
use alloc::vec::Vec;

use crate::types::{NodeId, SequenceKind};
use dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH;

use super::super::lowering::{SemanticSchema, SemanticTermKind};

use super::codec_checks::check_simple_codec;
use super::term_checks::{check_choice_dispatch_validator, check_common_term};
use super::types::*;

/// Mutable traversal context threaded through recursive subtree capability checks.
///
/// Holds a read-only reference to the lowered schema and target [`BackendProfile`], plus mutable
/// accumulators for diagnostics, runtime guards, and supported term counts.
///
/// During JIT `Choice` probing in [`walk_subtree`], an ephemeral `WalkState` (`trial_state`) is
/// constructed per branch so failed branches can be discarded or turned into a
/// [`CapabilityGuard::PartialChoiceBranchFiltering`] without mutating the parent accumulators.
pub(super) struct WalkState<'a> {
    /// Lowered Semantic IR schema under inspection.
    pub(super) schema: &'a SemanticSchema,
    /// Target backend profile governing all term and codec checks.
    pub(super) profile: BackendProfile,
    /// Diagnostic sink populated with term-level incompatibility reasons.
    pub(super) reasons: &'a mut Vec<CapabilityDiagnostic>,
    /// Running count of subtree terms that passed compatibility verification.
    pub(super) supported_term_count: &'a mut usize,
}

impl WalkState<'_> {
    /// Returns `true` when [`Self::profile`] targets either native Cranelift JIT backend
    /// (`NativeJitDecoder` or `NativeJitEncoder`).
    pub(super) fn is_jit(&self) -> bool {
        matches!(
            self.profile,
            BackendProfile::NativeJitDecoder | BackendProfile::NativeJitEncoder
        )
    }

    /// Appends a [`CapabilityDiagnostic`] for `term_id` and `name` with the given `reason`.
    ///
    /// # Arguments
    ///
    /// * `term_id` - Offending term [`NodeId`].
    /// * `name` - Human-readable label (local name, `"<missing>"`, or `"<cycle>"`).
    /// * `reason` - Typed [`UnsupportedReason`] explaining the incompatibility.
    pub(super) fn push_reason(&mut self, term_id: NodeId, name: &str, reason: UnsupportedReason) {
        self.reasons.push(CapabilityDiagnostic {
            term_id,
            term_name: String::from(name),
            reason,
        });
    }
}

/// Bundles DFS traversal state so `walk_subtree` stays at 3 parameters.
pub(super) struct WalkCtx {
    pub(super) node_id: NodeId,
    pub(super) depth: usize,
    pub(super) is_root_elem: bool,
    pub(super) is_choice_branch_root: bool,
}

/// Recursively verifies capability eligibility across the lowered SIR subtree rooted at
/// `ctx.node_id`.
///
/// Guards against graph cycles and depth overflow (`MAX_COMPILE_GRAPH_DEPTH`), delegates shared
/// term property checks to [`check_common_term`], dispatches kind-specific checks for elements,
/// sequences, choices, and group references, and increments `state.supported_term_count` for each
/// fully verified term visit.
///
/// # Arguments
///
/// * `ctx` - Bundled traversal frame (`node_id`, `depth`, `is_root_elem`, `is_choice_branch_root`).
/// * `visiting` - Active DFS ancestor stack used to detect graph cycles.
/// * `state` - Shared mutable [`WalkState`] collecting diagnostics, guards, and term counts.
///
/// # Returns
///
/// `true` when the subtree rooted at `ctx.node_id` is compatible (possibly with [`CapabilityGuard`]s
/// recorded in `state.guards`); `false` if one or more blocking diagnostics were recorded.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
pub(super) fn walk_subtree(
    ctx: WalkCtx,
    visiting: &mut Vec<NodeId>,
    state: &mut WalkState<'_>,
) -> bool {
    let WalkCtx {
        node_id,
        depth,
        is_root_elem,
        is_choice_branch_root,
    } = ctx;
    // Reject cyclic schemas and excessively deep graphs before indexing into the arena.
    if depth > MAX_COMPILE_GRAPH_DEPTH || visiting.contains(&node_id) {
        state.push_reason(node_id, "<cycle>", UnsupportedReason::GraphCycleOrDepth);
        return false;
    }
    // Look up the SemanticTerm node; dangling IDs emit `MissingTerm` and abort this branch.
    let Some(term) = state.schema.semantic_term(node_id) else {
        state.push_reason(
            node_id,
            "<missing>",
            UnsupportedReason::MissingTerm(node_id),
        );
        return false;
    };

    // Only element terms may carry framing properties such as initiators or leading skips.
    let is_element = matches!(
        term.kind,
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. }
    );
    // Run shared property/statement/occurrence validation before descending into child nodes.
    if !check_common_term(term, is_element, is_choice_branch_root, state) {
        return false;
    }

    let framing = &term.framing;

    // Push `node_id` onto the active DFS stack while traversing children; popped before return.
    visiting.push(node_id);
    let next_depth = depth.saturating_add(1);
    let ok = match &term.kind {
        // Complex element delegates recursively to its single child model group (`child_id`).
        SemanticTermKind::ComplexElement { child_id, .. } => {
            if !is_root_elem && is_choice_branch_root && state.is_jit() {
                // Valid choice branch complex element root.
            }
            // Children of a complex element are no longer root elements or choice-branch roots.
            walk_subtree(
                WalkCtx {
                    node_id: *child_id,
                    depth: next_depth,
                    is_root_elem: false,
                    is_choice_branch_root: false,
                },
                visiting,
                state,
            )
        }
        // Simple element leaf verifies its lowered physical wire codec.
        SemanticTermKind::SimpleElement {
            simple_type, codec, ..
        } => check_simple_codec(term, *simple_type, framing, codec, state),
        SemanticTermKind::Sequence(seq_plan) => {
            // Restricted profiles only support ordered sequences; still inspect all members so
            // callers receive complete diagnostics across the sequence body.
            let mut all_ok = if seq_plan.kind != SequenceKind::Ordered {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnorderedSequenceUnsupported,
                );
                false
            } else {
                true
            };
            // Traverse every member even if an earlier sibling failed so diagnostics are complete.
            for m in &seq_plan.members {
                // Any invalid member invalidates the enclosing sequence without short-circuiting.
                if !walk_subtree(
                    WalkCtx {
                        node_id: m.member_id,
                        depth: next_depth,
                        is_root_elem: false,
                        is_choice_branch_root: false,
                    },
                    visiting,
                    state,
                ) {
                    all_ok = false;
                }
            }
            all_ok
        }
        SemanticTermKind::Choice(choice_plan) => {
            // Explicit `dfdl:choiceLength` requires buffered choice framing unsupported on
            // restricted profiles.
            if framing.explicit_bits().is_some() {
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                // Pop `node_id` before early return to keep the active DFS stack balanced.
                visiting.pop();
                return false;
            }
            if state.is_jit() {
                // Verify choice dispatch mode (sequential or 8-bit MSB-first lookahead) and
                // unique single-byte tags match `JitRecordLayout`'s fail-closed rules (`AUD-M07`).
                if !choice_plan.is_jit_dispatch_compatible()
                    || choice_plan.has_duplicate_single_byte_tags
                    || choice_plan.branches.is_empty()
                {
                    state.push_reason(
                        node_id,
                        &term.name.local_name,
                        UnsupportedReason::UnsupportedChoiceDispatch,
                    );
                    false
                } else {
                    // Fail closed: EVERY branch must satisfy tag + JIT eligibility rules (`JIT-6`, `AUD-M07`).
                    let mut all_ok = true;
                    for b in &choice_plan.branches {
                        if b.has_key_ranges || b.single_byte_tag.is_none() {
                            state.push_reason(
                                b.branch_id,
                                &term.name.local_name,
                                UnsupportedReason::UnsupportedChoiceDispatch,
                            );
                            all_ok = false;
                            continue;
                        }
                        // Branch roots start with `is_root_elem = false` and
                        // `is_choice_branch_root = true` so 1-byte JIT initiators are allowed.
                        if !walk_subtree(
                            WalkCtx {
                                node_id: b.branch_id,
                                depth: next_depth,
                                is_root_elem: false,
                                is_choice_branch_root: true,
                            },
                            visiting,
                            state,
                        ) {
                            all_ok = false;
                        }
                    }
                    all_ok
                }
            } else if !check_choice_dispatch_validator(node_id, choice_plan, state) {
                // Validator requires `i128`-keyed direct dispatch with safe backward/lookahead deps.
                state.push_reason(
                    node_id,
                    &term.name.local_name,
                    UnsupportedReason::UnsupportedChoiceDispatch,
                );
                false
            } else {
                // PortableBinaryValidator requires at least one branch and every branch to pass.
                if choice_plan.branches.is_empty() {
                    state.push_reason(
                        node_id,
                        &term.name.local_name,
                        UnsupportedReason::UnsupportedChoiceDispatch,
                    );
                    false
                } else {
                    let mut all_ok = true;
                    for b in &choice_plan.branches {
                        // Each direct choice branch starts as a choice-branch root (`is_choice_branch_root = true`)
                        // so validator rejects repeated arrays at the branch boundary.
                        if !walk_subtree(
                            WalkCtx {
                                node_id: b.branch_id,
                                depth: next_depth,
                                is_root_elem: false,
                                is_choice_branch_root: true,
                            },
                            visiting,
                            state,
                        ) {
                            all_ok = false;
                        }
                    }
                    all_ok
                }
            }
        }
        SemanticTermKind::GroupRef(gref) => {
            // Short-circuit transparent `GroupRef` chains directly to `ultimate_target`; otherwise
            // step to `immediate_target` so intermediate framing/effects are checked.
            let eff_target = if gref.is_transparent {
                gref.ultimate_target
            } else {
                gref.immediate_target
            };
            // Preserve `is_choice_branch_root` across group references so a choice branch wrapping
            // a group ref retains branch-root initiator/multiplicity semantics.
            walk_subtree(
                WalkCtx {
                    node_id: eff_target,
                    depth: next_depth,
                    is_root_elem: false,
                    is_choice_branch_root,
                },
                visiting,
                state,
            )
        }
    };
    // Remove `node_id` from the active ancestor stack so sibling DAG references remain valid.
    visiting.pop();
    // Only credit `node_id` toward `supported_term_count` if its entire subtree succeeded.
    if ok {
        *state.supported_term_count = state.supported_term_count.saturating_add(1);
    }
    ok
}
