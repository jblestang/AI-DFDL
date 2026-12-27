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
    SegmentEvalEnv, SequenceTailCaptureSpec, SequenceUnparseArgs, TailCaptureOrigin,
    TailVarSnapshot, UnorderedTailContinuation,
};
use crate::{suspensions, UnparserEngine};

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
struct PreparedTailCapture {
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
fn opt_dfdl_value_bitwise_eq(a: Option<&DfdlValue>, b: Option<&DfdlValue>) -> bool {
    match (a, b) {
        (Some(va), Some(vb)) => va.bitwise_eq(vb),
        (None, None) => true,
        _ => false,
    }
}

/// Compares two OVC value maps using bit-exact `DfdlValue::bitwise_eq` (`AUD-F14`).
fn ovc_map_bitwise_eq(
    a: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    b: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && va.bitwise_eq(vb))
}

/// Merges `(key, value)` delta pairs using a custom equality predicate (`AUD-F14`).
fn upsert_delta_pairs_eq<K: PartialEq, V>(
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

fn upsert_delta_pairs<K: PartialEq, V: PartialEq>(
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
fn snapshot_var_values(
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
fn vars_match_snapshot(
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
    /// Rolls back the writer to `origin.writer_cp`, constructs the `suspensions::SuspendedOvc`
    /// descriptor, and computes the speculative bit offset/order for downstream tail capture.
    ///
    /// Preserves bit-order continuity across non-byte-aligned boundaries (`!pos.is_multiple_of(8)`)
    /// so that neither the suspended term nor the trailing sub-writer corrupts partial-byte bit
    /// accumulation when spliced later.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Bit-order boundary rule**: `BitOrder` can change only on byte boundaries (`pos % 8 == 0`);
    ///   otherwise `susp_bit_order` inherits `self.writer.bit_order()` and `tail_init_bo` inherits
    ///   `ovc_term_bo` so partial-byte writes stay bit-order consistent.
    /// - **Non-represented terms**: terms with `EffectFlags::HAS_INPUT_VALUE_CALC` or `!term_has_representation`
    ///   do not emit a trailing postfix separator and do not advance the separated element count
    ///   unless `write_only_postfix` is set.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Active sequence unparse context (provides `sep_pos` for postfix checks).
    /// * `origin` - Checkpoint and term identity captured at the point of suspension.
    /// * `reserve_leading_omitted` - `true` when remaining omitted implicit slots still follow a
    ///   suspended leading prefix/infix separator, requiring `advance_count` to be considered.
    ///
    /// # Returns
    ///
    /// A tuple `(prepared, m_idx, pre_sep_cp, write_leading_prefix_infix, write_only_postfix, reserved_flag)`
    /// containing the prepared tail-capture state and extracted origin flags.
    ///
    /// # Errors
    ///
    /// Propagates any writer rollback failure or `current_ovc_base_path()` construction error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence Separators)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn prepare_tail_capture(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        origin: TailCaptureOrigin,
        reserve_leading_omitted: bool,
    ) -> DFDLResult<(
        PreparedTailCapture,
        usize,
        Option<dfdl_core::io::traits::Checkpoint>,
        bool,
        bool,
        bool,
    )> {
        let TailCaptureOrigin {
            m_idx,
            member_id,
            writer_cp,
            pre_sep_cp,
            write_leading_prefix_infix,
            write_only_postfix,
            occurs_index,
            child_elem,
            parent_child_cursor,
            leading_postfix_has_subsequent,
        } = origin;
        // Rewind the main writer to the exact bit position before the suspended item began.
        self.writer.rollback(writer_cp)?;
        let start_pos = writer_cp.bit_position.0;
        let m_term = self.schema.semantic_term(member_id);
        // Fall back to the active writer's bit order when no semantic term framing is available.
        let ovc_term_bo = m_term.map_or(self.writer.bit_order(), |t| t.framing.bit_order);
        // Bit order can only change on a byte boundary (DFDL §11.3); mid-byte suspensions must
        // keep the active writer's bit order until the byte completes.
        let susp_bit_order = if !start_pos.is_multiple_of(8) {
            self.writer.bit_order()
        } else {
            ovc_term_bo
        };
        // Build the suspended origin descriptor carrying path, namespace, array index,
        // bit/byte-order framing, and optional infoset element/cursor required to re-evaluate
        // this term later in an isolated sub-engine.
        let suspended = suspensions::SuspendedOvc {
            term_id: member_id,
            base_path: self.current_ovc_base_path()?,
            namespaces: self.current_namespaces.to_vec(),
            occurs_index,
            // Fall back to enclosing sequence's `occursIndex` when the suspended term is a scalar.
            context_occurs_index: occurs_index.unwrap_or(self.current_occurs_index),
            in_array_context: self.in_array_context || occurs_index.is_some(),
            bit_order: susp_bit_order,
            // Byte order is a per-term framing property independent of mid-byte bit alignment.
            byte_order: m_term.map_or(self.writer.byte_order(), |t| t.framing.byte_order),
            start_bit_pos: start_pos,
            child_elem,
            parent_child_cursor,
        };
        // Separator-only suspensions reserve 0 speculative bits because separator length may be
        // dynamic or suppressed; element/group terms use their static fixed bit width if known.
        let assumed_ovc_bits = if write_leading_prefix_infix || write_only_postfix {
            0
        } else {
            Self::fixed_term_bit_width(self.schema, member_id).unwrap_or(0)
        };
        // Advance the speculative tail start bit by the assumed width (overflow-safe).
        let tail_base_bit = start_pos.saturating_add(assumed_ovc_bits);
        // Similarly, if the speculative tail begins mid-byte, inherit the term's bit order so the
        // sub-writer shares the same partial byte; otherwise restore the sequence writer's order.
        let tail_init_bo = if !tail_base_bit.is_multiple_of(8) {
            ovc_term_bo
        } else {
            self.writer.bit_order()
        };
        // Terms with `dfdl:inputValueCalc` or zero physical representation do not count toward
        // separated element counts unless a trailing postfix separator alone suspended.
        let term_is_non_repr = self.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(member_id)
        });
        // Pre-separator total count is initialized to 0 as a placeholder here and populated by
        // the caller from `*total_element_count` before advancing the count for this term.
        let pre_sep_total_count = 0; // filled by caller from `*total_element_count`
                                     // Count this member toward separated-element totals unless it is a non-represented term
                                     // or an unreserved leading separator suspension that will re-emit the member in the tail.
        let advance_count = (!write_leading_prefix_infix || reserve_leading_omitted)
            && (!term_is_non_repr || write_only_postfix);
        // Postfix sequences defer emitting the suspended member's trailing separator into the
        // tail sub-writer unless the suspension occurred solely on a separator itself.
        let write_leading_postfix = !write_leading_prefix_infix
            && !write_only_postfix
            && !term_is_non_repr
            && eval_ctx.sep_pos == SeparatorPosition::Postfix;
        // Silence unused-variable lint while keeping the placeholder visible at its call sites.
        let _ = pre_sep_total_count;
        // Return prepared descriptor plus unpacked origin flags for caller-specific count updates.
        // The final tuple element preserves `leading_postfix_has_subsequent` only when this member
        // advances the separated-element count.
        Ok((
            PreparedTailCapture {
                suspended,
                assumed_ovc_bits,
                tail_base_bit,
                tail_init_bo,
                pre_sep_total_count: 0,
                write_leading_postfix,
            },
            m_idx,
            pre_sep_cp,
            write_leading_prefix_infix,
            write_only_postfix,
            leading_postfix_has_subsequent && advance_count || !advance_count && false,
        ))
    }

    /// Captures the remaining unordered sequence output after a suspended forward-referencing element.
    ///
    /// Rolls back the main writer to `origin.writer_cp`, spins up an isolated `UnparserEngine`
    /// backed by a `BitWriter<VecByteSink>` positioned at `tail_base_bit`, optionally writes a
    /// leading postfix separator (deferring if a dynamic separator itself suspends), emits any
    /// remaining synthesized occurrences and unordered sequence members, merges updated runtime
    /// state back into `self`, and prepends the root `DeferredSegment` to `out_segs`.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Dynamic postfix separator deferral**: if `prep.write_leading_postfix` is `true` and
    ///   emitting a dynamic separator raises a suspendable OVC error, the sub-engine rolls back
    ///   the separator and sets `assumed_ovc_bits = usize::MAX` so `resolve_suspensions` always
    ///   enters fixed-point replay once forward dependencies resolve.
    /// - **Splice ordering**: the root `DeferredSegment` is inserted at index `0` before any
    ///   nested `DeferredSegment`s captured by `tail_segs` so `out_segs` stays in document order.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Active sequence unparse parameters (`dfdl:sequenceKind="unordered"`).
    /// * `origin` - Suspension origin metadata and writer checkpoint.
    /// * `cont` - Remaining unordered occurrence counts, synthesized slice, and loop indices.
    /// * `total_element_count` - Running separated element counter updated for the tail.
    /// * `out_segs` - Destination vector receiving the root `DeferredSegment` followed by any
    ///   nested `DeferredSegment`s discovered while capturing the tail.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the tail has been captured and appended to `out_segs`.
    ///
    /// # Errors
    ///
    /// Returns any non-suspendable unparse error encountered while capturing the remaining members,
    /// or writer flush/rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn suspend_unordered_tail(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        origin: TailCaptureOrigin,
        cont: UnorderedTailContinuation<'_>,
        total_element_count: &mut usize,
        out_segs: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let UnorderedTailContinuation {
            counts,
            remaining_synth,
            unordered_missing_m_idx,
            run_child_loop,
            start_missing_m_idx,
        } = cont;
        // Snapshot the element count before counting the suspended term itself so separator
        // suppression replay can roll back to pre-separator state if the term yields 0 bits.
        let pre_sep_total_count = *total_element_count;
        let leading_postfix_has_subsequent = origin.leading_postfix_has_subsequent;
        let member_id = origin.member_id;
        // Identify terms with `dfdl:inputValueCalc` or zero representation so they do not
        // increment the separated-element counter.
        let term_is_non_repr = self.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(member_id)
        });
        let (mut prep, m_idx, pre_sep_cp, write_leading_prefix_infix, write_only_postfix, _) =
            self.prepare_tail_capture(eval_ctx, origin, false)?;
        prep.pre_sep_total_count = pre_sep_total_count;
        // Advance the running element count for the suspended term unless only a leading
        // prefix/infix separator suspended or the term has no physical representation.
        if !write_leading_prefix_infix && (!term_is_non_repr || write_only_postfix) {
            *total_element_count = total_element_count.saturating_add(1);
        }
        // Snapshot diagnostic lengths and engine state at tail entry for replay restoration.
        let pre_tail_val_err_len = self.diagnostics.errors.len();
        let pre_tail_warn_len = self.diagnostics.warnings.len();
        let tail_start_cursor = self.child_cursor;
        let tail_start_total_count = *total_element_count;
        // Clone without undo log so speculative replay starts from a clean variable checkpoint.
        let tail_start_vmap = self
            .active_variable_map
            .as_ref()
            .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
        let tail_start_unparsed_start_bits = self.unparsed_start_bits.clone();
        let tail_start_ovc_values = self.ovc_values.clone_map();
        // Preserve both a snapshot of `counts` for replay and a mutable working copy for the tail.
        let unordered_tail_counts = Some(counts.to_vec());
        let mut tail_counts = counts.to_vec();
        // Seed the detached tail writer at `(prep.tail_base_bit, prep.tail_init_bo)` so relative
        // alignment and bit-length queries in the tail match the speculative stream layout.
        let mut tail_writer = BitWriter::with_bit_offset(
            VecByteSink::new(),
            prep.tail_init_bo,
            self.writer.byte_order(),
            prep.tail_base_bit,
        );
        let sub_base = self.current_ovc_base_path()?;
        let local_ns = self.current_namespaces.to_vec();
        let mut tail_segs = Vec::new();
        let tail_res = {
            // Execute the tail in a dedicated sub-engine sharing schema/registries and taking
            // ownership of mutable maps so updates flow sequentially through the tail.
            let mut sub = UnparserEngine::new(self.schema, &mut tail_writer);
            // Copy immutable schema/infoset/path context and enclosing array `occursIndex` state.
            sub.doc = self.doc;
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.current_occurs_index = eval_ctx.seq_occurs_index;
            sub.in_array_context = eval_ctx.seq_in_array_context;
            // Move variable, OVC, and delimiter state into `sub` to avoid unnecessary clones;
            // everything is moved back into `self` immediately after the closure finishes.
            // `unparsed_start_bits` is cloned instead of moved so parent start-bit entries remain
            // intact while tail additions are merged back below.
            sub.active_variable_map = self.active_variable_map.take();
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            // If a leading prefix/infix separator suspended, `sub` must not emit a duplicate
            // separator before the member that follows it.
            sub.skip_next_leading_sep = write_leading_prefix_infix;
            // Propagate infoset cursor, validation mode, sequence nesting depth, and registries.
            // `current_term_id` identifies the enclosing unordered sequence for diagnostics/scopes.
            sub.child_cursor = self.child_cursor;
            sub.validation_mode = self.validation_mode;
            sub.sequence_depth = self.sequence_depth;
            sub.current_term_id = Some(eval_ctx.term.id);
            sub.function_registry = self.function_registry;
            sub.layer_registry = self.layer_registry;
            sub.limits = self.limits;
            sub.suspension_replay_budget = self.suspension_replay_budget;
            sub.current_nesting_depth = self.current_nesting_depth;
            sub.start_bit_base_offset = self.start_bit_base_offset;
            // Transfer content-length cache ownership into `sub` so inner `contentLength` queries
            // hit warm entries and new entries flow back to `self`.
            *sub.content_length_cache.borrow_mut() =
                core::mem::take(&mut *self.content_length_cache.borrow_mut());
            // Only dynamic separators can legally suspend on forward references during tail capture.
            let sep_is_dyn = matches!(
                eval_ctx.term.framing.separator,
                dfdl_sir::semantic::DelimiterKind::Dynamic
            );
            let mut skipped_leading_postfix = false;
            let r = (|| -> DFDLResult<()> {
                // Emit the suspended member's trailing postfix separator at the start of the tail.
                if prep.write_leading_postfix {
                    if let Some(sep) = eval_ctx.sep_opt {
                        // Checkpoint before attempting the postfix separator so a dynamic
                        // separator failure rolls back cleanly without corrupting `tail_writer`.
                        let p_cp = sub.checkpoint_for_suspension();
                        if let Err(err) = sub.write_sequence_separator(eval_ctx, sep) {
                            // If a dynamic postfix separator itself forward-references an unresolved
                            // value, roll it back and mark `assumed_ovc_bits = usize::MAX` below so
                            // `resolve_suspensions` forces a replay once dependencies are ready.
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                sub.rollback_for_suspension(&p_cp, true)?;
                                skipped_leading_postfix = true;
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }
                // Resume any partially-emitted missing/synthesized occurrences before continuing
                // with the rest of the unordered sequence members.
                let mut is_tail_suspended = false;
                if let Some(ref rem) = remaining_synth {
                    // Use the captured missing-member index when suspending inside synthesis, or
                    // fall back to `m_idx` if `remaining_synth` was anchored on a child member.
                    let susp_m_idx = unordered_missing_m_idx.unwrap_or(m_idx);
                    is_tail_suspended = sub.emit_missing_element_occurrences(
                        eval_ctx,
                        MissingOccurrenceRequest {
                            member_id: rem.member_id,
                            elem_name: &rem.elem_name,
                            start_occ: rem.next_occ,
                            end_occ: rem.end_occ,
                            is_array: rem.is_array,
                            is_hidden: rem.is_hidden,
                            synth_state_opt: rem.synth_state_opt.clone(),
                        },
                        total_element_count,
                        Some(MissingSynthSuspCtx::Unordered {
                            eval_args: eval_ctx,
                            m_idx: susp_m_idx,
                            counts: &mut tail_counts,
                            out_segs: &mut tail_segs,
                        }),
                    )?;
                }
                // Only continue the remaining unordered loop if the synthesized tail itself did
                // not already suspend (in which case it captured the rest recursively).
                // `run_child_loop` and `start_missing_m_idx` resume the exact phase (child pass vs
                // missing-element synthesis pass) active when the suspension occurred.
                if !is_tail_suspended {
                    sub.unparse_unordered_sequence_members_with_counts(
                        eval_ctx,
                        &mut tail_counts,
                        total_element_count,
                        &mut tail_segs,
                        run_child_loop,
                        start_missing_m_idx,
                    )?;
                }
                Ok(())
            })();
            // Propagate updated variable/OVC/delimiter/start-bit/diagnostic state back to `self`
            // so earlier suspended segments can see values produced by the tail.
            self.active_variable_map = sub.active_variable_map;
            self.ovc_values = sub.ovc_values;
            // Insert each newly recorded start bit rather than overwriting earlier parent entries,
            // preserving any pre-existing ancestor start bits in `self.unparsed_start_bits`.
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            self.suspension_replay_budget = sub.suspension_replay_budget;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
            // Append speculative tail diagnostics; `resolve_suspensions` truncates on replay.
            self.diagnostics.errors.extend(sub.diagnostics.errors);
            self.diagnostics.warnings.extend(sub.diagnostics.warnings);
            (r, skipped_leading_postfix)
        };
        // Propagate any fatal error from the tail before inspecting `tail_writer` output.
        tail_res.0?;
        // Sentinel `usize::MAX` forces a full replay pass because the omitted leading postfix
        // separator could not match any actual `ovc_bits`.
        let eff_assumed_bits = if tail_res.1 {
            usize::MAX
        } else {
            prep.assumed_ovc_bits
        };
        // Compute exact bit count written after `prep.tail_base_bit` and flush only if non-empty.
        let trailing_bits = tail_writer.position().0.saturating_sub(prep.tail_base_bit);
        let trailing_bit_order = tail_writer.bit_order();
        if trailing_bits > 0 {
            tail_writer.flush()?;
        }
        // Insert the root segment at index 0 so `out_segs` stays in document/splice order ahead
        // of any downstream `DeferredSegment`s appended into `tail_segs`.
        tail_segs.insert(
            0,
            suspensions::DeferredSegment {
                suspended: prep.suspended,
                // Flushed byte sink containing tail bits starting at `prep.tail_base_bit % 8`.
                trailing_bytes: tail_writer.into_sink().into_vec(),
                trailing_bits,
                trailing_start_pad: prep.tail_base_bit % 8,
                trailing_init_bit_order: prep.tail_init_bo,
                trailing_bit_order,
                assumed_ovc_bits: eff_assumed_bits,
                // Continuation cursor and separator state for unordered replay.
                next_m_idx: m_idx,
                tail_start_cursor,
                tail_start_total_count,
                pre_sep_cp,
                pre_sep_total_count: prep.pre_sep_total_count,
                write_leading_prefix_infix,
                write_leading_postfix: prep.write_leading_postfix,
                write_only_postfix,
                leading_postfix_has_subsequent,
                // Unordered continuations do not use ordered member-children or omitted-slot slices.
                remaining_member_children: None,
                remaining_synth,
                remaining_omitted_slots: None,
                // Entry snapshots for resetting state if `resolve_suspensions` replays this tail.
                tail_start_vmap,
                tail_start_unparsed_start_bits,
                tail_start_ovc_values,
                unordered_tail_counts,
                unordered_missing_m_idx,
                // Diagnostic watermarks to truncate speculative errors/warnings on replay.
                pre_tail_val_err_len,
                pre_tail_warn_len,
            },
        );
        // Append the ordered chain of segments (root + any recursive tail segments) to caller.
        out_segs.extend(tail_segs);
        Ok(())
    }

    /// Captures the remaining ordered sequence tail after a suspended forward-referencing OVC element.
    ///
    /// Prepares the origin checkpoint, advances `total_element_count` and `next_m_idx` according to
    /// whether only a leading prefix/infix separator suspended or remaining slices exist within the
    /// current member, captures the serialized tail bytes via `capture_sequence_tail`, and inserts
    /// the resulting `DeferredSegment` at index `0` of `out_segments` (before any nested segments).
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Member index advancement**: when only a leading prefix/infix separator suspended with
    ///   no intra-member slices remaining (`remaining_member_children`, `remaining_synth`, and
    ///   `remaining_omitted_slots` all `None`), `next_m_idx` stays at `m_idx` so `capture_sequence_tail`
    ///   still emits that member (with `skip_next_leading_sep = true`).
    /// - **Reserved omitted slots**: when `remaining_omitted_slots` is `Some`, the current member
    ///   count is reserved and `skip_next_leading_sep` remains `false`.
    /// - **Dynamic postfix sentinel**: if the deferred leading postfix separator itself suspends
    ///   while capturing the tail, `assumed_ovc_bits` is recorded as `usize::MAX` so
    ///   `resolve_suspensions` forces fixed-point replay.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Active ordered sequence unparse context.
    /// * `origin` - Suspension origin checkpoint and member framing flags.
    /// * `cont` - Remaining children, synthesized occurrences, or omitted implicit slots for the
    ///   suspended member.
    /// * `total_element_count` - Running separated element counter updated as tail members emit.
    /// * `out_segments` - Segment accumulator receiving this segment and any downstream segments.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the ordered tail has been captured without fatal errors.
    ///
    /// # Errors
    ///
    /// Propagates rollback, path-construction, or tail unparsing errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered Sequences)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn suspend_ovc_and_capture_tail(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        origin: TailCaptureOrigin,
        cont: OrderedTailContinuation,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Preserve pre-separator element count in case `seg0` resolves to 0 bits and suppresses.
        let pre_sep_total_count = *total_element_count;
        let leading_postfix_has_subsequent = origin.leading_postfix_has_subsequent;
        let member_id = origin.member_id;
        // When `remaining_omitted_slots` is present, a dynamic leading separator suspended before
        // omitted implicit slots, so the current member count still needs reservation and the
        // tail must emit the omitted slots directly without skipping their leading separator.
        let reserve_omitted = cont.remaining_omitted_slots.is_some();
        // Terms with `dfdl:inputValueCalc` or zero representation do not advance element count.
        let term_is_non_repr = self.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(member_id)
        });
        let (prep, m_idx, pre_sep_cp, write_leading_prefix_infix, write_only_postfix, _) =
            self.prepare_tail_capture(eval_ctx, origin, reserve_omitted)?;
        // Advance `total_element_count` only when the suspended item counts as a separated item:
        // either it is the member itself (not just its leading separator) or it reserves omitted
        // implicit slots, and it has physical representation (or is a postfix separator-only spot).
        if (!write_leading_prefix_infix || reserve_omitted)
            && (!term_is_non_repr || write_only_postfix)
        {
            *total_element_count = total_element_count.saturating_add(1);
        }
        // Snapshot tail-entry engine state so `resolve_suspensions` can restore exact pre-tail
        // conditions on replay.
        let tail_start_cursor = self.child_cursor;
        let tail_start_total_count = *total_element_count;
        // Strip the undo log when snapshotting so replay starts with a clean variable history.
        let tail_start_vmap = self
            .active_variable_map
            .as_ref()
            .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
        let tail_start_unparsed_start_bits = self.unparsed_start_bits.clone();
        let tail_start_ovc_values = self.ovc_values.clone_map();
        // If only a leading prefix/infix separator suspended with no intra-member slices left,
        // `capture_sequence_tail` must resume at the *same* `m_idx` (skipping its separator)
        // rather than advancing to `m_idx + 1`.
        let next_m_idx = if write_leading_prefix_infix
            && cont.remaining_member_children.is_none()
            && cont.remaining_synth.is_none()
            && cont.remaining_omitted_slots.is_none()
        {
            m_idx
        } else {
            m_idx.saturating_add(1)
        };
        // Record diagnostic vector lengths prior to tail execution for replay truncation.
        let pre_tail_val_err_len = self.diagnostics.errors.len();
        let pre_tail_warn_len = self.diagnostics.warnings.len();
        // Clone continuation for `capture_sequence_tail` while retaining the original for
        // `DeferredSegment` storage below.
        let tail_cont_clone = OrderedTailContinuation {
            remaining_member_children: cont.remaining_member_children,
            remaining_synth: cont.remaining_synth.clone(),
            remaining_omitted_slots: cont.remaining_omitted_slots,
        };
        // Capture serialized bytes and nested suspensions for all remaining ordered tail terms.
        let (trailing_bytes, trailing_bits, trailing_bit_order, skipped_leading_postfix) = self
            .capture_sequence_tail(
                eval_ctx,
                SequenceTailCaptureSpec {
                    next_m_idx,
                    cont: tail_cont_clone,
                    total_element_count,
                    out_segments,
                    write_leading_postfix: prep.write_leading_postfix,
                    // Skip the member's own leading separator only when the separator itself
                    // suspended and is not guarding reserved omitted implicit slots.
                    skip_next_leading_sep: write_leading_prefix_infix && !reserve_omitted,
                    tail_base_bit: prep.tail_base_bit,
                    tail_init_bo: prep.tail_init_bo,
                },
            )?;
        // Force replay (`usize::MAX`) if a dynamic leading postfix separator had to be skipped,
        // guaranteeing Phase 2 detects a mismatch against the actual resolved width.
        let eff_assumed_bits = if skipped_leading_postfix {
            usize::MAX
        } else {
            prep.assumed_ovc_bits
        };
        // Prepend this segment ahead of any nested segments appended by `capture_sequence_tail`
        // so `out_segments` preserves document-order splice sequence `[seg0, seg1, ...]`.
        out_segments.insert(
            0,
            suspensions::DeferredSegment {
                suspended: prep.suspended,
                // Flushed tail bytes and exact bit count beyond `prep.tail_base_bit`.
                trailing_bytes,
                trailing_bits,
                trailing_start_pad: prep.tail_base_bit % 8,
                trailing_init_bit_order: prep.tail_init_bo,
                trailing_bit_order,
                assumed_ovc_bits: eff_assumed_bits,
                // Ordered member resume index and tail-entry cursor/count watermarks.
                next_m_idx,
                tail_start_cursor,
                tail_start_total_count,
                // Pre-separator checkpoint/count used if zero-bit suppression rolls back the sep.
                pre_sep_cp,
                pre_sep_total_count,
                write_leading_prefix_infix,
                write_leading_postfix: prep.write_leading_postfix,
                write_only_postfix,
                leading_postfix_has_subsequent,
                // Ordered intra-member slices preserved for `replay_tail_continuation`.
                remaining_member_children: cont.remaining_member_children,
                remaining_synth: cont.remaining_synth,
                remaining_omitted_slots: cont.remaining_omitted_slots,
                // Pre-tail snapshots for deterministic rollback during fixed-point replay.
                tail_start_vmap,
                tail_start_unparsed_start_bits,
                tail_start_ovc_values,
                // Ordered sequences have no per-member unordered occurrence count vector.
                unordered_tail_counts: None,
                unordered_missing_m_idx: None,
                // Diagnostic lengths recorded prior to tail capture to avoid duplicates on replay.
                pre_tail_val_err_len,
                pre_tail_warn_len,
            },
        );
        Ok(())
    }

    /// Captures the serialized bit stream and nested suspensions for the ordered sequence tail
    /// following a suspension point.
    ///
    /// Runs a child `UnparserEngine` against a temporary `BitWriter<VecByteSink>` initialized at
    /// `(spec.tail_base_bit, spec.tail_init_bo)`, writes any leading postfix separator, drains the
    /// active intra-member continuation (`remaining_omitted_slots`, `remaining_synth`, or
    /// `remaining_member_children`), and then unparses remaining members from `spec.next_m_idx`.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Continuation tier exclusivity**: `cont` resumes at most one active tier
    ///   (`remaining_omitted_slots`, then `remaining_synth`, then `remaining_member_children`),
    ///   indexed against member `next_m_idx.saturating_sub(1)`.
    /// - **Post-synthesis omitted slots**: when `remaining_synth` finishes without suspending,
    ///   `emit_omitted_implicit_slots` immediately runs for `rem_s.member_id` starting at
    ///   `rem_s.end_occ` before moving on to `next_m_idx`.
    /// - **Nested suspension short-circuit**: `unparse_sequence_members` is invoked only when
    ///   `!is_tail_susp && tail_segs.is_empty()` because any inner suspension already captured the
    ///   remainder of the sequence recursively.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Enclosing ordered sequence context.
    /// * `spec` - Tail continuation slices, bit offset/order seed, separator flags, and
    ///   accumulators (`total_element_count`, `out_segments`).
    ///
    /// # Returns
    ///
    /// `(bytes, total_bits, trailing_bit_order, skipped_leading_postfix)` where `total_bits` is
    /// the bit length written beyond `spec.tail_base_bit` and `skipped_leading_postfix` signals
    /// that a dynamic leading postfix separator suspended and was rolled back.
    ///
    /// # Errors
    ///
    /// Propagates any fatal unparse error or writer flush failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Omitted/Defaulted Elements)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence Separators)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn capture_sequence_tail(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        spec: SequenceTailCaptureSpec<'_, '_>,
    ) -> DFDLResult<(Vec<u8>, usize, dfdl_core::io::traits::BitOrder, bool)> {
        let SequenceUnparseArgs {
            term,
            seq: _,
            parent_elem: _,
            sep_opt,
            sep_pos: _,
            seq_occurs_index,
            seq_in_array_context,
            sep_is_evaluated: _,
        } = *ctx;
        let SequenceTailCaptureSpec {
            next_m_idx,
            cont,
            total_element_count,
            out_segments,
            write_leading_postfix,
            skip_next_leading_sep,
            tail_base_bit,
            tail_init_bo,
        } = spec;
        // Seed the detached ordered tail writer at `(tail_base_bit, tail_init_bo)` so padding
        // and mid-byte bit ordering match the speculative stream layout.
        let mut tail_writer = BitWriter::with_bit_offset(
            VecByteSink::new(),
            tail_init_bo,
            self.writer.byte_order(),
            tail_base_bit,
        );
        let sub_base = self.current_ovc_base_path()?;
        let local_ns = self.current_namespaces.to_vec();
        let mut tail_segs = Vec::new();
        let tail_res = {
            // Isolate tail execution in a sub-engine while transferring mutable runtime maps so
            // downstream writes become visible to earlier suspended elements.
            let mut sub = UnparserEngine::new(self.schema, &mut tail_writer);
            sub.doc = self.doc;
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.current_occurs_index = seq_occurs_index;
            sub.in_array_context = seq_in_array_context;
            // Move active maps into `sub` and restore them below to avoid deep clones;
            // `unparsed_start_bits` is cloned so parent start bits survive while new tail entries
            // are merged back after execution.
            sub.active_variable_map = self.active_variable_map.take();
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            // Suppress duplicate leading separator if the member itself re-runs from `next_m_idx`.
            sub.skip_next_leading_sep = skip_next_leading_sep;
            // Propagate infoset cursor, validation/nesting state, and extension registries.
            sub.child_cursor = self.child_cursor;
            sub.validation_mode = self.validation_mode;
            sub.sequence_depth = self.sequence_depth;
            sub.current_term_id = Some(term.id);
            sub.function_registry = self.function_registry;
            sub.layer_registry = self.layer_registry;
            sub.limits = self.limits;
            sub.suspension_replay_budget = self.suspension_replay_budget;
            sub.current_nesting_depth = self.current_nesting_depth;
            sub.start_bit_base_offset = self.start_bit_base_offset;
            // Transfer content-length cache ownership into `sub` and return it after capture.
            *sub.content_length_cache.borrow_mut() =
                core::mem::take(&mut *self.content_length_cache.borrow_mut());

            // Only dynamic separators can legitimately suspend on unresolved forward references.
            let sep_is_dyn = matches!(
                term.framing.separator,
                dfdl_sir::semantic::DelimiterKind::Dynamic
            );
            let mut skipped_leading_postfix = false;
            let run_res = (|| -> DFDLResult<()> {
                if write_leading_postfix {
                    if let Some(sep) = sep_opt {
                        // Checkpoint before emitting the deferred postfix separator so dynamic
                        // suspension can roll back cleanly.
                        let p_cp = sub.checkpoint_for_suspension();
                        if let Err(err) = sub.write_sequence_separator(ctx, sep) {
                            // Dynamic postfix separators with unresolved forward references are
                            // deferred until replay rather than failing tail capture.
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                sub.rollback_for_suspension(&p_cp, true)?;
                                skipped_leading_postfix = true;
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }
                let mut is_tail_susp = false;
                // Resume at most one intra-member continuation tier before proceeding to `next_m_idx`.
                if let Some((om_mid, om_present, om_has_sub)) = cont.remaining_omitted_slots {
                    // Drain omitted implicit slots remaining after a suspended dynamic separator.
                    let _ = sub.emit_omitted_implicit_slots(
                        ctx,
                        om_mid,
                        om_present,
                        om_has_sub,
                        total_element_count,
                        Some((
                            next_m_idx.saturating_sub(1),
                            &mut tail_segs,
                            &mut is_tail_susp,
                        )),
                    )?;
                } else if let Some(rem_s) = cont.remaining_synth {
                    // Resume synthesized missing occurrences for the partially-processed member.
                    is_tail_susp = sub.emit_missing_element_occurrences(
                        ctx,
                        MissingOccurrenceRequest {
                            member_id: rem_s.member_id,
                            elem_name: &rem_s.elem_name,
                            start_occ: rem_s.next_occ,
                            end_occ: rem_s.end_occ,
                            is_array: rem_s.is_array,
                            is_hidden: rem_s.is_hidden,
                            synth_state_opt: rem_s.synth_state_opt,
                        },
                        total_element_count,
                        Some(MissingSynthSuspCtx::Ordered {
                            eval_args: ctx,
                            m_idx: next_m_idx.saturating_sub(1),
                            has_subsequent_output: rem_s.has_subsequent_output,
                            out_segs: &mut tail_segs,
                        }),
                    )?;
                    // After completing remaining synthesized occurrences without suspending again,
                    // emit any trailing implicit omitted slots belonging to the same member.
                    if !is_tail_susp {
                        let _ = sub.emit_omitted_implicit_slots(
                            ctx,
                            rem_s.member_id,
                            rem_s.end_occ,
                            rem_s.has_subsequent_output,
                            total_element_count,
                            Some((
                                next_m_idx.saturating_sub(1),
                                &mut tail_segs,
                                &mut is_tail_susp,
                            )),
                        )?;
                    }
                } else if let Some(rem) = cont.remaining_member_children {
                    // Resume remaining infoset-present occurrences of the current array member.
                    sub.unparse_sequence_member_children(
                        ctx,
                        rem,
                        next_m_idx.saturating_sub(1),
                        total_element_count,
                        &mut tail_segs,
                    )?;
                }
                // Continue with subsequent sequence members only if no intra-member step suspended.
                if !is_tail_susp && tail_segs.is_empty() {
                    sub.unparse_sequence_members(
                        ctx,
                        next_m_idx,
                        total_element_count,
                        &mut tail_segs,
                    )?;
                }
                Ok(())
            })();

            // Restore updated runtime maps, cursor, caches, and diagnostics back into `self`.
            self.active_variable_map = sub.active_variable_map;
            self.ovc_values = sub.ovc_values;
            // Merge new start-bit records without discarding enclosing-scope entries.
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            self.suspension_replay_budget = sub.suspension_replay_budget;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
            // Append speculative tail diagnostics; `resolve_suspensions` trims on fixed-point replay.
            self.diagnostics.errors.extend(sub.diagnostics.errors);
            self.diagnostics.warnings.extend(sub.diagnostics.warnings);
            (run_res, skipped_leading_postfix)
        };
        // Propagate any fatal error from the tail before extracting `tail_writer` bytes.
        tail_res.0?;
        // Forward any nested suspension segments discovered while unparsing the tail.
        out_segments.extend(tail_segs);
        // Compute exact net bits written past `tail_base_bit` and capture ending bit order.
        let total_bits = tail_writer.position().0.saturating_sub(tail_base_bit);
        let trailing_bit_order = tail_writer.bit_order();
        // Flush partial trailing bits only when the tail actually produced output.
        if total_bits > 0 {
            tail_writer.flush()?;
        }
        Ok((
            tail_writer.into_sink().into_vec(),
            total_bits,
            trailing_bit_order,
            tail_res.1,
        ))
    }

    /// Records variable state mutations performed by `seg0` during resolution so downstream
    /// replays preserve `Set`, `Undefined -> !Undefined`, and `Defined -> Read`/`ReadDefault` transitions.
    ///
    /// Scans every variable slot in `post_vm` against the pre-evaluation `VariableState` snapshot
    /// captured immediately before `seg0` ran, emitting a `ResolvedVarUpdate` for each transition
    /// that must be replayed onto `tail_start_vmap` before re-running the tail.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - Slots already in `Set` before `seg0` ran (`*prev_state == VariableState::Set`) are not
    ///   re-recorded unless they transitioned out of `Undefined` or `Defined`.
    /// - `Undefined -> !Undefined` captures both `newVariableInstance` defaults and first writes.
    /// - `Defined -> Read | ReadDefault` preserves single-assignment consumption so the tail sees
    ///   the post-read state rather than re-reading a `Defined` slot.
    ///
    /// # Arguments
    ///
    /// * `pre_states` - Slot-indexed `VariableState` snapshot recorded right before `seg0` ran.
    /// * `post_vm` - Active `VariableMap` immediately after `seg0` finished evaluating.
    /// * `out` - Output vector receiving each `ResolvedVarUpdate` delta.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:setVariable`)
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (Variable State Transitions)
    fn collect_seg0_var_updates(
        pre_states: &[dfdl_core::expr::variables::VariableState],
        post_vm: &dfdl_core::expr::variables::VariableMap,
        out: &mut Vec<suspensions::ResolvedVarUpdate>,
    ) {
        use dfdl_core::expr::variables::VariableState;
        for (v_i, v) in post_vm.variables.iter().enumerate() {
            // Only compare slots that existed in `pre_states` (slot counts match within a schema).
            if let Some(prev_state) = pre_states.get(v_i) {
                let post_state = v.state.get();
                // Capture writes (`-> Set`), first definitions (`Undefined -> !Undefined`), and
                // read consumption (`Defined -> Read | ReadDefault`) so the tail sees the exact
                // post-`seg0` variable state rather than stale speculative tail state.
                let updated = (post_state == VariableState::Set
                    && *prev_state != VariableState::Set)
                    || (*prev_state == VariableState::Undefined
                        && post_state != VariableState::Undefined)
                    || (*prev_state == VariableState::Defined
                        && matches!(post_state, VariableState::Read | VariableState::ReadDefault));
                // Record the updated QName, value, and state so `apply_seg0_var_updates` can
                // replay them deterministically onto `tail_start_vmap`.
                if updated {
                    out.push(suspensions::ResolvedVarUpdate {
                        qname: v.name.clone(),
                        value: v.current_value.clone(),
                        state: post_state,
                    });
                }
            }
        }
    }

    /// Applies captured `seg0` variable mutations onto `active_variable_map` before replaying a tail.
    ///
    /// Updates both the variable slot's `current_value`/`state` and the top entry of its
    /// `instance_stack` (when present) so scoped `dfdl:newVariableInstance` frames stay coherent
    /// with the replayed `seg0` mutation.
    ///
    /// # Arguments
    ///
    /// * `vm` - Mutable `VariableMap` restored from `seg0.tail_start_vmap`.
    /// * `updates` - Slice of `ResolvedVarUpdate` entries recorded when `seg0` resolved.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - Unknown `QName` entries or out-of-bounds variable indices are ignored defensively.
    /// - When `instance_stack` is empty (global variable without an active `newVariableInstance`
    ///   frame), only `var.current_value` and `var.state` are updated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
    fn apply_seg0_var_updates(
        vm: &mut dfdl_core::expr::variables::VariableMap,
        updates: &[suspensions::ResolvedVarUpdate],
    ) {
        for upd in updates {
            // Look up the slot by QName since `ResolvedVarUpdate` is schema-global across
            // sub-engine snapshots.
            if let Some(var_idx) = vm.find_var_index_by_qname(&upd.qname) {
                if let Some(var) = vm.variables.get_mut(var_idx) {
                    var.current_value = upd.value.clone();
                    var.state.set(upd.state);
                    // Mirror the update into the active instance frame so nested scope pops do not
                    // observe a mismatch with `current_value`/`state`.
                    if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                        *top_val = upd.value.clone();
                        top_state.set(upd.state);
                    }
                }
            }
        }
    }

    /// Clones `active_vm` for a suspended segment, restoring any variable that was still
    /// `Defined` in `start_vm` (or explicitly mutated by a prior iteration of this segment)
    /// back to `start_vm`'s value/state so tail reads or writes never leak backward (`P0-12`).
    ///
    /// During initial capture, the tail ran speculatively after the suspended segment and may
    /// have transitioned a `Defined` variable to `Read` or `Set`. Before re-evaluating the
    /// earlier suspended segment, this helper rolls those slots back to `start_vm`'s `Defined`
    /// state and records the overwritten tail values in `TailVarSnapshot` so untouched slots can
    /// be restored afterward by `restore_unupdated_tail_vars`.
    ///
    /// # Arguments
    ///
    /// * `active_vm` - Current `VariableMap` carrying mutations produced by the tail.
    /// * `start_vm` - Optional `tail_start_vmap` snapshot taken immediately after the suspended
    ///   segment was skipped.
    /// * `reset_var_qnames` - Variable `QName`s mutated by an earlier fixed-point iteration of
    ///   this same segment that must also be reset to `start_vm` before re-evaluating it.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - If `active_vm` is `None`, returns `(None, Vec::new())` with zero allocations.
    /// - If `start_vm` is `None`, clones `active_vm` unchanged with an empty rollback list.
    /// - Variables that transitioned `Undefined -> Set` during the tail are deliberately kept
    ///   intact so forward-defined tail values remain visible to `seg0`.
    ///
    /// # Returns
    ///
    /// `(prepared_vmap, tail_mutated_vars)` where `tail_mutated_vars` lists every slot whose
    /// tail-mutated value/state was temporarily replaced by `start_vm`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (Variable Single-Assignment & Scoping)
    fn prepare_suspended_seg_vmap(
        active_vm: Option<&dfdl_core::expr::variables::VariableMap>,
        start_vm: Option<&dfdl_core::expr::variables::VariableMap>,
        reset_var_qnames: &[dfdl_core::types::QName],
    ) -> (
        Option<dfdl_core::expr::variables::VariableMap>,
        Vec<TailVarSnapshot>,
    ) {
        use dfdl_core::expr::variables::VariableState;
        // Fast exit when no variable map is active in the schema/execution context.
        let Some(active) = active_vm else {
            return (None, Vec::new());
        };
        let mut cloned = active.clone();
        let mut tail_mutated_vars = Vec::new();
        // Without a `tail_start_vmap` snapshot, return `cloned` as-is with no rollback slots.
        if let Some(start) = start_vm {
            for (v_i, (v, sv)) in cloned
                .variables
                .iter_mut()
                .zip(start.variables.iter())
                .enumerate()
            {
                let sv_state = sv.state.get();
                let explicit_reset = reset_var_qnames.contains(&v.name);
                // Roll back slots that were still `Defined` before the tail (or written by a
                // prior pass of this segment) while keeping `Undefined -> Set` tail outputs intact.
                if explicit_reset
                    || (sv_state == VariableState::Defined
                        && v.state.get() != VariableState::Defined)
                {
                    // Stash the tail's mutated value/state so `restore_unupdated_tail_vars` can
                    // reinstate it if the suspended segment leaves this slot in `Defined`.
                    tail_mutated_vars.push((v_i, v.current_value.clone(), v.state.get()));
                    v.current_value = sv.current_value.clone();
                    v.state.set(sv_state);
                    // Keep the active `newVariableInstance` frame synchronized with slot state.
                    if let Some((top_val, top_state)) = v.instance_stack.last_mut() {
                        *top_val = sv.current_value.clone();
                        top_state.set(sv_state);
                    }
                }
            }
        }
        (Some(cloned), tail_mutated_vars)
    }

    /// Restores tail variable state cleared by `Self::prepare_suspended_seg_vmap` when the
    /// resolved segment left a variable untouched in `Defined` state (`P0-12`).
    ///
    /// If the suspended segment neither read nor set a variable that had been temporarily reset
    /// to `Defined`, its state remains `Defined` and this helper reinstates the tail's prior
    /// value and state (including `instance_stack` top frame) so later segments still observe it.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - Slots that transitioned to `Read`, `ReadDefault`, or `Set` while the suspended segment
    ///   ran keep the segment's new value/state instead of restoring the tail's prior value.
    /// - Updates both `v.current_value`/`v.state` and the active `instance_stack` top frame.
    ///
    /// # Arguments
    ///
    /// * `vm` - Mutable post-segment `VariableMap` to reconcile.
    /// * `tail_mutated_vars` - Snapshot tuples returned by `prepare_suspended_seg_vmap`.
    fn restore_unupdated_tail_vars(
        vm: &mut dfdl_core::expr::variables::VariableMap,
        tail_mutated_vars: &[TailVarSnapshot],
    ) {
        use dfdl_core::expr::variables::VariableState;
        for &(v_i, ref prev_val, prev_state) in tail_mutated_vars {
            if let Some(v) = vm.variables.get_mut(v_i) {
                // Only reinstate if the suspended segment did not consume or overwrite the slot.
                if v.state.get() == VariableState::Defined {
                    v.current_value = prev_val.clone();
                    v.state.set(prev_state);
                    if let Some((top_val, top_state)) = v.instance_stack.last_mut() {
                        *top_val = prev_val.clone();
                        top_state.set(prev_state);
                    }
                }
            }
        }
    }

    /// Returns `true` if a resolved zero-bit suspended segment requires suppressing its
    /// sequence separator under DFDL §14.2.3 (`P1-41`/`P1-42`).
    ///
    /// Evaluates separator suppression rules once the actual bit length (`ovc_bits`) of a
    /// suspended segment is known:
    /// - Only applies when `ovc_bits == 0`, `seq_args.sep_opt.is_some()`, and the segment is not
    ///   already a `write_only_postfix` separator-only placeholder.
    /// - For element terms, checks `OccursCountKind::Expression`/`Fixed` and `min_occurs` to
    ///   classify required vs optional occurrences, permitting non-nil complex elements under
    ///   `Postfix` + `SeparatorSuppressionPolicy::AnyEmpty` to suppress their trailing separator,
    ///   and requiring `!seg.leading_postfix_has_subsequent` for `TrailingEmpty`/`TrailingEmptyStrict`.
    /// - For model-group terms, suppresses only when the group has physical representation and is
    ///   not an empty statement-carrier sequence (`DFDL 1.0 §14`).
    ///
    /// # Edge Cases & Behavior
    ///
    /// - `SeparatorSuppressionPolicy::Never` always returns `false` even for 0-bit optional terms.
    /// - `SeparatorSuppressionPolicy::TrailingEmpty` and `TrailingEmptyStrict` both require
    ///   `!seg.leading_postfix_has_subsequent` so inner zero-bit occurrences followed by represented
    ///   siblings retain their positional separator.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence configuration including `separator_policy`.
    /// * `seg` - Resolved `DeferredSegment` whose separator eligibility is being tested.
    /// * `ovc_bits` - Actual bit length produced when `seg` resolved.
    /// * `is_postfix` - `true` when testing a postfix separator (`write_leading_postfix`).
    ///
    /// # Returns
    ///
    /// `true` if the separator associated with `seg` must be suppressed; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
    fn should_suppress_seg_separator(
        &self,
        seq_args: &SequenceUnparseArgs<'_>,
        seg: &suspensions::DeferredSegment,
        ovc_bits: usize,
        is_postfix: bool,
    ) -> bool {
        // Non-empty segments, separator-only segments, and unseparated sequences never suppress.
        if seg.write_only_postfix || ovc_bits != 0 || seq_args.sep_opt.is_none() {
            return false;
        }
        // Without a resolved semantic term, conservatively retain the separator.
        let Some(m_term) = self.schema.semantic_term(seg.suspended.term_id) else {
            return false;
        };
        if m_term.is_element() {
            // Occurrence indices are 1-based for `min_occurs` comparison; scalars default to 1.
            let occ_num = seg.suspended.occurs_index.unwrap_or(1);
            // Expression/fixed-count elements and occurrences within `1..=min_occurs` are
            // structurally required and normally retain separators under DFDL §14.2.3.
            let is_required = matches!(
                m_term.occurrence().map(|o| o.occurs_count_kind),
                Some(OccursCountKind::Expression | OccursCountKind::Fixed)
            ) || occ_num <= m_term.min_occurs();
            // A non-nil complex element whose entire content serialized to 0 bits can suppress a
            // postfix separator under `anyEmpty` even when structurally required.
            let allow_req_complex_any_empty = seg
                .suspended
                .child_elem
                .as_ref()
                .is_some_and(|ce| self.is_non_nil_complex_element(ce, seg.suspended.term_id));
            match seq_args.seq.separator_policy {
                // `never`: every occurrence keeps its separator regardless of zero-bit content.
                SeparatorSuppressionPolicy::Never => false,
                // `anyEmpty`: suppress optional zero-bit elements or empty non-nil postfix complexes.
                SeparatorSuppressionPolicy::AnyEmpty => {
                    !is_required || (is_postfix && allow_req_complex_any_empty)
                }
                // `trailingEmpty` / `trailingEmptyStrict`: suppress only when no subsequent
                // non-empty output follows this zero-bit optional occurrence.
                SeparatorSuppressionPolicy::TrailingEmpty
                | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                    !is_required && !seg.leading_postfix_has_subsequent
                }
            }
        } else {
            // Pure statement-carrier sequences have no representation and never emit/suppress seps.
            let can_suppress = self.schema.term_has_representation(seg.suspended.term_id)
                && !term_is_empty_statement_sequence(self.schema, seg.suspended.term_id, 0);
            match seq_args.seq.separator_policy {
                // `never` keeps model-group separators even when the group yields 0 bits.
                SeparatorSuppressionPolicy::Never => false,
                // `anyEmpty` suppresses zero-bit represented model groups unconditionally.
                SeparatorSuppressionPolicy::AnyEmpty => can_suppress,
                // Trailing policies additionally require that no represented member follows.
                SeparatorSuppressionPolicy::TrailingEmpty
                | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                    can_suppress && !seg.leading_postfix_has_subsequent
                }
            }
        }
    }

    /// Evaluates one suspended segment in an isolated bit writer and returns its serialized chunk
    /// plus variable, OVC, start-bit, cursor, and diagnostic deltas.
    ///
    /// Reconstructs the exact `UnparserEngine` environment at `seg.suspended.start_bit_pos`
    /// (`base_path`, namespaces, `occurs_index`, array context, isolated variable map via
    /// `prepare_suspended_seg_vmap`, `UndoMap` of `ovc_values`, `unparsed_start_bits`, shared
    /// delimiters, and optional `content_length_cache`), executes either the deferred separator
    /// or the deferred element/group term, and computes all deltas relative to `env`.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - **Ordered vs unordered empty-parent fallback**: when `allow_empty_parent_fallback` is
    ///   `true` (ordered sequences) and an omitted/synthesized scalar or element lacks `child_elem`,
    ///   evaluation passes a synthetic empty `InfosetElement` (`local("parent")`) instead of
    ///   `seq_args.parent_elem` so `unparse_term` cannot accidentally consume sibling elements.
    /// - **Nested group cursor tracking**: for ordered non-element model groups (`is_nested_group`),
    ///   `sub.child_cursor` is seeded from `ovc.parent_child_cursor` and its post-evaluation value
    ///   is returned in `replayed_group_cursor` so `resolve_suspensions` can detect cursor shifts.
    /// - **Zero-bit chunks**: `seg_writer.flush()` is skipped when `bits == 0`, returning an empty
    ///   byte buffer and zero bit length.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence arguments (`parent_elem`, `sep_opt`, `sep_pos`).
    /// * `seg` - Deferred segment descriptor to evaluate.
    /// * `env` - Shared runtime environment (`SegmentEvalEnv`) carrying current resolved OVC
    ///   values, start bits, variable map, delimiter stack, and reset variable `QName`s.
    ///
    /// # Returns
    ///
    /// An `EvaluatedSegment` containing the flushed bit chunk `(bytes, bits, pad, init_bo, end_bo)`,
    /// `var_updates`, `ovc_updates`, `start_bits_updates`, `replayed_group_cursor`, diagnostics,
    /// `later_var_conflict` flag, `post_vm`, and `post_clen_cache`.
    ///
    /// # Errors
    ///
    /// Returns any suspendable forward-reference error (which `resolve_suspensions` catches to
    /// retry later) or fatal unparse/writer-flush error. Always restores `shared_delims` even
    /// when evaluation fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order / Byte Order)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc` Expressions)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspended Evaluation)
    fn eval_suspended_segment(
        &self,
        seq_args: &SequenceUnparseArgs<'_>,
        seg: &suspensions::DeferredSegment,
        env: SegmentEvalEnv<'_>,
    ) -> DFDLResult<EvaluatedSegment> {
        use dfdl_core::expr::variables::VariableState;
        let SegmentEvalEnv {
            shared_delims,
            active_vmap,
            ovc_values,
            unparsed_start_bits,
            clen_cache,
            reset_var_qnames,
            allow_empty_parent_fallback,
        } = env;
        let ovc = &seg.suspended;
        // Start the isolated writer at the exact bit position and bit/byte order where the
        // suspended item originally began so relative length/bit-offset queries match.
        let mut seg_writer = BitWriter::with_bit_offset(
            VecByteSink::new(),
            ovc.bit_order,
            ovc.byte_order,
            ovc.start_bit_pos,
        );
        let mut replayed_group_cursor = None;
        let mut sub = UnparserEngine::new(self.schema, &mut seg_writer);
        // Restore infoset document handle, OVC base path, namespace bindings, and occurs index.
        sub.doc = self.doc;
        sub.base_path = ovc.base_path.clone();
        sub.current_namespaces = &ovc.namespaces;
        sub.current_occurs_index = ovc.context_occurs_index;
        sub.in_array_context = ovc.in_array_context;
        // Isolate variables modified after `seg` so tail mutations do not mask `seg`'s reads/writes.
        let (prepared_vm, tail_mutated_vars) = Self::prepare_suspended_seg_vmap(
            active_vmap,
            seg.tail_start_vmap.as_ref(),
            reset_var_qnames,
        );
        // Snapshot pre-evaluation variable states to detect transitions caused by `seg` itself.
        let pre_vmap_states = prepared_vm.as_ref().map(|vm| {
            vm.variables
                .iter()
                .map(|v| v.state.get())
                .collect::<Vec<_>>()
        });
        sub.active_variable_map = prepared_vm;
        // Seed resolved OVC values into a fresh UndoMap (skipping clone when empty).
        if !ovc_values.is_empty() {
            sub.ovc_values = super::suspensions::UndoMap::from_map(ovc_values.clone());
        }
        // Only copy `unparsed_start_bits` when the schema uses start-bit expressions.
        if self.schema.needs_unparsed_start_bits() && !unparsed_start_bits.is_empty() {
            sub.unparsed_start_bits = unparsed_start_bits.clone();
        }
        // Temporarily move delimiter stack into `sub`; restored unconditionally below.
        sub.active_delimiters = core::mem::take(shared_delims);
        sub.validation_mode = self.validation_mode;
        sub.sequence_depth = self.sequence_depth;
        sub.function_registry = self.function_registry;
        sub.layer_registry = self.layer_registry;
        sub.limits = self.limits;
        sub.suspension_replay_budget = self.suspension_replay_budget;
        sub.current_nesting_depth = self.current_nesting_depth;
        sub.start_bit_base_offset = self.start_bit_base_offset;
        // Reuse cached content-length measurements when supplied (omitted during fixed-point
        // re-evaluation so shifted lengths recompute).
        if let Some(cache) = clen_cache {
            if !cache.is_empty() {
                *sub.content_length_cache.borrow_mut() = cache.clone();
            }
        }

        // In ordered sequences, a missing `child_elem` for a non-element term indicates a nested
        // model group (sequence/choice) whose parent infoset children are consumed from
        // `parent_child_cursor`.
        let is_nested_group = allow_empty_parent_fallback
            && ovc.child_elem.is_none()
            && !self
                .schema
                .semantic_term(ovc.term_id)
                .is_some_and(|t| t.is_element());
        let res = (|| -> DFDLResult<()> {
            // Case 1: Only a trailing postfix separator had suspended at end of sequence.
            if seg.write_only_postfix {
                if let Some(raw_sep) = seq_args.sep_opt {
                    sub.write_sequence_separator(seq_args, raw_sep)?;
                }
                return Ok(());
            }
            // Case 2: Only a leading prefix/infix separator suspended prior to its member.
            if seg.write_leading_prefix_infix {
                if let Some(raw_sep) = seq_args.sep_opt {
                    // Infix separator is emitted only when a preceding separated element existed.
                    if seq_args.sep_pos == SeparatorPosition::Prefix
                        || (seq_args.sep_pos == SeparatorPosition::Infix
                            && seg.pre_sep_total_count > 0)
                    {
                        sub.write_sequence_separator(seq_args, raw_sep)?;
                    }
                }
                return Ok(());
            }
            // Case 3: Dispatch the suspended element or model group according to its captured origin:
            // (a) concrete infoset element, (b) ordered nested group sharing parent children from
            // `parent_child_cursor`, (c) ordered omitted/synthesized term isolated with an empty
            // synthetic parent, or (d) unordered term using the sequence parent element.
            if let Some(ref ce) = ovc.child_elem {
                sub.unparse_element_with_index(ovc.term_id, ce, ovc.occurs_index)?;
            } else if is_nested_group {
                sub.child_cursor = ovc.parent_child_cursor;
                sub.unparse_term(ovc.term_id, seq_args.parent_elem)?;
            } else if allow_empty_parent_fallback {
                // Ordered omitted/synthesized scalar or group member fallback avoids re-reading
                // unrelated siblings from `seq_args.parent_elem`.
                let empty_parent =
                    InfosetElement::complex(dfdl_core::types::QName::local("parent"));
                sub.unparse_term(ovc.term_id, &empty_parent)?;
            } else {
                sub.unparse_term(ovc.term_id, seq_args.parent_elem)?;
            }
            // Record the advanced child cursor so `resolve_suspensions` can detect whether an
            // ordered nested group consumed a different number of parent children on replay.
            if is_nested_group {
                replayed_group_cursor = Some(sub.child_cursor);
            }
            Ok(())
        })();
        // Return the borrowed delimiter stack before propagating any error so subsequent retries
        // retain consistent enclosing delimiter context.
        *shared_delims = sub.active_delimiters;
        res?;

        // Extract variable transitions performed by this segment before restoring tail variables.
        let mut var_updates = Vec::new();
        if let (Some(ref pre_states), Some(ref post_vm)) =
            (&pre_vmap_states, &sub.active_variable_map)
        {
            Self::collect_seg0_var_updates(pre_states, post_vm, &mut var_updates);
        }
        // Detect if a later segment touched a variable that was also modified by the tail after
        // it, signaling `resolve_suspensions` to replay the tail cleanly.
        let later_var_conflict = tail_mutated_vars.iter().any(|&(v_i, ..)| {
            sub.active_variable_map
                .as_ref()
                .and_then(|vm| vm.variables.get(v_i))
                .is_some_and(|v| v.state.get() != VariableState::Defined)
        });
        // Reconcile any tail-mutated slots that this segment left untouched in `Defined` state.
        let post_vm = sub.active_variable_map.map(|mut vm| {
            Self::restore_unupdated_tail_vars(&mut vm, &tail_mutated_vars);
            vm
        });
        // Collect only new or changed OVC values and start-bit entries produced by this segment.
        let ovc_updates = sub
            .ovc_values
            .into_map()
            .into_iter()
            .filter(|(k, v)| !opt_dfdl_value_bitwise_eq(ovc_values.get(k), Some(v)))
            .collect::<Vec<_>>();
        let start_bits_updates = sub
            .unparsed_start_bits
            .into_iter()
            .filter(|(k, v)| unparsed_start_bits.get(k) != Some(v))
            .collect::<Vec<_>>();
        // Extract diagnostics, updated length cache, and exact net bit length written past `start_bit_pos`.
        let diags = (sub.diagnostics.errors, sub.diagnostics.warnings);
        let post_clen_cache = sub.content_length_cache.into_inner();
        let remaining_replay_budget = sub.suspension_replay_budget;
        let bits = seg_writer.position().0.saturating_sub(ovc.start_bit_pos);
        let src_bit_order = seg_writer.bit_order();
        // Flush partial byte only when bits were written; zero-bit segments leave `vec![]`.
        if bits > 0 {
            seg_writer.flush()?;
        }
        // Package the serialized bit chunk alongside all computed deltas for `resolve_suspensions`.
        Ok(EvaluatedSegment {
            chunk: (
                seg_writer.into_sink().into_vec(),
                bits,
                ovc.start_bit_pos % 8,
                ovc.bit_order,
                src_bit_order,
            ),
            var_updates,
            ovc_updates,
            start_bits_updates,
            replayed_group_cursor,
            diags,
            later_var_conflict,
            post_vm,
            post_clen_cache,
            remaining_replay_budget,
        })
    }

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
    pub(super) fn resolve_suspensions(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        segments: &[suspensions::DeferredSegment],
        replay_depth: usize,
        initial_max_replays: usize,
    ) -> DFDLResult<()> {
        // Charge one step directly against the live engine-global suspension replay budget (`AUD-16`).
        if self.suspension_replay_budget == 0 {
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Implementation Limit: unparser suspension replay budget exceeded",
            ));
        }
        self.suspension_replay_budget = self.suspension_replay_budget.saturating_sub(1);
        // Only ordered sequences synthesize an empty parent fallback for omitted members.
        let allow_empty_parent_fallback = mode == ReplayMode::Ordered;
        // Per-segment output chunks and diagnostics, indexed identically to `segments`.
        let mut resolved: Vec<Option<super::SuspendedChunk>> = alloc::vec![None; segments.len()];
        let mut resolved_diags: Vec<Option<super::SuspendedDiagnostics>> =
            alloc::vec![None; segments.len()];
        // Track `segments[0]` (`seg0`) deltas separately so fixed-point tail replay can re-seed
        // exact post-`seg0` state on every iteration.
        let mut seg0_var_updates: Vec<suspensions::ResolvedVarUpdate> = Vec::new();
        let mut seg0_ovc_updates: Vec<(alloc::string::String, DfdlValue)> = Vec::new();
        let mut seg0_start_bits: Vec<(alloc::string::String, usize)> = Vec::new();
        let mut resolved_seg0_group_cursor: Option<usize> = None;
        let mut any_later_seg_var_conflict = false;
        let mut remaining = segments.len();
        let mut resolved_flags = alloc::vec![false; segments.len()];
        // Thread enclosing delimiter stack across segment evaluations in pass order.
        let mut shared_delims = core::mem::take(&mut self.active_delimiters);
        let mut last_err: Option<DFDLError> = None;

        // Phase 1: Iteratively resolve all deferred segments in static readiness order.
        for _pass in 0..segments.len().max(suspensions::MAX_SUSPENSION_PASSES) {
            // Exit early once every deferred segment in `segments` has evaluated cleanly.
            if remaining == 0 {
                break;
            }
            let mut made_progress = false;
            // Prioritize segments with no statically known unresolved producers ahead of others.
            let order = order_ready_segments(self.schema, segments, &resolved_flags);
            for idx in order {
                let Some(seg) = segments.get(idx) else {
                    continue;
                };
                // Guard defensively in case `order` contains an already-resolved slot.
                if resolved_flags.get(idx).copied().unwrap_or(false) {
                    continue;
                }
                // Pass a cloned content-length cache only when non-empty to avoid empty map allocs.
                let clen_snapshot = (!self.content_length_cache.borrow().is_empty())
                    .then(|| self.content_length_cache.borrow().clone());
                let eval_res = self.eval_suspended_segment(
                    seq_args,
                    seg,
                    SegmentEvalEnv {
                        shared_delims: &mut shared_delims,
                        active_vmap: self.active_variable_map.as_ref(),
                        ovc_values: self.ovc_values.as_map(),
                        unparsed_start_bits: &self.unparsed_start_bits,
                        clen_cache: clen_snapshot.as_ref(),
                        reset_var_qnames: &[],
                        allow_empty_parent_fallback,
                    },
                );
                match eval_res {
                    Ok(ev) => {
                        // Commit OVC and start-bit updates globally and retain `seg0`'s deltas
                        // separately so fixed-point tail replays can re-apply them cleanly.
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
                        // Capture `seg0`'s variable mutations and ordered group cursor; for later
                        // segments, record whether a tail-mutated variable conflict occurred.
                        if idx == 0 {
                            seg0_var_updates = ev.var_updates;
                            if mode == ReplayMode::Ordered && ev.replayed_group_cursor.is_some() {
                                resolved_seg0_group_cursor = ev.replayed_group_cursor;
                            }
                        } else if ev.later_var_conflict {
                            any_later_seg_var_conflict = true;
                        }
                        // Propagate the updated variable map and content-length cache to later
                        // segments evaluated in this pass and subsequent passes.
                        self.active_variable_map = ev.post_vm;
                        *self.content_length_cache.borrow_mut() = ev.post_clen_cache;
                        self.suspension_replay_budget = ev.remaining_replay_budget;
                        // Store per-segment diagnostics and bit chunk in `segments` order for splice.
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
                        // Non-suspendable errors abort immediately; retryable forward-dependency
                        // errors are recorded for diagnostics and retried after other progress.
                        if !is_suspendable_ovc_error(&err) {
                            self.active_delimiters = shared_delims;
                            return Err(err);
                        }
                        last_err = Some(err);
                    }
                }
            }
            // No segment succeeded in this full sweep; remaining dependencies cannot resolve here.
            if !made_progress {
                break;
            }
        }
        // Always restore the delimiter stack to `self` before returning or entering replay.
        self.active_delimiters = shared_delims;

        // If any segment could not resolve, escalate either retryably (nested) or as a deadlock.
        if remaining > 0 {
            return Err(Self::deadlock_error(mode, self.sequence_depth, last_err));
        }

        // Phase 2: Determine whether captured trailing bytes remain valid or require tail replay.
        // Check if `seg0` wrote a leading prefix/infix separator that must now be suppressed
        // because `seg0` resolved to 0 bits.
        let seg0_suppress_prefix_infix = segments
            .first()
            .zip(resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                matches!(
                    seq_args.sep_pos,
                    SeparatorPosition::Prefix | SeparatorPosition::Infix
                ) && !seg0.write_leading_prefix_infix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, false)
            });
        // Check if `seg0`'s deferred postfix separator must be suppressed due to 0-bit output.
        let seg0_suppress_postfix = segments
            .first()
            .zip(resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                seg0.write_leading_postfix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, true)
            });
        // Check whether any downstream suspended segment (`idx >= 1`) triggers separator
        // suppression, invalidating the buffered `trailing_bytes` captured before it.
        let any_later_seg_suppressed = segments.iter().enumerate().skip(1).any(|(i, seg)| {
            resolved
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
        // In ordered mode, a nested group that consumed more/fewer infoset children shifts the
        // `child_cursor` for all subsequent members.
        let cursor_mismatch = mode == ReplayMode::Ordered
            && segments.first().is_some_and(|seg0| {
                resolved_seg0_group_cursor.is_some_and(|c| c != seg0.tail_start_cursor)
            });
        // Any width mismatch, separator suppression, variable conflict/mutation, or group cursor
        // shift invalidates the speculative `trailing_bytes` and requires replaying from `seg0`.
        let any_width_mismatch = seg0_suppress_prefix_infix
            || seg0_suppress_postfix
            || any_later_seg_suppressed
            || cursor_mismatch
            || any_later_seg_var_conflict
            || !seg0_var_updates.is_empty()
            || segments.iter().enumerate().any(|(i, seg)| {
                resolved
                    .get(i)
                    .and_then(|r| r.as_ref())
                    .is_some_and(|(_, bits, ..)| *bits != seg.assumed_ovc_bits)
            });
        let max_replays = initial_max_replays
            .max(segments.len())
            .max(suspensions::MAX_SUSPENSION_PASSES);
        if any_width_mismatch {
            // Guard against unbounded recursive replay across nested dynamic-length chains.
            if replay_depth >= max_replays {
                return Err(DFDLError::unparse_static(dfdl_core::UnparseKind::DeadlockedSuspension,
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
            if let (Some(seg0), Some(mut cur_chunk)) =
                (segments.first(), resolved.first().and_then(|r| r.clone()))
            {
                // Phase 3a: Fixed-point replay loop anchored at `seg0`.
                let mut seg0_diags = resolved_diags.first_mut().and_then(Option::take);
                // Checkpoint right before `seg0`'s own bits (after any already-emitted separator).
                let pre_seg0_writer_cp = self.writer.checkpoint();
                let mut rolled_back_pre_sep = false;
                let track_start_bits = self.schema.needs_unparsed_start_bits();
                // Baseline post-tail state from the initial speculative pass; updated after each
                // non-converged replay iteration to detect fixed-point stabilization.
                let mut last_seg0_start_bits = if track_start_bits {
                    self.unparsed_start_bits.clone()
                } else {
                    alloc::collections::BTreeMap::new()
                };
                let mut last_seg0_ovc_values = self.ovc_values.clone_map();
                let mut last_seg0_var_snapshot =
                    snapshot_var_values(self.active_variable_map.as_ref());
                // Effective replay budget scales with segment count and `MAX_SUSPENSION_PASSES`.
                for _fp_iter in 0..max_replays {
                    // Charge every fixed-point iteration directly against the live engine-global budget (`AUD-16`).
                    if self.suspension_replay_budget == 0 {
                        return Err(DFDLError::limit_static(
                            dfdl_core::LimitKind::SuspensionReplays,
                            "Implementation Limit: unparser suspension replay budget exceeded",
                        ));
                    }
                    self.suspension_replay_budget = self.suspension_replay_budget.saturating_sub(1);
                    // Truncate diagnostics back to pre-tail counts before re-applying `seg0` diags
                    // so failed/superseded replay iterations never duplicate warnings or errors.
                    self.diagnostics.errors.truncate(seg0.pre_tail_val_err_len);
                    self.diagnostics.warnings.truncate(seg0.pre_tail_warn_len);
                    if let Some((ref errs, ref warns)) = seg0_diags {
                        self.diagnostics.errors.extend(errs.iter().cloned());
                        self.diagnostics.warnings.extend(warns.iter().cloned());
                    }
                    let (ref ovc_bytes, ovc_bits, ovc_pad, ovc_init_bo, ovc_end_bo) = cur_chunk;
                    // Recompute prefix/infix and postfix separator suppression on each pass in case
                    // `seg0` oscillates between 0 bits and non-zero bits across iterations.
                    let suppress_pi = matches!(
                        seq_args.sep_pos,
                        SeparatorPosition::Prefix | SeparatorPosition::Infix
                    ) && !seg0.write_leading_prefix_infix
                        && self.should_suppress_seg_separator(seq_args, seg0, ovc_bits, false);
                    let suppress_post = seg0.write_leading_postfix
                        && self.should_suppress_seg_separator(seq_args, seg0, ovc_bits, true);
                    // Handle prefix/infix separator rollback when `seg0` suppresses to 0 bits, or
                    // restore the separator if a subsequent fixed-point pass makes `seg0` non-empty.
                    if suppress_pi {
                        // Roll back to before the leading separator only once per suppressed span.
                        if !rolled_back_pre_sep {
                            if let Some(pre_sep) = seg0.pre_sep_cp {
                                self.writer.rollback(pre_sep)?;
                                rolled_back_pre_sep = true;
                            }
                        }
                    } else {
                        // If a prior iteration suppressed the separator but `seg0` now produces
                        // non-zero (or non-suppressed) output, re-emit the separator first.
                        if rolled_back_pre_sep {
                            if let Some(raw_sep) = seq_args.sep_opt {
                                if seq_args.sep_pos == SeparatorPosition::Prefix
                                    || (seq_args.sep_pos == SeparatorPosition::Infix
                                        && seg0.pre_sep_total_count > 0)
                                {
                                    self.write_sequence_separator(seq_args, raw_sep)?;
                                }
                            }
                            rolled_back_pre_sep = false;
                        }
                        // Splice `seg0`'s current resolved bit chunk directly into `self.writer`.
                        suspensions::write_bit_chunk(
                            self.writer,
                            ovc_bytes,
                            ovc_bits,
                            ovc_pad,
                            ovc_init_bo,
                            ovc_end_bo,
                        )?;
                    }
                    // Reset cursor, variable map, start bits, OVC map, and length cache to the
                    // exact tail-entry state augmented by `seg0`'s resolved deltas.
                    self.child_cursor = match mode {
                        ReplayMode::Ordered => {
                            resolved_seg0_group_cursor.unwrap_or(seg0.tail_start_cursor)
                        }
                        ReplayMode::Unordered => seg0.tail_start_cursor,
                    };
                    // Restore `seg0`'s pre-tail variable map without undo log and layer `seg0` writes.
                    self.active_variable_map = seg0
                        .tail_start_vmap
                        .as_ref()
                        .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
                    if let Some(ref mut vm) = self.active_variable_map {
                        Self::apply_seg0_var_updates(vm, &seg0_var_updates);
                    }
                    // Restore pre-tail start bits and overlay `seg0`'s recorded start-bit deltas.
                    if track_start_bits {
                        self.unparsed_start_bits = seg0.tail_start_unparsed_start_bits.clone();
                        for (k, v) in &seg0_start_bits {
                            self.unparsed_start_bits.insert(k.clone(), *v);
                        }
                    }
                    // Restore pre-tail OVC map and overlay `seg0`'s resolved OVC deltas.
                    self.ovc_values
                        .replace_map(seg0.tail_start_ovc_values.clone());
                    for (k, v) in &seg0_ovc_updates {
                        self.ovc_values.insert(k.clone(), v.clone());
                    }
                    // Clear cached content lengths because `seg0`'s shifted offset changes spans.
                    self.content_length_cache.borrow_mut().clear();
                    // Adjust separated element count if `seg0`'s separator was suppressed.
                    let mut replay_total_count = if suppress_pi || suppress_post {
                        seg0.pre_sep_total_count
                    } else {
                        seg0.tail_start_total_count
                    };
                    let mut replay_segs = Vec::new();
                    // Emit `seg0`'s trailing postfix separator if not suppressed.
                    if seg0.write_leading_postfix && !suppress_post {
                        if let Some(raw_sep) = seq_args.sep_opt {
                            self.write_sequence_separator(seq_args, raw_sep)?;
                        }
                    }
                    // Temporarily configure `skip_next_leading_sep` for the replayed continuation
                    // and always restore the caller's flag even if replay errors out.
                    let prev_skip_sep = self.skip_next_leading_sep;
                    self.skip_next_leading_sep =
                        seg0.write_leading_prefix_infix && seg0.remaining_omitted_slots.is_none();
                    let replay_res = self.replay_tail_continuation(
                        mode,
                        seq_args,
                        seg0,
                        &mut replay_total_count,
                        &mut replay_segs,
                    );
                    self.skip_next_leading_sep = prev_skip_sep;
                    replay_res?;
                    // Recursively resolve any suspensions triggered within the replayed tail.
                    if !replay_segs.is_empty() {
                        self.resolve_suspensions(
                            mode,
                            seq_args,
                            &replay_segs,
                            replay_depth.saturating_add(1),
                            max_replays,
                        )?;
                    }
                    // Convergence check 1: if the replayed tail produced identical start bits, OVC
                    // values, and variable values as the prior iteration, `seg0` cannot change.
                    if (!track_start_bits || self.unparsed_start_bits == last_seg0_start_bits)
                        && ovc_map_bitwise_eq(self.ovc_values.as_map(), &last_seg0_ovc_values)
                        && vars_match_snapshot(
                            self.active_variable_map.as_ref(),
                            &last_seg0_var_snapshot,
                        )
                    {
                        return Ok(());
                    }
                    // Re-evaluate `seg0` against the updated post-tail state; clear `clen_cache`
                    // so shifted bit widths recompute fresh content/value lengths.
                    let reset_qnames = seg0_var_updates
                        .iter()
                        .map(|u| u.qname.clone())
                        .collect::<Vec<_>>();
                    // Evaluate against a clone of `active_delimiters` so `seg0` sees current
                    // enclosing delimiters without mutating post-tail delimiter state.
                    let mut fp_delims = self.active_delimiters.clone();
                    let new_eval = self.eval_suspended_segment(
                        seq_args,
                        seg0,
                        SegmentEvalEnv {
                            shared_delims: &mut fp_delims,
                            active_vmap: self.active_variable_map.as_ref(),
                            ovc_values: self.ovc_values.as_map(),
                            unparsed_start_bits: &self.unparsed_start_bits,
                            clen_cache: None,
                            reset_var_qnames: &reset_qnames,
                            allow_empty_parent_fallback,
                        },
                    )?;
                    self.suspension_replay_budget = new_eval.remaining_replay_budget;
                    let cursor_unchanged = mode == ReplayMode::Unordered
                        || new_eval.replayed_group_cursor == resolved_seg0_group_cursor;
                    // Merge new OVC and start-bit deltas using bit-exact equality (`AUD-F14`).
                    let mut next_ovc_updates = seg0_ovc_updates.clone();
                    let ovc_changed = upsert_delta_pairs_eq(
                        &mut next_ovc_updates,
                        new_eval.ovc_updates,
                        DfdlValue::bitwise_eq,
                    );
                    let mut next_start_bits = seg0_start_bits.clone();
                    upsert_delta_pairs(&mut next_start_bits, new_eval.start_bits_updates);
                    // Convergence check 2: even if tail state shifted slightly, stop once `seg0`'s
                    // own bit chunk, cursor, variable writes, and OVC deltas are bit-identical.
                    let var_updates_eq = new_eval.var_updates.len() == seg0_var_updates.len()
                        && new_eval
                            .var_updates
                            .iter()
                            .zip(seg0_var_updates.iter())
                            .all(|(a, b)| {
                                a.qname == b.qname
                                    && a.state == b.state
                                    && opt_dfdl_value_bitwise_eq(a.value.as_ref(), b.value.as_ref())
                            });
                    if new_eval.chunk == cur_chunk
                        && cursor_unchanged
                        && var_updates_eq
                        && !ovc_changed
                    {
                        return Ok(());
                    }
                    // Roll back the main writer to before `seg0` (or before its suppressed
                    // separator) and stage the new `seg0` outputs for the next fixed-point pass.
                    let rollback_target = if rolled_back_pre_sep {
                        seg0.pre_sep_cp.unwrap_or(pre_seg0_writer_cp)
                    } else {
                        pre_seg0_writer_cp
                    };
                    self.writer.rollback(rollback_target)?;
                    cur_chunk = new_eval.chunk;
                    seg0_var_updates = new_eval.var_updates;
                    seg0_ovc_updates = next_ovc_updates;
                    seg0_start_bits = next_start_bits;
                    if mode == ReplayMode::Ordered && new_eval.replayed_group_cursor.is_some() {
                        resolved_seg0_group_cursor = new_eval.replayed_group_cursor;
                    }
                    seg0_diags = Some(new_eval.diags);
                    // Update the baseline post-tail snapshots for Convergence Check 1 next pass.
                    if track_start_bits {
                        last_seg0_start_bits = self.unparsed_start_bits.clone();
                        for (k, v) in &seg0_start_bits {
                            last_seg0_start_bits.insert(k.clone(), *v);
                        }
                    }
                    last_seg0_ovc_values = self.ovc_values.clone_map();
                    for (k, v) in &seg0_ovc_updates {
                        last_seg0_ovc_values.insert(k.clone(), v.clone());
                    }
                    // Simulate post-`seg0` variable state for Convergence Check 1 next iteration.
                    let mut post_vmap = self
                        .active_variable_map
                        .as_ref()
                        .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
                    if let Some(ref mut vm) = post_vmap {
                        Self::apply_seg0_var_updates(vm, &seg0_var_updates);
                    }
                    last_seg0_var_snapshot = snapshot_var_values(post_vmap.as_ref());
                }
                // Exhausted `max_replays` iterations without reaching a fixed point.
                return Err(DFDLError::unparse_static(dfdl_core::UnparseKind::DeadlockedSuspension,
                    match mode {
                        ReplayMode::Unordered => {
                            "Unparse Error: Variable-width suspended unordered outputValueCalc did not converge to a fixed point"
                        }
                        ReplayMode::Ordered => {
                            "Unparse Error: Variable-width suspended outputValueCalc did not converge to a fixed point"
                        }
                    },
                ));
            }
        }

        // Phase 3b: Fast splice path when all assumed widths and separator predictions matched.
        // Emit collected per-segment validation errors and warnings in capture order.
        for diag in resolved_diags.into_iter().flatten() {
            self.diagnostics.errors.extend(diag.0);
            self.diagnostics.warnings.extend(diag.1);
        }

        // Preserve the writer's initial bit order so splicing byte-aligned chunks restores it.
        let saved_splice_bo = self.writer.bit_order();
        for (idx, seg) in segments.iter().enumerate() {
            // Write the resolved suspended chunk first, followed immediately by its captured tail.
            if let Some(Some((ovc_bytes, ovc_bits, ovc_pad, ovc_init_bo, ovc_end_bo))) =
                resolved.get(idx)
            {
                suspensions::write_bit_chunk(
                    self.writer,
                    ovc_bytes,
                    *ovc_bits,
                    *ovc_pad,
                    *ovc_init_bo,
                    *ovc_end_bo,
                )?;
            }
            // Splice the captured tail bytes emitted immediately after this suspended segment.
            suspensions::write_bit_chunk(
                self.writer,
                &seg.trailing_bytes,
                seg.trailing_bits,
                seg.trailing_start_pad,
                seg.trailing_init_bit_order,
                seg.trailing_bit_order,
            )?;
        }
        // Restore the enclosing writer's bit order if splicing left us byte-aligned in another order.
        if self.writer.is_byte_aligned() && self.writer.bit_order() != saved_splice_bo {
            self.writer.set_bit_order(saved_splice_bo);
        }
        Ok(())
    }

    /// Constructs the error returned when a resolution pass exhausts all progress with
    /// unresolved segments remaining (`remaining > 0`).
    ///
    /// When inside a nested sequence (`sequence_depth > 1`), marks the error as
    /// suspension-retryable (`into_suspension_retryable()`) so an enclosing sequence can capture
    /// this inner sequence as a deferred segment and resolve forward references against its outer
    /// siblings. At top level (`sequence_depth <= 1`), returns a non-retryable unparse deadlock
    /// error describing the circular or unresolvable dependency.
    ///
    /// # Edge Cases & Behavior
    ///
    /// - When `sequence_depth > 1` and `last_err` is `Some`, converts that underlying error into a
    ///   retryable suspension error so the outer sequence preserves the exact root cause.
    /// - When `sequence_depth <= 1`, any `last_err` message is formatted into a top-level
    ///   non-retryable circular/deadlock `DFDLErrorKind::Unparse` diagnostic.
    ///
    /// # Arguments
    ///
    /// * `mode` - Ordered vs unordered sequence mode for diagnostic wording.
    /// * `sequence_depth` - Current 1-based nesting depth of active sequences.
    /// * `last_err` - Most recent suspendable `DFDLError` observed during the failed pass, if any.
    ///
    /// # Returns
    ///
    /// A `DFDLError` flagged retryable when `sequence_depth > 1`, or a fatal `Unparse` deadlock
    /// error at top level.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular Suspension Deadlocks)
    fn deadlock_error(
        mode: ReplayMode,
        sequence_depth: usize,
        last_err: Option<DFDLError>,
    ) -> DFDLError {
        // Inside nested sequences, defer upward so outer siblings can satisfy forward references.
        if sequence_depth > 1 {
            // Preserve the underlying suspendable error when available so retryable propagation
            // retains the original diagnostic message and error kind.
            if let Some(err) = last_err {
                return err.into_suspension_retryable();
            }
            return DFDLError::unparse_static(dfdl_core::UnparseKind::General,
                match mode {
                    ReplayMode::Unordered => {
                        "Unparse Error: Suspended unordered element awaits enclosing sequence sibling"
                    }
                    ReplayMode::Ordered => {
                        "Unparse Error: Suspended outputValueCalc awaits enclosing sequence sibling"
                    }
                },
            )
            .into_suspension_retryable();
        }
        // At top level, no outer sibling exists to supply missing values, so report a deadlock.
        if let Some(err) = last_err {
            // Include the last suspendable failure's message to pinpoint the blocked expression.
            let msg = alloc::format!(
                "Unparse Error: Circular dependency / suspension deadlock while evaluating {}: {}",
                match mode {
                    ReplayMode::Unordered => "unordered outputValueCalc",
                    ReplayMode::Ordered => "outputValueCalc",
                },
                err.message.as_str()
            );
            return DFDLError::unparse(dfdl_core::UnparseKind::DeadlockedSuspension, &msg);
        }
        // Fallback deadlock error when no concrete `last_err` was captured.
        DFDLError::unparse_static(dfdl_core::UnparseKind::DeadlockedSuspension,
            match mode {
                ReplayMode::Unordered => {
                    "Unparse Error: Unresolvable suspension deadlock in unordered sequence"
                }
                ReplayMode::Ordered => {
                    "Unparse Error: Circular or unresolvable suspension deadlock while evaluating outputValueCalc"
                }
            },
        )
    }

    /// Re-executes the sequence continuation stored on `seg0` directly into `self.writer`
    /// during a fixed-point replay pass of `resolve_suspensions`.
    ///
    /// Mirrors the exact intra-member continuation dispatch used during initial tail capture:
    /// - For `ReplayMode::Unordered`, restores `unordered_tail_counts`, drains any
    ///   `remaining_synth` occurrences, and resumes `unparse_unordered_sequence_members_with_counts`.
    /// - For `ReplayMode::Ordered`, drains `remaining_omitted_slots`, `remaining_synth` (followed
    ///   by trailing implicit omitted slots), or `remaining_member_children`, and then invokes
    ///   `unparse_sequence_members` starting at `seg0.next_m_idx` if no intra-member step
    ///   suspended again.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - **Unordered missing-member resume**: when `seg0.unordered_missing_m_idx` is `Some(m_idx)`,
    ///   the infoset child loop already completed prior to suspension, so replay skips the child
    ///   loop (`run_child_loop = false`) and resumes missing-member emission at `m_idx + 1`.
    /// - **Ordered intra-member index**: ordered continuations (`remaining_omitted_slots`,
    ///   `remaining_synth`, `remaining_member_children`) belong to member `seg0.next_m_idx - 1`,
    ///   while subsequent members resume at `seg0.next_m_idx` only if no inner slice re-suspended.
    ///
    /// # Arguments
    ///
    /// * `mode` - Ordered or unordered sequence replay mode.
    /// * `seq_args` - Enclosing sequence configuration.
    /// * `seg0` - Root `DeferredSegment` whose continuation state is being replayed.
    /// * `replay_total_count` - Mutable separated element counter seeded for this replay pass.
    /// * `replay_segs` - Accumulator for any new `DeferredSegment`s triggered during replay.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the continuation finishes or cleanly re-suspends into `replay_segs`.
    ///
    /// # Errors
    ///
    /// Propagates any non-suspendable unparse error from member or missing-occurrence emission.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspension Replay)
    fn replay_tail_continuation(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        seg0: &suspensions::DeferredSegment,
        replay_total_count: &mut usize,
        replay_segs: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        match mode {
            ReplayMode::Unordered => {
                // Reconstruct per-member occurrence counts as of `seg0` tail entry, falling back to
                // zeroed counters matching the sequence member list if no snapshot was stored.
                let mut replay_counts = seg0
                    .unordered_tail_counts
                    .clone()
                    .unwrap_or_else(|| alloc::vec![0usize; seq_args.seq.members.len()]);
                let mut is_tail_susp = false;
                if let Some(ref rem_s) = seg0.remaining_synth {
                    // Prefer the captured missing-member index when `seg0` suspended during synthesis.
                    let susp_m_idx = seg0.unordered_missing_m_idx.unwrap_or(seg0.next_m_idx);
                    // Resume emitting remaining synthesized occurrences for the suspended member.
                    is_tail_susp = self.emit_missing_element_occurrences(
                        seq_args,
                        MissingOccurrenceRequest {
                            member_id: rem_s.member_id,
                            elem_name: &rem_s.elem_name,
                            start_occ: rem_s.next_occ,
                            end_occ: rem_s.end_occ,
                            is_array: rem_s.is_array,
                            is_hidden: rem_s.is_hidden,
                            synth_state_opt: rem_s.synth_state_opt.clone(),
                        },
                        replay_total_count,
                        Some(MissingSynthSuspCtx::Unordered {
                            eval_args: seq_args,
                            m_idx: susp_m_idx,
                            counts: &mut replay_counts,
                            out_segs: replay_segs,
                        }),
                    )?;
                }
                // Only resume the unordered sequence loop if the synthesized slice finished cleanly.
                if !is_tail_susp {
                    // If `seg0` suspended inside the missing-member pass (`unordered_missing_m_idx`
                    // is `Some`), skip the child loop and resume missing-member emission at `m_idx + 1`.
                    let (run_child_loop, start_missing_m_idx) = match seg0.unordered_missing_m_idx {
                        Some(m_idx) => (false, m_idx.saturating_add(1)),
                        None => (true, 0),
                    };
                    self.unparse_unordered_sequence_members_with_counts(
                        seq_args,
                        &mut replay_counts,
                        replay_total_count,
                        replay_segs,
                        run_child_loop,
                        start_missing_m_idx,
                    )?;
                }
                Ok(())
            }
            ReplayMode::Ordered => {
                let mut is_tail_susp = false;
                // Resume whichever intra-member slice was active when `seg0` suspended.
                if let Some((om_mid, om_present, om_has_sub)) = seg0.remaining_omitted_slots {
                    // Drain remaining implicit omitted slots for the suspended member.
                    let _ = self.emit_omitted_implicit_slots(
                        seq_args,
                        om_mid,
                        om_present,
                        om_has_sub,
                        replay_total_count,
                        Some((
                            seg0.next_m_idx.saturating_sub(1),
                            replay_segs,
                            &mut is_tail_susp,
                        )),
                    )?;
                } else if let Some(ref rem_s) = seg0.remaining_synth {
                    // Drain remaining synthesized missing occurrences for the suspended member.
                    is_tail_susp = self.emit_missing_element_occurrences(
                        seq_args,
                        MissingOccurrenceRequest {
                            member_id: rem_s.member_id,
                            elem_name: &rem_s.elem_name,
                            start_occ: rem_s.next_occ,
                            end_occ: rem_s.end_occ,
                            is_array: rem_s.is_array,
                            is_hidden: rem_s.is_hidden,
                            synth_state_opt: rem_s.synth_state_opt.clone(),
                        },
                        replay_total_count,
                        Some(MissingSynthSuspCtx::Ordered {
                            eval_args: seq_args,
                            m_idx: seg0.next_m_idx.saturating_sub(1),
                            has_subsequent_output: rem_s.has_subsequent_output,
                            out_segs: replay_segs,
                        }),
                    )?;
                    // Follow finished synthesized occurrences with any trailing implicit omitted
                    // slots for that same member before moving on to `seg0.next_m_idx`.
                    if !is_tail_susp {
                        let _ = self.emit_omitted_implicit_slots(
                            seq_args,
                            rem_s.member_id,
                            rem_s.end_occ,
                            rem_s.has_subsequent_output,
                            replay_total_count,
                            Some((
                                seg0.next_m_idx.saturating_sub(1),
                                replay_segs,
                                &mut is_tail_susp,
                            )),
                        )?;
                    }
                } else if let Some(rem) = seg0.remaining_member_children {
                    // Drain remaining infoset-present occurrences of the suspended array member.
                    self.unparse_sequence_member_children(
                        seq_args,
                        rem,
                        seg0.next_m_idx.saturating_sub(1),
                        replay_total_count,
                        replay_segs,
                    )?;
                }
                // Only unparse subsequent sequence members when no intra-member slice re-suspended
                // and no downstream child suspension captured the rest of the sequence.
                if !is_tail_susp && replay_segs.is_empty() {
                    self.unparse_sequence_members(
                        seq_args,
                        seg0.next_m_idx,
                        replay_total_count,
                        replay_segs,
                    )?;
                }
                Ok(())
            }
        }
    }
}
