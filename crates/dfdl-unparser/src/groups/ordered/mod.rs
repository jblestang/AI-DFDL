//! Ordered sequence group unparsing, separator emission, suppression policies, and suspension integration.
//!
//! # Architecture Role
//!
//! This module implements unparsing for DFDL `<xs:sequence>` groups whose
//! `dfdl:sequenceKind` is `"ordered"` (and acts as the entry-point dispatcher in
//! `unparse_sequence_body` / `unparse_sequence_members` that hands off `"unordered"`
//! sequences to the unordered unparser and eligible static binary layouts to the
//! fused Phase B fixed-binary fast path).
//!
//! # Execution Paths
//!
//! 1. **Fixed-binary fast path (`try_unparse_fixed_binary_sequence`)**: When an
//!    unseparated ordered sequence has a precompiled `FixedBinarySequencePlan`, no
//!    facets requiring validation, matching bitstream `bitOrder`, and sufficient
//!    entry alignment, all child scalar values are pre-validated and encoded either
//!    into a 256-byte stack buffer (single `write_bytes` call) or in a validated
//!    two-pass bit-level loop without mutating `BitWriter` on fallback.
//! 2. **General ordered traversal (`unparse_sequence_members`)**: Iterates each
//!    compiled `SequenceMemberPlan` in schema declaration order, resolves dynamic
//!    `dfdl:separator` expressions inside the sequence's own `dfdl:occursIndex()`
//!    scope, computes trailing-output lookahead flags, handles absent and
//!    non-represented (`dfdl:inputValueCalc`) members, validates occurrence bounds,
//!    synthesizes missing required/hidden/default occurrences, emits omitted-slot
//!    separators, and captures forward-referencing `dfdl:outputValueCalc` tails into
//!    `DeferredSegment` records for multi-pass suspension resolution.
//!
//! # Key Invariants
//!
//! - **Zero-mutation fallback**: `try_unparse_fixed_binary_sequence` must never
//!   mutate `self.writer` or `self.child_cursor` if any child fails pre-checks.
//! - **Scoped `occursIndex()`**: Evaluating a sequence separator or writing a
//!   separator delimiter temporarily switches `current_occurs_index` and
//!   `in_array_context` to the enclosing sequence's own occurrence context, then
//!   restores the member's context.
//! - **Checkpointed rollback on suspension or suppression**: Every separator write
//!   and element unparse captures a `BitWriter` checkpoint so an OVC suspension or
//!   a zero-bit suppressed optional empty occurrence cleanly rewinds any tentative
//!   separator bytes.
//! - **Member-order cursor progression**: Each `SequenceMemberPlan` consumes a
//!   contiguous slice `[c_start..c_end)` from `parent_elem.children` starting at
//!   `self.child_cursor`, bounded by `sibling_name_cap` when consecutive schema
//!   members share an element QName.
//!
//! # Suspension & Tail-Capture Model
//!
//! Whenever a forward-referencing `dfdl:outputValueCalc` expression (or dynamic
//! `dfdl:separator`) cannot yet resolve, the ordered unparser rolls back the
//! suspended term's partial side effects and captures the remaining tail of the
//! sequence via `suspend_ovc_and_capture_tail` using one of three `TailCaptureOrigin`
//! modes:
//!
//! - **Leading separator (`write_leading_prefix_infix = true`)**: The dynamic
//!   `Prefix` or `Infix` separator suspended; the deferred segment emits the
//!   separator once resolved, and the captured tail starts with `skip_next_leading_sep`
//!   so the element body executes without duplicating the separator.
//! - **Element or group body (`write_leading_prefix_infix = false`,
//!   `write_only_postfix = false`)**: The element or nested group suspended; `pre_sep_cp`
//!   is retained so replay can roll back a preceding `Prefix`/`Infix` separator if
//!   the resolved item emits 0 bits and suppression applies.
//! - **Trailing postfix (`write_only_postfix = true`)**: The element or absent slot
//!   succeeded synchronously and only its trailing dynamic `Postfix` separator
//!   suspended into a deferred segment.
//!
//! # Separator Suppression Interaction
//!
//! Separator emission follows the four-state `separator_obligation` matrix
//! (`Absent`, `NonRepresented`, `RepresentedEmpty`, `RepresentedNonEmpty`) across
//! `Never`, `AnyEmpty`, `TrailingEmpty`, and `TrailingEmptyStrict`, accounting for
//! intra-array lookahead (`rest_empty`), sequence-level lookahead
//! (`SubsequentOutputFlags`), and `dfdl:occursStopValue` trailing sentinels.
//!
//! # Separator Position Semantics
//!
//! - **`Prefix`**: Emits a separator before every non-suppressed occurrence/slot.
//! - **`Infix`**: Emits a separator before an occurrence/slot only when
//!   `*total_element_count > 0` (at least one prior separated slot was emitted).
//! - **`Postfix`**: Emits a separator immediately after every non-suppressed
//!   occurrence/slot.
//!
//! # Module Collaborators
//!
//! - `groups::emptiness`: Computes `SubsequentOutputFlags`, `is_empty_infoset_element`,
//!   `find_child_elements_range_capped`, and `skip_term_children`.
//! - `groups::suspension_replay`: Implements `suspend_ovc_and_capture_tail` and
//!   multi-pass `resolve_suspensions`.
//! - `groups::unordered`: Handles `dfdl:sequenceKind="unordered"` sequences.
//! - `shared::binary_scalar`: Encodes integers, IEEE-754 floats, booleans, padded ASCII
//!   strings, and BCD calendar fields for the fixed-binary fast path.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values and missing elements)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Bit order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Byte order)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory text alignment)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Binary integers)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and justification)
//! - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence groups and separators)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered sequences)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`dfdl:separatorSuppressionPolicy`)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional elements)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward-referencing expressions and suspensions)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_sir::semantic::{
    DelimiterKind, EffectFlags, OccurrencePlan, SemanticTerm, SequenceMemberPlan, SequencePlan,
};
use dfdl_sir::types::{
    LengthKind, LengthUnits, NodeId, Representation, SeparatorSuppressionPolicy, SequenceKind,
};

