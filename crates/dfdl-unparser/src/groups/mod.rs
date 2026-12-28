//! Sequence, choice, branch-matching, and deferred suspension unparsing helpers.
//!
//! # Architecture Role
//!
//! This module coordinates structural group unparsing inside `UnparserEngine`:
//! - `ordered` and `unordered` implement DFDL ordered and unordered sequence unparsing,
//!   including separator emission, separator suppression, and missing-occurrence synthesis.
//! - `choice` resolves and serializes DFDL choice branches by matching infoset elements.
//! - `emptiness` evaluates zero-length / emptiness conditions governing separator suppression.
//! - `suspension_replay` captures post-suspension tails into isolated sub-writers and replays
//!   deferred `dfdl:outputValueCalc` and dynamic-separator segments until fixed-point convergence.
//!
//! # Suspension & Tail-Capture Lifecycle
//!
//! When an element or dynamic separator encounters a forward reference (e.g., `dfdl:outputValueCalc`
//! referencing a downstream sibling), unparsing proceeds through three phases:
//!
//! ```text
//! main writer ──▶ checkpoint ──▶ try emit ──(forward ref)──▶ rollback main writer
//!                                                                  │
//!                                                                  ▼
//! replay loop ◀── DeferredSegment list ◀── sub-engine tail capture (VecByteSink)
//! ```
//!
//! 1. **Checkpoint & Rollback**: `checkpoint_for_suspension` records the bit position, variable undo
//!    cursor, `ovc_values` undo cursor, and diagnostic lengths so failed speculative writes leave
//!    zero side effects on the committed output.
//! 2. **Isolated Tail Capture**: `suspend_ovc_and_capture_tail` (ordered) or `suspend_unordered_tail`
//!    (unordered) launches a child `UnparserEngine` at `tail_base_bit` to serialize all downstream
//!    members and resolve any forward values they produce.
//! 3. **Fixed-Point Replay**: `resolve_suspensions` evaluates deferred segments once dependencies are
//!    ready, re-capturing tails if an OVC width or `dfdl:separatorSuppressionPolicy` (`never`,
//!    `anyEmpty`, `trailingEmpty`, `trailingEmptyStrict`) changes the serialized bit length.
//!
//! # Key Invariants
//!
//! - Speculative checkpoints (`UnparseCheckpoint`) capture writer, variable, OVC, and diagnostic
//!   state before each occurrence or separator so suspendable forward-reference errors roll back
//!   without leaving partial bytes or mutated state in the committed stream.
//! - Occurrence and member indices (`start_occ`, `occ`, `m_idx`) are 0-based internally, whereas
//!   DFDL `dfdl:occursIndex()` predicates (`occurs_index`) are 1-based (`occ + 1`).
//! - Bit offsets (`tail_base_bit`) and `BitOrder` transitions across byte boundaries are preserved
//!   explicitly when splicing deferred chunks back into the parent bit stream.
//! - Synthesizing a `dfdl:occursStopValue` element suppresses validation and `dfdl:setVariable`
//!   side effects so the sentinel value acts purely as a framing terminator.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit Order)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array / Occurrence Handling)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Unparser Suspensions)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{DelimiterKind, SemanticSchema, SemanticTerm, SequencePlan};
use dfdl_sir::types::{NodeId, OccursCountKind, SeparatorPosition};

use crate::{suspensions, UnparserEngine};

/// Returns `true` if `term_id` (or its `GroupRef` target) is a zero-member statement-carrier sequence.
///
/// Empty sequences that carry only DFDL statement annotations (such as `dfdl:setVariable` or
/// `dfdl:newVariableInstance`) have no physical content of their own and must not trigger
/// empty-item separator suppression under DFDL separator policies.
///
/// # Arguments
///
/// * `schema` - Compiled semantic schema used to unwrap group references and inspect sequence plans.
/// * `term_id` - Schema node identifier of the candidate sequence or group reference.
/// * `_depth` - Reserved recursion-depth parameter kept for signature parity with group-walking helpers.
///
/// # Returns
///
/// `true` when `term_id` (following any `GroupRef` indirection) resolves to a `SequencePlan`
/// flagged with `is_empty_statement_sequence`; otherwise `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Content)
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression)
fn term_is_empty_statement_sequence(
    schema: &SemanticSchema,
    term_id: NodeId,
    _depth: usize,
) -> bool {
    // Unwrap any `<xs:group ref="..."/>` wrapper to inspect the referenced sequence plan directly.
    let target_id = schema
        .group_ref_plan(term_id)
        .map_or(term_id, |g| g.ultimate_target);
    // Check whether the resolved sequence has zero content members and only carries statements.
    schema
        .sequence_plan(target_id)
        .is_some_and(|p| p.is_empty_statement_sequence)
}

/// Returns `true` only when an OVC or dynamic-property evaluation error reflects an unresolved
/// forward dependency that may succeed once downstream sequence members are unparsed.
///
/// Errors flagged via `DFDLError::into_suspension_retryable` are eligible for suspension unless
/// their kind is `DFDLErrorKind::ImplementationLimit`, which represents a hard resource cap that
/// must fail immediately rather than retrying.
///
/// # Arguments
///
/// * `err` - Error returned by evaluating `dfdl:outputValueCalc` or a dynamic delimiter expression.
///
/// # Returns
///
/// `true` if the caller should roll back to its suspension checkpoint and defer the term;
/// `false` if the error is fatal and must propagate immediately.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser Evaluation Order)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions and Forward References)
pub(super) fn is_suspendable_ovc_error(err: &DFDLError) -> bool {
    // Never retry hard implementation-limit failures even if marked retryable.
    err.kind != DFDLErrorKind::ImplementationLimit && err.is_suspension_retryable()
}

/// Dispatch context allowing `emit_missing_element_occurrences` to suspend cleanly in both
/// ordered and unordered sequences (`P2-33`).
///
/// When a synthesized default occurrence (or its dynamic separator) triggers a forward-reference
/// suspension, this enum determines whether tail capture resumes through `suspend_ovc_and_capture_tail`
/// (ordered) or `suspend_unordered_tail` (unordered).
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered Sequences)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
enum MissingSynthSuspCtx<'a, 'b> {
    /// Suspension context for an ordered sequence (`dfdl:sequenceKind="ordered"`).
    Ordered {
        /// Enclosing sequence parameters forwarded into tail capture.
        eval_args: &'a SequenceUnparseArgs<'a>,
        /// 0-based index of the current sequence member in `SequencePlan`.
        m_idx: usize,
        /// `true` if any member or occurrence after this synthesized slot can emit physical bits,
        /// controlling `trailingEmpty` / `trailingEmptyStrict` separator suppression.
        has_subsequent_output: bool,
        /// Accumulator receiving the captured root `DeferredSegment` and any nested tail segments.
        out_segs: &'b mut Vec<suspensions::DeferredSegment>,
    },
    /// Suspension context for an unordered sequence (`dfdl:sequenceKind="unordered"`).
    Unordered {
        /// Enclosing sequence parameters forwarded into unordered tail capture.
        eval_args: &'a SequenceUnparseArgs<'a>,
        /// 0-based index of the current sequence member whose missing occurrences are synthesized.
        m_idx: usize,
        /// Mutable per-member emitted occurrence counts maintained across the unordered sequence.
        counts: &'b mut Vec<usize>,
        /// Accumulator receiving the captured root `DeferredSegment` and any nested tail segments.
        out_segs: &'b mut Vec<suspensions::DeferredSegment>,
    },
}

