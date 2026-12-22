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

use crate::schema::types::NodeId;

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