use super::{ReplayMode, SequenceUnparseArgs};
use crate::{suspensions, UnparserEngine};

mod absent_and_bounds;
mod children;
mod fixed_binary;
mod separators;

/// Shared per-member execution context threaded through ordered-sequence helpers so helper
/// signatures remain compact without suppressing `clippy::too_many_arguments`.
///
/// Constructed once per `SequenceMemberPlan` iteration inside `unparse_sequence_members`
/// and passed by shared reference into non-represented, absent-member, and trailing-synthesis
/// helpers.
///
/// # Invariants
///
/// - `eval_ctx` always carries the already-resolved (or intentionally deferred dynamic) sequence
///   separator and the enclosing sequence's own `occursIndex` scope.
/// - `has_subsequent_output` is `true` whenever `separator_policy == Never` or a later sibling
///   member can emit non-empty physical bits.
pub(super) struct OrderedMemberCtx<'m> {
    /// Immutable sequence evaluation arguments (term, plan, parent infoset node, resolved
    /// separator string, separator position, and enclosing sequence `occursIndex` state).
    pub(super) eval_ctx: &'m SequenceUnparseArgs<'m>,
    /// 0-based index of this member within `SequencePlan::members`.
    pub(super) m_idx: usize,
    /// Schema `NodeId` identifying the sequence member (element, nested group, or group ref).
    pub(super) member_id: NodeId,
    /// Precompiled plan metadata for this member when invoked directly from the member loop;
    /// `None` when reconstructed inside `unparse_sequence_member_children` for trailing synthesis.
    pub(super) member_plan: Option<&'m SequenceMemberPlan>,
    /// Precompiled occurrence bounds and default-synthesis plan if `member_id` is an element;
    /// `None` for model-group members.
    pub(super) occ_plan: Option<&'m OccurrencePlan>,
    /// `true` if any subsequent sibling in the sequence can emit physical output under the active
    /// `separatorSuppressionPolicy`, preventing `trailingEmpty`/`trailingEmptyStrict` suppression.
    pub(super) has_subsequent_output: bool,
    /// `true` when the sequence's `dfdl:separator` is a runtime expression (`DelimiterKind::Dynamic`)
    /// whose evaluation may suspend on forward-referencing `dfdl:outputValueCalc` values.
    pub(super) sep_is_dyn: bool,
}

