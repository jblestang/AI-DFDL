//! Suspension capture, isolated segment evaluation, and fixed-point replay resolution.
//!
//! # Module Purpose
//!
//! During DFDL unparsing, expressions such as `dfdl:outputValueCalc`, dynamic delimiters, and
//! length expressions can reference infoset nodes, content lengths, start-bit offsets, or DFDL
//! variables whose values are only determined by **subsequent** terms in the sequence. When such a
//! forward dependency cannot yet be evaluated in document order, the unparser suspends the
//! offending element or delimiter, records a `DeferredSegment` describing its context, and
//! continues unparsing the sequence tail into an isolated buffer.
//!
//! # Architecture Role
//!
//! This module implements the three core phases of sequence-level suspension handling inside
//! `crate::groups`:
//!
//! 1. **Tail Capture** (`prepare_tail_capture`, `suspend_unordered_tail`,
//!    `suspend_ovc_and_capture_tail`, `capture_sequence_tail`): rolls back the active
//!    `BitWriter`, constructs a `SuspendedOvc` descriptor, and speculatively unparses the
//!    remaining ordered or unordered sequence members into a detached `BitWriter<VecByteSink>`
//!    seeded with an assumed bit width (`assumed_ovc_bits`) and bit order (`tail_init_bo`).
//! 2. **Dependency-Ordered Resolution** (`order_ready_segments`, `eval_suspended_segment`,
//!    `resolve_suspensions`): schedules unresolved segments whose `SuspensionPlan` forward targets
//!    and variable reads are not blocked by other unresolved segments, evaluates each segment in
//!    an isolated `UnparserEngine`, and propagates OVC values, start-bit positions, variable state
//!    mutations (`ResolvedVarUpdate`), content-length caches, and diagnostics.
//! 3. **Fixed-Point Replay & Splicing** (`resolve_suspensions`, `replay_tail_continuation`):
//!    when a resolved segment's actual bit width differs from `assumed_ovc_bits`, triggers
//!    separator suppression (`should_suppress_seg_separator`), mutates shared variables or
//!    content-length-sensitive state, or advances a nested group cursor, the engine splices the
//!    resolved chunk and replays the downstream tail directly onto the main writer until all
//!    outputs, variable states, and OVC values converge to a fixed point.
//!
//! # Key Invariants
//!
//! - **Bit-order & alignment fidelity**: sub-writers inherit `start_bit_pos % 8` padding and
//!   select `BitOrder` at byte boundaries (`start_bit_pos % 8 == 0`) according to term framing
//!   vs writer state so bit chunks splice cleanly back into the main stream.
//! - **Backward-leakage isolation**: variables that were `Defined` prior to a suspended segment
//!   are snapshotted in `tail_start_vmap`, restored before evaluating the suspended segment, and
//!   reconciled afterward so speculative tail reads/writes cannot corrupt an earlier segment.
//! - **Bounded convergence**: resolution passes are capped by `MAX_SUSPENSION_PASSES` and replay
//!   iterations by `max_replays`, raising a retryable error when `sequence_depth > 1` (so an
//!   enclosing sequence can satisfy the dependency) or a fatal unparse error at top level.
//! - **Diagnostic determinism**: `validation_errors` and `warnings` are truncated to
//!   `pre_tail_val_err_len` / `pre_tail_warn_len` on each replay pass so speculative diagnostics
//!   are never duplicated.
//!
//! # State Snapshot & Isolation Model
//!
//! At tail entry, both `suspend_unordered_tail` and `suspend_ovc_and_capture_tail` snapshot five
//! pieces of runtime state onto `DeferredSegment`:
//! - `tail_start_cursor`: the parent infoset child index immediately after the suspended item.
//! - `tail_start_total_count`: the separated element count after accounting for the suspended item.
//! - `tail_start_vmap`: a clean `VariableMap` clone stripped of its undo log (`clone_without_undo_log`).
//! - `tail_start_unparsed_start_bits`: recorded element start-bit positions for `dfdlx:contentLength`
//!   and relative offset expressions.
//! - `tail_start_ovc_values`: previously resolved OVC values prior to the tail.
//!
//! In addition, `pre_sep_cp` and `pre_sep_total_count` capture the writer checkpoint and separated
//! element count *before* any leading separator was emitted, enabling clean rollback if the
//! suspended item later resolves to zero bits and its separator must be suppressed. During fixed-point
//! replay, `content_length_cache` is cleared so shifted bit positions never read stale cached lengths.
//!
//! # Convergence & Sentinel Protocol
//!
//! In Phase 3a of `resolve_suspensions`, fixed-point iteration exits early via either of two
//! independent checks:
//! 1. **Tail stabilization**: `unparsed_start_bits`, `ovc_values`, and all `VariableMap` slot values
//!    after replaying the tail match the previous iteration's baseline.
//! 2. **Segment stabilization**: re-evaluating `seg0` yields an identical bit chunk, group child
//!    cursor, variable transitions (`ResolvedVarUpdate`), and accumulated OVC deltas.
//!
//! When a deferred leading postfix separator itself suspends on a forward reference during initial
//! tail capture, the sub-engine rolls back the separator and records `assumed_ovc_bits = usize::MAX`
//! as a sentinel so Phase 2 is guaranteed to enter fixed-point replay once dependencies resolve.
//!
//! # Execution Flow
//!
//! ```text
//!   initial unparse pass hits forward dependency
//!        |
//!        v
//!   prepare_tail_capture --> suspend_ovc_and_capture_tail / suspend_unordered_tail
//!        |                      (snapshots tail_start_* state; captures trailing_bytes)
//!        v
//!   resolve_suspensions
//!     |-- Phase 1: order_ready_segments + eval_suspended_segment (up to MAX_SUSPENSION_PASSES)
//!     |-- Phase 2: check width mismatch / sep suppression / var conflict / cursor shift
//!     |-- Phase 3a (if mismatch): fixed-point loop splicing seg0 + replay_tail_continuation
//!     '-- Phase 3b (no mismatch): splice resolved chunks + captured trailing_bytes in order
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order and Bit Order)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence Separators)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Expressions & `outputValueCalc`)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::VecByteSink;
use dfdl_sir::semantic::SemanticSchema;
use dfdl_sir::types::{OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

use super::{
    is_suspendable_ovc_error, term_is_empty_statement_sequence, EvaluatedSegment,
    MissingOccurrenceRequest, MissingSynthSuspCtx, OrderedTailContinuation, ReplayMode,
    SegmentEvalEnv, SequenceTailCaptureSpec, SequenceUnparseArgs, SuspendedChunk,
    SuspendedDiagnostics, TailCaptureOrigin, TailVarSnapshot, UnorderedTailContinuation,
};
use crate::{suspensions, UnparserEngine};

mod replay;
mod segments;

/// Shared segment anchor passed through fixed-point replay and tail continuation.
pub(super) struct ReplaySegmentCtx<'a> {
    pub(super) mode: ReplayMode,
    pub(super) seq_args: &'a SequenceUnparseArgs<'a>,
    pub(super) seg0: &'a suspensions::DeferredSegment,
}