/// Immutable sequence configuration and ambient context passed across ordered, unordered, and
/// suspension-replay unparsing helpers.
///
/// Captures the pre-evaluated separator string (`sep_opt` / `sep_is_evaluated`) and the enclosing
/// sequence's own `dfdl:occursIndex()` context so nested expressions see consistent framing and
/// indexing state across synchronous execution, tail capture, and deferred segment replay.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
#[derive(Clone, Copy)]
pub(crate) struct SequenceUnparseArgs<'a> {
    /// Semantic term representing the enclosing `<xs:sequence>` or resolved group reference.
    pub(crate) term: &'a SemanticTerm,
    /// Precompiled sequence plan holding members, separator policy, and sequence kind.
    pub(crate) seq: &'a SequencePlan,
    /// Complex infoset element whose children are being unparsed by this sequence.
    pub(crate) parent_elem: &'a InfosetElement,
    /// Active raw or pre-evaluated separator string (`None` when the sequence is unseparated).
    pub(crate) sep_opt: Option<&'a str>,
    /// DFDL `dfdl:separatorPosition` (`Prefix`, `Infix`, or `Postfix`).
    pub(crate) sep_pos: SeparatorPosition,
    /// 1-based `dfdl:occursIndex()` active on the enclosing sequence itself (`P1-43`).
    pub(crate) seq_occurs_index: usize,
    /// Whether the enclosing sequence is in an array context for `dfdl:occursIndex()` (`P1-43`).
    pub(crate) seq_in_array_context: bool,
    /// Whether `sep_opt` has already been evaluated and must not be re-parsed as expression syntax (`P1-15`).
    pub(crate) sep_is_evaluated: bool,
}

/// Snapshot of a single `VariableMap` slot overwritten when preparing a deferred segment for replay.
///
/// Tuples store `(variable_index, prior_tail_value, prior_tail_state)` so `restore_unupdated_tail_vars`
/// can restore tail-scoped mutations if resolving the suspended segment did not define that variable.
type TailVarSnapshot = (
    usize,
    Option<DfdlValue>,
    dfdl_core::expr::variables::VariableState,
);

/// Request parameters for emitting synthesized missing element occurrences (`dfdl:occursCountKind`
/// or `minOccurs` padding when infoset occurrences are absent).
///
/// Covers half-open 0-based indices `[start_occ..end_occ)`. When `start_occ >= end_occ`,
/// `emit_missing_element_occurrences` becomes a no-op and returns `Ok(false)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Defaulting and Missing Elements)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurrences)
pub(super) struct MissingOccurrenceRequest<'a> {
    /// Schema `NodeId` of the sequence member element being synthesized.
    pub member_id: NodeId,
    /// Qualified element name assigned to each synthesized `InfosetElement`.
    pub elem_name: &'a dfdl_core::types::QName,
    /// Inclusive 0-based starting occurrence index to synthesize.
    pub start_occ: usize,
    /// Exclusive 0-based ending occurrence index (`[start_occ..end_occ)`).
    pub end_occ: usize,
    /// `true` when the schema member is an array (`maxOccurs > 1` or `unbounded`), enabling 1-based `occursIndex`.
    pub is_array: bool,
    /// `true` when this occurrence comes from a hidden group (`dfdl:hiddenGroupRef`), recording values for OVC lookup.
    pub is_hidden: bool,
    /// Precomputed `ElementState` (default value or nilled state) for simple elements; `None` for complex elements.
    pub synth_state_opt: Option<ElementState>,
}

/// Origin checkpoint and framing state captured at the exact moment a forward-referencing term suspends.
///
/// Consumed by `prepare_tail_capture` to rewind the main `BitWriter`, construct a `SuspendedOvc`,
/// and configure how leading/trailing separators are handled in the deferred segment and speculative tail.
///
/// Exactly one of three suspension modes applies per origin:
/// - **Leading separator suspension** (`write_leading_prefix_infix = true`, `child_elem = None`):
///   only the dynamic `Prefix`/`Infix` separator is deferred in this segment; the element itself
///   runs at the start of the captured tail with `skip_next_leading_sep = true`.
/// - **Element/group suspension** (`write_leading_prefix_infix = false`, `write_only_postfix = false`):
///   the element or group body is deferred in this segment; `pre_sep_cp` allows replay to suppress
///   the preceding separator if the resolved item emits 0 bits.
/// - **Trailing postfix suspension** (`write_only_postfix = true`, `child_elem = None`):
///   the element body succeeded synchronously and only its trailing dynamic `Postfix` separator is
///   deferred in this segment.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
pub(super) struct TailCaptureOrigin {
    /// 0-based index of the suspended member within `SequencePlan::members`.
    pub m_idx: usize,
    /// Schema `NodeId` of the suspended element, group, or separator-owning member.
    pub member_id: NodeId,
    /// `BitWriter` checkpoint immediately before the suspended item (or suspended separator) began.
    pub writer_cp: dfdl_core::io::traits::Checkpoint,
    /// Optional `BitWriter` checkpoint taken before a preceding `Prefix`/`Infix` separator so
    /// separator suppression can roll back that separator if the suspended term resolves to 0 bits.
    pub pre_sep_cp: Option<dfdl_core::io::traits::Checkpoint>,
    /// `true` when suspension occurred while evaluating a dynamic leading `Prefix`/`Infix` separator
    /// rather than the element/group body itself.
    pub write_leading_prefix_infix: bool,
    /// `true` when the element body already succeeded and only its trailing dynamic `Postfix` separator suspended.
    pub write_only_postfix: bool,
    /// 1-based `dfdl:occursIndex()` predicate for array occurrences; `None` for scalar items or groups.
    pub occurs_index: Option<usize>,
    /// Cloned `InfosetElement` when the suspended term is a concrete or synthesized element; `None` for groups/separators.
    pub child_elem: Option<InfosetElement>,
    /// Parent `child_cursor` snapshot before unparsing a nested group so replay starts at the same child offset.
    pub parent_child_cursor: usize,
    /// `true` if subsequent non-empty output follows this item, preventing `trailingEmpty` postfix suppression.
    pub leading_postfix_has_subsequent: bool,
}