/// Per-occurrence execution state passed among `unparse_sequence_member_children` helpers.
///
/// Bundles the active infoset slice bounds, 0-based loop offset, 1-based `dfdl:occursIndex()`,
/// separator suppression lookahead, and the saved parent `occursIndex` state to restore after
/// processing or suspending the current occurrence.
///
/// # Invariants
///
/// - `prev_idx` and `prev_arr` must be restored into `self.core.current_occurs_index` and
///   `self.core.in_array_context` immediately after each occurrence finishes, suspends, or fails.
/// - `occurs_idx` is `Some(idx + 1)` whenever `slice_info.is_array` is `true`, and `None` for
///   scalar elements so `dfdl:occursIndex()` falls back to the enclosing array if any.
pub(super) struct ChildOccCtx<'c> {
    /// Enclosing sequence arguments including pre-resolved separator text and sequence scope.
    pub(super) eval_ctx: &'c SequenceUnparseArgs<'c>,
    /// Slice bounds `[c_start..c_end)` and continuation offset within `parent_elem.children`.
    pub(super) slice_info: suspensions::RemainingMemberSlice,
    /// 0-based index of the owning member in `SequencePlan::members`.
    pub(super) m_idx: usize,
    /// 0-based occurrence index within `children_slice` (`0..children_count`).
    pub(super) idx: usize,
    /// 1-based `dfdl:occursIndex()` predicate active while unparsing this occurrence (`Some(idx + 1)`
    /// when `is_array` is true, or `None` for scalar elements).
    pub(super) occurs_idx: Option<usize>,
    /// `true` if either a later sibling member or a subsequent non-empty occurrence of this same
    /// member will emit physical output.
    pub(super) child_has_subsequent: bool,
    /// `true` when the enclosing sequence uses a dynamic separator expression.
    pub(super) sep_is_dyn: bool,
    /// `true` when static analysis indicates this member (or a descendant) can suspend on an OVC
    /// forward reference.
    pub(super) can_suspend: bool,
    /// Saved `self.core.current_occurs_index` from before entering this occurrence's scope, restored on
    /// completion or error.
    pub(super) prev_idx: usize,
    /// Saved `self.core.in_array_context` from before entering this occurrence's scope, restored on
    /// completion or error.
    pub(super) prev_arr: bool,
}

impl<'a> UnparserEngine<'a> {
    /// Unparses ordered sequence members starting at `start_m_idx` until completion or suspension.
    ///
    /// Serves both the initial top-level pass (`start_m_idx == 0`) from `unparse_sequence_body`
    /// and tail-capture / suspension-replay passes resuming partway through `seq.members`.
    ///
    /// # Lookahead & Complexity
    ///
    /// - `compute_subsequent_output_flags` is invoked at most once per `unparse_sequence_members`
    ///   entry (and skipped entirely when unseparated or when `separator_policy == Never`), giving
    ///   each member constant-time trailing-output queries (`subsequent_flags.get(rel_idx)`).
    /// - `find_child_elements_range_capped` advances monotonically with `self.child_cursor`, so
    ///   present child slices are visited once in linear order across the sequence.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Sequence execution arguments (`term`, `seq`, `parent_elem`, separator metadata,
    ///   and enclosing `occursIndex` state).
    /// * `start_m_idx` - 0-based member index in `ctx.seq.members` from which to start or resume.
    /// * `total_element_count` - Running count of separated sequence slots already emitted (used to
    ///   suppress the leading `Infix` separator before the first emitted slot and track element
    ///   counts across suspension boundaries).
    /// * `out_segments` - Output vector receiving any captured `DeferredSegment` entries when an
    ///   OVC or dynamic-separator forward reference suspends execution.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all members from `start_m_idx` onward have been unparsed synchronously or the
    /// remaining tail has been captured into `out_segments`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on schema definition errors (e.g., invalid dynamic separator syntax),
    /// unparse bounds errors (`maxOccurs` exceeded or missing required non-defaultable element),
    /// writer I/O failures, or non-suspendable expression/unparse errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Ordered sequences)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Separator suppression policies)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered sequence dispatch)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(crate) fn unparse_sequence_members(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        start_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Resolve static or dynamic separator once in the enclosing sequence's own occursIndex scope.
        let (resolved_sep, sep_is_evaluated) =
            self.resolve_sequence_separator_for_unparse(ctx, start_m_idx)?;
        let eval_ctx = SequenceUnparseArgs {
            sep_opt: resolved_sep.as_deref(),
            sep_is_evaluated,
            ..*ctx
        };