/// Intermediate descriptor computed by `UnparserEngine::prepare_tail_capture` before
/// recording either an ordered or unordered sequence tail.
///
/// Captures the rolled-back `SuspendedOvc` origin alongside the speculative bit position and
/// bit order at which the trailing `BitWriter<VecByteSink>` begins capturing downstream output.
///
/// # Invariants
///
/// - `tail_base_bit` equals `suspended.start_bit_pos.saturating_add(assumed_ovc_bits)`.
/// - `pre_sep_total_count` is initialized to `0` by `prepare_tail_capture` and overwritten by
///   the caller with the pre-separator `total_element_count` before incrementing.
pub(super) struct PreparedTailCapture {
    /// Full origin metadata for the suspended element, group, or dynamic separator term.
    suspended: suspensions::SuspendedOvc,
    /// Speculative width (in bits) assumed for the suspended item when positioning the tail
    /// sub-writer; `0` for separator-only or variable-width terms, or a fixed bit width when known.
    assumed_ovc_bits: usize,
    /// Absolute bit offset (0-based from stream start) at which the trailing sub-writer starts,
    /// computed as `start_pos.saturating_add(assumed_ovc_bits)`.
    tail_base_bit: usize,
    /// Initial `BitOrder` applied to the trailing sub-writer at `tail_base_bit`.
    tail_init_bo: dfdl_core::io::traits::BitOrder,
    /// Total element count observed prior to the suspended item (used for infix/postfix
    /// separator decisions when the suspended item suppresses to zero bits).
    pre_sep_total_count: usize,
    /// Whether the tail sub-writer must emit a leading postfix separator before continuing with
    /// subsequent sequence members (when `SeparatorPosition::Postfix` and term has representation).
    write_leading_postfix: bool,
}