/// Remaining intra-member continuation slices passed into `suspend_ovc_and_capture_tail` for ordered sequences.
///
/// At most one of these slices is typically populated depending on whether the suspension happened
/// on an infoset-present array item, a synthesized missing occurrence, or an omitted implicit slot.
pub(super) struct OrderedTailContinuation {
    /// Remaining infoset-backed occurrences for the current array member (`next_child_idx..c_end`).
    pub remaining_member_children: Option<suspensions::RemainingMemberSlice>,
    /// Remaining synthesized missing occurrences (`next_occ..end_occ`) after a suspended default element.
    pub remaining_synth: Option<suspensions::RemainingSynthSlice>,
    /// Remaining omitted implicit element slots `(member_id, remaining_count, has_subsequent_output)`.
    pub remaining_omitted_slots: Option<(NodeId, usize, bool)>,
}

/// Remaining continuation state passed into `suspend_unordered_tail` for unordered sequences.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
pub(super) struct UnorderedTailContinuation<'a> {
    /// Mutable slice of already-emitted occurrence counts indexed by member position.
    pub counts: &'a mut [usize],
    /// Remaining synthesized missing occurrences for the currently suspended member, if any.
    pub remaining_synth: Option<suspensions::RemainingSynthSlice>,
    /// Member index associated with `remaining_synth` when resuming missing-occurrence synthesis.
    pub unordered_missing_m_idx: Option<usize>,
    /// `true` if the unordered infoset-child pass must resume before finishing missing-occurrence synthesis.
    pub run_child_loop: bool,
    /// 0-based member index at which to resume scanning for missing occurrences after `remaining_synth`.
    pub start_missing_m_idx: usize,
}

/// Input specification for `capture_sequence_tail` when serializing an ordered post-suspension tail.
///
/// Configures the isolated `BitWriter` offset/bit-order (`tail_base_bit`, `tail_init_bo`), resumes
/// any partial intra-member slices in `cont` before iterating `next_m_idx..`, and propagates nested
/// suspensions into `out_segments`.
pub(super) struct SequenceTailCaptureSpec<'a, 'b> {
    /// 0-based sequence member index where tail capture resumes (either `m_idx` or `m_idx + 1`).
    pub next_m_idx: usize,
    /// Intra-member continuation slices remaining for the suspended member before advancing to `next_m_idx`.
    pub cont: OrderedTailContinuation,
    /// Running count of separated elements emitted across the enclosing sequence.
    pub total_element_count: &'a mut usize,
    /// Accumulator receiving any nested `DeferredSegment`s discovered while capturing the tail.
    pub out_segments: &'b mut Vec<suspensions::DeferredSegment>,
    /// `true` when the tail sub-writer must emit the suspended member's deferred `Postfix` separator first.
    pub write_leading_postfix: bool,
    /// `true` when a suspended leading `Prefix`/`Infix` separator was deferred and must be skipped on the re-entered member.
    pub skip_next_leading_sep: bool,
    /// Speculative starting bit position (`start_pos + assumed_ovc_bits`) for aligning the tail sub-writer.
    pub tail_base_bit: usize,
    /// Initial `BitOrder` applied to the tail sub-writer at `tail_base_bit`.
    pub tail_init_bo: dfdl_core::io::traits::BitOrder,
}

/// Shared execution environment passed into `UnparserEngine::eval_suspended_segment`.
///
/// Bundles the converged delimiter, variable, OVC, start-bit, and content-length state available
/// at the current suspension replay pass.
pub(super) struct SegmentEvalEnv<'a> {
    /// Active delimiter stack threaded in and out of the isolated sub-engine.
    pub shared_delims: &'a mut Vec<crate::ActiveDelimiter>,
    /// Variable map reflecting all assignments committed prior to this segment.
    pub active_vmap: Option<&'a dfdl_core::expr::variables::VariableMap>,
    /// Converged `dfdl:outputValueCalc` values keyed by canonical infoset path.
    pub ovc_values: &'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    /// Recorded start bit offsets keyed by canonical infoset path for `dfdl:contentLength` / bit-pos lookups.
    pub unparsed_start_bits: &'a alloc::collections::BTreeMap<alloc::string::String, usize>,
    /// Optional cached content-length map propagated from earlier unparsed siblings/tails.
    pub clen_cache: Option<&'a dfdl_expression::context::ContentLengthCache>,
    /// Variable `QName`s explicitly reset in the tail so they must revert to `tail_start_vmap` before evaluation.
    pub reset_var_qnames: &'a [dfdl_core::types::QName],
    /// `true` in `ReplayMode::Ordered` to fall back to a synthetic empty parent when replaying non-element terms without `child_elem`.
    pub allow_empty_parent_fallback: bool,
}

/// Serialized bit-level output chunk returned by `eval_suspended_segment`.
///
/// Tuple fields in order:
/// 0. `Vec<u8>` — flushed byte buffer containing the encoded bits.
/// 1. `usize` — exact number of significant bits encoded (`bits`).
/// 2. `usize` — leading bit-in-byte offset (`start_bit_pos % 8`, in `0..8`).
/// 3. `BitOrder` — bit order active at the start of the chunk.
/// 4. `BitOrder` — bit order active at the end of the chunk.
pub(super) type SuspendedChunk = (
    Vec<u8>,
    usize,
    usize,
    dfdl_core::io::traits::BitOrder,
    dfdl_core::io::traits::BitOrder,
);
/// Diagnostic delta `(validation_errors, warnings)` emitted while evaluating a single suspended segment.
pub(super) type SuspendedDiagnostics = (Vec<DFDLError>, Vec<alloc::string::String>);

/// Complete result produced by evaluating one `DeferredSegment` inside `eval_suspended_segment`.
///
/// Bundles the serialized bit slice (`chunk`) together with all state deltas (`var_updates`,
/// `ovc_updates`, `start_bits_updates`, `diags`, `post_vm`, `post_clen_cache`) so `resolve_suspensions`
/// can either commit the segment directly or detect width/variable/suppression conflicts requiring
/// another fixed-point replay pass.
pub(super) struct EvaluatedSegment {
    /// Serialized bit chunk and alignment/bit-order metadata for splicing into the output stream.
    pub chunk: SuspendedChunk,
    /// `dfdl:setVariable` / `newVariableInstance` state deltas committed by the suspended term itself.
    pub var_updates: Vec<suspensions::ResolvedVarUpdate>,
    /// Newly recorded or updated `dfdl:outputValueCalc` entries keyed by canonical infoset path.
    pub ovc_updates: Vec<(alloc::string::String, DfdlValue)>,
    /// Newly recorded element start-bit positions keyed by canonical infoset path.
    pub start_bits_updates: Vec<(alloc::string::String, usize)>,
    /// Updated parent `child_cursor` when the evaluated segment was a nested group term.
    pub replayed_group_cursor: Option<usize>,
    /// Validation errors and warnings raised while evaluating the segment.
    pub diags: (Vec<DFDLError>, Vec<alloc::string::String>),
    /// `true` if resolving this segment left a tail-mutated variable in an undefined/conflicting state,
    /// requiring a full tail replay.
    pub later_var_conflict: bool,
    /// Post-evaluation `VariableMap` snapshot with untouched tail-reset variables restored.
    pub post_vm: Option<dfdl_core::expr::variables::VariableMap>,
    /// Post-evaluation `ContentLengthCache` produced by the isolated sub-engine.
    pub post_clen_cache: dfdl_expression::context::ContentLengthCache,
    /// Remaining `suspension_replay_budget` after evaluating the isolated sub-engine (`AUD-H08`).
    pub remaining_replay_budget: usize,
}