        // On initial entry (start_m_idx == 0), dispatch unordered sequences or the unseparated
        // fixed-binary fast path before entering the general ordered member loop.
        if start_m_idx == 0 && eval_ctx.seq.kind == SequenceKind::Unordered {
            return self.unparse_unordered_sequence_members(&eval_ctx, total_element_count);
        }
        if start_m_idx == 0
            && eval_ctx.sep_opt.is_none()
            && self.try_unparse_fixed_binary_sequence(&eval_ctx, total_element_count)?
        {
            return Ok(());
        }

        // Slice remaining members from the resume index; an out-of-range start index is a no-op.
        let Some(member_slice) = eval_ctx.seq.members.get(start_m_idx..) else {
            return Ok(());
        };
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        let sep_policy = eval_ctx.seq.separator_policy;
        // Precompute whether each remaining member has subsequent non-empty physical output when
        // separator suppression is active; `Never` never suppresses so lookahead is skipped.
        let needs_trailing_check =
            eval_ctx.sep_opt.is_some() && sep_policy != SeparatorSuppressionPolicy::Never;
        let subsequent_flags = if needs_trailing_check {
            self.compute_subsequent_output_flags(
                eval_ctx.parent_elem,
                member_slice,
                self.child_cursor,
                sep_policy,
            )
        } else {
            super::emptiness::SubsequentOutputFlags::empty()
        };