/// Accumulated Phase 1 resolution outputs passed to Phase 2/3 of `resolve_suspensions`.
pub(super) struct ResolvedSegmentsState {
    /// Per-segment serialized bit chunk once resolved.
    resolved: Vec<Option<super::SuspendedChunk>>,
    /// Per-segment captured validation errors and warnings.
    resolved_diags: Vec<Option<super::SuspendedDiagnostics>>,
    /// Variable transitions recorded when `seg0` evaluated.
    seg0_var_updates: Vec<suspensions::ResolvedVarUpdate>,
    /// OVC value deltas recorded when `seg0` evaluated.
    seg0_ovc_updates: Vec<(alloc::string::String, DfdlValue)>,
    /// Start-bit offset deltas recorded when `seg0` evaluated.
    seg0_start_bits: Vec<(alloc::string::String, usize)>,
    /// Advanced parent child cursor when `seg0` was an ordered nested model group.
    resolved_seg0_group_cursor: Option<usize>,
    /// `true` if any segment after `seg0` modified a variable also touched by the captured tail.
    any_later_seg_var_conflict: bool,
}

/// Recursion and iteration bounds for `replay_fixed_point_from_seg0`.
pub(super) struct ReplayBudget {
    /// Current recursion depth across nested fixed-point replays (0-based).
    replay_depth: usize,
    /// Upper bound on replay passes and recursion depth.
    max_replays: usize,
    /// Whether an omitted/synthesized term may fall back to an empty synthetic parent (`Ordered`).
    allow_empty_parent_fallback: bool,
}

/// Upserts key-value delta pairs from `deltas` into `base`, returning `true` if `base` changed.
///
/// Preserves existing keys in `base` by updating their value in place when the new value differs,
/// and appends previously unseen keys at the end. Used during fixed-point replay to detect
/// whether a re-evaluated segment produced new or modified `ovc_updates` / `start_bits_updates`.
///
/// # Edge Cases & Behavior
///
/// - When `deltas` is empty, performs no iterations and returns `false`.
/// - Keys present in `base` whose updated value compares equal (`existing.1 == v`) do not set
///   the changed flag, allowing fixed-point convergence checks to terminate cleanly.
///
/// # Arguments
///
/// * `base` - Accumulated `(key, value)` delta slice mutated in place.
/// * `deltas` - Newly observed `(key, value)` pairs produced by an evaluation pass.
///
/// # Returns
///
/// `true` if any existing entry's value changed or a new key was inserted; `false` if `base`
/// already contained identical values for every pair in `deltas`.
/// Bit-exact equality helper for optional `DfdlValue` values (`NaN == NaN`, `-0.0 != +0.0`, `AUD-F14`).
#[inline]
pub(super) fn opt_dfdl_value_bitwise_eq(a: Option<&DfdlValue>, b: Option<&DfdlValue>) -> bool {
    match (a, b) {
        (Some(va), Some(vb)) => va.bitwise_eq(vb),
        (None, None) => true,
        _ => false,
    }
}

