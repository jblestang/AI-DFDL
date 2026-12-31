//! Tail capture, separator suppression, and isolated segment evaluation helpers.

use super::*;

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
    pub(super) fn prepare_tail_capture(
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
        let m_term = self.core.schema.semantic_term(member_id);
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
            context_occurs_index: occurs_index.unwrap_or(self.core.current_occurs_index),
            in_array_context: self.core.in_array_context || occurs_index.is_some(),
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
            Self::fixed_term_bit_width(self.core.schema, member_id).unwrap_or(0)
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
        let term_is_non_repr = self.core.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.core.schema.term_has_representation(member_id)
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
    pub(in crate::groups) fn suspend_unordered_tail(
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
        let term_is_non_repr = self.core.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.core.schema.term_has_representation(member_id)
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
        let pre_tail_val_err_len = self.core.diagnostics.errors.len();
        let pre_tail_warn_len = self.core.diagnostics.warnings.len();
        let tail_start_cursor = self.child_cursor;
        let tail_start_total_count = *total_element_count;
        // Clone without undo log so speculative replay starts from a clean variable checkpoint.
        let tail_start_vmap = self
            .core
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
            let mut sub = UnparserEngine::new(self.core.schema, &mut tail_writer);
            sub.core = self.core.fork_for_subengine(false, false);
            sub.core.current_occurs_index = eval_ctx.seq_occurs_index;
            sub.core.in_array_context = eval_ctx.seq_in_array_context;
            sub.core.current_term_id = Some(eval_ctx.term.id);
            sub.core.active_variable_map = self.core.active_variable_map.take();
            // Copy immutable infoset/path context and move mutable non-core maps into `sub`.
            sub.infoset = self.infoset;
            sub.arena_child_cache.set(self.arena_child_cache.get());
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            self.copy_control_to(&mut sub, false);
            sub.control.skip_next_leading_sep = write_leading_prefix_infix;
            sub.child_cursor = self.child_cursor;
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
            // Merge runtime core (variables, diagnostics, telemetry) and remaining maps back into `self`.
            self.core.merge_subengine(sub.core, false);
            self.ovc_values = sub.ovc_values;
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            self.control.suspension_replay_budget = sub.control.suspension_replay_budget;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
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
    pub(in crate::groups) fn suspend_ovc_and_capture_tail(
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
        let term_is_non_repr = self.core.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.core.schema.term_has_representation(member_id)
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
            .core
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
        let pre_tail_val_err_len = self.core.diagnostics.errors.len();
        let pre_tail_warn_len = self.core.diagnostics.warnings.len();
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
    pub(super) fn capture_sequence_tail(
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
            let mut sub = UnparserEngine::new(self.core.schema, &mut tail_writer);
            sub.core = self.core.fork_for_subengine(false, false);
            sub.core.current_occurs_index = seq_occurs_index;
            sub.core.in_array_context = seq_in_array_context;
            sub.core.current_term_id = Some(term.id);
            sub.core.active_variable_map = self.core.active_variable_map.take();
            sub.infoset = self.infoset;
            sub.arena_child_cache.set(self.arena_child_cache.get());
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            self.copy_control_to(&mut sub, false);
            sub.control.skip_next_leading_sep = skip_next_leading_sep;
            sub.child_cursor = self.child_cursor;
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

            // Merge runtime core (variables, diagnostics, telemetry) and remaining maps back into `self`.
            self.core.merge_subengine(sub.core, false);
            self.ovc_values = sub.ovc_values;
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            self.control.suspension_replay_budget = sub.control.suspension_replay_budget;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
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
    pub(super) fn collect_seg0_var_updates(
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
    pub(super) fn apply_seg0_var_updates(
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
    pub(super) fn prepare_suspended_seg_vmap(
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
    pub(super) fn restore_unupdated_tail_vars(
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
    pub(super) fn should_suppress_seg_separator(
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
        let Some(m_term) = self.core.schema.semantic_term(seg.suspended.term_id) else {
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
            let allow_req_complex_any_empty = seg.suspended.child_elem.as_ref().is_some_and(|ce| {
                self.is_non_nil_complex_element(
                    dfdl_core::infoset::InfosetNodeRef::Tree(ce),
                    seg.suspended.term_id,
                )
            });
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
            let can_suppress = self
                .core
                .schema
                .term_has_representation(seg.suspended.term_id)
                && !term_is_empty_statement_sequence(self.core.schema, seg.suspended.term_id, 0);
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
    pub(super) fn eval_suspended_segment(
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
        let mut sub = UnparserEngine::new(self.core.schema, &mut seg_writer);
        sub.core = self.core.fork_for_subengine(false, false);
        sub.core.current_occurs_index = ovc.context_occurs_index;
        sub.core.in_array_context = ovc.in_array_context;
        // Restore infoset handle, OVC base path, and namespace bindings.
        sub.infoset = self.infoset;
        sub.arena_child_cache.set(self.arena_child_cache.get());
        sub.base_path = ovc.base_path.clone();
        sub.current_namespaces = &ovc.namespaces;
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
        sub.core.active_variable_map = prepared_vm;
        // Seed resolved OVC values into a fresh UndoMap (skipping clone when empty).
        if !ovc_values.is_empty() {
            sub.ovc_values = super::suspensions::UndoMap::from_map(ovc_values.clone());
        }
        // Only copy `unparsed_start_bits` when the schema uses start-bit expressions.
        if self.core.schema.needs_unparsed_start_bits() && !unparsed_start_bits.is_empty() {
            sub.unparsed_start_bits = unparsed_start_bits.clone();
        }
        // Temporarily move delimiter stack into `sub`; restored unconditionally below.
        sub.active_delimiters = core::mem::take(shared_delims);
        self.copy_control_to(&mut sub, true);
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
                .core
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
                sub.unparse_element_with_index(
                    ovc.term_id,
                    dfdl_core::infoset::InfosetNodeRef::Tree(ce),
                    ovc.occurs_index,
                )?;
            } else if is_nested_group {
                sub.child_cursor = ovc.parent_child_cursor;
                sub.unparse_term(ovc.term_id, seq_args.parent_elem)?;
            } else if allow_empty_parent_fallback {
                // Ordered omitted/synthesized scalar or group member fallback avoids re-reading
                // unrelated siblings from `seq_args.parent_elem`.
                let empty_parent =
                    InfosetElement::complex(dfdl_core::types::QName::local("parent"));
                sub.unparse_term(
                    ovc.term_id,
                    dfdl_core::infoset::InfosetNodeRef::Tree(&empty_parent),
                )?;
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
            (&pre_vmap_states, &sub.core.active_variable_map)
        {
            Self::collect_seg0_var_updates(pre_states, post_vm, &mut var_updates);
        }
        // Detect if a later segment touched a variable that was also modified by the tail after
        // it, signaling `resolve_suspensions` to replay the tail cleanly.
        let later_var_conflict = tail_mutated_vars.iter().any(|&(v_i, ..)| {
            sub.core
                .active_variable_map
                .as_ref()
                .and_then(|vm| vm.variables.get(v_i))
                .is_some_and(|v| v.state.get() != VariableState::Defined)
        });
        // Reconcile any tail-mutated slots that this segment left untouched in `Defined` state.
        let post_vm = sub.core.active_variable_map.map(|mut vm| {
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
        let diags = (sub.core.diagnostics.errors, sub.core.diagnostics.warnings);
        let post_clen_cache = sub.content_length_cache.into_inner();
        let remaining_replay_budget = sub.control.suspension_replay_budget;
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

}
