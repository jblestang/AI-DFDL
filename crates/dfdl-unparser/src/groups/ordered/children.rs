//! Present child-occurrence unparsing and trailing missing-occurrence synthesis.

use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
use dfdl_sir::semantic::{
    separator_obligation, DelimiterKind, EffectFlags, OccurrenceReprState, SeparatorContext,
};
use dfdl_sir::types::{OccursCountKind, SeparatorPosition};

use super::super::{
    is_suspendable_ovc_error, MissingOccurrenceRequest, MissingSynthSuspCtx,
    OrderedTailContinuation, SequenceUnparseArgs, TailCaptureOrigin,
};
use super::{ChildOccCtx, OrderedMemberCtx};
use crate::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Unparses a contiguous slice of infoset occurrences `[next_child_idx..c_end)` for one member,
    /// suspending cleanly on forward-referencing infoset-present `dfdl:outputValueCalc` elements.
    ///
    /// For each occurrence in `slice_info`:
    /// - Sets 1-based `dfdl:occursIndex()` (`Some(idx + 1)`) when `is_array` is true.
    /// - Dispatches non-represented (`inputValueCalc` or zero-representation) children without
    ///   emitting separators.
    /// - Evaluates pre-unparse separator suppression for optional empty occurrences (`suppress_sep`),
    ///   running suppressed side effects (`setVariable`/`newVariableInstance`) if suppressed.
    /// - Emits leading `Prefix`/`Infix` separators, unparses the element, checks post-unparse
    ///   `separator_obligation` (rolling back `pre_sep_cp` if 0 bits were emitted and suppression
    ///   applies), and emits trailing `Postfix` separators.
    /// - After all present infoset children complete synchronously, invokes
    ///   `synthesize_trailing_missing_occurrences` for any remaining `minOccurs` defaults, omitted
    ///   implicit slots, or `stopValue` sentinel.
    ///
    /// # Separator Lifecycle & Suspension Invariants
    ///
    /// - **Two-phase suppression**: Statically empty optional occurrences (`suppress_sep == true`)
    ///   skip leading separator and framing completely, running only `run_suppressed_member_child_side_effects`.
    ///   Non-statically-empty optional occurrences that unparse to `0` physical bits (`bits_written == 0`)
    ///   roll back their tentative leading separator to `pre_sep_cp` if `separator_obligation` suppresses.
    /// - **Element vs. leading-separator suspension**: When `unparse_element_with_index` suspends,
    ///   `TailCaptureOrigin` records `pre_sep_cp: Some(pre_sep_cp)` and `child_elem: Some(...)`, with
    ///   `RemainingMemberSlice::next_child_idx = idx + 1`. When a dynamic `Prefix`/`Infix` separator
    ///   suspends instead, `write_member_child_leading_sep` sets `write_leading_prefix_infix: true`
    ///   and keeps `next_child_idx = idx` so the tail executes the element itself.
    /// - **Trailing Lookahead**: `is_trailing_slot` combines sequence-level lookahead
    ///   (`has_subsequent_output`), `stopValue` trailing sentinel presence (`is_stop_value`), and
    ///   intra-array lookahead (`rest_empty`) so only truly trailing empty slots suppress under
    ///   `TrailingEmpty` and `TrailingEmptyStrict`.
    ///
    /// # Arguments
    ///
    /// * `eval_ctx` - Enclosing sequence arguments including resolved separator and `occursIndex`.
    /// * `slice_info` - Contiguous range `[c_start..c_end)` and resume offset `next_child_idx` in
    ///   `eval_ctx.parent_elem.children`.
    /// * `m_idx` - 0-based index of the owning member in `eval_ctx.seq.members`.
    /// * `total_element_count` - Running count of separated slots already emitted in this sequence.
    /// * `out_segments` - Suspension segment accumulator populated if any occurrence or separator
    ///   suspends and captures the sequence tail.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all occurrences (and any trailing synthesis/omitted/stop-value items) finish
    /// synchronously or the remaining tail is captured into `out_segments`.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse errors, writer failures, or rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`dfdl:separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(in crate::groups) fn unparse_sequence_member_children(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        slice_info: suspensions::RemainingMemberSlice,
        m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Unpack slice bounds and sequence-level separator policy once before iterating occurrences.
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;
        let member_id = slice_info.member_id;
        let c_start = slice_info.c_start;
        let c_end = slice_info.c_end;
        let is_array = slice_info.is_array;
        let min_occurs = slice_info.min_occurs;
        let has_subsequent_output = slice_info.has_subsequent_output;
        // Total number of present infoset elements matched for this member.
        let children_count = c_end.saturating_sub(c_start);
        // Dynamic separators require suspension checkpoints around every separator write site.
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        // Query refined suspension analysis to skip checkpoint overhead on non-suspending terms.
        let can_suspend = self.core.schema.term_can_suspend_refined(member_id);
        let occ_plan = self.core.schema.occurrence_plan(member_id);
        // Default `occursCountKind` to `Implicit` if no compiled `OccurrencePlan` is present.
        let ock = occ_plan.map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
        let is_stop_value = ock == OccursCountKind::StopValue;
        // A `stopValue` sentinel always emits trailing content after the last element occurrence,
        // preventing occurrences in this array from being treated as trailing-empty.
        let has_following_output_or_stop = has_subsequent_output || is_stop_value;
        // `Expression` and `Fixed` counts are required slots and cannot be suppressed as empty.
        let ock_is_expr_or_fixed =
            matches!(ock, OccursCountKind::Expression | OccursCountKind::Fixed);
        // Identify elements without physical representation (`inputValueCalc` or zero-repr) so the
        // loop delegates directly to `unparse_member_child_non_repr`.
        let is_non_repr_ivc = self.core.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || (m.is_element() && !self.core.schema.term_has_representation(member_id))
        });

        // Borrow the contiguous element range `[c_start..c_end)` from `parent_elem.children`.
        if let Some(children_slice) = eval_ctx.parent_elem.children.get(c_start..c_end) {
            // Skip occurrences already emitted prior to an intra-array suspension.
            for (idx, child_node) in children_slice
                .iter()
                .enumerate()
                .skip(slice_info.next_child_idx)
            {
                let InfosetNode::Element(ref child_elem) = child_node;
                let prev_idx = self.core.current_occurs_index;
                let prev_arr = self.core.in_array_context;
                // Establish 1-based `dfdl:occursIndex()` for array occurrences; scalars inherit
                // their enclosing sequence context untouched.
                let occurs_idx = if is_array {
                    let oi = idx.saturating_add(1);
                    self.core.current_occurs_index = oi;
                    self.core.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                // Package per-occurrence state for non-rep, suppression, leading-sep, and postfix helpers.
                let child_ctx = ChildOccCtx {
                    eval_ctx,
                    slice_info,
                    m_idx,
                    idx,
                    occurs_idx,
                    // Seeded with member-level lookahead; refined below with intra-array `rest_empty`.
                    child_has_subsequent: has_subsequent_output,
                    sep_is_dyn,
                    can_suspend,
                    prev_idx,
                    prev_arr,
                };
                // Non-represented elements never write separators or increment `total_element_count`.
                if is_non_repr_ivc {
                    let suspended = self.unparse_member_child_non_repr(
                        &child_ctx,
                        child_elem,
                        total_element_count,
                        out_segments,
                    )?;
                    if suspended {
                        return Ok(());
                    }
                    continue;
                }

                // Required slots (`Expression`/`Fixed`, or within `minOccurs`) cannot suppress their
                // separator under `AnyEmpty` or `TrailingEmpty*` (except postfix non-nil complex).
                let is_required = ock_is_expr_or_fixed
                    || if is_array {
                        idx < min_occurs
                    } else {
                        min_occurs >= 1
                    };
                // Look ahead within the remaining elements of this same array to decide trailingness.
                let rest_empty = children_slice
                    .get(idx.saturating_add(1)..)
                    .is_none_or(|rem| {
                        rem.iter().all(|node| match node {
                            InfosetNode::Element(ref c) => {
                                self.is_empty_infoset_element(c, member_id)
                            }
                        })
                    });
                // Current slot is trailing iff neither subsequent siblings nor later items emit data.
                let is_trailing_slot = !has_following_output_or_stop && rest_empty;
                // Pre-check suppression when an optional infoset node is statically known empty so
                // neither separator nor element framing is written before side effects run.
                let suppress_sep = if sep_opt.is_some() && !is_required {
                    if self.is_empty_infoset_element(child_elem, member_id) {
                        // Treat statically empty optional infoset nodes as `RepresentedEmpty` upfront.
                        let pre_ctx = SeparatorContext {
                            is_required: false,
                            is_trailing: is_trailing_slot,
                            is_non_nil_complex_empty: false,
                        };
                        separator_obligation(
                            OccurrenceReprState::RepresentedEmpty,
                            pre_ctx,
                            sep_policy,
                            sep_pos,
                        )
                        .is_suppress()
                    } else {
                        false
                    }
                } else {
                    false
                };
                // Refine `child_has_subsequent` with intra-array lookahead so suspended postfix
                // separators know whether later occurrences in this array emit non-empty bits.
                let child_ctx = ChildOccCtx {
                    child_has_subsequent: has_subsequent_output || !rest_empty,
                    ..child_ctx
                };
                if suppress_sep {
                    // Run assertions/variable statements even when separator and content suppress.
                    let suspended = self.run_suppressed_member_child_side_effects(
                        &child_ctx,
                        child_elem,
                        total_element_count,
                        out_segments,
                    )?;
                    if suspended {
                        return Ok(());
                    }
                    continue;
                }

                // Capture checkpoint before any leading Prefix/Infix separator so both suspension
                // and post-unparse zero-bit suppression can rewind cleanly.
                let cp = self.checkpoint_for_suspension();
                let pre_sep_cp = cp.writer_cp;
                if let Some(sep) = sep_opt {
                    // Emit leading separator for `Prefix` always, or `Infix` after at least one slot.
                    if (sep_pos == SeparatorPosition::Prefix
                        || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0))
                        && self.write_member_child_leading_sep(
                            &child_ctx,
                            sep,
                            &cp,
                            total_element_count,
                            out_segments,
                        )?
                    {
                        return Ok(());
                    }
                }
                // Snapshot post-separator position to measure physical bits emitted by this element.
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                let elem_res = self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                // Always restore parent occursIndex immediately after element unparsing.
                self.core.current_occurs_index = prev_idx;
                self.core.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        // Roll back writer/variable mutations while keeping `pre_sep_cp` for replay.
                        self.rollback_for_suspension(&cp, false)?;
                        // Remaining slice starts at `idx + 1`; occurrence `idx` is carried in `origin`.
                        let rem = suspensions::RemainingMemberSlice {
                            next_child_idx: idx.saturating_add(1),
                            ..slice_info
                        };
                        return self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx,
                                member_id,
                                // Rewind writer to post-separator checkpoint when element resolves.
                                writer_cp,
                                // Preserve pre-separator checkpoint to roll back if element writes 0 bits.
                                pre_sep_cp: Some(pre_sep_cp),
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
                                // Element occurrences do not advance parent `child_cursor` directly.
                                parent_child_cursor: 0,
                                leading_postfix_has_subsequent: child_ctx.child_has_subsequent,
                            },
                            OrderedTailContinuation {
                                remaining_member_children: Some(rem),
                                remaining_synth: None,
                                remaining_omitted_slots: None,
                            },
                            total_element_count,
                            out_segments,
                        );
                    }
                    return Err(err);
                }

                // Evaluate post-unparse separator obligation using actual bits written into `writer`.
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                let repr_state = if bits_written > 0 {
                    OccurrenceReprState::RepresentedNonEmpty
                } else {
                    OccurrenceReprState::RepresentedEmpty
                };
                if let Some(sep) = sep_opt {
                    // Check `is_non_nil_complex_empty` so `AnyEmpty` + `Postfix` suppresses trailing
                    // separators on empty non-nil complex elements even when `is_required` is true.
                    let post_ctx = SeparatorContext {
                        is_required,
                        is_trailing: is_trailing_slot,
                        // Only query `is_non_nil_complex_element` when `bits_written == 0` to avoid
                        // extra schema/infoset checks on non-empty occurrences.
                        is_non_nil_complex_empty: bits_written == 0
                            && self.is_non_nil_complex_element(child_elem, member_id),
                    };
                    // Prefix/Infix separators were written speculatively; roll back if suppressed.
                    if matches!(
                        sep_pos,
                        SeparatorPosition::Prefix | SeparatorPosition::Infix
                    ) && separator_obligation(repr_state, post_ctx, sep_policy, sep_pos)
                        .is_suppress()
                    {
                        // Element produced 0 bits and policy suppresses its leading separator.
                        self.writer.rollback(pre_sep_cp)?;
                        // Skip `*total_element_count += 1` so subsequent Infix items do not emit
                        // an extra separator for this suppressed empty occurrence.
                        continue;
                    }
                    // Postfix separators are emitted only after confirming non-suppression.
                    if sep_pos == SeparatorPosition::Postfix
                        && !separator_obligation(
                            repr_state,
                            post_ctx,
                            sep_policy,
                            SeparatorPosition::Postfix,
                        )
                        .is_suppress()
                        && self.write_member_child_postfix_sep(
                            &child_ctx,
                            sep,
                            total_element_count,
                            out_segments,
                        )?
                    {
                        // Postfix separator evaluation suspended and captured the remaining tail.
                        return Ok(());
                    }
                }
                // Count this occurrence as emitted so subsequent Infix items receive separators.
                *total_element_count = total_element_count.saturating_add(1);
            }

            // All present occurrences completed without suspension; synthesize any trailing missing
            // `minOccurs` items, omitted implicit slots, and/or `stopValue` sentinel.
            // `member_plan` is `None` here because trailing synthesis only needs `occ_plan` and
            // `has_subsequent_output` from the owning member.
            let trailing = OrderedMemberCtx {
                eval_ctx,
                m_idx,
                member_id,
                member_plan: None,
                occ_plan,
                has_subsequent_output,
                sep_is_dyn,
            };
            self.synthesize_trailing_missing_occurrences(
                &trailing,
                children_count,
                min_occurs,
                is_array,
                total_element_count,
                out_segments,
            )?;
        }
        Ok(())
    }

    /// Unparses one non-represented element occurrence (`inputValueCalc` or zero representation)
    /// inside `unparse_sequence_member_children`, capturing a tail suspension on OVC dependency.
    ///
    /// Restores `self.core.current_occurs_index` and `self.core.in_array_context` from `ctx` regardless of
    /// whether the element succeeds, suspends, or errors.
    ///
    /// # Invariants
    ///
    /// - Never advances `*total_element_count` (non-represented items do not occupy separated slots).
    /// - Sets `pre_sep_cp: None` because no separator was emitted prior to this child.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution state carrying member id, slice bounds, and saved scope.
    /// * `child_elem` - Concrete infoset node for the current occurrence.
    /// * `total_element_count` - Running emitted-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on OVC suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if the occurrence suspended and captured the tail, or `Ok(false)` if it
    /// completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse or rollback errors.
    pub(super) fn unparse_member_child_non_repr(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Snapshot writer/variable state before unparsing the non-represented element.
        let cp = self.checkpoint_for_suspension();
        let elem_res =
            self.unparse_element_with_index(ctx.slice_info.member_id, child_elem, ctx.occurs_idx);
        // Restore enclosing sequence/array `occursIndex` state before checking errors.
        self.core.current_occurs_index = ctx.prev_idx;
        self.core.in_array_context = ctx.prev_arr;
        if let Err(err) = elem_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                // Roll back partial variable/writer state; no separator was written (`pre_sep_cp: None`).
                self.rollback_for_suspension(&cp, false)?;
                // Advance slice continuation to `ctx.idx + 1`; `ctx.idx` is stored in `origin`.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to before this non-represented occurrence.
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // Replay re-evaluates this specific non-represented infoset node.
                        child_elem: Some(child_elem.clone()),
                        // Array element occurrences advance via `RemainingMemberSlice`, not cursor.
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.slice_info.has_subsequent_output,
                    },
                    OrderedTailContinuation {
                        // Continue remaining `[idx + 1 .. c_end)` occurrences once resolved.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            // Non-suspendable or non-OVC error propagates directly to caller.
            return Err(err);
        }
        Ok(false)
    }

    /// Executes DFDL statements and side effects for an optional empty element occurrence whose
    /// representation and separator were suppressed by `separatorSuppressionPolicy`.
    ///
    /// Restores `self.core.current_occurs_index` and `self.core.in_array_context` immediately after
    /// `run_suppressed_element_side_effects`, and suspends cleanly into `out_segments` if a
    /// suppressed statement (e.g., `setVariable`) depends on an unresolved forward OVC value.
    ///
    /// # Behavior & Suspension Semantics
    ///
    /// - Runs `run_suppressed_element_side_effects` inside a suspension checkpoint so variable
    ///   assignments and assertions still execute for optional empty items.
    /// - Restores `self.core.current_occurs_index` and `self.core.in_array_context` immediately afterward.
    /// - If a suppressed statement suspends on an OVC forward reference, rolls back to `susp_cp`
    ///   and captures a tail with `pre_sep_cp: Some(susp_cp.writer_cp)` and `child_elem: Some(...)`.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution state carrying member id, slice bounds, and saved scope.
    /// * `child_elem` - Empty infoset element whose side effects are evaluated.
    /// * `total_element_count` - Running emitted-slot counter (not incremented for suppressed items).
    /// * `out_segments` - Output vector receiving deferred segments if side effects suspend.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if side effects suspended and captured the remaining tail, or `Ok(false)` if
    /// they completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable statement/expression errors or rollback failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn run_suppressed_member_child_side_effects(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let susp_cp = self.checkpoint_for_suspension();
        // Evaluate statements/variables attached to the suppressed element without emitting bits.
        let side_res = self.run_suppressed_element_side_effects(
            ctx.slice_info.member_id,
            child_elem,
            ctx.occurs_idx,
        );
        self.core.current_occurs_index = ctx.prev_idx;
        self.core.in_array_context = ctx.prev_arr;
        if let Err(err) = side_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&susp_cp, false)?;
                // Advance `next_child_idx` past `ctx.idx`; `child_elem` is replayed by the segment.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                // Set `pre_sep_cp: Some(susp_cp.writer_cp)` so replay recognizes the element itself
                // (whose resolved bits will remain 0 and suppress) rather than a separator.
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to checkpoint before the suppressed occurrence ran.
                        writer_cp: susp_cp.writer_cp,
                        pre_sep_cp: Some(susp_cp.writer_cp),
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // Replay this empty element's side effects when OVC resolves.
                        child_elem: Some(child_elem.clone()),
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            return Err(err);
        }
        Ok(false)
    }

    /// Synthesizes trailing missing `minOccurs` occurrences, omitted implicit separator slots,
    /// and any `dfdl:occursStopValue` sentinel after present infoset occurrences finish.
    ///
    /// Runs at the end of `unparse_sequence_member_children` once `[0..c_end)` infoset elements
    /// have completed without suspending. Stops early if `emit_missing_element_occurrences` or
    /// `emit_omitted_implicit_slots` suspends and captures the sequence tail.
    ///
    /// # Pipeline Order
    ///
    /// 1. When `children_count < min_occurs` and `occursCountKind` is `Implicit` or `Fixed`,
    ///    synthesizes `[children_count..min_occurs)` using DFDL §9.4.2 fallback priority (`OVC` ->
    ///    `Nil` -> `default`/`fixed` -> empty complex).
    /// 2. Advances `effective_present` to `min_occurs` when missing occurrences were synthesized, then
    ///    calls `emit_omitted_implicit_slots` for `[effective_present..maxOccurs)`.
    /// 3. Finally calls `emit_stop_value_if_needed` to write any trailing `dfdl:occursStopValue`.
    ///
    /// # Arguments
    ///
    /// * `member` - Reconstructed member context for trailing synthesis.
    /// * `children_count` - Number of infoset occurrences already unparsed (`[0..children_count)`).
    /// * `min_occurs` - Schema `minOccurs` lower bound for this member.
    /// * `is_array` - `true` when the member is treated as an array for 1-based `occursIndex`.
    /// * `total_element_count` - Running separated-slot counter updated by synthesized/omitted slots.
    /// * `out_segments` - Suspension segment accumulator populated if trailing synthesis suspends.
    ///
    /// # Returns
    ///
    /// `Ok(())` once trailing synthesis, omitted-slot separators, and stop-value emission complete
    /// or capture a suspension tail.
    ///
    /// # Errors
    ///
    /// Propagates errors from missing-occurrence synthesis, omitted-slot emission, or stop-value
    /// emission.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Defaulting missing occurrences)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Omitted implicit separator slots)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and `occursStopValue`)
    pub(super) fn synthesize_trailing_missing_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        children_count: usize,
        min_occurs: usize,
        is_array: bool,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        // Synthesize `[children_count..min_occurs)` when `occursCountKind` supports defaults/OVC.
        let effective_present = if children_count < min_occurs {
            if let Some(m_term) = self.core.schema.semantic_term(member.member_id) {
                if let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) {
                    let ock = occ.occurs_count_kind;
                    // Only `Implicit` and `Fixed` synthesize trailing missing `minOccurs` slots.
                    if !matches!(
                        ock,
                        OccursCountKind::Parsed
                            | OccursCountKind::StopValue
                            | OccursCountKind::Expression
                    ) {
                        let eff_def = m_term.effective_default_value();
                        let has_ovc = m_term
                            .analysis
                            .local_effects
                            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                        // Choose `ElementState` following DFDL §9.4.2 precedence: OVC > nil > default > complex.
                        let synth_opt = if has_ovc {
                            // Prefer default value when present; otherwise `NoValue` triggers OVC eval.
                            Some(Some(
                                eff_def
                                    .map(|dv| ElementState::Value(dv.clone()))
                                    .unwrap_or(ElementState::NoValue),
                            ))
                        } else if m_term.is_nillable() && occ.use_nil_for_default {
                            // Synthesize `xsi:nil="true"` when `dfdl:useNilForDefault="yes"`.
                            Some(Some(ElementState::Nil))
                        } else if let Some(dv) = eff_def {
                            // Synthesize literal/evaluated default or fixed value.
                            Some(Some(ElementState::Value(dv.clone())))
                        } else if self.element_can_default_complex(m_term) {
                            // Complex elements without scalar state synthesize children recursively (`None`).
                            Some(None)
                        } else {
                            None
                        };
                        if let Some(synth_state_opt) = synth_opt {
                            // Emit synthesized occurrences `[children_count..min_occurs)`; stop if suspended.
                            if self.emit_missing_element_occurrences(
                                member.eval_ctx,
                                MissingOccurrenceRequest {
                                    member_id: member.member_id,
                                    elem_name: &m_term.name,
                                    // Resume synthesizing immediately after the present infoset children.
                                    start_occ: children_count,
                                    // Synthesize up to `min_occurs` exclusive.
                                    end_occ: min_occurs,
                                    // Preserve 1-based `occursIndex` binding when `is_array` is true.
                                    is_array,
                                    is_hidden: m_term.framing.is_hidden,
                                    synth_state_opt,
                                },
                                total_element_count,
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args: member.eval_ctx,
                                    m_idx: member.m_idx,
                                    has_subsequent_output: member.has_subsequent_output,
                                    out_segs: out_segments,
                                }),
                            )? {
                                // Tail capture inside missing-occurrence synthesis consumed the rest
                                // of this member (including omitted slots and stopValue).
                                return Ok(());
                            }
                            // Omitted implicit slots now start after the synthesized `min_occurs`.
                            min_occurs
                        } else {
                            // No synthesis fallback applied: keep `children_count` for omitted slots.
                            children_count
                        }
                    } else {
                        // `Parsed`/`StopValue`/`Expression` do not pad up to `minOccurs`.
                        children_count
                    }
                } else {
                    children_count
                }
            } else {
                children_count
            }
        } else {
            // `children_count >= min_occurs`: no trailing synthesis needed.
            children_count
        };
        // Emit separators for any remaining omitted implicit positional slots up to `maxOccurs`.
        let mut did_susp = false;
        let _ = self.emit_omitted_implicit_slots(
            member.eval_ctx,
            member.member_id,
            effective_present,
            member.has_subsequent_output,
            total_element_count,
            Some((member.m_idx, out_segments, &mut did_susp)),
        )?;
        // If omitted-slot emission suspended, tail capture already handled the stop value too.
        if did_susp {
            return Ok(());
        }
        // Emit `dfdl:occursStopValue` sentinel if this member uses `occursCountKind="stopValue"`.
        let _ = self.emit_stop_value_if_needed(
            member.eval_ctx,
            member.m_idx,
            member.member_id,
            total_element_count,
            Some(out_segments),
        )?;
        Ok(())
    }
}