/// Compares two OVC value maps using bit-exact `DfdlValue::bitwise_eq` (`AUD-F14`).
pub(super) fn ovc_map_bitwise_eq(
    a: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    b: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && va.bitwise_eq(vb))
}

/// Merges `(key, value)` delta pairs using a custom equality predicate (`AUD-F14`).
pub(super) fn upsert_delta_pairs_eq<K: PartialEq, V>(
    base: &mut Vec<(K, V)>,
    deltas: Vec<(K, V)>,
    eq: impl Fn(&V, &V) -> bool,
) -> bool {
    let mut changed = false;
    for (k, v) in deltas {
        if let Some(existing) = base.iter_mut().find(|(ek, _)| *ek == k) {
            if !eq(&existing.1, &v) {
                existing.1 = v;
                changed = true;
            }
        } else {
            base.push((k, v));
            changed = true;
        }
    }
    changed
}

pub(super) fn upsert_delta_pairs<K: PartialEq, V: PartialEq>(
    base: &mut Vec<(K, V)>,
    deltas: Vec<(K, V)>,
) -> bool {
    upsert_delta_pairs_eq(base, deltas, |a, b| a == b)
}

/// Captures current variable values indexed by variable slot without cloning `QName` keys.
///
/// Used alongside `vars_match_snapshot` inside `resolve_suspensions` to test whether a tail
/// replay converged to the exact same variable state as the previous fixed-point iteration.
///
/// # Edge Cases & Behavior
///
/// - When `vm` is `None`, returns an empty vector so `vars_match_snapshot` treats `None` and an
///   empty `VariableMap` symmetrically.
/// - Only `current_value` is snapshotted here because fixed-point convergence of a tail replay
///   only depends on the variable values observable by expressions in `seg0`.
///
/// # Arguments
///
/// * `vm` - Optional active `VariableMap` to snapshot.
///
/// # Returns
///
/// A `Vec<Option<DfdlValue>>` parallel to `vm.variables`, or an empty `Vec` when `vm` is `None`.
pub(super) fn snapshot_var_values(
    vm: Option<&dfdl_core::expr::variables::VariableMap>,
) -> Vec<Option<DfdlValue>> {
    // Map `None` to an empty vector so `vars_match_snapshot` can treat `None` and empty maps
    // uniformly without extra allocation.
    vm.map_or_else(Vec::new, |m| {
        m.variables
            .iter()
            .map(|v| v.current_value.clone())
            .collect()
    })
}

/// Compares current `VariableMap` slot values against an earlier snapshot without allocation.
///
/// Returns `true` only when `vm` is `None` and `snapshot` is empty, or when both have identical
/// slot counts and equal `current_value` at every slot index.
///
/// # Arguments
///
/// * `vm` - Current optional `VariableMap` after a replay pass.
/// * `snapshot` - Slot-indexed value snapshot captured via `snapshot_var_values`.
///
/// # Returns
///
/// `true` if every variable slot matches the snapshot; `false` otherwise.
pub(super) fn vars_match_snapshot(
    vm: Option<&dfdl_core::expr::variables::VariableMap>,
    snapshot: &[Option<DfdlValue>],
) -> bool {
    let Some(m) = vm else {
        // When no variable map is active, convergence holds only if the snapshot was also empty.
        return snapshot.is_empty();
    };
    // Compare slot-by-slot using bit-exact equality so `NaN` variables converge (`AUD-F14`).
    m.variables.len() == snapshot.len()
        && m.variables
            .iter()
            .zip(snapshot.iter())
            .all(|(v, s)| opt_dfdl_value_bitwise_eq(v.current_value.as_ref(), s.as_ref()))
}