/// Replay mode differentiating ordered and unordered sequence suspension resolution.
///
/// Controls how `resolve_suspensions` handles parent-element fallbacks and tail re-capture when
/// a deferred segment's bit width or separator suppression forces a replay pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplayMode {
    /// Ordered sequence (`dfdl:sequenceKind="ordered"`), replaying via `capture_sequence_tail`.
    Ordered,
    /// Unordered sequence (`dfdl:sequenceKind="unordered"`), replaying via `unparse_unordered_sequence_members_with_counts`.
    Unordered,
}

/// Choice group unparsing and branch-selection helpers.
mod choice;
/// Emptiness and zero-length detection helpers for separator suppression.
mod emptiness;
/// Ordered sequence unparsing, separator emission, and missing-occurrence handling.
mod ordered;
/// Tail capture and multi-pass fixed-point suspension replay engine.
mod suspension_replay;
/// Re-export segment dependency ordering helper for unit tests.
#[cfg(test)]
pub(crate) use suspension_replay::order_ready_segments;
/// Unordered sequence unparsing and occurrence-count tracking.
mod unordered;

impl<'a> UnparserEngine<'a> {
    /// Synthesizes and unparses missing sequence element occurrences over `[start_occ..end_occ)`.
    ///
    /// Used when an infoset omits required or fixed/expression-counted occurrences, or hidden-group
    /// elements whose default/nilled values must still be written to the output bit stream. Handles
    /// leading `Prefix`/`Infix` separators, temporary 1-based `dfdl:occursIndex()` context binding,
    /// trailing `Postfix` separators, and forward-reference suspensions on either the element itself
    /// or a dynamic sequence separator.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence metadata and separator settings.
    /// * `req` - Range `[start_occ..end_occ)` (0-based), element identity, hidden flag, and optional
    ///   synthesized simple `ElementState`.
    /// * `total_element_count` - Running count of separated items emitted so far in the sequence;
    ///   incremented for each emitted occurrence (or adjusted on tail capture).
    /// * `susp_ctx` - Optional ordered or unordered suspension context enabling rollback and tail
    ///   capture when a forward-referencing OVC or dynamic separator suspends.
    ///
    /// # Returns
    ///
    /// - `Ok(true)` if an occurrence or dynamic separator suspended and captured the remaining tail
    ///   (caller must stop emitting subsequent occurrences in the current sequence pass).
    /// - `Ok(false)` if all occurrences in `[start_occ..end_occ)` emitted synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse, separator-write, hidden-value path recording, or
    /// suspension rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Defaulting and Missing Elements)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurrences)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    fn emit_missing_element_occurrences(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        req: MissingOccurrenceRequest<'_>,
        total_element_count: &mut usize,
        mut susp_ctx: Option<MissingSynthSuspCtx<'_, '_>>,
    ) -> DFDLResult<bool> {
        // Unpack request fields and precompute whether this member or dynamic separator can suspend.
        let seq_term = seq_args.term;
        let sep_opt = seq_args.sep_opt;
        let sep_pos = seq_args.sep_pos;
        let MissingOccurrenceRequest {
            member_id,
            elem_name,
            start_occ,
            end_occ,
            is_array,
            is_hidden,
            synth_state_opt,
        } = req;
        let can_suspend = self.core.schema.term_can_suspend_refined(member_id);
        let sep_is_dyn = matches!(seq_term.framing.separator, DelimiterKind::Dynamic);
        for occ in start_occ..end_occ {
            // Snapshot writer, variable, OVC, and diagnostic state before this occurrence.
            let cp = self.checkpoint_for_suspension();
            // Build the synthetic simple (default/nil) or complex infoset node for this slot.
            let dummy = match synth_state_opt {
                Some(ref state) => {
                    if let ElementState::Value(ref def_val) = state {
                        if is_hidden {
                            // Expose synthesized hidden values so downstream OVC expressions can read them.
                            self.record_synth_hidden_value(elem_name, occ, is_array, def_val)?;
                        }
                    }
                    let elem = InfosetElement::simple(elem_name.clone(), state.clone());
                    if is_hidden {
                        elem.with_hidden(true)
                    } else {
                        elem
                    }
                }
                None => {
                    let elem = InfosetElement::complex(elem_name.clone());
                    if is_hidden {
                        elem.with_hidden(true)
                    } else {
                        elem
                    }
                }
            };
            // Save ambient `occursIndex` state and compute 1-based predicate for array items.
            let prev_idx = self.core.current_occurs_index;
            let prev_arr = self.core.in_array_context;
            let occurs_idx = if is_array {
                Some(occ.saturating_add(1))
            } else {
                None
            };
            let pre_sep_cp = cp.writer_cp;
            // Emit leading Prefix or Infix separator before the synthesized occurrence.
            if let Some(sep) = sep_opt {
                if sep_pos == SeparatorPosition::Prefix
                    || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
                {
                    if self.control.skip_next_leading_sep {
                        // A suspended leading separator was already deferred at this slot on replay entry;
                        // consume the one-shot flag so subsequent occurrences emit separators normally.
                        self.control.skip_next_leading_sep = false;
                    } else if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                        // Roll back and defer from `occ` onward if a dynamic separator forward-references.
                        if sep_is_dyn && susp_ctx.is_some() && is_suspendable_ovc_error(&err) {
                            self.rollback_for_suspension(&cp, true)?;
                            match susp_ctx.take() {
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args,
                                    m_idx,
                                    has_subsequent_output,
                                    out_segs,
                                }) => {
                                    // Roll back to pre-separator checkpoint and mark `write_leading_prefix_infix` so
                                    // the deferred segment emits the leading separator once its expression resolves.
                                    // Preserve `[occ..end_occ)` so the deferred segment writes the separator and element.
                                    let rem_synth = Some(suspensions::RemainingSynthSlice {
                                        member_id,
                                        elem_name: elem_name.clone(),
                                        next_occ: occ,
                                        end_occ,
                                        is_array,
                                        is_hidden,
                                        synth_state_opt: synth_state_opt.clone(),
                                        has_subsequent_output,
                                    });
                                    let start_child_cursor = self.child_cursor;
                                    self.suspend_ovc_and_capture_tail(
                                        eval_args,
                                        TailCaptureOrigin {
                                            m_idx,
                                            member_id,
                                            writer_cp: pre_sep_cp,
                                            pre_sep_cp: None,
                                            write_leading_prefix_infix: true,
                                            write_only_postfix: false,
                                            occurs_index: occurs_idx,
                                            child_elem: None,
                                            parent_child_cursor: start_child_cursor,
                                            leading_postfix_has_subsequent: has_subsequent_output
                                                || occ.saturating_add(1) < end_occ,
                                        },
                                        OrderedTailContinuation {
                                            remaining_member_children: None,
                                            remaining_synth: rem_synth,
                                            remaining_omitted_slots: None,
                                        },
                                        total_element_count,
                                        out_segs,
                                    )?;
                                    return Ok(true);
                                }
                                Some(MissingSynthSuspCtx::Unordered {
                                    eval_args,
                                    m_idx,
                                    counts,
                                    out_segs,
                                }) => {
                                    // Unordered sequence suspension before separator: record `m_idx` and resume remaining
                                    // missing members from `m_idx + 1` once `[occ..end_occ)` finishes in the segment.
                                    // Capture the unordered tail starting from `occ` at `m_idx`.
                                    let rem_synth = Some(suspensions::RemainingSynthSlice {
                                        member_id,
                                        elem_name: elem_name.clone(),
                                        next_occ: occ,
                                        end_occ,
                                        is_array,
                                        is_hidden,
                                        synth_state_opt: synth_state_opt.clone(),
                                        has_subsequent_output: false,
                                    });
                                    self.suspend_unordered_tail(
                                        eval_args,
                                        TailCaptureOrigin {
                                            m_idx,
                                            member_id,
                                            writer_cp: pre_sep_cp,
                                            pre_sep_cp: None,
                                            write_leading_prefix_infix: true,
                                            write_only_postfix: false,
                                            occurs_index: occurs_idx,
                                            child_elem: None,
                                            parent_child_cursor: self.child_cursor,
                                            leading_postfix_has_subsequent: occ.saturating_add(1)
                                                < end_occ,
                                        },
                                        UnorderedTailContinuation {
                                            counts,
                                            remaining_synth: rem_synth,
                                            unordered_missing_m_idx: Some(m_idx),
                                            run_child_loop: false,
                                            start_missing_m_idx: m_idx.saturating_add(1),
                                        },
                                        total_element_count,
                                        out_segs,
                                    )?;
                                    return Ok(true);
                                }
                                None => {}
                            }
                        }
                        return Err(err);
                    }
                }
            }
            // Snapshot the writer position *after* any leading separator so an element-body suspension
            // rolls back `self` to `cp` (undoing the separator) while retaining `writer_cp` / `pre_sep_cp`
            // semantics for replay suppression.
            // Capture post-separator writer position in case the element body itself suspends.
            let writer_cp = self.writer.checkpoint();
            // Temporarily bind 1-based `dfdl:occursIndex()` if this synthesized node belongs to an array.
            if let Some(oi) = occurs_idx {
                self.core.current_occurs_index = oi;
                self.core.in_array_context = true;
            }
            let res = self.unparse_element_with_index(member_id, &dummy, occurs_idx);
            // Always restore the enclosing `occursIndex` context regardless of element outcome.
            self.core.current_occurs_index = prev_idx;
            self.core.in_array_context = prev_arr;
            if let Err(err) = res {
                // Element body suspended: keep `dummy` on the DeferredSegment and slice `[occ + 1..end_occ)`.
                if can_suspend && is_suspendable_ovc_error(&err) {
                    self.rollback_for_suspension(&cp, false)?;
                    match susp_ctx.take() {
                        Some(MissingSynthSuspCtx::Ordered {
                            eval_args,
                            m_idx,
                            has_subsequent_output,
                            out_segs,
                        }) => {
                            // Roll back before the separator when `can_suspend` is true; `pre_sep_cp` lets
                            // replay suppress an infix/prefix separator if `dummy` evaluates to 0 bits.
                            // `rem_synth` holds `[occ + 1..end_occ)` if additional synthesized slots remain.
                            let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                suspensions::RemainingSynthSlice {
                                    member_id,
                                    elem_name: elem_name.clone(),
                                    next_occ: occ.saturating_add(1),
                                    end_occ,
                                    is_array,
                                    is_hidden,
                                    synth_state_opt: synth_state_opt.clone(),
                                    has_subsequent_output,
                                }
                            });
                            let start_child_cursor = self.child_cursor;
                            self.suspend_ovc_and_capture_tail(
                                eval_args,
                                TailCaptureOrigin {
                                    m_idx,
                                    member_id,
                                    writer_cp,
                                    pre_sep_cp: Some(pre_sep_cp),
                                    write_leading_prefix_infix: false,
                                    write_only_postfix: false,
                                    occurs_index: occurs_idx,
                                    child_elem: Some(dummy),
                                    parent_child_cursor: start_child_cursor,
                                    leading_postfix_has_subsequent: has_subsequent_output
                                        || occ.saturating_add(1) < end_occ,
                                },
                                OrderedTailContinuation {
                                    remaining_member_children: None,
                                    remaining_synth: rem_synth,
                                    remaining_omitted_slots: None,
                                },
                                total_element_count,
                                out_segs,
                            )?;
                            return Ok(true);
                        }
                        Some(MissingSynthSuspCtx::Unordered {
                            eval_args,
                            m_idx,
                            counts,
                            out_segs,
                        }) => {
                            // Unordered element-body suspension: `dummy` stays on `TailCaptureOrigin`, while
                            // `rem_synth` carries `[occ + 1..end_occ)` and `start_missing_m_idx` advances past `m_idx`.
                            let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                suspensions::RemainingSynthSlice {
                                    member_id,
                                    elem_name: elem_name.clone(),
                                    next_occ: occ.saturating_add(1),
                                    end_occ,
                                    is_array,
                                    is_hidden,
                                    synth_state_opt: synth_state_opt.clone(),
                                    has_subsequent_output: false,
                                }
                            });
                            self.suspend_unordered_tail(
                                eval_args,
                                TailCaptureOrigin {
                                    m_idx,
                                    member_id,
                                    writer_cp,
                                    pre_sep_cp: Some(pre_sep_cp),
                                    write_leading_prefix_infix: false,
                                    write_only_postfix: false,
                                    occurs_index: occurs_idx,
                                    child_elem: Some(dummy),
                                    parent_child_cursor: self.child_cursor,
                                    leading_postfix_has_subsequent: occ.saturating_add(1) < end_occ,
                                },
                                UnorderedTailContinuation {
                                    counts,
                                    remaining_synth: rem_synth,
                                    unordered_missing_m_idx: Some(m_idx),
                                    run_child_loop: false,
                                    start_missing_m_idx: m_idx.saturating_add(1),
                                },
                                total_element_count,
                                out_segs,
                            )?;
                            return Ok(true);
                        }
                        None => {}
                    }
                }
                return Err(err);
            }
            // Checkpoint after element emission so a suspended Postfix separator leaves element bits intact.
            let post_cp = self.checkpoint_for_suspension();
            if let Some(sep) = sep_opt {
                if sep_pos == SeparatorPosition::Postfix {
                    if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                        // Only the trailing postfix separator suspended (`write_only_postfix: true`).
                        if sep_is_dyn && susp_ctx.is_some() && is_suspendable_ovc_error(&err) {
                            self.rollback_for_suspension(&post_cp, true)?;
                            match susp_ctx.take() {
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args,
                                    m_idx,
                                    has_subsequent_output,
                                    out_segs,
                                }) => {
                                    // Element bits stay committed in the main writer; capture only the postfix
                                    // separator (`write_only_postfix: true`) plus remaining `[occ + 1..end_occ)` tail.
                                    let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: elem_name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ,
                                            is_array,
                                            is_hidden,
                                            synth_state_opt: synth_state_opt.clone(),
                                            has_subsequent_output,
                                        }
                                    });
                                    let start_child_cursor = self.child_cursor;
                                    self.suspend_ovc_and_capture_tail(
                                        eval_args,
                                        TailCaptureOrigin {
                                            m_idx,
                                            member_id,
                                            writer_cp: post_cp.writer_cp,
                                            pre_sep_cp: None,
                                            write_leading_prefix_infix: false,
                                            write_only_postfix: true,
                                            occurs_index: occurs_idx,
                                            child_elem: None,
                                            parent_child_cursor: start_child_cursor,
                                            leading_postfix_has_subsequent: has_subsequent_output
                                                || occ.saturating_add(1) < end_occ,
                                        },
                                        OrderedTailContinuation {
                                            remaining_member_children: None,
                                            remaining_synth: rem_synth,
                                            remaining_omitted_slots: None,
                                        },
                                        total_element_count,
                                        out_segs,
                                    )?;
                                    return Ok(true);
                                }
                                Some(MissingSynthSuspCtx::Unordered {
                                    eval_args,
                                    m_idx,
                                    counts,
                                    out_segs,
                                }) => {
                                    // Unordered postfix suspension: commit element bits and defer only the
                                    // trailing postfix separator (`write_only_postfix: true`) and remaining slots.
                                    let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: elem_name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ,
                                            is_array,
                                            is_hidden,
                                            synth_state_opt: synth_state_opt.clone(),
                                            has_subsequent_output: false,
                                        }
                                    });
                                    self.suspend_unordered_tail(
                                        eval_args,
                                        TailCaptureOrigin {
                                            m_idx,
                                            member_id,
                                            writer_cp: post_cp.writer_cp,
                                            pre_sep_cp: None,
                                            write_leading_prefix_infix: false,
                                            write_only_postfix: true,
                                            occurs_index: occurs_idx,
                                            child_elem: None,
                                            parent_child_cursor: self.child_cursor,
                                            leading_postfix_has_subsequent: occ.saturating_add(1)
                                                < end_occ,
                                        },
                                        UnorderedTailContinuation {
                                            counts,
                                            remaining_synth: rem_synth,
                                            unordered_missing_m_idx: Some(m_idx),
                                            run_child_loop: false,
                                            start_missing_m_idx: m_idx.saturating_add(1),
                                        },
                                        total_element_count,
                                        out_segs,
                                    )?;
                                    return Ok(true);
                                }
                                None => {}
                            }
                        }
                        return Err(err);
                    }
                }
            }
            // Count this synthesized occurrence toward sequence separator tracking.
            *total_element_count = total_element_count.saturating_add(1);
        }
        Ok(false)
    }

    /// Records a synthesized hidden-group element's default value in `self.ovc_values` keyed by
    /// its canonical infoset path.
    ///
    /// Hidden elements (`dfdl:hiddenGroupRef`) are absent from the input infoset, yet DFDL
    /// expressions (such as `dfdl:outputValueCalc` on an enclosing or sibling element) can still
    /// reference them by XPath during unparsing. Recording the synthesized value makes those
    /// references resolvable in `ovc_values` without mutating the caller's read-only infoset tree.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the synthesized hidden element.
    /// * `occ_idx_0` - 0-based occurrence index of the synthesized slot (converted to 1-based predicate
    ///   when `is_array` is `true`).
    /// * `is_array` - Whether the element is an array requiring a `[1..n]` occurrence predicate.
    /// * `val` - Synthesized typed `DfdlValue` to associate with the element's path.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the path-keyed value has been inserted into `self.ovc_values`.
    ///
    /// # Errors
    ///
    /// Returns an error if constructing the current infoset path or pushing the child step fails
    /// (for example, exceeding path depth limits).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser OVC Evaluation)
    pub(crate) fn record_synth_hidden_value(
        &mut self,
        name: &dfdl_core::types::QName,
        occ_idx_0: usize,
        is_array: bool,
        val: &DfdlValue,
    ) -> DFDLResult<()> {
        // Build the canonical path for the current parent plus this synthesized child step.
        let mut path = self.try_current_infoset_path()?;
        let occ_pred = is_array.then_some(occ_idx_0.saturating_add(1));
        path.try_push_step(super::path_step_from_stack(
            &name.local_name,
            name.namespace.as_deref(),
            occ_pred,
        ))?;
        // Store the formatted path string in `ovc_values` (tracked by `UndoMap` for rollback).
        self.ovc_values
            .insert(alloc::format!("{}", path), val.clone());
        Ok(())
    }

    /// Emits a synthetic `dfdl:occursStopValue` sentinel element with `execute_set_variables` and
    /// facet validation side effects suppressed.
    ///
    /// Selects the first whitespace-delimited token from `dfdl:occursStopValue`, decodes DFDL
    /// character/raw-byte entities (`%ES;`, `%#rXX;`, `%NL;`, or literal text), coerces the token
    /// into a `DfdlValue` matching the member's `DfdlSimpleType`, and unparses it under
    /// `suppress_stop_value_side_effects = true`.
    ///
    /// # Arguments
    ///
    /// * `member_id` - Schema `NodeId` of the array element with `dfdl:occursCountKind="stopValue"`.
    ///
    /// # Returns
    ///
    /// `Ok(())` if `member_id` is absent from the schema (no-op) or the stop-value element was
    /// emitted successfully.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if `dfdl:occursStopValue` is missing or invalid for the
    /// element's simple type, or propagates delimiter-encoding / element-unparse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Entities)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="stopValue"` and `occursStopValue`)
    pub(crate) fn emit_direct_stop_value(&mut self, member_id: NodeId) -> DFDLResult<()> {
        let Some(m_term) = self.core.schema.semantic_term(member_id) else {
            return Ok(());
        };
        // Require a configured precompiled `StopValuePlan` on stopValue-counted elements (`SIR-02`).
        let Some(stop_plan) = m_term
            .extended_framing(self.core.schema)
            .and_then(|fe| fe.occurs_stop_value_plan.as_deref())
        else {
            return Err(DFDLError::unparse_static(
                dfdl_core::UnparseKind::General,
                "Unparse Error: occursCountKind='stopValue' requires dfdl:occursStopValue",
            ));
        };
        // DFDL §16.1: unparsing writes the first whitespace-separated token in `occursStopValue`.
        let first_alt_opt = stop_plan.alternatives.first();
        let prev_raw_stop = self.raw_stop_bytes_override.take();
        let m_simple_type = m_term.simple_type();
        let positive_int = m_term.is_positive_integer();
        let stop_val = if let Some(alt) = first_alt_opt {
            if alt.is_es {
                // Empty-string entity `%ES;` maps directly to empty calendar placeholder or pre-coerced value.
                match m_simple_type {
                    Some(dfdl_core::infoset::DfdlSimpleType::Date) => {
                        DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(""))
                    }
                    Some(dfdl_core::infoset::DfdlSimpleType::Time) => {
                        DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(""))
                    }
                    Some(dfdl_core::infoset::DfdlSimpleType::DateTime) => {
                        DfdlValue::DateTime(dfdl_core::infoset::CalendarDateTime::from(""))
                    }
                    Some(st) => alt.typed_value.clone().ok_or_else(|| {
                        DFDLError::unparse(
                            dfdl_core::UnparseKind::InvalidBooleanLexical,
                            &alloc::format!(
                                "Unparse Error: Invalid dfdl:occursStopValue '{}' for {:?}",
                                alt.token,
                                st
                            ),
                        )
                    })?,
                    None => DfdlValue::String(alloc::string::String::new()),
                }
            } else if alt.has_raw_byte {
                // Raw byte entities (`%#rXX;`) bypass charset decoding via `raw_stop_bytes_override` for non-hexBinary types.
                let raw_bytes = self.encode_unparse_delimiter_bytes(&alt.token, m_term)?;
                let is_hex_binary =
                    m_simple_type == Some(dfdl_core::infoset::DfdlSimpleType::HexBinary);
                if is_hex_binary {
                    DfdlValue::HexBinary(raw_bytes)
                } else {
                    // Non-hexBinary types cannot carry arbitrary raw bytes as a typed `DfdlValue`; stash the
                    // encoded bytes in `raw_stop_bytes_override` and pass a type-compatible dummy value.
                    self.raw_stop_bytes_override = Some(raw_bytes);
                    match m_simple_type {
                        Some(
                            dfdl_core::infoset::DfdlSimpleType::Int
                            | dfdl_core::infoset::DfdlSimpleType::Long
                            | dfdl_core::infoset::DfdlSimpleType::Short
                            | dfdl_core::infoset::DfdlSimpleType::Byte
                            | dfdl_core::infoset::DfdlSimpleType::Integer,
                        ) => DfdlValue::Int(0),
                        Some(
                            dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                            | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger,
                        ) => DfdlValue::UnsignedInt(0),
                        Some(dfdl_core::infoset::DfdlSimpleType::Boolean) => {
                            DfdlValue::Boolean(false)
                        }
                        _ => DfdlValue::String(alloc::string::String::new()),
                    }
                }
            } else if alt.has_nl {
                // Only unescaped `%NL;` requires runtime `outputNewLine` resolution before coercion.
                let nl = self.resolve_output_new_line(m_term)?;
                let mut stop_str = alloc::string::String::new();
                for piece in super::framing::decode_unparse_delimiter_pieces(&alt.token, &nl) {
                    if let super::framing::UnparseDelimPiece::Text(t) = piece {
                        stop_str.push_str(&t);
                    }
                }
                match m_simple_type {
                    Some(dfdl_core::infoset::DfdlSimpleType::Date) => {
                        DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(stop_str))
                    }
                    Some(dfdl_core::infoset::DfdlSimpleType::Time) => {
                        DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(stop_str))
                    }
                    Some(dfdl_core::infoset::DfdlSimpleType::DateTime) => {
                        DfdlValue::DateTime(dfdl_core::infoset::CalendarDateTime::from(stop_str))
                    }
                    Some(st) => {
                        dfdl_kernel::shared::coercion::parse_typed_literal_token_with_positive(
                            &stop_str,
                            st,
                            positive_int,
                        )
                        .ok_or_else(|| {
                            DFDLError::unparse(
                                dfdl_core::UnparseKind::ConversionFailed,
                                &alloc::format!(
                                    "Unparse Error: Invalid dfdl:occursStopValue '{}' for {:?}",
                                    alt.token,
                                    st
                                ),
                            )
                        })?
                    }
                    None => DfdlValue::String(stop_str),
                }
            } else {
                // Common fast path: reuse pre-decoded text and pre-coerced `typed_value` from SIR.
                match m_simple_type {
                    Some(dfdl_core::infoset::DfdlSimpleType::Date) => DfdlValue::Date(
                        dfdl_core::infoset::CalendarDate::from(alt.decoded_text.as_ref()),
                    ),
                    Some(dfdl_core::infoset::DfdlSimpleType::Time) => DfdlValue::Time(
                        dfdl_core::infoset::CalendarTime::from(alt.decoded_text.as_ref()),
                    ),
                    Some(dfdl_core::infoset::DfdlSimpleType::DateTime) => DfdlValue::DateTime(
                        dfdl_core::infoset::CalendarDateTime::from(alt.decoded_text.as_ref()),
                    ),
                    Some(st) => alt.typed_value.clone().ok_or_else(|| {
                        DFDLError::unparse(
                            dfdl_core::UnparseKind::ConversionFailed,
                            &alloc::format!(
                                "Unparse Error: Invalid dfdl:occursStopValue '{}' for {:?}",
                                alt.token,
                                st
                            ),
                        )
                    })?,
                    None => {
                        DfdlValue::String(alloc::string::String::from(alt.decoded_text.as_ref()))
                    }
                }
            }
        } else {
            // Empty `occursStopValue=""` list behaves identically to an empty stop token.
            match m_simple_type {
                Some(dfdl_core::infoset::DfdlSimpleType::Date) => {
                    DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(""))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::Time) => {
                    DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(""))
                }
                Some(dfdl_core::infoset::DfdlSimpleType::DateTime) => {
                    DfdlValue::DateTime(dfdl_core::infoset::CalendarDateTime::from(""))
                }
                Some(st) => dfdl_kernel::shared::coercion::parse_typed_literal_token_with_positive(
                    "",
                    st,
                    positive_int,
                )
                .ok_or_else(|| {
                    DFDLError::unparse(
                        dfdl_core::UnparseKind::ConversionFailed,
                        &alloc::format!(
                            "Unparse Error: Invalid dfdl:occursStopValue '' for {:?}",
                            st
                        ),
                    )
                })?,
                None => DfdlValue::String(alloc::string::String::new()),
            }
        };
        let stop_elem = InfosetElement::simple(m_term.name.clone(), ElementState::Value(stop_val));
        // Suppress variable mutations and facet validation while unparsing the synthetic sentinel,
        // then always restore prior flags and raw-byte override state.
        let prev_suppress = self.control.suppress_stop_value_side_effects;
        self.control.suppress_stop_value_side_effects = true;
        let res = self.unparse_element_with_index(member_id, &stop_elem, None);
        self.control.suppress_stop_value_side_effects = prev_suppress;
        self.raw_stop_bytes_override = prev_raw_stop;
        res
    }

    /// Emits the first configured `dfdl:occursStopValue` token and its sequence separator after
    /// unparsing an element with `dfdl:occursCountKind="stopValue"`.
    ///
    /// When `member_id` does not use `OccursCountKind::StopValue`, returns `Ok(false)` immediately.
    /// Otherwise emits any required leading `Prefix`/`Infix` separator, calls `emit_direct_stop_value`,
    /// writes any `Postfix` separator (suspending cleanly via `suspend_ovc_and_capture_tail` if a
    /// dynamic postfix separator forward-references and `out_segments` is `Some`), and increments
    /// `total_element_count`.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Enclosing sequence arguments and separator configuration.
    /// * `m_idx` - 0-based member index of `member_id` in the enclosing sequence.
    /// * `member_id` - Schema `NodeId` of the candidate `stopValue` member.
    /// * `total_element_count` - Running separated element counter incremented when the sentinel emits.
    /// * `out_segments` - Optional ordered-sequence `DeferredSegment` accumulator enabling dynamic
    ///   postfix separator suspension.
    ///
    /// # Returns
    ///
    /// - `Ok(true)` if a dynamic `Postfix` separator after the stop value suspended and captured the tail.
    /// - `Ok(false)` if no stop value was needed or the stop value and its separator emitted inline.
    ///
    /// # Errors
    ///
    /// Propagates errors from separator writing, `emit_direct_stop_value`, or suspension tail capture.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="stopValue"`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn emit_stop_value_if_needed(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        m_idx: usize,
        member_id: NodeId,
        total_element_count: &mut usize,
        out_segments: Option<&mut Vec<suspensions::DeferredSegment>>,
    ) -> DFDLResult<bool> {
        // Only members configured with `occursCountKind="stopValue"` require a trailing sentinel.
        let Some(m_term) = self.core.schema.semantic_term(member_id) else {
            return Ok(false);
        };
        if m_term.occurrence().map(|o| o.occurs_count_kind) != Some(OccursCountKind::StopValue) {
            return Ok(false);
        }
        let sep_is_dyn = matches!(eval_ctx.term.framing.separator, DelimiterKind::Dynamic);
        // Emit Prefix or Infix separator before the sentinel element itself.
        if let Some(sep) = eval_ctx.sep_opt {
            if eval_ctx.sep_pos == SeparatorPosition::Prefix
                || (eval_ctx.sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
            {
                self.write_sequence_separator(eval_ctx, sep)?;
            }
        }
        self.emit_direct_stop_value(member_id)?;
        // Emit trailing Postfix separator, suspending only that separator if dynamic evaluation blocks.
        if let Some(sep) = eval_ctx.sep_opt {
            if eval_ctx.sep_pos == SeparatorPosition::Postfix {
                let post_cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                    if let Some(segs) = out_segments {
                        // Defer only the dynamic Postfix separator (`write_only_postfix: true`) after
                        // rolling back to `post_cp`; the stop-value element itself remains emitted.
                        // `leading_postfix_has_subsequent` is `false` because the stop value ends the array.
                        if sep_is_dyn && is_suspendable_ovc_error(&err) {
                            self.rollback_for_suspension(&post_cp, true)?;
                            self.suspend_ovc_and_capture_tail(
                                eval_ctx,
                                TailCaptureOrigin {
                                    m_idx,
                                    member_id,
                                    writer_cp: post_cp.writer_cp,
                                    pre_sep_cp: None,
                                    write_leading_prefix_infix: false,
                                    write_only_postfix: true,
                                    occurs_index: None,
                                    child_elem: None,
                                    parent_child_cursor: self.child_cursor,
                                    leading_postfix_has_subsequent: false,
                                },
                                OrderedTailContinuation {
                                    remaining_member_children: None,
                                    remaining_synth: None,
                                    remaining_omitted_slots: None,
                                },
                                total_element_count,
                                segs,
                            )?;
                            return Ok(true);
                        }
                    }
                    return Err(err);
                }
            }
        }
        // Account for the emitted sentinel as a separated item in the enclosing sequence.
        *total_element_count = total_element_count.saturating_add(1);
        Ok(false)
    }

    /// Returns `true` if `member_id` is a non-nilled complex element whose empty content allows
    /// separator suppression under `dfdl:separatorSuppressionPolicy="anyEmpty"`.
    ///
    /// A nilled element carries nil representation (`dfdl:nilValue`) and therefore is never treated as
    /// empty for `anyEmpty` complex-element suppression. Both `child_elem.state.is_nil()` and an
    /// explicit `xsi:nil="true"` attribute (`nil_attribute == Some(true)`) exclude nilled elements.
    ///
    /// # Arguments
    ///
    /// * `child_elem` - Concrete infoset element occurrence being inspected.
    /// * `member_id` - Schema `NodeId` of the sequence member corresponding to `child_elem`.
    ///
    /// # Returns
    ///
    /// `true` when `child_elem` is non-nil and `member_id` resolves to an element with a complex
    /// type (`complex_child_id().is_some()`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Nil Value Properties)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator Suppression Policy `anyEmpty`)
    pub(super) fn is_non_nil_complex_element(
        &self,
        child_elem: &InfosetElement,
        member_id: NodeId,
    ) -> bool {
        // Reject both internal `ElementState::Nil` and explicit `xsi:nil="true"` attributes.
        !child_elem.state.is_nil()
            && child_elem.nil_attribute != Some(true)
            && self
                .core
                .schema
                .semantic_term(member_id)
                .is_some_and(|mt| mt.complex_child_id().is_some())
    }
}