        for (rel_idx, member_plan) in member_slice.iter().enumerate() {
            // Translate slice-relative offset into the absolute `SequencePlan::members` index.
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let member_id = member_plan.member_id;
            let member_plan = Some(member_plan);
            let occ_plan = self.core.schema.occurrence_plan(member_id);
            // When suppression is disabled (`Never`), treat every member as having subsequent
            // output so trailing suppression checks never fire.
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx)
            } else {
                true
            };
            // Locate the contiguous run of matching infoset children for this member starting at
            // `self.child_cursor`, capped when a later sibling shares the same element QName so
            // greedy QName matching does not consume a subsequent sibling's occurrences.
            let sibling_cap = member_plan.and_then(|mp| mp.sibling_name_cap);
            let (c_start, c_end) =
                self.find_child_elements_range_capped(eval_ctx.parent_elem, member_id, sibling_cap);
            let children_count = c_end.saturating_sub(c_start);
            // Package per-member metadata so helper methods share one immutable view.
            let member = OrderedMemberCtx {
                eval_ctx: &eval_ctx,
                m_idx,
                member_id,
                member_plan,
                occ_plan,
                has_subsequent_output,
                sep_is_dyn,
            };

            // Non-represented members (`dfdl:inputValueCalc` or zero-representation groups) emit no
            // bitstream bytes or separators and bypass normal absence/bounds handling.
            let is_non_repr_ivc = member_plan.is_some_and(|mp| mp.is_non_repr_ivc);
            if is_non_repr_ivc {
                // Early return means a child or group suspended and captured the remaining tail.
                if self.unparse_non_repr_sequence_member(
                    &member,
                    c_start,
                    c_end,
                    total_element_count,
                    out_segments,
                )? {
                    return Ok(());
                }
                continue;
            }

            // Members with zero matching infoset nodes follow absent-member rules (stopValue,
            // omitted implicit separator slots, default synthesis, or empty-group execution).
            if children_count == 0 {
                // Early return means absent-member handling (or a dynamic separator) suspended.
                if self.unparse_absent_sequence_member(
                    &member,
                    total_element_count,
                    out_segments,
                )? {
                    return Ok(());
                }
                continue;
            }

            // Validate `minOccurs`/`maxOccurs` rules for present occurrences before emitting bits.
            self.validate_present_element_bounds(member_id, eval_ctx.parent_elem, children_count)?;
            // Treat multiple present infoset children as an array even if schema fallback lacks
            // an `OccurrencePlan`, ensuring 1-based `occursIndex()` predicates remain consistent.
            let is_array = children_count > 1 || occ_plan.is_some_and(|occ| occ.is_array());
            // Default `minOccurs` to 1 when `occ_plan` is absent (non-element terms cannot reach here).
            let min_occurs = occ_plan.map_or(1, |occ| occ.min_occurs);
            // Unparse the contiguous `[c_start..c_end)` infoset slice starting at relative offset 0.
            self.unparse_sequence_member_children(
                &eval_ctx,
                suspensions::RemainingMemberSlice {
                    member_id,
                    c_start,
                    // Start at the first element in `[c_start..c_end)`.
                    next_child_idx: 0,
                    c_end,
                    // Controls 1-based `occursIndex` binding inside the occurrence loop.
                    is_array,
                    // Used at the end of the slice for trailing `minOccurs` synthesis.
                    min_occurs,
                    has_subsequent_output,
                },
                m_idx,
                total_element_count,
                out_segments,
            )?;
            // Tail capture inside `unparse_sequence_member_children` already unparsed the rest of
            // the sequence into `out_segments`, so stop the synchronous loop immediately.
            if !out_segments.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Returns the current infoset path used as the base anchor when creating `SuspendedOvc` records.
    ///
    /// # Returns
    ///
    /// An `InfosetPath` representing the active stack of element names and occurrence indices
    /// from the document root down to the enclosing parent element.
    ///
    /// # Errors
    ///
    /// Propagates path-construction errors from `try_current_infoset_path` (e.g., allocation or
    /// depth limits).
    pub(in crate::groups) fn current_ovc_base_path(
        &self,
    ) -> DFDLResult<dfdl_core::types::InfosetPath> {
        self.try_current_infoset_path()
    }

    /// Pre-checks static fixed-width binary members of an ordered unseparated sequence so
    /// invalid `dfdl:bitOrder` transitions off a byte boundary report an SDE before data validation (§11.3, §11.4).
    ///
    /// Simulates the static bit-position cursor across leading contiguous scalar, binary,
    /// `explicit`-length, non-nillable, non-delimited members starting from `self.writer.position()`
    /// and `self.writer.bit_order()`. Whenever a member switches `dfdl:bitOrder`, invokes
    /// `check_bit_order_byte_boundary(known_bit_pos)` so unaligned bit-order transitions fail early
    /// with a `SchemaDefinition` error even before checking infoset child values. Stops simulating
    /// as soon as a member has dynamic/non-scalar/delimited/complex/OVC/IVC framing.
    ///
    /// # Eligibility & Scope
    ///
    /// - Skips unordered sequences, separated sequences, and sequences with fewer than 2 members.
    /// - Stops simulating at the first member that is complex, non-explicit length, optional/array
    ///   (`minOccurs != 1` or `maxOccurs != Some(1)`), nillable, text-represented, delimited, or
    ///   calculated (`inputValueCalc` / `outputValueCalc`).
    /// - Tracks `saved_member_bit_order` around each member so byte-aligned members restore the
    ///   enclosing `bitOrder` when their trailing boundary is byte-aligned.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term of the enclosing `<xs:sequence>`.
    /// * `seq` - Compiled `SequencePlan` for the sequence.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the sequence does not qualify or all simulated `bitOrder` transitions align on
    /// 8-bit byte boundaries.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` via `check_bit_order_byte_boundary` if a
    /// static member switches `dfdl:bitOrder` while `known_bit_pos % 8 != 0`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:bitOrder` byte-boundary rule)
    /// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:byteOrder`)
    pub(in crate::groups) fn precheck_sequence_bit_order_boundaries(
        &self,
        term: &SemanticTerm,
        seq: &SequencePlan,
    ) -> DFDLResult<()> {
        // Only ordered unseparated sequences with at least two members can transition mid-sequence.
        if seq.members.len() < 2
            || seq.kind != SequenceKind::Ordered
            || !term.framing.separator.is_none()
        {
            return Ok(());
        }
        // Start simulated position and bitOrder from the live `BitWriter` cursor at sequence entry.
        let mut known_bit_pos = self.writer.position().0;
        let mut known_bit_order = self.writer.bit_order();
        for member in &seq.members {
            let mid = member.member_id;
            let Some(mterm) = self.core.schema.semantic_term(mid) else {
                break;
            };
            // Stop simulating once a complex element, group, or non-explicit length is encountered.
            if mterm.simple_type().is_none() {
                break;
            }
            // Non-explicit lengths (delimited, prefixed, pattern) depend on runtime data/delimiters.
            let Some(explicit_len) = mterm.framing.explicit_length else {
                break;
            };
            // Only strictly scalar, non-nillable, binary, un-delimited, non-calculated fields
            // have statically predictable bit widths. Once a variable/optional/delimited field is
            // reached, static bit-position tracking cannot predict subsequent alignment reliably.
            if mterm.min_occurs() != 1
                || mterm.max_occurs() != Some(1)
                || mterm.is_nillable()
                || mterm.framing.representation != Representation::Binary
                || mterm.framing.length_kind != LengthKind::Explicit
                || mterm
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || mterm
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || !mterm.framing.initiator.is_none()
                || !mterm.framing.terminator.is_none()
            {
                break;
            }
            let framing = &mterm.framing;
            // Remember the outer/previous bitOrder so byte-aligned members revert after trailingSkip.
            let saved_member_bit_order = known_bit_order;
            // If already byte-aligned before leading skips, adopt member's bit order immediately.
            if framing.bit_order != known_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = framing.bit_order;
            }
            // Advance past leadingSkip and alignment fill before checking the element's bitOrder.
            known_bit_pos = known_bit_pos.saturating_add(framing.leading_skip_bits);
            known_bit_pos = known_bit_pos.saturating_add(framing.alignment_pad_bits(known_bit_pos));
            // Any bitOrder transition at a non-byte boundary triggers an SDE per DFDL §11.3.
            if framing.bit_order != known_bit_order {
                // Delegates to shared DFDL §11.3 byte-boundary check; updates `known_bit_order` on pass.
                dfdl_kernel::shared::framing::check_bit_order_byte_boundary(known_bit_pos)?;
                known_bit_order = framing.bit_order;
            }
            // Convert `explicit_length` into bits according to `dfdl:lengthUnits`.
            let len_bits = match framing.length_units {
                // Bit-length binary items add `explicit_len` directly in bits.
                LengthUnits::Bits => explicit_len,
                // Byte/character fixed-width binary items scale by 8 bits per unit.
                LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
            };
            // Advance past the payload width and trailingSkip before evaluating the next member.
            known_bit_pos = known_bit_pos
                .saturating_add(len_bits)
                .saturating_add(framing.trailing_skip_bits);
            // Restore prior enclosing bit order if this member ends cleanly on a byte boundary.
            if known_bit_order != saved_member_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = saved_member_bit_order;
            }
        }
        Ok(())
    }

    /// Emits the sequence body (delimiter scopes, member traversal, and OVC suspension resolution).
    ///
    /// Attempts the Phase B fixed-binary fast path immediately when `!self.force_general_exec`
    /// and `seq.fixed_binary.is_some()`. Otherwise runs `precheck_sequence_bit_order_boundaries`,
    /// pushes the sequence's `separator` and `terminator` onto `self.active_delimiters`, invokes
    /// `unparse_sequence_members` from member `0`, and—if any `DeferredSegment` entries were
    /// captured—drives multi-pass `resolve_suspensions(ReplayMode::Ordered, ...)` before popping
    /// `sequence_depth` and restoring `active_delimiters`.
    ///
    /// # Lifecycle & Cleanup Invariants
    ///
    /// - Increments `self.sequence_depth` and saves `self.active_delimiters.len()` before pushing
    ///   `separator` and `terminator` delimiters, then unconditionally decrements `sequence_depth`
    ///   and truncates `active_delimiters` after the inner closure completes or errors.
    /// - When `collected_segments` is non-empty after `unparse_sequence_members`, passes
    ///   `init_max_replays = collected_segments.len().max(MAX_SUSPENSION_PASSES)` to
    ///   `resolve_suspensions(ReplayMode::Ordered, ...)`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term of the `<xs:sequence>` (or resolved group ref target).
    /// * `seq` - Precompiled `SequencePlan` describing members, separators, and fast-path plans.
    /// * `parent_elem` - Complex infoset element whose child sequence is being unparsed.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the entire sequence body and all deferred OVC suspensions resolve.
    ///
    /// # Errors
    ///
    /// Propagates bit-order boundary SDEs, delimiter push errors, member unparse errors, and
    /// unresolvable or cyclic suspension errors from `resolve_suspensions`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
    /// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence delimiters)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspension resolution)
    pub(crate) fn unparse_sequence_body(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        // Attempt the fused Phase B fixed-binary fast path before paying delimiter-scope setup.
        if !self.core.fused_telemetry.force_general_exec && seq.fixed_binary.is_some() {
            // Fixed-binary plans are always unseparated (`sep_opt: None`) and snapshot the enclosing
            // sequence's `occursIndex` state for API uniformity.
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt: None,
                sep_pos: seq.separator_position,
                seq_occurs_index: self.core.current_occurs_index,
                seq_in_array_context: self.core.in_array_context,
                sep_is_evaluated: false,
            };
            let mut total_element_count: usize = 0;
            if self.try_unparse_fixed_binary_sequence(&seq_args, &mut total_element_count)? {
                return Ok(());
            }
        }
        // Validate static bitOrder transitions across leading fixed binary scalars up front.
        self.precheck_sequence_bit_order_boundaries(term, seq)?;
        // Snapshot active-delimiter stack depth and increment nesting depth before entering body.
        let saved_delims_len = self.active_delimiters.len();
        self.control.sequence_depth = self.control.sequence_depth.saturating_add(1);
        // Execute inside an immediately invoked closure so `sequence_depth` and `active_delimiters`
        // are always restored even when an inner call returns `Err`.
        let seq_res = (|| -> DFDLResult<()> {
            // Push sequence-level separator and terminator delimiters onto the active stack for
            // escape-scheme and delimiter-scanning awareness inside nested text elements.
            self.push_term_active_delimiters("separator", term.framing.separator, term, true)?;
            self.push_term_active_delimiters("terminator", term.framing.terminator, term, true)?;
            // Extract static separator text without consulting `term_property_introspection` (`SIR-04`).
            // Dynamic separators use `Some("")` while `sep_is_evaluated` is `false`;
            // `resolve_sequence_separator_for_unparse` and `write_sequence_separator` resolve
            // `ExprOrigin::DynamicProperty("separator")` directly from SIR.
            let sep_opt = match term.framing.separator {
                // Static separator: borrow directly from `StaticDelimiter` table if non-empty.
                DelimiterKind::Static(sd_id) => self
                    .core
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty()),
                // Dynamic separator: non-`None` sentinel; `resolve_sequence_separator_for_unparse`
                // evaluates `ExprOrigin::DynamicProperty("separator")` directly from SIR.
                DelimiterKind::Dynamic => Some(""),
                // Unseparated sequence.
                DelimiterKind::None => None,
            };
            let sep_pos = seq.separator_position;
            let mut total_element_count: usize = 0;

            let mut collected_segments: Vec<suspensions::DeferredSegment> = Vec::new();
            // Capture the sequence's own `occursIndex` state so dynamic separators inside array
            // sequences evaluate against the sequence's enclosing array rather than child items.
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt,
                sep_pos,
                seq_occurs_index: self.core.current_occurs_index,
                seq_in_array_context: self.core.in_array_context,
                // Raw `sep_opt` has not been evaluated yet; `unparse_sequence_members` evaluates it.
                sep_is_evaluated: false,
            };
            // Run ordered traversal starting at member index 0.
            self.unparse_sequence_members(
                &seq_args,
                0,
                &mut total_element_count,
                &mut collected_segments,
            )?;
            // If any member or dynamic separator suspended, replay deferred segments iteratively,
            // allowing at least `MAX_SUSPENSION_PASSES` or `collected_segments.len()` passes.
            if !collected_segments.is_empty() {
                let init_max_replays = collected_segments
                    .len()
                    .max(suspensions::MAX_SUSPENSION_PASSES);
                // Decrement the live engine-global suspension replay ceiling directly (`AUD-16`).
                self.resolve_suspensions(
                    ReplayMode::Ordered,
                    &seq_args,
                    &collected_segments,
                    0,
                    init_max_replays,
                )?;
            }
            Ok(())
        })();
        // Always unwind sequence depth and pop delimiters pushed by this sequence, even on `Err`.
        self.control.sequence_depth = self.control.sequence_depth.saturating_sub(1);
        self.active_delimiters.truncate(saved_delims_len);
        seq_res
    }
}