/// Orders unresolved suspension segment indices by static dependency readiness using
/// `dfdl_sir::semantic::SuspensionPlan`.
///
/// Segments whose statically known forward targets and variable reads do not depend on
/// any other unresolved segment's subtree OVCs or variable writes are scheduled first
/// (preserving relative capture order) so producer segments resolve ahead of blocked consumers,
/// reducing wasted retry passes in `resolve_suspensions`.
///
/// # Edge Cases & Behavior
///
/// - Segments without a `SuspensionPlan` or with `has_unknown_dep == true` are placed after
///   all statically unblocked segments, preserving their original relative sequence order.
/// - Already-resolved indices (`resolved[idx] == true`) are excluded from the returned list so
///   callers can iterate directly over `order` without redundant work.
///
/// # Arguments
///
/// * `schema` - Compiled `SemanticSchema` supplying precomputed `SuspensionPlan` metadata.
/// * `segments` - Full slice of `DeferredSegment` entries captured for the sequence.
/// * `resolved` - Parallel boolean slice where `resolved[i]` is `true` if `segments[i]` is
///   already resolved and should be omitted from the returned schedule.
///
/// # Returns
///
/// A `Vec<usize>` containing every unresolved index in `[0..segments.len()]`, with statically
/// unblocked indices ordered before potentially blocked or unknown-dependency indices.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Expression Dependencies)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)
pub(crate) fn order_ready_segments(
    schema: &SemanticSchema,
    segments: &[suspensions::DeferredSegment],
    resolved: &[bool],
) -> Vec<usize> {
    let mut ready = Vec::with_capacity(segments.len());
    let mut deferred = Vec::with_capacity(segments.len());

    for (idx, seg) in segments.iter().enumerate() {
        // Skip segments already resolved in an earlier pass.
        if resolved.get(idx).copied().unwrap_or(false) {
            continue;
        }
        // Without a static suspension plan, conservatively defer so known-ready producers run first.
        let Some(sp_i) = schema.suspension_plan(seg.suspended.term_id) else {
            deferred.push(idx);
            continue;
        };
        // Dynamic or opaque path/variable expressions cannot be proven unblocked statically.
        if sp_i.has_unknown_dep {
            deferred.push(idx);
            continue;
        }
        let mut is_blocked = false;
        for (j, other) in segments.iter().enumerate() {
            // Only unresolved peer segments can still supply missing OVC nodes or variable writes.
            if j == idx || resolved.get(j).copied().unwrap_or(false) {
                continue;
            }
            let other_id = other.suspended.term_id;
            // Peers lacking a `SuspensionPlan` cannot expose subtree OVC/variable writes; skip.
            let Some(sp_j) = schema.suspension_plan(other_id) else {
                continue;
            };
            // Check whether segment `idx` forward-references `other_id` or any OVC in its subtree.
            // Any match means `other` (or a child within `other`) must resolve before `idx`.
            let ovc_blocked = sp_i
                .forward_target_nodes
                .iter()
                .any(|t| *t == other_id || sp_j.subtree_ovc_nodes.contains(t));
            // Check whether segment `idx` reads a DFDL variable written inside `other`'s subtree.
            // Deferring `idx` until after `other` avoids a `VariableNotSet` retry cycle.
            let var_blocked = sp_i.reads_vars.iter().any(|v| sp_j.writes_vars.contains(v));
            // Stop scanning peers as soon as any blocking OVC or variable dependency is detected.
            if ovc_blocked || var_blocked {
                is_blocked = true;
                break;
            }
        }
        // Route unblocked producers into `ready` and blocked consumers into `deferred`.
        if is_blocked {
            deferred.push(idx);
        } else {
            ready.push(idx);
        }
    }

    // Append blocked/unknown segments after ready segments, preserving relative order in each tier.
    ready.extend(deferred);
    ready
}

