//! `TermKind::GroupRef` chain normalization for the Semantic IR.
//!
//! Resolves single- and multi-hop `GroupRef` indirections once at schema lowering time so
//! execution backends can short-circuit transparent references (`is_transparent`) without
//! repeatedly walking reference chains or re-evaluating hidden-group propagation.

extern crate alloc;
use alloc::vec::Vec;

use super::analysis::EffectFlags;
use super::framing::FramingPlan;
use crate::schema::ir::{CompiledTerm, NodeId, ParseUnparsePolicy, TermKind};

/// Pre-resolved metadata for a [`TermKind::GroupRef`] node in the schema graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedGroupRef {
    /// Direct target `NodeId` declared by this `GroupRef`.
    pub immediate_target: NodeId,
    /// Ultimate non-`GroupRef` target reached by following `GroupRef` hops cycle-safely.
    pub ultimate_target: NodeId,
    /// `true` when every `GroupRef` along the chain introduces zero framing, alignment padding,
    /// local effects, policy overrides, or hidden-group context shifts, making the indirection transparent.
    pub is_transparent: bool,
    /// `true` when at least one `GroupRef` in the chain has `is_hidden = true`.
    pub chain_is_hidden: bool,
    /// Number of `GroupRef` hops traversed to reach `ultimate_target` (`1` for a direct target).
    pub chain_depth: u16,
}

/// Resolves a `GroupRef` node's target chain, transparency, and hidden-context flags without risking
/// infinite recursion on cyclic test graphs.
#[must_use]
pub(crate) fn resolve_group_ref(
    terms: &[CompiledTerm],
    framings: &[Option<FramingPlan>],
    local_effects: &[EffectFlags],
    group_ref_id: NodeId,
    immediate_target: NodeId,
) -> ResolvedGroupRef {
    let mut visited: Vec<NodeId> = alloc::vec![group_ref_id];
    let mut is_transparent = true;
    let mut chain_is_hidden = false;
    let mut depth: u16 = 0;

    let mut cur_id = group_ref_id;
    let mut ultimate_target = immediate_target;

    loop {
        let Some(cur_term) = find_term(terms, cur_id) else {
            is_transparent = false;
            break;
        };
        let TermKind::GroupRef(next_id) = cur_term.kind else {
            ultimate_target = cur_term.id;
            break;
        };

        let slot = cur_term.id.0 as usize;
        let framing_clean = framings.get(slot).and_then(Option::as_ref).is_some_and(|f| {
            f.has_no_delimiter_or_skip_framing()
                && f.is_offset_invariant_aligned()
                && f.alignment_bits <= 1
        });
        let effects_clean = local_effects
            .get(slot)
            .copied()
            .is_some_and(|e| e == EffectFlags::NONE);

        if cur_term.properties.is_hidden {
            chain_is_hidden = true;
            is_transparent = false;
        }
        if !framing_clean
            || !effects_clean
            || cur_term.properties.parse_unparse_policy != ParseUnparsePolicy::Both
        {
            is_transparent = false;
        }

        depth = depth.saturating_add(1);
        ultimate_target = next_id;

        if visited.contains(&next_id) {
            is_transparent = false;
            break;
        }
        visited.push(next_id);
        cur_id = next_id;
    }

    ResolvedGroupRef {
        immediate_target,
        ultimate_target,
        is_transparent,
        chain_is_hidden,
        chain_depth: depth.max(1),
    }
}

/// Resolves a term by `NodeId` using O(1) index fast-path when IDs match slice indices.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    terms.iter().find(|t| t.id == id)
}
