//! Fixed-point suspension replay, splicing, deadlock diagnostics, and tail continuation.

use super::*;

impl<'a> UnparserEngine<'a> {
    /// Phase 3a: Fixed-point replay loop anchored at `seg0`.
    pub(super) fn replay_fixed_point_from_seg0(
        &mut self,
        ctx: &ReplaySegmentCtx<'_>,
        mut cur_chunk: super::SuspendedChunk,
        state: &mut ResolvedSegmentsState,
        budget: ReplayBudget,
    ) -> DFDLResult<()> {
        let ReplaySegmentCtx {
            mode,
            seq_args,
            seg0,
        } = *ctx;
        let mut seg0_diags = state.resolved_diags.first_mut().and_then(Option::take);
        let pre_seg0_writer_cp = self.writer.checkpoint();
        let mut rolled_back_pre_sep = false;
        let track_start_bits = self.core.schema.needs_unparsed_start_bits();
        let mut last_seg0_start_bits = if track_start_bits {
            self.unparsed_start_bits.clone()
        } else {
            alloc::collections::BTreeMap::new()
        };
        let mut last_seg0_ovc_values = self.ovc_values.clone_map();
        let mut last_seg0_var_snapshot =
            snapshot_var_values(self.core.active_variable_map.as_ref());

        for _fp_iter in 0..budget.max_replays {
            if self.control.suspension_replay_budget == 0 {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::SuspensionReplays,
                    "Implementation Limit: unparser suspension replay budget exceeded",
                ));
            }
            self.control.suspension_replay_budget =
                self.control.suspension_replay_budget.saturating_sub(1);
            self.core
                .diagnostics
                .errors
                .truncate(seg0.pre_tail_val_err_len);
            self.core
                .diagnostics
                .warnings
                .truncate(seg0.pre_tail_warn_len);
            if let Some((ref errs, ref warns)) = seg0_diags {
                self.core.diagnostics.errors.extend(errs.iter().cloned());
                self.core.diagnostics.warnings.extend(warns.iter().cloned());
            }
            let (ref ovc_bytes, ovc_bits, ovc_pad, ovc_init_bo, ovc_end_bo) = cur_chunk;
            let suppress_pi = matches!(
                seq_args.sep_pos,
                SeparatorPosition::Prefix | SeparatorPosition::Infix
            ) && !seg0.write_leading_prefix_infix
                && self.should_suppress_seg_separator(seq_args, seg0, ovc_bits, false);
            let suppress_post = seg0.write_leading_postfix
                && self.should_suppress_seg_separator(seq_args, seg0, ovc_bits, true);
            if suppress_pi {
                if !rolled_back_pre_sep {
                    if let Some(pre_sep) = seg0.pre_sep_cp {
                        self.writer.rollback(pre_sep)?;
                        rolled_back_pre_sep = true;
                    }
                }
            } else {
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
                suspensions::write_bit_chunk(
                    self.writer,
                    ovc_bytes,
                    ovc_bits,
                    ovc_pad,
                    ovc_init_bo,
                    ovc_end_bo,
                )?;
            }
            self.child_cursor = match mode {
                ReplayMode::Ordered => state
                    .resolved_seg0_group_cursor
                    .unwrap_or(seg0.tail_start_cursor),
                ReplayMode::Unordered => seg0.tail_start_cursor,
            };
            self.core.active_variable_map = seg0
                .tail_start_vmap
                .as_ref()
                .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
            if let Some(ref mut vm) = self.core.active_variable_map {
                Self::apply_seg0_var_updates(vm, &state.seg0_var_updates);
            }
            if track_start_bits {
                self.unparsed_start_bits = seg0.tail_start_unparsed_start_bits.clone();
                for (k, v) in &state.seg0_start_bits {
                    self.unparsed_start_bits.insert(k.clone(), *v);
                }
            }
            self.ovc_values
                .replace_map(seg0.tail_start_ovc_values.clone());
            for (k, v) in &state.seg0_ovc_updates {
                self.ovc_values.insert(k.clone(), v.clone());
            }
            self.content_length_cache.borrow_mut().clear();
            let mut replay_total_count = if suppress_pi || suppress_post {
                seg0.pre_sep_total_count
            } else {
                seg0.tail_start_total_count
            };
            let mut replay_segs = Vec::new();
            if seg0.write_leading_postfix && !suppress_post {
                if let Some(raw_sep) = seq_args.sep_opt {
                    self.write_sequence_separator(seq_args, raw_sep)?;
                }
            }
            let prev_skip_sep = self.control.skip_next_leading_sep;
            self.control.skip_next_leading_sep =
                seg0.write_leading_prefix_infix && seg0.remaining_omitted_slots.is_none();
            let replay_res = self.replay_tail_continuation(
                ctx,
                &mut replay_total_count,
                &mut replay_segs,
            );
            self.control.skip_next_leading_sep = prev_skip_sep;
            replay_res?;
            if !replay_segs.is_empty() {
                self.resolve_suspensions(
                    mode,
                    seq_args,
                    &replay_segs,
                    budget.replay_depth.saturating_add(1),
                    budget.max_replays,
                )?;
            }
            if (!track_start_bits || self.unparsed_start_bits == last_seg0_start_bits)
                && ovc_map_bitwise_eq(self.ovc_values.as_map(), &last_seg0_ovc_values)
                && vars_match_snapshot(
                    self.core.active_variable_map.as_ref(),
                    &last_seg0_var_snapshot,
                )
            {
                return Ok(());
            }
            let reset_qnames = state
                .seg0_var_updates
                .iter()
                .map(|u| u.qname.clone())
                .collect::<Vec<_>>();
            let mut fp_delims = self.active_delimiters.clone();
            let new_eval = self.eval_suspended_segment(
                seq_args,
                seg0,
                SegmentEvalEnv {
                    shared_delims: &mut fp_delims,
                    active_vmap: self.core.active_variable_map.as_ref(),
                    ovc_values: self.ovc_values.as_map(),
                    unparsed_start_bits: &self.unparsed_start_bits,
                    clen_cache: None,
                    reset_var_qnames: &reset_qnames,
                    allow_empty_parent_fallback: budget.allow_empty_parent_fallback,
                },
            )?;
            self.control.suspension_replay_budget = new_eval.remaining_replay_budget;
            let cursor_unchanged = mode == ReplayMode::Unordered
                || new_eval.replayed_group_cursor == state.resolved_seg0_group_cursor;
            let mut next_ovc_updates = state.seg0_ovc_updates.clone();
            let ovc_changed = upsert_delta_pairs_eq(
                &mut next_ovc_updates,
                new_eval.ovc_updates,
                DfdlValue::bitwise_eq,
            );
            let mut next_start_bits = state.seg0_start_bits.clone();
            upsert_delta_pairs(&mut next_start_bits, new_eval.start_bits_updates);
            let var_updates_eq = new_eval.var_updates.len() == state.seg0_var_updates.len()
                && new_eval
                    .var_updates
                    .iter()
                    .zip(state.seg0_var_updates.iter())
                    .all(|(a, b)| {
                        a.qname == b.qname
                            && a.state == b.state
                            && opt_dfdl_value_bitwise_eq(a.value.as_ref(), b.value.as_ref())
                    });
            if new_eval.chunk == cur_chunk && cursor_unchanged && var_updates_eq && !ovc_changed {
                return Ok(());
            }
            let rollback_target = if rolled_back_pre_sep {
                seg0.pre_sep_cp.unwrap_or(pre_seg0_writer_cp)
            } else {
                pre_seg0_writer_cp
            };
            self.writer.rollback(rollback_target)?;
            cur_chunk = new_eval.chunk;
            state.seg0_var_updates = new_eval.var_updates;
            state.seg0_ovc_updates = next_ovc_updates;
            state.seg0_start_bits = next_start_bits;
            if mode == ReplayMode::Ordered && new_eval.replayed_group_cursor.is_some() {
                state.resolved_seg0_group_cursor = new_eval.replayed_group_cursor;
            }
            seg0_diags = Some(new_eval.diags);
            if track_start_bits {
                last_seg0_start_bits = self.unparsed_start_bits.clone();
                for (k, v) in &state.seg0_start_bits {
                    last_seg0_start_bits.insert(k.clone(), *v);
                }
            }
            last_seg0_ovc_values = self.ovc_values.clone_map();
            for (k, v) in &state.seg0_ovc_updates {
                last_seg0_ovc_values.insert(k.clone(), v.clone());
            }
            let mut post_vmap = self
                .core
                .active_variable_map
                .as_ref()
                .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
            if let Some(ref mut vm) = post_vmap {
                Self::apply_seg0_var_updates(vm, &state.seg0_var_updates);
            }
            last_seg0_var_snapshot = snapshot_var_values(post_vmap.as_ref());
        }
        Err(DFDLError::unparse_static(
            dfdl_core::UnparseKind::DeadlockedSuspension,
            "Unparse Error: Variable-width suspended outputValueCalc did not converge to a fixed point",
        ))
    }

    /// Phase 3b: Emits diagnostics and splices resolved chunks interleaved with `trailing_bytes`.
    pub(super) fn splice_resolved_segments(
        &mut self,
        segments: &[suspensions::DeferredSegment],
        resolved: Vec<Option<super::SuspendedChunk>>,
        resolved_diags: Vec<Option<super::SuspendedDiagnostics>>,
    ) -> DFDLResult<()> {
        for diag in resolved_diags.into_iter().flatten() {
            self.core.diagnostics.errors.extend(diag.0);
            self.core.diagnostics.warnings.extend(diag.1);
        }
        let saved_splice_bo = self.writer.bit_order();
        for (idx, seg) in segments.iter().enumerate() {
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
            suspensions::write_bit_chunk(
                self.writer,
                &seg.trailing_bytes,
                seg.trailing_bits,
                seg.trailing_start_pad,
                seg.trailing_init_bit_order,
                seg.trailing_bit_order,
            )?;
        }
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
    pub(super) fn deadlock_error(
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
    pub(super) fn replay_tail_continuation(
        &mut self,
        ctx: &ReplaySegmentCtx<'_>,
        replay_total_count: &mut usize,
        replay_segs: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let ReplaySegmentCtx {
            mode,
            seq_args,
            seg0,
        } = *ctx;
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