/// Suspension capture, isolated evaluation, and fixed-point replay methods on `UnparserEngine`.
impl<'a> UnparserEngine<'a> {
    /// Resolves deferred forward-referencing OVC segments across ordered and unordered sequences
    /// and replays any variable-width or separator-suppressed tails until fixed point convergence.
    ///
    /// Executes in three distinct stages:
    ///
    /// 1. **Dependency-ordered resolution**: iteratively schedules unresolved segments via
    ///    `order_ready_segments` up to `segments.len().max(MAX_SUSPENSION_PASSES)` passes,
    ///    evaluating each with `eval_suspended_segment` and propagating OVC values, start bits,
    ///    variables, and content-length cache entries. If any segment remains unresolvable when a
    ///    pass makes no progress, returns `deadlock_error`.
    /// 2. **Mismatch / replay detection**: checks whether `seg0` or any later segment changed
    ///    width relative to `assumed_ovc_bits`, triggered separator suppression, mutated shared
    ///    variables, or shifted a nested group's `child_cursor`.
    /// 3. **Fixed-point replay or direct splice**:
    ///    - When replay is needed, checkpoints the writer and iterates up to `max_replays`:
    ///      splicing `cur_chunk` (or rolling back/re-emitting separators on suppression), replaying
    ///      `seg0`'s tail via `replay_tail_continuation` (recursively resolving any nested
    ///      suspensions), and re-evaluating `seg0` until both tail state and `seg0` output
    ///      stabilize.
    ///    - When no replay is needed, emits accumulated diagnostics and splices each resolved
    ///      segment chunk followed by its captured `trailing_bytes` into `self.writer`, restoring
    ///      byte-aligned bit order afterward.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Six replay triggers (Phase 2)**: fixed-point replay is entered whenever (1) `seg0`
    ///   suppresses a leading prefix/infix separator, (2) `seg0` suppresses a deferred postfix
    ///   separator, (3) any downstream segment (`idx >= 1`) suppresses a separator, (4) an ordered
    ///   nested group shifts `child_cursor` away from `seg0.tail_start_cursor`, (5) a downstream
    ///   segment touches a tail-mutated variable or `seg0` emits variable updates, or (6) any
    ///   segment's actual `bits` differs from `assumed_ovc_bits` (including the `usize::MAX`
    ///   dynamic-postfix sentinel).
    /// - **Cache invalidation**: Phase 1 passes a cloned `content_length_cache` snapshot, whereas
    ///   Phase 3a clears `self.content_length_cache` before each replay and passes `clen_cache: None`
    ///   when re-evaluating `seg0` so shifted positions never read stale cached lengths.
    /// - **Bit-order restoration**: Phase 3b snapshots `saved_splice_bo` and restores it when
    ///   splicing ends on a byte boundary.
    ///
    /// # Arguments
    ///
    /// * `mode` - `ReplayMode::Ordered` or `ReplayMode::Unordered`.
    /// * `seq_args` - Enclosing sequence arguments (`sep_opt`, `sep_pos`, `parent_elem`, etc.).
    /// * `segments` - Captured `DeferredSegment`s in splice order (`segments[0]` is earliest).
    /// * `replay_depth` - Current recursion depth across nested fixed-point replays (0-based).
    /// * `initial_max_replays` - Caller-supplied upper bound on replay passes (raised by
    ///   `segments.len()` and `MAX_SUSPENSION_PASSES`).
    ///
    /// # Returns
    ///
    /// `Ok(())` once all suspensions are resolved, converged, and spliced into `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - Retryable or fatal deadlock error if dependencies cannot resolve (`remaining > 0`).
    /// - `DFDLErrorKind::Unparse` if `replay_depth >= max_replays` or fixed-point iteration fails
    ///   to converge within `max_replays` passes.
    /// - Any non-suspendable unparse or writer I/O error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions & Deadlock)
    pub(in crate::groups) fn resolve_suspensions(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        segments: &[suspensions::DeferredSegment],
        replay_depth: usize,
        initial_max_replays: usize,
    ) -> DFDLResult<()> {
        if self.control.suspension_replay_budget == 0 {
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Implementation Limit: unparser suspension replay budget exceeded",
            ));
        }
        self.control.suspension_replay_budget =
            self.control.suspension_replay_budget.saturating_sub(1);
        let allow_empty_parent_fallback = mode == ReplayMode::Ordered;

        // Phase 1: Iteratively resolve all deferred segments in static readiness order.
        let mut state =
            self.resolve_segments_pass_loop(mode, seq_args, segments, allow_empty_parent_fallback)?;

        // Phase 2: Determine whether captured trailing bytes remain valid or require tail replay.
        let max_replays = initial_max_replays
            .max(segments.len())
            .max(suspensions::MAX_SUSPENSION_PASSES);
        if self.needs_tail_replay(mode, seq_args, segments, &state) {
            if replay_depth >= max_replays {
                return Err(DFDLError::unparse_static(
                    dfdl_core::UnparseKind::DeadlockedSuspension,
                    match mode {
                        ReplayMode::Unordered => {
                            "Unparse Error: Exceeded maximum suspension replay passes in unordered sequence"
                        }
                        ReplayMode::Ordered => {
                            "Unparse Error: Exceeded maximum suspension replay passes while resolving variable-width outputValueCalc"
                        }
                    },
                ));
            }
            if let (Some(seg0), Some(cur_chunk)) = (
                segments.first(),
                state.resolved.first().and_then(|r| r.clone()),
            ) {
                return self.replay_fixed_point_from_seg0(
                    &ReplaySegmentCtx {
                        mode,
                        seq_args,
                        seg0,
                    },
                    cur_chunk,
                    &mut state,
                    ReplayBudget {
                        replay_depth,
                        max_replays,
                        allow_empty_parent_fallback,
                    },
                );
            }
        }

        // Phase 3b: Fast splice path when all assumed widths and separator predictions matched.
        self.splice_resolved_segments(segments, state.resolved, state.resolved_diags)
    }

    /// Phase 1: Iteratively resolves deferred segments in static readiness order, returning
    /// per-segment chunks, diagnostics, and `seg0` deltas.
    fn resolve_segments_pass_loop(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        segments: &[suspensions::DeferredSegment],
        allow_empty_parent_fallback: bool,
    ) -> DFDLResult<ResolvedSegmentsState> {
        let mut resolved: Vec<Option<super::SuspendedChunk>> = alloc::vec![None; segments.len()];
        let mut resolved_diags: Vec<Option<super::SuspendedDiagnostics>> =
            alloc::vec![None; segments.len()];
        let mut seg0_var_updates: Vec<suspensions::ResolvedVarUpdate> = Vec::new();
        let mut seg0_ovc_updates: Vec<(alloc::string::String, DfdlValue)> = Vec::new();
        let mut seg0_start_bits: Vec<(alloc::string::String, usize)> = Vec::new();
        let mut resolved_seg0_group_cursor: Option<usize> = None;
        let mut any_later_seg_var_conflict = false;
        let mut remaining = segments.len();
        let mut resolved_flags = alloc::vec![false; segments.len()];
        let mut shared_delims = core::mem::take(&mut self.active_delimiters);
        let mut last_err: Option<DFDLError> = None;

        for _pass in 0..segments.len().max(suspensions::MAX_SUSPENSION_PASSES) {
            if remaining == 0 {
                break;
            }
            let mut made_progress = false;
            let order = order_ready_segments(self.core.schema, segments, &resolved_flags);
            for idx in order {
                let Some(seg) = segments.get(idx) else {
                    continue;
                };
                if resolved_flags.get(idx).copied().unwrap_or(false) {
                    continue;
                }
                let clen_snapshot = (!self.content_length_cache.borrow().is_empty())
                    .then(|| self.content_length_cache.borrow().clone());
                let eval_res = self.eval_suspended_segment(
                    seq_args,
                    seg,
                    SegmentEvalEnv {
                        shared_delims: &mut shared_delims,
                        active_vmap: self.core.active_variable_map.as_ref(),
                        ovc_values: self.ovc_values.as_map(),
                        unparsed_start_bits: &self.unparsed_start_bits,
                        clen_cache: clen_snapshot.as_ref(),
                        reset_var_qnames: &[],
                        allow_empty_parent_fallback,
                    },
                );
                match eval_res {
                    Ok(ev) => {
                        for (k, v) in ev.ovc_updates {
                            if idx == 0 {
                                seg0_ovc_updates.push((k.clone(), v.clone()));
                            }
                            self.ovc_values.insert(k, v);
                        }
                        for (k, v) in ev.start_bits_updates {
                            if idx == 0 {
                                seg0_start_bits.push((k.clone(), v));
                            }
                            self.unparsed_start_bits.insert(k, v);
                        }
                        if idx == 0 {
                            seg0_var_updates = ev.var_updates;
                            if mode == ReplayMode::Ordered && ev.replayed_group_cursor.is_some() {
                                resolved_seg0_group_cursor = ev.replayed_group_cursor;
                            }
                        } else if ev.later_var_conflict {
                            any_later_seg_var_conflict = true;
                        }
                        self.core.active_variable_map = ev.post_vm;
                        *self.content_length_cache.borrow_mut() = ev.post_clen_cache;
                        self.control.suspension_replay_budget = ev.remaining_replay_budget;
                        if let Some(slot) = resolved_diags.get_mut(idx) {
                            *slot = Some(ev.diags);
                        }
                        if let Some(slot) = resolved.get_mut(idx) {
                            *slot = Some(ev.chunk);
                        }
                        if let Some(flag) = resolved_flags.get_mut(idx) {
                            *flag = true;
                        }
                        remaining = remaining.saturating_sub(1);
                        made_progress = true;
                    }
                    Err(err) => {
                        if !is_suspendable_ovc_error(&err) {
                            self.active_delimiters = shared_delims;
                            return Err(err);
                        }
                        last_err = Some(err);
                    }
                }
            }
            if !made_progress {
                break;
            }
        }
        self.active_delimiters = shared_delims;
        if remaining > 0 {
            return Err(Self::deadlock_error(
                mode,
                self.control.sequence_depth,
                last_err,
            ));
        }
        Ok(ResolvedSegmentsState {
            resolved,
            resolved_diags,
            seg0_var_updates,
            seg0_ovc_updates,
            seg0_start_bits,
            resolved_seg0_group_cursor,
            any_later_seg_var_conflict,
        })
    }

    /// Phase 2: Returns `true` when any width mismatch, separator suppression, variable
    /// conflict/mutation, or ordered group cursor shift invalidates speculative `trailing_bytes`.
    pub(super) fn needs_tail_replay(
        &self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        segments: &[suspensions::DeferredSegment],
        state: &ResolvedSegmentsState,
    ) -> bool {
        let seg0_suppress_prefix_infix = segments
            .first()
            .zip(state.resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                matches!(
                    seq_args.sep_pos,
                    SeparatorPosition::Prefix | SeparatorPosition::Infix
                ) && !seg0.write_leading_prefix_infix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, false)
            });
        let seg0_suppress_postfix = segments
            .first()
            .zip(state.resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                seg0.write_leading_postfix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, true)
            });
        let any_later_seg_suppressed = segments.iter().enumerate().skip(1).any(|(i, seg)| {
            state
                .resolved
                .get(i)
                .and_then(|r| r.as_ref())
                .is_some_and(|(_, bits, ..)| {
                    self.should_suppress_seg_separator(
                        seq_args,
                        seg,
                        *bits,
                        seq_args.sep_pos == SeparatorPosition::Postfix,
                    )
                })
        });
        let cursor_mismatch = mode == ReplayMode::Ordered
            && segments.first().is_some_and(|seg0| {
                state
                    .resolved_seg0_group_cursor
                    .is_some_and(|c| c != seg0.tail_start_cursor)
            });
        seg0_suppress_prefix_infix
            || seg0_suppress_postfix
            || any_later_seg_suppressed
            || cursor_mismatch
            || state.any_later_seg_var_conflict
            || !state.seg0_var_updates.is_empty()
            || segments.iter().enumerate().any(|(i, seg)| {
                state
                    .resolved
                    .get(i)
                    .and_then(|r| r.as_ref())
                    .is_some_and(|(_, bits, ..)| *bits != seg.assumed_ovc_bits)
            })
    }

}
