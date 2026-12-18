//! `TermKind::GroupRef` chain normalization for the Semantic IR.
//!
//! Resolves single- and multi-hop `TermKind::GroupRef` indirections once during Semantic IR
//! lowering (`SemanticSchema::lower`) so execution backends and capability planners can
//! short-circuit transparent references (`is_transparent`) without repeatedly walking
//! reference chains or re-evaluating hidden-group propagation.
//!
//! # Architecture & Invariants
//!
//! - **Cycle safety:** Traversal tracks visited `NodeId` values in a local worklist so
//!   malformed or synthetic cyclic graphs terminate deterministically with
//!   `is_transparent = false`.
//! - **Transparency:** A `GroupRef` chain is transparent only when every `GroupRef` hop
//!   introduces zero framing (no delimiters, skips, escape schemes, or multi-bit/offset-dependent
//!   alignment), zero local statement effects (`EffectFlags::NONE`), no hidden-group shift
//!   (`is_hidden == false`), and `ParseUnparsePolicy::Both`.
//! - **Depth floor:** `chain_depth` is clamped to at least `1` even if resolution halts early
//!   on a missing or non-`GroupRef` node.
//!
//! # Normative References
//!
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) — `<xs:group ref="..."/>` model group references
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence groups and model group composition
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups (`dfdl:hiddenGroupRef`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Framing, alignment, and skip properties
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters (`initiator`, `terminator`, `separator`)

extern crate alloc;
use alloc::vec::Vec;

use super::analysis::EffectFlags;
use super::framing::FramingPlan;
use crate::schema::ir::{CompiledTerm, NodeId, ParseUnparsePolicy, TermKind};

/// Pre-resolved metadata for a `TermKind::GroupRef` node in the semantic schema graph.
///
/// Captures both the immediate schema target and the transitive normalization across any
/// chained `GroupRef` nodes, allowing downstream passes to bypass no-op wrappers while
/// preserving framing, statement effects, policy constraints, and hidden-group context.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Model group references
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden group propagation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedGroupRef {
    /// Direct target `NodeId` declared by this `GroupRef` (first hop).
    pub immediate_target: NodeId,
    /// Ultimate non-`GroupRef` target reached by following `GroupRef` hops cycle-safely.
    ///
    /// On cyclic graphs or dangling references, holds the last visited target `NodeId`
    /// (or `immediate_target` if the root `GroupRef` itself is missing from `terms`).
    pub ultimate_target: NodeId,
    /// `true` when every `GroupRef` along the chain introduces zero framing, alignment padding,
    /// local effects, policy overrides, or hidden-group context shifts, making the indirection
    /// semantically transparent.
    pub is_transparent: bool,
    /// `true` when at least one `GroupRef` in the chain has `is_hidden = true` (`dfdl:hiddenGroupRef`).
    pub chain_is_hidden: bool,
    /// 1-based count of `GroupRef` hops traversed before reaching `ultimate_target` or halting
    /// on a cycle/missing node (`1` for a direct single-hop reference; saturates at `u16::MAX`).
    pub chain_depth: u16,
}

/// Resolves a `GroupRef` node's target chain, transparency, and hidden-context flags without risking
/// infinite recursion on cyclic or malformed term graphs.
///
/// Iteratively follows `TermKind::GroupRef` edges from `group_ref_id`, folding each hop's
/// precomputed `FramingPlan`, `EffectFlags`, `is_hidden` flag, and `ParseUnparsePolicy` into
/// a single `ResolvedGroupRef` summary.
///
/// # Arguments
///
/// - `terms`: Slice of compiled IR terms representing the schema graph.
/// - `framings`: Precomputed `Option<FramingPlan>` table indexed by `NodeId.0 as usize`.
///   A missing or `None` slot is treated conservatively as non-transparent.
/// - `local_effects`: Precomputed `EffectFlags` table indexed by `NodeId.0 as usize`.
///   A missing slot or any flag other than `EffectFlags::NONE` marks the chain non-transparent.
/// - `group_ref_id`: `NodeId` of the starting `TermKind::GroupRef` term to normalize.
/// - `immediate_target`: Direct target `NodeId` stored in the starting `TermKind::GroupRef` variant,
///   used as the fallback `ultimate_target` if `group_ref_id` cannot be resolved.
///
/// # Returns
///
/// A `ResolvedGroupRef` summarizing the resolved target, transparency, hidden propagation,
/// and 1-based hop depth (`chain_depth >= 1`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — Statements (`EffectFlags`)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Framing and skips
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) — Alignment constraints
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups (`dfdl:hiddenGroupRef`)
#[must_use]
pub(crate) fn resolve_group_ref(
    terms: &[CompiledTerm],
    framings: &[Option<FramingPlan>],
    local_effects: &[EffectFlags],
    group_ref_id: NodeId,
    immediate_target: NodeId,
) -> ResolvedGroupRef {
    // Seed cycle detection with the starting GroupRef node so self-loops terminate on hop 1.
    let mut visited: Vec<NodeId> = alloc::vec![group_ref_id];
    let mut is_transparent = true;
    let mut chain_is_hidden = false;
    let mut depth: u16 = 0;

    let mut cur_id = group_ref_id;
    let mut ultimate_target = immediate_target;

    loop {
        // Defensive guard: a dangling NodeId cannot be bypassed transparently.
        let Some(cur_term) = find_term(terms, cur_id) else {
            is_transparent = false;
            break;
        };
        // Stop once we land on a concrete non-GroupRef term (Sequence, Choice, or Element).
        let TermKind::GroupRef(next_id) = cur_term.kind else {
            ultimate_target = cur_term.id;
            break;
        };

        // Look up precomputed framing and local statement effects for this GroupRef hop.
        // Transparency requires zero delimiters/skips/escape-schemes, offset-invariant alignment
        // of at most 1 bit (byte/bit alignment with no padding), and no local effects.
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

        // Hidden-group semantics (DFDL §14.5) latch across the entire chain and suppress
        // transparency so backends omit infoset output for the referenced subtree.
        if cur_term.properties.is_hidden {
            chain_is_hidden = true;
            is_transparent = false;
        }
        // Any framing, local effect, or directional parse/unparse policy prevents eliding this hop.
        if !framing_clean
            || !effects_clean
            || cur_term.properties.parse_unparse_policy != ParseUnparsePolicy::Both
        {
            is_transparent = false;
        }

        // Record the hop using saturating arithmetic to avoid overflow on pathological inputs.
        depth = depth.saturating_add(1);
        ultimate_target = next_id;

        // Abort on cycles so malformed/synthetic graphs never loop infinitely.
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
        // Guarantee a minimum reported depth of 1 even if the starting node was missing/non-GroupRef.
        chain_depth: depth.max(1),
    }
}

/// Resolves a term by `NodeId` using an O(1) index fast-path when IDs match slice indices.
///
/// Falls back to a linear scan over `terms` if `id.0` is out of bounds or does not match
/// `terms[id.0].id` (for example in sparse or reordered unit-test slices).
///
/// # Arguments
///
/// - `terms`: Slice of compiled IR terms to search.
/// - `id`: Target `NodeId` to locate.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a term with matching `id` exists in `terms`; `None` otherwise.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // Fast-path: dense builder outputs store each term at index `id.0`.
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    // Fallback linear scan when term IDs are sparse or non-sequential.
    terms.iter().find(|t| t.id == id)
}
