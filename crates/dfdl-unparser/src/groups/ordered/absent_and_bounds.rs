//! Non-represented, absent, and synthesized ordered sequence members and bounds validation.

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
use dfdl_sir::semantic::{
    separator_obligation, DefaultSynthesisKind, EffectFlags, OccurrenceReprState, SemanticTerm,
    SeparatorContext,
};
use dfdl_sir::types::{NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

use super::super::{
    is_suspendable_ovc_error, MissingOccurrenceRequest, MissingSynthSuspCtx,
    OrderedTailContinuation, TailCaptureOrigin,
};
use super::OrderedMemberCtx;
use crate::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Unparses a non-represented member (`inputValueCalc` or zero-representation group),
    /// returning `Ok(true)` if an OVC dependency caused suspension of the remaining sequence tail.
    ///
    /// # Behavior & Suspension Semantics
    ///
    /// Non-represented members emit no physical delimiters or bitstream bytes, so they never
    /// advance `total_element_count` or write sequence separators. However, they may execute
    /// `dfdl:setVariable` / `dfdl:newVariableInstance` statements or unparse child elements whose
    /// expressions reference forward `dfdl:outputValueCalc` values:
    /// - **Non-element members** (nested sequences/choices with no representation): invoke
    ///   `unparse_term`. On a suspendable OVC error, roll back, advance `self.child_cursor` past
    ///   the group's infoset subtree via `skip_term_children`, and capture the tail with
    ///   `parent_child_cursor: start_child_cursor`.
    /// - **Element members** (`dfdl:inputValueCalc` or zero-rep elements): iterate `[c_start..c_end)`
    ///   with 1-based `occursIndex` when array-typed, suspending with `RemainingMemberSlice`
    ///   starting at `idx + 1` and `min_occurs: 0`.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the current non-represented member.
    /// * `c_start` - Inclusive start index in `parent_elem.children` for matching element nodes.
    /// * `c_end` - Exclusive end index in `parent_elem.children` for matching element nodes.
    /// * `total_element_count` - Running emitted-slot counter forwarded to tail capture.
    /// * `out_segments` - Suspension segment accumulator populated if this member suspends.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if execution suspended and captured the remaining tail into `out_segments`, or
    /// `Ok(false)` if all occurrences completed synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable unparse errors or checkpoint/rollback failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (Non-represented members never emit separators)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn unparse_non_repr_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        c_start: usize,
        c_end: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Resolve suspension eligibility from precomputed member plan, falling back to schema query.
        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        let children_count = c_end.saturating_sub(c_start);
        // Non-element members (nested model groups or group refs without representation) run
        // via `unparse_term` and advance `child_cursor` across their subtree on suspension.
        if self
            .schema
            .semantic_term(member.member_id)
            .is_some_and(|m| !m.is_element())
        {
            // Snapshot cursor and writer/variable state before running the non-represented group.
            let start_child_cursor = self.child_cursor;
            let cp = self.checkpoint_for_suspension();
            if let Err(err) = self.unparse_term(member.member_id, member.eval_ctx.parent_elem) {
                if can_suspend && is_suspendable_ovc_error(&err) {
                    // Roll back partial variable/writer side effects (`is_sep = false`).
                    self.rollback_for_suspension(&cp, false)?;
                    // Advance `child_cursor` past any children belonging to this suspended group so
                    // speculative tail capture starts cleanly at the next sibling member.
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        member.eval_ctx.parent_elem,
                        start_child_cursor,
                    );
                    // Record `parent_child_cursor: start_child_cursor` so replay re-enters the
                    // group at the exact same child offset.
                    self.suspend_ovc_and_capture_tail(
                        member.eval_ctx,
                        TailCaptureOrigin {
                            m_idx: member.m_idx,
                            member_id: member.member_id,
                            writer_cp: cp.writer_cp,
                            pre_sep_cp: None,
                            write_leading_prefix_infix: false,
                            write_only_postfix: false,
                            occurs_index: None,
                            child_elem: None,
                            parent_child_cursor: start_child_cursor,
                            leading_postfix_has_subsequent: member.has_subsequent_output,
                        },
                        OrderedTailContinuation {
                            remaining_member_children: None,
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
            return Ok(false);
        }

        // Element member with `dfdl:inputValueCalc` or zero representation: iterate any matching
        // infoset elements in `[c_start..c_end)` with 1-based `occursIndex` when array-typed.
        let is_arr_ivc = children_count > 1 || member.occ_plan.is_some_and(|occ| occ.is_array);
        if let Some(children_slice) = member.eval_ctx.parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate() {
                let InfosetNode::Element(ref child_elem) = child_node;
                // Save enclosing sequence/array `occursIndex` before binding this occurrence.
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                // Bind 1-based `occursIndex` for array IVC items so expressions resolve predicates.
                let occurs_idx = if is_arr_ivc {
                    let oi = idx.saturating_add(1);
                    self.current_occurs_index = oi;
                    self.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                // Snapshot before running this element occurrence in case an OVC suspends.
                let cp = self.checkpoint_for_suspension();
                let elem_res =
                    self.unparse_element_with_index(member.member_id, child_elem, occurs_idx);
                // Restore enclosing occursIndex before inspecting errors or moving to next item.
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
                        // Resume remaining infoset occurrences at `idx + 1` once this element resolves;
                        // `min_occurs: 0` suppresses trailing default synthesis for IVC arrays.
                        let rem = suspensions::RemainingMemberSlice {
                            member_id: member.member_id,
                            c_start,
                            next_child_idx: idx.saturating_add(1),
                            c_end,
                            is_array: is_arr_ivc,
                            min_occurs: 0,
                            has_subsequent_output: member.has_subsequent_output,
                        };
                        // Clone `child_elem` into the origin so replay unparses this exact node.
                        self.suspend_ovc_and_capture_tail(
                            member.eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                // Rewind writer checkpoint to before this IVC occurrence.
                                writer_cp: cp.writer_cp,
                                // Non-represented elements never emit a preceding separator.
                                pre_sep_cp: None,
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
                                parent_child_cursor: self.child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                // Continue remaining `[idx + 1 .. c_end)` IVC occurrences in tail.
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
            }
        }
        Ok(false)
    }

    /// Handles a member with zero matching infoset children (`stopValue`, `parsed`, suppressed
    /// optional empty slots, multi-occurrence default synthesis, or empty-group execution).
    /// Returns `Ok(true)` if suspended and tail capture completed.
    ///
    /// Evaluates absence semantics in the following precedence order:
    /// 1. `stopValue` arrays emit their `dfdl:occursStopValue` sentinel (after recording any
    ///    `minOccurs` validation error).
    /// 2. Non-hidden `parsed` arrays (without OVC) and optional `expression` arrays emit nothing
    ///    when zero infoset occurrences are present.
    /// 3. Optional (`minOccurs == 0`) elements consult `separator_obligation(Absent, ...)` to
    ///    either suppress cleanly or emit omitted positional implicit separator slots.
    /// 4. Multi-occurrence required or hidden elements attempt array synthesis via
    ///    `try_synthesize_absent_member_occurrences`.
    /// 5. Any remaining absent member (e.g., scalar default/nil/OVC element or nested sequence/
    ///    choice group) runs `unparse_term` wrapped in separator framing, rolling back the leading
    ///    separator if zero bits are written and suppression applies.
    ///
    /// # Separator Suppression & Suspension Details
    ///
    /// - Under `TrailingEmpty` and `TrailingEmptyStrict`, an absent optional member only suppresses
    ///   when `!member.has_subsequent_output`; non-trailing absent `Implicit` arrays still emit
    ///   omitted positional separator slots up to `maxOccurs`.
    /// - In the fallback `unparse_term` path, `can_suppress_empty_member` exempts `Expression` and
    ///   `Fixed` elements (required counts) and `is_empty_statement_sequence` groups (which keep a
    ///   positional separator slot under `Never` and non-trailing positions).
    /// - Three distinct suspension origins can occur here: leading dynamic `Prefix`/`Infix`
    ///   separator (`write_leading_prefix_infix: true`), `unparse_term` body (`pre_sep_cp: Some`),
    ///   and trailing dynamic `Postfix` separator (`write_only_postfix: true`).
    ///
    /// # Policy Precedence
    ///
    /// 1. `StopValue`: emits `dfdl:occursStopValue` regardless of `minOccurs`.
    /// 2. `Parsed` (visible, no OVC) & optional `Expression` (visible): emit nothing.
    /// 3. Optional (`minOccurs == 0`) elements: suppress when `separator_obligation` suppresses
    ///    (and trailing under `TrailingEmpty*`), else emit omitted implicit separator slots.
    /// 4. Multi-occurrence / separated implicit arrays: `try_synthesize_absent_member_occurrences`.
    /// 5. Scalar defaults, hidden OVC items, and nested model groups: `unparse_term` + framing.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the sequence member with zero matching infoset children.
    /// * `total_element_count` - Running emitted-slot counter updated if output or separators emit.
    /// * `out_segments` - Suspension segment accumulator populated on OVC/separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if execution suspended and captured the remaining tail into `out_segments`;
    /// `Ok(false)` if the absent member finished synchronously (suppressed or emitted).
    ///
    /// # Errors
    ///
    /// Propagates validation/unparse errors (e.g., missing required element without default,
    /// dynamic separator evaluation error, or `BitWriter` rollback failure).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Defaulting and missing elements)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy` for absent occurrences)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn unparse_absent_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Unpack enclosing sequence separator framing before inspecting member absence rules.
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;

        if let Some(m_term) = self.schema.semantic_term(member.member_id) {
            // Element members apply `occursCountKind` and optional-suppression rules before group fallback.
            if m_term.is_element() {
                let min_occurs = m_term.min_occurs();
                let ock = member
                    .occ_plan
                    .map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
                let has_ovc = m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                // `stopValue` arrays always terminate with their stop-value sentinel even at 0 items.
                if ock == OccursCountKind::StopValue {
                    // Record soft validation diagnostic if `minOccurs > 0` was violated.
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    // Emit `dfdl:occursStopValue` (and its separator framing) as the sole marker.
                    return self.emit_stop_value_if_needed(
                        eval_ctx,
                        member.m_idx,
                        member.member_id,
                        total_element_count,
                        Some(out_segments),
                    );
                }
                // Non-hidden `parsed` arrays without OVC emit zero occurrences and no separators.
                if ock == OccursCountKind::Parsed && !m_term.framing.is_hidden && !has_ovc {
                    // Record validation diagnostic when `minOccurs > 0`, but emit no physical data.
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    return Ok(false);
                }
                // Optional non-hidden `expression` arrays (`occursCount` == 0) emit nothing.
                if ock == OccursCountKind::Expression
                    && !m_term.framing.is_hidden
                    && min_occurs == 0
                {
                    return Ok(false);
                }
                // Optional elements (`minOccurs == 0`) with no OVC (or non-hidden) either suppress
                // completely or emit omitted implicit separator slots depending on policy.
                let is_optional_empty_elem =
                    min_occurs == 0 && (!m_term.framing.is_hidden || !has_ovc);
                if is_optional_empty_elem {
                    // Construct absent-occurrence context for `separator_obligation`.
                    let sep_ctx = SeparatorContext {
                        is_required: false,
                        is_trailing: !member.has_subsequent_output,
                        is_non_nil_complex_empty: false,
                    };
                    // Under `TrailingEmpty*`, non-trailing optional absent elements must not suppress
                    // their positional separator slots even if `separator_obligation` alone checked
                    // `Absent`.
                    let suppress = separator_obligation(
                        OccurrenceReprState::Absent,
                        sep_ctx,
                        sep_policy,
                        sep_pos,
                    )
                    .is_suppress()
                        && (!matches!(
                            sep_policy,
                            SeparatorSuppressionPolicy::TrailingEmpty
                                | SeparatorSuppressionPolicy::TrailingEmptyStrict
                        ) || !member.has_subsequent_output);
                    // Only skip `unparse_term` early when separated and suppressed; unseparated
                    // optional elements may still have statements or fallbacks to check.
                    if suppress && sep_opt.is_some() {
                        return Ok(false);
                    }
                    if !suppress {
                        let mut did_susp = false;
                        // Emit `[0..maxOccurs)` positional separators for absent implicit arrays.
                        if self.emit_omitted_implicit_slots(
                            eval_ctx,
                            member.member_id,
                            0,
                            member.has_subsequent_output,
                            total_element_count,
                            Some((member.m_idx, out_segments, &mut did_susp)),
                        )? {
                            return Ok(did_susp);
                        }
                    }
                }
            }
        }

        // Synthesize multi-occurrence defaults/hidden/nil/OVC/complex slots if eligible.
        if let Some(did_susp) = self.try_synthesize_absent_member_occurrences(
            member,
            total_element_count,
            out_segments,
        )? {
            return Ok(did_susp);
        }

        // Fallback path for scalar absent elements (default/nil/OVC/required error) and nested
        // model groups: emit leading Prefix/Infix separator, run `unparse_term`, and decide
        // whether to suppress or finalize Postfix.
        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        // Save pre-separator cursor and writer checkpoint for rollback or suspension capture.
        let start_child_cursor = self.child_cursor;
        let cp = self.checkpoint_for_suspension();
        let pre_sep_cp = cp.writer_cp;
        if let Some(sep) = sep_opt {
            // Prefix always precedes an occurrence; Infix only precedes occurrences after the 1st.
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
            {
                // Skip once if tail replay already resolved this leading separator in `seg0`.
                let skipped = if self.skip_next_leading_sep {
                    self.skip_next_leading_sep = false;
                    None
                } else {
                    self.write_sequence_separator(eval_ctx, sep).err()
                };
                if let Some(err) = skipped {
                    // Dynamic separator expression depended on an unresolved forward OVC value.
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        // Roll back any partial separator bytes/variables (`is_sep = true`).
                        self.rollback_for_suspension(&cp, true)?;
                        // Defer only the leading separator; the tail replays this member body next.
                        self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                // Point writer checkpoint before the rolled-back separator.
                                writer_cp: pre_sep_cp,
                                pre_sep_cp: None,
                                // Deferred segment writes only the Prefix/Infix separator; tail runs member.
                                write_leading_prefix_infix: true,
                                write_only_postfix: false,
                                occurs_index: None,
                                child_elem: None,
                                // Tail resumes this absent/group member at `start_child_cursor`.
                                parent_child_cursor: start_child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                // No intra-member slice exists when `children_count == 0`.
                                remaining_member_children: None,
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
            }
        }
        // Snapshot post-separator bit position to measure how many bits `unparse_term` writes.
        let writer_cp = self.writer.checkpoint();
        let start_pos = writer_cp.bit_position.0;
        let term_res = self.unparse_term(member.member_id, eval_ctx.parent_elem);
        if let Err(err) = term_res {
            if can_suspend && is_suspendable_ovc_error(&err) {
                // Roll back tentative leading separator and partial term side effects (`is_sep = false`).
                self.rollback_for_suspension(&cp, false)?;
                let is_non_elem = self
                    .schema
                    .semantic_term(member.member_id)
                    .is_some_and(|t| !t.is_element());
                if is_non_elem {
                    // Skip any children belonging to the suspended nested group before capturing tail.
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        eval_ctx.parent_elem,
                        start_child_cursor,
                    );
                }
                // Pass `pre_sep_cp` so suspension replay can suppress the separator on 0-bit output.
                self.suspend_ovc_and_capture_tail(
                    eval_ctx,
                    TailCaptureOrigin {
                        m_idx: member.m_idx,
                        member_id: member.member_id,
                        // Rewind writer to post-separator checkpoint when deferred term resolves.
                        writer_cp,
                        // Allow replay to roll back the leading separator if 0 bits are emitted.
                        pre_sep_cp: Some(pre_sep_cp),
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: None,
                        child_elem: None,
                        // Replay re-enters the suspended term at `start_child_cursor`.
                        parent_child_cursor: start_child_cursor,
                        leading_postfix_has_subsequent: member.has_subsequent_output,
                    },
                    OrderedTailContinuation {
                        remaining_member_children: None,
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

        // Check whether zero bits were emitted and the absent member is eligible for separator
        // suppression; bare statement-only sequences keep their slot unless otherwise suppressed.
        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        let can_suppress_empty_member = match self.schema.semantic_term(member.member_id) {
            Some(m_term) if m_term.is_element() => {
                // `Expression` and `Fixed` occurrences are required counts and never suppress.
                member.occ_plan.or_else(|| m_term.occurrence()).map_or(
                    m_term.min_occurs() == 0,
                    |occ| {
                        // Only optional (`min_occurs == 0`) non-Expression/non-Fixed elements suppress.
                        occ.min_occurs == 0
                            && !matches!(
                                occ.occurs_count_kind,
                                OccursCountKind::Expression | OccursCountKind::Fixed
                            )
                    },
                )
            }
            // Empty statement sequences (`xs:sequence` holding only assertions/setVariable) keep
            // their positional separator slot per DFDL empty-group rules unless non-statement.
            _ => !member
                .member_plan
                .is_some_and(|mp| mp.is_empty_statement_sequence),
        };
        let suppress_empty_member = sep_opt.is_some()
            && bits_written == 0
            && can_suppress_empty_member
            && separator_obligation(
                OccurrenceReprState::Absent,
                SeparatorContext {
                    is_required: false,
                    is_trailing: !member.has_subsequent_output,
                    is_non_nil_complex_empty: false,
                },
                sep_policy,
                sep_pos,
            )
            .is_suppress()
            && (!matches!(
                sep_policy,
                SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) || !member.has_subsequent_output);
        if suppress_empty_member {
            // Rewind any Prefix/Infix separator written optimistically before `unparse_term`.
            self.writer.rollback(pre_sep_cp)?;
            return Ok(false);
        }
        // Emit trailing Postfix separator when applicable, suspending if dynamic evaluation needs OVC.
        if let Some(sep) = sep_opt {
            if sep_pos == SeparatorPosition::Postfix {
                let post_cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&post_cp, true)?;
                        // Member body is committed; defer only the trailing Postfix separator.
                        self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                writer_cp: post_cp.writer_cp,
                                pre_sep_cp: None,
                                write_leading_prefix_infix: false,
                                write_only_postfix: true,
                                occurs_index: None,
                                child_elem: None,
                                parent_child_cursor: self.child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
                            },
                            OrderedTailContinuation {
                                remaining_member_children: None,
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
            }
        }
        // Count this absent member as an emitted separated slot so subsequent Infix items separate.
        *total_element_count = total_element_count.saturating_add(1);
        Ok(false)
    }

    /// Synthesizes multi-occurrence absent defaults/hidden/nil/OVC/complex arrays so per-occurrence
    /// separators are emitted between every synthesized slot (§14.2, §16).
    ///
    /// # Eligibility Rules & Precedence
    ///
    /// - Returns `Ok(None)` immediately for non-element members, terms without an `OccurrencePlan`,
    ///   or non-hidden `Parsed` / `Expression` occurrences (which never synthesize absent defaults).
    /// - **Hidden members (`dfdl:hiddenGroupRef`)**: materialize `min_occurs.max(1)` when
    ///   `HAS_OUTPUT_VALUE_CALC` is present, or `min_occurs` otherwise, provided either `target_cnt > 1`
    ///   or `target_cnt == 1` for a separated `Implicit` array (so omitted slots up to `maxOccurs`
    ///   still emit afterward). Hidden simple elements lacking OVC, nil, or default/fixed raise a
    ///   fatal unparse error.
    /// - **Visible members**: qualify when `min_occurs > 1` or (`min_occurs == 1` for a separated
    ///   `Implicit` array), selecting `ElementState` in DFDL §9.4.2 order: OVC -> `Nil` -> default/fixed
    ///   -> empty complex element (`None`).
    /// - After `emit_missing_element_occurrences` finishes `[0..synth_count)`, invokes
    ///   `emit_omitted_implicit_slots` starting at `synth_count` to emit any remaining positional
    ///   separators up to `maxOccurs`.
    ///
    /// # Why Single-Element Separated Implicit Arrays Enter Here
    ///
    /// Even when `minOccurs == 1` (or `target_cnt == 1` for hidden OVC), a separated
    /// `occursCountKind="implicit"` array may have `maxOccurs > 1`. Entering synthesis emits the
    /// single required occurrence first (`synth_count == 1`) and then hands off to
    /// `emit_omitted_implicit_slots` for `[1..maxOccurs)`.
    ///
    /// # Arguments
    ///
    /// * `member` - Context for the absent sequence member being evaluated.
    /// * `total_element_count` - Running separated-slot counter updated by synthesized items and
    ///   omitted slots.
    /// * `out_segments` - Suspension segment accumulator forwarded to synthesis and omitted-slot
    ///   helpers.
    ///
    /// # Returns
    ///
    /// `Ok(None)` when this member does not qualify for multi-occurrence synthesis (handing off to
    /// the scalar/group fallback in `unparse_absent_sequence_member`), `Ok(Some(true))` if
    /// synthesis or omitted-slot emission suspended and captured the tail, or `Ok(Some(false))` if
    /// all synthesized occurrences and omitted slots completed synchronously.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if a required hidden simple element has neither an
    /// `outputValueCalc`, nil-default, nor default/fixed value; propagates synthesis or
    /// omitted-slot errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default value synthesis)
    /// - [DFDL 1.0 §14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators across array occurrences)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrences and arrays)
    pub(super) fn try_synthesize_absent_member_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<Option<bool>> {
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        // Only element terms with an occurrence plan participate in multi-occurrence synthesis.
        let Some(m_term) = self.schema.semantic_term(member.member_id) else {
            return Ok(None);
        };
        // Prefer the precomputed `OccurrencePlan` from `OrderedMemberCtx`, falling back to `m_term`.
        let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) else {
            return Ok(None);
        };
        let ock = occ.occurs_count_kind;
        // Non-hidden `parsed` and `expression` members never synthesize absent occurrences here.
        if !m_term.framing.is_hidden
            && matches!(ock, OccursCountKind::Parsed | OccursCountKind::Expression)
        {
            return Ok(None);
        }
        // Extract lower bound, array flag, default synthesis strategy, and OVC marker.
        let min_occurs = occ.min_occurs;
        let is_arr = occ.is_array;
        let eff_def = m_term.effective_default_value();
        let default_synth = occ.default_synthesis;
        let has_ovc = m_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        // Determine synthesis count, hidden flag, and ElementState according to DFDL §9.4.2
        // precedence (OVC > nil-default > default/fixed value > empty complex element).
        let synth_spec = if m_term.framing.is_hidden {
            // Hidden OVC elements always materialize at least 1 occurrence so the calculation runs.
            let target_cnt = if has_ovc {
                min_occurs.max(1)
            } else {
                min_occurs
            };
            // Enter synthesis for multi-occurrence hidden items, or 1-occurrence implicit arrays
            // in separated sequences so omitted slots up to `maxOccurs` are emitted afterward.
            if target_cnt > 1
                || (target_cnt == 1
                    && is_arr
                    && ock == OccursCountKind::Implicit
                    && sep_opt.is_some())
            {
                // Prefer default value if provided alongside OVC; otherwise mark `NoValue` so OVC runs.
                let state = if has_ovc {
                    eff_def
                        .map(|dv| ElementState::Value(dv.clone()))
                        .or(Some(ElementState::NoValue))
                } else if default_synth == DefaultSynthesisKind::Nil
                    || (m_term.is_nillable() && occ.use_nil_for_default)
                {
                    // Synthesize `xsi:nil="true"` when `dfdl:useNilForDefault="yes"`.
                    Some(ElementState::Nil)
                } else {
                    // Synthesize scalar default/fixed value, or `None` for hidden complex groups.
                    eff_def.map(|dv| ElementState::Value(dv.clone()))
                };
                Some((target_cnt, is_arr, true, state))
            } else {
                None
            }
        } else if min_occurs > 1
            || (min_occurs == 1 && is_arr && ock == OccursCountKind::Implicit && sep_opt.is_some())
        {
            // Visible required multi-occurrence (or 1-element separated implicit array) synthesis.
            if has_ovc {
                // Seed with default if present; otherwise `NoValue` triggers OVC expression eval.
                let state = eff_def
                    .map(|dv| ElementState::Value(dv.clone()))
                    .or(Some(ElementState::NoValue));
                Some((min_occurs, is_arr, false, state))
            } else if default_synth == DefaultSynthesisKind::Nil
                || (m_term.is_nillable() && occ.use_nil_for_default)
            {
                // Synthesize nilled occurrence per `dfdl:useNilForDefault`.
                Some((min_occurs, is_arr, false, Some(ElementState::Nil)))
            } else if let Some(dv) = eff_def {
                // Synthesize literal/evaluated default or fixed value.
                Some((
                    min_occurs,
                    is_arr,
                    false,
                    Some(ElementState::Value(dv.clone())),
                ))
            } else if self.element_can_default_complex(m_term) {
                // Complex elements with all-defaultable/optional children synthesize with `None`.
                Some((min_occurs, is_arr, false, None))
            } else {
                // No default mechanism available: hand off to fallback error/group path.
                None
            }
        } else {
            // Single scalar required element (`min_occurs == 1 && !is_arr`) uses `unparse_term`.
            None
        };

        let Some((synth_count, synth_is_array, synth_hidden, synth_state_opt)) = synth_spec else {
            return Ok(None);
        };
        // Hidden simple elements must supply a default/fixed/nil/OVC value; otherwise unparsing fails.
        if synth_hidden && synth_state_opt.is_none() && m_term.simple_type().is_some() {
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::NilMismatch,
                &alloc::format!(
                    "Unparse Error: Required hidden simple element '{}' has no value and no default",
                    m_term.name.local_name
                ),
            ));
        }
        // Emit synthesized occurrences `[0..synth_count)`; stop immediately if an item suspended.
        // Passing `MissingSynthSuspCtx::Ordered` lets `emit_missing_element_occurrences` capture
        // both the remaining `[occ + 1..synth_count)` synthesis range and the rest of the sequence.
        if self.emit_missing_element_occurrences(
            eval_ctx,
            MissingOccurrenceRequest {
                member_id: member.member_id,
                elem_name: &m_term.name,
                // Absent member starts synthesizing from 0-based occurrence index 0.
                start_occ: 0,
                // Synthesize up to `synth_count` exclusive.
                end_occ: synth_count,
                is_array: synth_is_array,
                is_hidden: synth_hidden,
                synth_state_opt,
            },
            total_element_count,
            Some(MissingSynthSuspCtx::Ordered {
                eval_args: eval_ctx,
                m_idx: member.m_idx,
                has_subsequent_output: member.has_subsequent_output,
                out_segs: out_segments,
            }),
        )? {
            return Ok(Some(true));
        }
        // Emit any remaining omitted implicit positional separator slots `[synth_count..maxOccurs)`.
        // `did_susp` is set to `true` if a dynamic separator expression suspended mid-slot-loop.
        let mut did_susp = false;
        let _ = self.emit_omitted_implicit_slots(
            eval_ctx,
            member.member_id,
            synth_count,
            member.has_subsequent_output,
            total_element_count,
            Some((member.m_idx, out_segments, &mut did_susp)),
        )?;
        Ok(Some(did_susp))
    }

    /// Validates `minOccurs`/`maxOccurs` bounds and missing-required-element conditions when
    /// one or more infoset children are present for `member_id`.
    ///
    /// For `Parsed` and `StopValue` occurrence kinds, out-of-bounds counts are recorded as
    /// recoverable validation errors (when `validation_mode != Off`) rather than fatal unparse
    /// errors. For `Expression`, bounds are likewise recorded as validation errors. For `Fixed`
    /// and `Implicit`, exceeding `maxOccurs` or falling below `minOccurs` without default/nil/
    /// complex/OVC synthesis capability raises a fatal `DFDLErrorKind::Unparse`.
    ///
    /// # Bounds Policy Matrix
    ///
    /// - **`Parsed` / `StopValue`**: always delegate to `record_bounds_validation` (soft validation
    ///   diagnostics only when `validation_mode != Off`).
    /// - **`Expression`**: delegates to `record_bounds_validation`; never raises a fatal unparse
    ///   bounds error here.
    /// - **`Fixed` / `Implicit`**: `children_count > maxOccurs` raises a fatal `DFDLErrorKind::Unparse`
    ///   immediately; `children_count < minOccurs` is permitted if a synthesis path exists
    ///   (default/fixed value, nil default, defaultable complex type, or OVC), and otherwise fails
    ///   with a Daffodil-aligned diagnostic referencing the unexpected element at `self.child_cursor`
    ///   or premature parent end.
    ///
    /// # Arguments
    ///
    /// * `member_id` - Schema `NodeId` of the sequence member element.
    /// * `parent_elem` - Enclosing complex infoset element used in diagnostic messages and
    ///   unexpected-element lookup at `self.child_cursor`.
    /// * `children_count` - Number of contiguous matching infoset occurrences found (`>= 1`).
    ///
    /// # Returns
    ///
    /// `Ok(())` when bounds are satisfied or errors are recorded as validation diagnostics.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` if `children_count` exceeds `maxOccurs` (non-`Expression`/
    /// non-`Parsed`/non-`StopValue`) or falls short of `minOccurs` with no synthesis fallback.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Required missing elements)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and `minOccurs`/`maxOccurs` enforcement)
    pub(super) fn validate_present_element_bounds(
        &mut self,
        member_id: NodeId,
        parent_elem: &InfosetElement,
        children_count: usize,
    ) -> DFDLResult<()> {
        // Non-element or missing semantic terms have no XSD `minOccurs`/`maxOccurs` facets.
        let Some(member_term) = self.schema.semantic_term(member_id) else {
            return Ok(());
        };
        let Some(occ) = member_term.occurrence() else {
            return Ok(());
        };
        let ock = occ.occurs_count_kind;
        // `Parsed` and `StopValue` arrays validate bounds softly against validation mode only.
        if matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue) {
            self.record_bounds_validation(member_term, children_count);
            return Ok(());
        }
        let min_occurs = occ.min_occurs;
        let is_expr_ock = ock == OccursCountKind::Expression;
        if is_expr_ock {
            // `Expression` occurrences are governed by `dfdl:occursCount`; check XSD facets softly.
            self.record_bounds_validation(member_term, children_count);
        } else if let Some(max) = occ.max_occurs {
            // Static `Fixed`/`Implicit` upper bound check: excess infoset items are an unparse error.
            if children_count > max {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::MissingInfosetElement,
                    &alloc::format!(
                        "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                        member_term.name.local_name,
                        parent_elem.name.clark_notation(),
                        member_term.name.clark_notation(),
                        children_count,
                        max
                    ),
                ));
            }
        }
        // Lower bound check: fail only when `children_count < min_occurs` and no synthesis path exists.
        // When any synthesis path is available (`eff_def`, nil default, complex default, or OVC),
        // `synthesize_trailing_missing_occurrences` will materialize `[children_count..min_occurs)`.
        let eff_def = member_term.effective_default_value();
        let can_use_nil_default = occ.default_synthesis == DefaultSynthesisKind::Nil;
        let can_def_complex = self.element_can_default_complex(member_term);
        let has_ovc = member_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        // Only fail when `Implicit`/`Fixed` has too few items and no synthesis fallback applies.
        if !is_expr_ock
            && children_count < min_occurs
            && eff_def.is_none()
            && !can_use_nil_default
            && !can_def_complex
            && !has_ovc
        {
            // Inspect next unconsumed infoset node at `child_cursor` to distinguish an out-of-order
            // sibling element from premature parent/array termination.
            let unexp = parent_elem
                .children
                .get(self.child_cursor)
                .map(|node| match node {
                    InfosetNode::Element(e) => e.name.clark_notation(),
                });
            let needed = min_occurs.saturating_sub(children_count);
            // Format Daffodil-compatible diagnostic distinguishing unexpected sibling vs early end.
            let msg = if let Some(found) = unexp {
                alloc::format!(
                    "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                    member_term.name.clark_notation(),
                    needed,
                    found
                )
            } else {
                alloc::format!(
                    "Unparse Error: Expected element start event '{}' (Expected {} additional), received array end event / received element end event for '{}' (but found {} occurrences, at least {} required)",
                    member_term.name.clark_notation(),
                    needed,
                    parent_elem.name.clark_notation(),
                    children_count,
                    min_occurs
                )
            };
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::General, &msg));
        }
        Ok(())
    }

    /// Records a validation error when `validation_mode` is enabled and `count < term.min_occurs()`.
    ///
    /// Uses bounded `dfdl_core::util::try_push` so excessive validation diagnostics never cause an
    /// unbounded memory allocation in `no_std` / capped error buffers.
    ///
    /// # Arguments
    ///
    /// * `term` - Element term whose `minOccurs` constraint is checked.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`minOccurs` validation)
    #[inline]
    pub(super) fn record_min_occurs_validation(&mut self, term: &SemanticTerm, count: usize) {
        let min_occurs = term.min_occurs();
        // Only emit diagnostics when validation is active (`Limited` or `Full`).
        if self.validation_mode != dfdl_core::kernel::ValidationMode::Off && count < min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name,
                count,
                min_occurs
            );
            // Ignore push overflow if validation diagnostic capacity is saturated.
            let _ = dfdl_core::util::try_push(
                &mut self.diagnostics.errors,
                DFDLError::validation(dfdl_core::ValidationKind::MinOccurs, &msg),
            );
        }
    }

    /// Records validation errors when `validation_mode` is enabled and `count` violates
    /// `term.min_occurs()` or `term.max_occurs()`.
    ///
    /// Checks `minOccurs` first via `record_min_occurs_validation`, then checks `maxOccurs` when
    /// the element is bounded (`Some(max)`). Errors are appended non-fatally to `self.validation_errors`.
    ///
    /// # Arguments
    ///
    /// * `term` - Element term whose `minOccurs` and `maxOccurs` facets are checked.
    /// * `count` - Actual number of infoset occurrences present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`minOccurs`/`maxOccurs` validation)
    #[inline]
    pub(super) fn record_bounds_validation(&mut self, term: &SemanticTerm, count: usize) {
        // Skip both lower- and upper-bound checks immediately when validation is turned off.
        if self.validation_mode == dfdl_core::kernel::ValidationMode::Off {
            return;
        }
        self.record_min_occurs_validation(term, count);
        // Unbounded elements (`max_occurs() == None`) have no upper-bound validation constraint.
        if let Some(max) = term.max_occurs() {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name,
                    count,
                    max
                );
                // Ignore push overflow if validation diagnostic capacity is saturated.
                let _ = dfdl_core::util::try_push(
                    &mut self.diagnostics.errors,
                    DFDLError::validation(dfdl_core::ValidationKind::MinOccurs, &msg),
                );
            }
        }
    }
}
