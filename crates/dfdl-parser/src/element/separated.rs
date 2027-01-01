//! Separated-element attempt loop and error/suppression finalization on [`ParserEngine`].

use super::*;

impl<'a> ParserEngine<'a> {
    /// Executes a single separated-element occurrence parse attempt inside an optional PoU.
    ///
    /// Performs the following phases in order:
    /// 1. Opens a `PouKind::Occurrence` frame if `!is_stop_value && count >= min_occurs`.
    /// 2. Updates 1-based `current_occurs_index` and `in_array_context` when `occ.is_array()`.
    /// 3. Matches any leading `Prefix` or `Infix` sequence separator, or suppresses leading empty
    ///    infix separators under `AnyEmpty` when `minOccurs == 0` and no occurrences exist yet.
    /// 4. Captures `pre_elem_cp`, evaluates element pattern statements, and parses one occurrence
    ///    via `parse_single_element_occurrence_with_stop`.
    /// 5. Sets `elem_consumed_zero` if the cursor did not advance, `treat_as_absent` fired, or an
    ///    empty non-nil string/hexBinary element was parsed under `TreatAsAbsent`.
    /// 6. Matches any trailing `Postfix` sequence separator.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state (may advance `slots_processed` when suppressing leading infix separators).
    /// * `builder` - Infoset builder receiving the tentative element occurrence.
    /// * `cp` - Pre-attempt checkpoint captured by the caller.
    ///
    /// # Returns
    ///
    /// Returns a `SeparatedAttemptOutcome` bundling the result, PoU token, zero-consumption and
    /// separator-consumption flags, stop-value match flag, and `pre_elem_cp`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Occurrence Point of Uncertainty
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — Prefix, infix, and postfix separators
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Empty element parse policy & suppression
    pub(super) fn try_parse_separated_attempt(
        &mut self,
        state: &mut SeparatedLoopState<'_, 'a>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
    ) -> SeparatedAttemptOutcome {
        // Speculative occurrences past `min_occurs` (except `stopValue`) create an Occurrence PoU.
        let is_occurrence_pou = !state.occ.is_stop_value && state.count >= state.min_occurs;
        let pou_token = if is_occurrence_pou {
            Some(self.begin_pou(PouKind::Occurrence {
                initiated_content: state.sep_ctx.parent_initiated_content,
            }))
        } else {
            None
        };
        // Update 1-based `fn:occursIndex()` for array occurrences prior to separator/element eval.
        let occurrences = state.initial_occurrences.saturating_add(state.count);
        if state.occ.is_array() {
            self.core.current_occurs_index = occurrences.saturating_add(1);
            self.core.in_array_context = true;
        }

        let mut elem_consumed_zero = false;
        let mut sep_consumed = false;
        let mut matched_stop_value = false;
        let mut pre_elem_cp = cp.reader_cp;
        let res = (|| -> DFDLResult<()> {
            if let Some(sep) = state.sep_ctx.sep_opt {
                if !Self::is_empty_only_delimiter(sep) {
                    if state.sep_ctx.sep_pos == SeparatorPosition::Prefix
                        || (state.sep_ctx.sep_pos == SeparatorPosition::Infix
                            && (state.count > 0
                                || state.slots_processed > 0
                                || state.sep_ctx.member_idx > 0
                                || state.sep_ctx.total_element_count > 0))
                    {
                        // Match leading prefix separator, or an infix separator whenever anything
                        // (a prior occurrence, skipped slot, or earlier sibling) precedes this slot.
                        let d_enc = self.delim_scope.encoding;
                        self.match_sequence_separator(
                            SeparatorMatchSpec {
                                sep,
                                pos: state.sep_ctx.sep_pos,
                                alignment_kind: state.sep_ctx.seq_alignment_kind,
                                bit_order: state.sep_ctx.seq_bit_order,
                                encoding: &d_enc,
                            },
                            builder,
                            Some(state.term),
                        )?;
                        sep_consumed = true;
                    } else if state.sep_ctx.sep_pos == SeparatorPosition::Infix
                        && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::AnyEmpty
                        && !state.occ.is_stop_value
                        && !(state.term.is_nillable()
                            && state.term.nil_plan(self.core.schema).is_some_and(|np| {
                                match &np.spec {
                                    dfdl_sir::semantic::CompiledNilSpec::LiteralValue(alts) => {
                                        alts.iter().any(|a| a.is_es)
                                    }
                                    dfdl_sir::semantic::CompiledNilSpec::LogicalValue(alts) => {
                                        alts.iter().any(|a| a.token.as_ref() == "%ES;")
                                    }
                                    _ => false,
                                }
                            }))
                        && state.occ.occurs_count_kind != OccursCountKind::Expression
                        && state.occ.occurs_count_kind != OccursCountKind::Fixed
                        && state.count == 0
                        && state.sep_ctx.total_element_count == 0
                        && state.term.min_occurs() == 0
                    {
                        // Leading-infix empty-slot suppression under `AnyEmpty`:
                        // Only applies to optional (`minOccurs == 0`) non-`Expression`/non-`Fixed`,
                        // non-`stopValue`, non-`%ES;`-nillable first members (`count == 0`,
                        // `total_element_count == 0`).
                        // Each suppressed leading empty slot consumes one occurrence slot
                        // against maxOccurs so e.g. ',,,a' cannot bypass maxOccurs="1".
                        while !self.reader.is_at_eof()
                            && state.slots_processed.saturating_add(1) < state.max_occurs
                        {
                            if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                                // Stop skipping if separator is zero-width or an enclosing terminator wins.
                                if sep_len == 0 || self.is_in_scope_terminator_longer(sep_len) {
                                    break;
                                }
                                if let Err(e) = self.match_literal_delimiter(sep) {
                                    if e.is_fatal() {
                                        return Err(e);
                                    }
                                    // Avoid phantom `slots_processed` increment or stall when cursor did not advance (`AUD-M04`).
                                    break;
                                }
                                state.slots_processed = state.slots_processed.saturating_add(1);
                            } else {
                                break;
                            }
                        }
                    }
                }
            }

            // Capture reader position right before the element payload (post prefix/infix separator)
            // so error-recovery handlers can roll back to after the separator if needed.
            pre_elem_cp = self.reader.checkpoint();
            self.evaluate_element_pattern_statements(state.term, builder)?;

            // Parse a single element occurrence, tracking whether a stop value matched or
            // `EmptyElementParsePolicy::TreatAsAbsent` signaled an absent empty representation.
            let mut treat_as_absent = false;
            let res = self.parse_single_element_occurrence_with_stop(
                state.term,
                builder,
                occurrence::OccurrenceFlags {
                    // Enable occurrence PoU discrimination if this slot is speculative.
                    is_occurrence_pou,
                    // Inherit `dfdl:initiatedContent` from the enclosing sequence.
                    parent_initiated_content: state.sep_ctx.parent_initiated_content,
                    // Element resides inside a separated/sequence member context.
                    apply_framing: true,
                    // Enable `dfdl:occursStopValue` matching when `occursCountKind="stopValue"`.
                    check_stop_value: state.occ.is_stop_value,
                },
                &mut matched_stop_value,
                &mut treat_as_absent,
            );
            let post_elem_cp = self.reader.checkpoint();
            // Flag zero-bit element consumption before checking `res?` so error recovery knows
            // whether the element payload consumed 0 bits:
            // 1. Reader cursor did not advance (`post_elem_cp == pre_elem_cp`), OR
            // 2. Inner occurrence parser explicitly flagged `treat_as_absent`, OR
            // 3. `TreatAsAbsent` succeeded on a zero-byte non-nilled empty `String`/`HexBinary`.
            if post_elem_cp == pre_elem_cp
                || treat_as_absent
                || (state.occ.is_simple_repr
                    && res.is_ok()
                    && state.occ.empty_element_parse_policy
                        == EmptyElementParsePolicy::TreatAsAbsent
                    && builder.sink_checkpoint() != cp.builder_cp
                    && builder
                        .last_child_summary()
                        .is_some_and(|e| e.is_zero_len_empty_scalar))
            {
                elem_consumed_zero = true;
            }
            // Propagate element parse failure before attempting a trailing postfix separator.
            res?;

            // Match trailing postfix separator after a successful element body.
            // Uses the delimiter encoding and enclosing sequence's alignment/bit-order properties.
            if let Some(sep) = state.sep_ctx.sep_opt {
                if state.sep_ctx.sep_pos == SeparatorPosition::Postfix
                    && !Self::is_empty_only_delimiter(sep)
                {
                    let d_enc = self.delim_scope.encoding;
                    self.match_sequence_separator(
                        SeparatorMatchSpec {
                            sep,
                            pos: state.sep_ctx.sep_pos,
                            alignment_kind: state.sep_ctx.seq_alignment_kind,
                            bit_order: state.sep_ctx.seq_bit_order,
                            encoding: &d_enc,
                        },
                        builder,
                        Some(state.term),
                    )?;
                }
            }
            Ok(())
        })();

        // Bundle attempt outcome for `handle_separated_attempt_ok` / `handle_separated_attempt_err`.
        SeparatedAttemptOutcome {
            res,
            pou_token,
            elem_consumed_zero,
            sep_consumed,
            matched_stop_value,
            pre_elem_cp,
        }
    }

    /// Processes a successful `try_parse_separated_attempt`, updating counters, handling
    /// stop-value termination, enforcing `trailingEmptyStrict`, suppressing empty optional
    /// elements under `TreatAsAbsent` or absent optional complex elements, and returning
    /// whether the loop should continue.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state updated with `count`, `slots_processed`, `found_stop_value`,
    ///   and `sep_ctx.total_element_count`.
    /// * `builder` - Infoset builder inspected for nilled/empty element state and rolled back when
    ///   suppressing stop values or absent optional occurrences.
    /// * `cp` - Pre-attempt checkpoint captured before separator/element parsing.
    /// * `attempt` - Outcome metadata from `try_parse_separated_attempt`.
    ///
    /// # Returns
    ///
    /// * `Ok(true)` - Continue parsing further occurrences.
    /// * `Ok(false)` - Stop the occurrence loop cleanly (stop value found, optional empty
    ///   suppressed at end, or `Parsed`/`Implicit`/unbounded loop made zero progress).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when `trailingEmptyStrict` rejects an empty trailing
    /// optional slot, when `TreatAsAbsent` encounters an empty required occurrence
    /// (`count < min_occurs`), or when `maxOccursBounds` is exceeded.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Empty and nil element states
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `separatorSuppressionPolicy` and `emptyElementParsePolicy`
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="stopValue"`
    pub(super) fn handle_separated_attempt_ok(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
    ) -> DFDLResult<bool> {
        let elem_max_occurs = state.term.max_occurs();
        // Close any speculative PoU frame and check if an assert/discriminator resolved it.
        let is_discriminated = attempt.pou_token.is_some_and(|tok| self.end_pou(tok));
        // If the parsed value matched `dfdl:occursStopValue`, discard the stop-value element from
        // the infoset while keeping the reader positioned after it (`KeepReaderPos`), then terminate
        // the array (the stop value acts as a terminator, not an element in the infoset).
        if state.occ.is_stop_value && attempt.matched_stop_value {
            self.rollback_checkpoint(builder, cp, RollbackMode::KeepReaderPos)?;
            state.found_stop_value = true;
            return Ok(false);
        }
        // Inspect the newly appended infoset child (if any) to determine whether it is nilled;
        // nilled elements are never treated as absent/empty by `TreatAsAbsent` or `TrailingEmptyStrict`.
        let last_elem = if builder.sink_checkpoint() != cp.builder_cp {
            builder.last_child_summary()
        } else {
            None
        };
        let last_is_nilled = last_elem.is_some_and(|e| e.is_nil || e.has_nil_attribute);
        let new_reader_cp = self.reader.checkpoint();
        // Peek whether another non-empty sequence separator immediately follows in the bitstream.
        let has_next_sep = state.sep_ctx.sep_opt.is_some_and(|sep| {
            !Self::is_empty_only_delimiter(sep)
                && self
                    .peek_delimiter_match_length(sep)
                    .is_some_and(|len| len > 0)
        });
        // Reject trailing empty optional slots under `trailingEmptyStrict` when:
        // - not in `stopValue` mode,
        // - element consumed zero bits and is not nilled,
        // - we are past `min_occurs` (speculative optional slot),
        // - a separator was actually associated with this slot (`sep_consumed` or `Postfix`), and
        // - only separators or EOF remain up to the enclosing group's end.
        if !state.occ.is_stop_value
            && attempt.elem_consumed_zero
            && !last_is_nilled
            && state.count >= state.min_occurs
            && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && (attempt.sep_consumed || state.sep_ctx.sep_pos == SeparatorPosition::Postfix)
            && (self.reader.is_at_eof()
                || match state.sep_ctx.sep_opt {
                    Some(sep) => self.peek_only_separators_to_group_end(sep)?,
                    None => false,
                })
        {
            // Preserve diagnostics accumulated before raising the strict trailing-empty error.
            self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics)?;
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        // Under `emptyElementParsePolicy="treatAsAbsent"`, a zero-length non-nilled simple
        // element is a parse error if required (`count < min_occurs`), or suppressed as absent.
        if !state.occ.is_stop_value
            && state.occ.is_simple_repr
            && attempt.elem_consumed_zero
            && !last_is_nilled
            && state.occ.empty_element_parse_policy == EmptyElementParsePolicy::TreatAsAbsent
        {
            // Required positions cannot treat an empty simple value as absent.
            if state.count < state.min_occurs {
                self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics)?;
                let msg = alloc::format!(
                    "Parse Error: Empty element not allowed in this position for required element '{}'",
                    state.term.name.local_name
                );
                return Err(DFDLError::parse(dfdl_core::ParseKind::General, &msg));
            }
            // Discard infoset node while retaining the consumed separator/cursor position.
            // Stop if this is a scalar (`maxOccurs=1`), at EOF, or stalled with no following separator.
            self.rollback_checkpoint(builder, cp, RollbackMode::KeepReaderPos)?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
            return Ok(!(elem_max_occurs == Some(1)
                || self.reader.is_at_eof()
                || (new_reader_cp == cp.reader_cp && !has_next_sep)));
        }
        // Re-borrow the appended child to detect an empty optional complex element with no children
        // and either `NoValue` or `Empty` state (applicable when separator suppression is allowed).
        let last_elem = if builder.sink_checkpoint() != cp.builder_cp {
            builder.last_child_summary()
        } else {
            None
        };
        let is_empty_optional_complex = !state.occ.is_simple_repr
            && state.sep_ctx.sep_policy != SeparatorSuppressionPolicy::Never
            && last_elem.is_some_and(|e| e.is_empty_children && e.is_no_value_or_empty);
        // Suppress undiscriminated zero-width optional occurrences (simple or empty optional
        // complex) past `min_occurs`, retaining the advanced separator cursor if any.
        if !state.occ.is_stop_value
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs
            && !is_discriminated
            && (state.occ.is_simple_repr || is_empty_optional_complex)
            && !last_is_nilled
        {
            // Keep reader position so any consumed separator is not re-scanned; terminate if
            // scalar (`maxOccurs=1`), at EOF, or stalled without a following separator.
            self.rollback_checkpoint(builder, cp, RollbackMode::KeepReaderPos)?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
            return Ok(!(elem_max_occurs == Some(1)
                || self.reader.is_at_eof()
                || (new_reader_cp == cp.reader_cp && !has_next_sep)));
        }
        // Enforce tunable `maxOccursBounds` and runtime `max_array_occurrences` before committing
        // the new parsed occurrence. Checked here (rather than pre-attempt) for `Parsed`/`Implicit`
        // so empty suppressed slots do not count against the materialized-occurrence ceiling.
        // Both emit fatal `ImplementationLimit` so enclosing PoUs never backtrack silently.
        if let Some(bound) = self.core.schema.max_occurs_bounds() {
            if state.count >= bound {
                let msg = alloc::format!(
                    "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                    bound,
                    state.term.name.local_name
                );
                return Err(DFDLError::limit(
                    dfdl_core::LimitKind::ArrayOccurrences,
                    &msg,
                ));
            }
        }
        if !self
            .core
            .limits
            .check_array_occurrences(state.count.saturating_add(1))
        {
            let msg = alloc::format!(
                "Implementation Limit: max_array_occurrences limit of {} exceeded for element '{}'",
                self.core.limits.max_array_occurrences,
                state.term.name.local_name
            );
            return Err(DFDLError::limit(
                dfdl_core::LimitKind::ArrayOccurrences,
                &msg,
            ));
        }
        // Commit the occurrence and advance both slot and sequence-level counters.
        state.count = state.count.saturating_add(1);
        state.slots_processed = state.slots_processed.saturating_add(1);
        state.sep_ctx.total_element_count = state.sep_ctx.total_element_count.saturating_add(1);
        // Decide whether to stop the occurrence loop:
        // 1. `stopValue` made zero cursor progress and no non-empty separator follows (avoid spin), OR
        // 2. Speculative (`unbounded`, `Parsed`, or `Implicit`) loop past `min_occurs` hit EOF or
        //    made zero cursor progress with no following non-empty separator.
        Ok(
            !((state.occ.is_stop_value && new_reader_cp == cp.reader_cp && !has_next_sep)
                || (!state.occ.is_stop_value
                    && (elem_max_occurs.is_none()
                        || state.occ.occurs_count_kind == OccursCountKind::Parsed
                        || state.occ.occurs_count_kind == OccursCountKind::Implicit)
                    && state.count >= state.min_occurs
                    && (self.reader.is_at_eof()
                        || (new_reader_cp == cp.reader_cp && !has_next_sep)))),
        )
    }
    /// Dispatches a failed `try_parse_separated_attempt` through fatal/discriminated checks and
    /// empty-slot separator recovery handlers before falling back to `finalize_separated_attempt_err`.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state tracking `count`, `min_occurs`, `slots_processed`, and `last_parse_err`.
    /// * `builder` - Infoset builder rolled back on recovery or failure.
    /// * `cp` - Pre-attempt checkpoint.
    /// * `attempt` - Attempt metadata (`pou_token`, `sep_consumed`, `elem_consumed_zero`, `pre_elem_cp`).
    /// * `e` - The `DFDLError` returned by `try_parse_separated_attempt`.
    ///
    /// # Returns
    ///
    /// * `Ok(true)` - Empty slot recovered; continue loop for the next slot.
    /// * `Ok(false)` - Speculative occurrence loop ended cleanly without error.
    ///
    /// # Errors
    ///
    /// Propagates fatal errors, discriminated PoU failures (wrapped with `populate` context),
    /// `trailingEmptyStrict` errors, `Never`-policy missing-separator errors, or required-occurrence errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Discriminator commitment on PoUs
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Separator suppression error recovery
    pub(super) fn handle_separated_attempt_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
        e: DFDLError,
    ) -> DFDLResult<bool> {
        // End the speculative PoU frame (if opened) and observe whether it was discriminated.
        let is_discriminated = attempt.pou_token.is_some_and(|tok| self.end_pou(tok));
        // Fatal errors (e.g., SDE, tunable/resource limits) bypass PoU recovery immediately.
        if e.is_fatal() {
            return Err(e);
        }
        // Once an Occurrence PoU has been discriminated, a subsequent parse failure is fatal
        // to this element: preserve diagnostics without failing on `max_backtrack_bytes` (`AUD-07`).
        if is_discriminated {
            let _ = self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics);
            let qname = self
                .core
                .schema
                .format_element_qname(state.term, &state.term.name);
            let msg = alloc::format!("Parse Error: Failed to populate {}: {}", qname, e);
            return Err(e.wrap_message(msg).with_populate_context());
        }
        // Recovery chain in specificity order:
        // 1. Prefix separator consumed + 0-bit element failure.
        if let Some(cont) = self.handle_prefix_empty_sep_err(state, builder, cp, attempt)? {
            return Ok(cont);
        }
        // 2. Empty optional array slot under `separatorSuppressionPolicy="never"`.
        if let Some(cont) = self.handle_never_empty_array_err(state, builder, cp, attempt)? {
            return Ok(cont);
        }
        // 3. Infix/consumed separator empty slot or leading absent infix member.
        if let Some(cont) =
            self.handle_infix_or_consumed_sep_empty_err(state, builder, cp, attempt, &e)?
        {
            return Ok(cont);
        }
        // 4. Non-recoverable failure: roll back and either terminate loop or propagate error.
        self.finalize_separated_attempt_err(state, builder, cp, attempt, e)
    }

    /// Handles failed prefix-separated optional slots where a separator was consumed and no
    /// element bits were consumed.
    ///
    /// Evaluates whether the empty prefix slot is trailing (at EOF or followed only by separators
    /// until the enclosing group end) and applies the enclosing sequence's
    /// `dfdl:separatorSuppressionPolicy`:
    /// - `TrailingEmptyStrict` + trailing -> parse error.
    /// - `Never` -> consume separator, increment `slots_processed`, and continue.
    /// - Non-trailing interior `Implicit` (non-`AnyEmpty`) within `maxOccurs` -> consume
    ///   separator, increment `slots_processed`, and continue.
    /// - Otherwise -> stop the loop, rolling back before the separator for trailing/`AnyEmpty` or
    ///   after the separator for `TrailingEmpty` / `TrailingEmptyStrict`.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state (`slots_processed` advances when keeping empty prefix slots).
    /// * `builder` - Infoset builder rolled back to `cp`.
    /// * `cp` - Pre-attempt checkpoint (positioned before the prefix separator).
    /// * `attempt` - Attempt outcome providing `sep_consumed`, `elem_consumed_zero`, and `pre_elem_cp`.
    ///
    /// # Returns
    ///
    /// * `Ok(Some(true))` - Empty prefix slot consumed; continue loop.
    /// * `Ok(Some(false))` - Loop should stop cleanly.
    /// * `Ok(None)` - Not a prefix empty-slot case; delegate to subsequent error handlers.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when `trailingEmptyStrict` rejects a trailing empty prefix slot.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Empty/absent prefix slot recovery
    fn handle_prefix_empty_sep_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
    ) -> DFDLResult<Option<bool>> {
        // Applies only when a prefix separator was consumed and the element failed at 0 bits past `min_occurs`.
        if !(state.sep_ctx.sep_pos == SeparatorPosition::Prefix
            && attempt.sep_consumed
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs)
        {
            return Ok(None);
        }
        // A slot is "trailing" if no non-separator content remains before EOF or the enclosing terminator.
        let is_trailing = self.reader.is_at_eof()
            || match state.sep_ctx.sep_opt {
                Some(sep) => self.peek_only_separators_to_group_end(sep)?,
                None => false,
            };
        // `trailingEmptyStrict` forbids an empty trailing prefix-separated optional element.
        if state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && is_trailing
        {
            self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics)?;
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        // `never` keeps the consumed separator (`pre_elem_cp`), resets bit order, counts the slot,
        // and continues the loop for the remaining occurrences.
        if state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never {
            self.rollback_checkpoint(
                builder,
                cp,
                RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
            )?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            return Ok(Some(true));
        }
        // Interior empty slots under `trailingEmpty`/`trailingEmptyStrict` with bounded `Implicit`
        // stay in the loop so subsequent non-empty occurrences can still be parsed.
        let continue_prefix_interior = !is_trailing
            && state.sep_ctx.sep_policy != SeparatorSuppressionPolicy::AnyEmpty
            && state.occ.occurs_count_kind == OccursCountKind::Implicit
            && state
                .term
                .max_occurs()
                .is_some_and(|m| state.slots_processed.saturating_add(1) < m);
        if continue_prefix_interior {
            self.rollback_checkpoint(
                builder,
                cp,
                RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
            )?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            return Ok(Some(true));
        }
        // Trailing or `AnyEmpty` suppresses the separator itself (`cp.reader_cp`); non-trailing
        // `TrailingEmpty`/`TrailingEmptyStrict` keeps the separator (`attempt.pre_elem_cp`) and
        // records the processed slot before stopping.
        let pos = if is_trailing || state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::AnyEmpty
        {
            cp.reader_cp
        } else {
            state.slots_processed = state.slots_processed.saturating_add(1);
            attempt.pre_elem_cp
        };
        self.rollback_checkpoint(builder, cp, RollbackMode::ToReaderPosResetBitOrder(pos))?;
        Ok(Some(false))
    }

    /// Handles empty optional array slots under `dfdl:separatorSuppressionPolicy="never"`.
    ///
    /// When an array element past `min_occurs` consumes zero bits:
    /// - Under `Infix`, if a separator was consumed or another separator is visible, rolls back to
    ///   `pre_elem_cp`, counts the slot, and continues.
    /// - Under `Prefix`/`Postfix`, if another non-empty separator is visible, keeps the cursor,
    ///   consumes that separator, counts the slot, and continues.
    /// - If at EOF after prior separator/slot progress, keeps the cursor, counts the final slot,
    ///   and exits the loop cleanly.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state (`slots_processed` is incremented for each empty slot).
    /// * `builder` - Infoset builder rolled back on recovery.
    /// * `cp` - Pre-attempt checkpoint.
    /// * `attempt` - Attempt outcome providing `elem_consumed_zero`, `sep_consumed`, and `pre_elem_cp`.
    ///
    /// # Returns
    ///
    /// * `Ok(Some(true))` - Empty `Never` slot accounted for; continue loop.
    /// * `Ok(Some(false))` - Final empty `Never` slot at EOF accounted for; stop loop cleanly.
    /// * `Ok(None)` - Not applicable; fall through to next handler.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `separatorSuppressionPolicy="never"`
    fn handle_never_empty_array_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
    ) -> DFDLResult<Option<bool>> {
        // Applies only to non-`stopValue` arrays past `min_occurs` with zero element bits under `Never`.
        if !(!state.occ.is_stop_value
            && attempt.elem_consumed_zero
            && state.count >= state.min_occurs
            && state.occ.is_array()
            && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never)
        {
            return Ok(None);
        }
        // Check whether a non-empty sequence separator is still present in the stream.
        let has_more_sep = state.sep_ctx.sep_opt.is_some_and(|sep| {
            !Self::is_empty_only_delimiter(sep)
                && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
        });
        if state.sep_ctx.sep_pos == SeparatorPosition::Infix {
            // Infix array slot: retain the consumed infix separator and advance to the next slot.
            if attempt.sep_consumed || has_more_sep {
                self.rollback_checkpoint(
                    builder,
                    cp,
                    RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
                )?;
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(Some(true));
            }
        } else if let Some(sep) = state.sep_ctx.sep_opt {
            // Prefix/postfix array slot: consume the trailing/next separator if present and continue.
            if has_more_sep {
                self.rollback_checkpoint(builder, cp, RollbackMode::KeepReaderPos)?;
                if let Err(e) = self.match_literal_delimiter(sep) {
                    if e.is_fatal() {
                        return Err(e);
                    }
                    return Ok(Some(false));
                }
                state.slots_processed = state.slots_processed.saturating_add(1);
                return Ok(Some(true));
            }
        }
        // End of input after at least one processed slot or consumed separator: finish cleanly
        // while keeping the already-consumed separator position.
        if (attempt.sep_consumed || state.slots_processed > 0) && self.reader.is_at_eof() {
            self.rollback_checkpoint(builder, cp, RollbackMode::KeepReaderPos)?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            return Ok(Some(false));
        }
        Ok(None)
    }

    /// Handles failed infix or consumed-separator empty optional slots past `min_occurs`.
    ///
    /// Covers both:
    /// - A consumed separator followed by a failed optional element, and
    /// - `leading_infix_empty`: the very first infix slot (`member_idx == 0`, `slots_processed == 0`,
    ///   `total_element_count == 0`) where no separator was consumed beforehand, the element
    ///   consumed zero bits, and an infix separator sits immediately ahead.
    ///
    /// Enforces `TrailingEmptyStrict` errors on trailing empty slots, suppresses leading empty
    /// infix scalar slots under `AnyEmpty` when followed by later sequence members, skips
    /// interior empty slots when permitted, and otherwise exits at either `attempt.pre_elem_cp`
    /// or `cp.reader_cp`.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state (`slots_processed` increments for kept/skipped empty slots).
    /// * `builder` - Infoset builder rolled back to `cp`.
    /// * `cp` - Pre-attempt checkpoint.
    /// * `attempt` - Attempt outcome providing `sep_consumed`, `elem_consumed_zero`, and `pre_elem_cp`.
    ///
    /// # Returns
    ///
    /// * `Ok(Some(true))` - Interior empty slot skipped; continue loop.
    /// * `Ok(Some(false))` - Loop should stop cleanly at `rollback_pos`.
    /// * `Ok(None)` - Not applicable; delegate to `finalize_separated_attempt_err`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when `trailingEmptyStrict` rejects a trailing empty slot.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Empty optional slot suppression
    fn handle_infix_or_consumed_sep_empty_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
        e: &DFDLError,
    ) -> DFDLResult<Option<bool>> {
        // Detect an absent leading element in an infix sequence when a non-empty separator sits right ahead.
        let leading_infix_empty = !attempt.sep_consumed
            && state.sep_ctx.sep_pos == SeparatorPosition::Infix
            && state.sep_ctx.member_idx == 0
            && state.slots_processed == 0
            && state.sep_ctx.total_element_count == 0
            && attempt.elem_consumed_zero
            && state.sep_ctx.sep_opt.is_some_and(|sep| {
                !Self::is_empty_only_delimiter(sep)
                    && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
            });
        // Only handle non-`stopValue` attempts past `min_occurs` where a separator was consumed
        // or a leading infix empty slot occurred.
        if !(!state.occ.is_stop_value
            && (attempt.sep_consumed || leading_infix_empty)
            && state.count >= state.min_occurs)
        {
            return Ok(None);
        }
        // Check if nothing other than separators remains between here and the enclosing group end.
        let is_trailing = self.reader.is_at_eof()
            || match state.sep_ctx.sep_opt {
                Some(sep) => self.peek_only_separators_to_group_end(sep)?,
                None => false,
            };
        // Reject trailing empty optional slots when `trailingEmptyStrict` is active.
        if state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && is_trailing
        {
            self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics)?;
            return Err(DFDLError::parse_static(dfdl_core::ParseKind::SeparatorMismatch,
                "Parse Error: Empty trailing optional element with trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        // Under `AnyEmpty`, if an optional scalar (`0..1`) first member is absent before a following
        // sibling member, roll back to `pre_elem_cp` and consume the leading separator so the next
        // sibling parses cleanly without seeing a dangling separator.
        if leading_infix_empty
            && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::AnyEmpty
            && !state.sep_ctx.is_last_member
            && state.occ.cardinality == dfdl_sir::semantic::CardinalityKind::OptionalScalar
            && state.count == 0
        {
            self.rollback_checkpoint(
                builder,
                cp,
                RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
            )?;
            if let Some(sep) = state.sep_ctx.sep_opt {
                if let Err(e) = self.match_literal_delimiter(sep) {
                    if e.is_fatal() {
                        return Err(e);
                    }
                }
            }
            return Ok(Some(false));
        }
        // Skip interior empty slots for:
        // 1. Bounded `Implicit` elements while `slots_processed < maxOccurs`, OR
        // 2. Non-trailing `AnyEmpty` slots on `Parsed` or unbounded `Implicit` arrays
        //    whenever a non-empty separator follows in the input stream.
        let elem_max_occurs = state.term.max_occurs();
        let can_skip_interior_empty = attempt.elem_consumed_zero
            && state.sep_ctx.sep_opt.is_some_and(|sep| {
                !Self::is_empty_only_delimiter(sep)
                    && self.peek_delimiter_match_length(sep).is_some_and(|l| l > 0)
            })
            && ((state.occ.occurs_count_kind == OccursCountKind::Implicit
                && elem_max_occurs.is_some_and(|m| state.slots_processed < m))
                || (state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::AnyEmpty
                    && !is_trailing
                    && (state.occ.is_parsed
                        || (state.occ.occurs_count_kind == OccursCountKind::Implicit
                            && elem_max_occurs.is_none()))));
        if can_skip_interior_empty {
            // Keep the consumed separator (`pre_elem_cp`), advance slot count, and continue.
            self.rollback_checkpoint(
                builder,
                cp,
                RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
            )?;
            state.slots_processed = state.slots_processed.saturating_add(1);
            return Ok(Some(true));
        }
        // Under `separatorSuppressionPolicy="never"`, an absent positional optional slot after a
        // consumed separator is only valid when the stream sits at EOF, an enclosing delimiter, or
        // the next separator. If unparsed bytes remain (e.g. a mismatched initiator like `it03`),
        // fail immediately naming the element, separator, and underlying error.
        if state.count == 0
            && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
            && attempt.sep_consumed
        {
            if let Some(sep) = state
                .sep_ctx
                .sep_opt
                .filter(|s| !Self::is_empty_only_delimiter(s))
            {
                self.rollback_checkpoint(
                    builder,
                    cp,
                    RollbackMode::ToReaderPosResetBitOrder(attempt.pre_elem_cp),
                )?;
                let at_slot_end = self.reader.is_at_eof()
                    || self.peek_any_in_scope_delimiter()
                    || self.peek_literal_delimiter(sep);
                if !at_slot_end {
                    self.rollback_checkpoint(builder, cp, RollbackMode::FatalPreserveDiagnostics)?;
                    let qname = self
                        .core
                        .schema
                        .format_element_qname(state.term, &state.term.name);
                    let msg = alloc::format!(
                        "Parse Error: Failed to parse optional element '{}' with separatorSuppressionPolicy='never' (expected separator '{}' or element content): {}",
                        qname,
                        sep,
                        e
                    );
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::SeparatorMismatch,
                        &msg,
                    ));
                }
            }
        }
        // Preserve `pre_elem_cp` (consumed separator) for first-slot `Never` or interior
        // `TrailingEmpty`/`TrailingEmptyStrict`; otherwise roll back to `cp.reader_cp` (before separator).
        let rollback_pos = if state.count == 0
            && (state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                || (!is_trailing
                    && matches!(
                        state.sep_ctx.sep_policy,
                        SeparatorSuppressionPolicy::TrailingEmptyStrict
                            | SeparatorSuppressionPolicy::TrailingEmpty
                    ))) {
            state.slots_processed = state.slots_processed.saturating_add(1);
            attempt.pre_elem_cp
        } else {
            cp.reader_cp
        };
        self.rollback_checkpoint(
            builder,
            cp,
            RollbackMode::ToReaderPosResetBitOrder(rollback_pos),
        )?;
        Ok(Some(false))
    }

    /// Finalizes a non-recoverable attempt error by rolling back state, enforcing required-separator
    /// checks for `Never` policy, or propagating `populate` context on required array failures.
    ///
    /// # Arguments
    ///
    /// * `state` - Mutable loop state (`last_parse_err` is populated when exiting cleanly past `min_occurs`).
    /// * `builder` - Infoset builder rolled back to `cp`.
    /// * `cp` - Pre-attempt checkpoint.
    /// * `attempt` - Attempt metadata used to choose `RollbackMode` and check `sep_consumed`.
    /// * `e` - Underlying parse error from the failed attempt.
    ///
    /// # Returns
    ///
    /// * `Ok(false)` - Stop the occurrence loop cleanly (for `stopValue` hitting EOF/delimiter
    ///   before consuming a separator, or non-stopValue speculative occurrence past `min_occurs`).
    ///
    /// # Errors
    ///
    /// Returns `e` (or a missing-separator / `populate` wrapped error) when `stopValue` fails
    /// mid-stream, an optional scalar violates `separatorSuppressionPolicy="never"`, or
    /// `count < min_occurs` fails on a required occurrence.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Occurrence PoU rollback
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `separatorSuppressionPolicy="never"`
    fn finalize_separated_attempt_err(
        &mut self,
        state: &mut SeparatedLoopState<'_, '_>,
        builder: &mut dyn ParseInfosetSink,
        cp: &crate::ParserCheckpoint,
        attempt: &SeparatedAttemptOutcome,
        e: DFDLError,
    ) -> DFDLResult<bool> {
        // Speculative PoUs and `stopValue` attempts roll back variables (`Full`); required
        // non-PoU attempts preserve variables (`PreserveVariables`) for error diagnostics.
        let mode = if attempt.pou_token.is_some() || state.occ.is_stop_value {
            RollbackMode::Full
        } else {
            RollbackMode::PreserveVariables
        };
        self.rollback_checkpoint(builder, cp, mode)?;
        // Under `stopValue`, reaching EOF or an enclosing delimiter before consuming a separator
        // ends the loop so `finalize_separated_element` can report "Stop value not found";
        // if a separator was already consumed or no enclosing delimiter sits ahead, surface `e`.
        if state.occ.is_stop_value {
            if !attempt.sep_consumed
                && (self.reader.is_at_eof() || self.peek_any_in_scope_delimiter())
            {
                return Ok(false);
            }
            return Err(e);
        }
        if state.count >= state.min_occurs {
            // Optional scalar (`0..1`, NOT `Prohibited` `0..0`) with `Never` policy still requires
            // its separator slot:
            // - If `slot_requires_sep` holds (e.g., prefix/postfix or non-first infix) and no
            //   separator was consumed, fail immediately.
            // - If an `Implicit` `Never`-policy sequence has a non-empty separator and this element
            //   is not the trailing infix member, verify the separator literal sits ahead.
            if state.count == 0
                && state.occ.cardinality == dfdl_sir::semantic::CardinalityKind::OptionalScalar
            {
                if self.slot_requires_sep(state) && !attempt.sep_consumed {
                    let qname = self
                        .core
                        .schema
                        .format_element_qname(state.term, &state.term.name);
                    let msg = alloc::format!(
                        "Parse Error: Missing required separator for optional element '{}' with separatorSuppressionPolicy='never' (detail: {})",
                        qname,
                        e
                    );
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::SeparatorMismatch,
                        &msg,
                    ));
                }
                if let Some(sep) = state.sep_ctx.sep_opt {
                    if !sep.is_empty()
                        && state.occ.occurs_count_kind == OccursCountKind::Implicit
                        && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                        && !(state.sep_ctx.is_last_member
                            && state.sep_ctx.sep_pos == SeparatorPosition::Infix)
                        && !self.peek_literal_delimiter(sep)
                    {
                        let qname = self
                            .core
                            .schema
                            .format_element_qname(state.term, &state.term.name);
                        let msg = alloc::format!(
                            "Parse Error: Missing required separator for optional element '{}' with separatorSuppressionPolicy='never' (detail: {})",
                            qname,
                            e
                        );
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::SeparatorMismatch,
                            &msg,
                        ));
                    }
                }
            }
            // Stash the speculative failure in case `finalize_separated_element` needs it for diagnostics.
            state.last_parse_err = Some(e);
            Ok(false)
        } else {
            // Required occurrence (`count < min_occurs`) failed: wrap array failures with `qname[idx]`
            // (1-based index) and `.with_populate_context()`, or propagate scalar errors directly.
            if state.occ.is_array() {
                let qname = self
                    .core
                    .schema
                    .format_element_qname(state.term, &state.term.name);
                let occ = state.count.saturating_add(1);
                let msg =
                    alloc::format!("Parse Error: Failed to populate {}[{}]: {}", qname, occ, e);
                return Err(e.wrap_message(msg).with_populate_context());
            }
            Err(e)
        }
    }

    /// Validates post-loop invariants after the separated-occurrence loop terminates.
    ///
    /// Performs four checks in order:
    /// 1. Under `occursCountKind="stopValue"`, requires `state.found_stop_value` to be `true`.
    /// 2. Under `Implicit`/`Fixed` (non-`Parsed`, non-`StopValue`, non-`Expression`), rejects
    ///    fewer than `minOccurs` occurrences as a fatal parse error (with `last_parse_err` cause).
    /// 3. Under `Parsed`, `Expression`, or `StopValue`, records non-fatal validation errors when
    ///    `ValidationMode != Off` and `state.count` violates `minOccurs` or `maxOccurs`
    ///    (including expected choice branch hints when `maxOccurs == 0`).
    /// 4. Under `separatorSuppressionPolicy="never"` with `OccursCountKind::Implicit`, ensures all
    ///    required `maxOccurs` slots were processed.
    ///
    /// # Arguments
    ///
    /// * `state` - Finalized loop state after exiting the separated-occurrence `while` loop.
    ///
    /// # Returns
    ///
    /// Returns `(state.count, state.slots_processed)`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when a stop value was not found, required `minOccurs`
    /// failed under `Implicit`/`Fixed`, or `Never` policy did not process all `maxOccurs` slots.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Required slots under `separatorSuppressionPolicy="never"`
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind` parsing vs validation checks
    pub(super) fn finalize_separated_element(
        &mut self,
        state: &SeparatedLoopState<'_, '_>,
    ) -> DFDLResult<(usize, usize)> {
        let elem_min_occurs = state.term.min_occurs();
        let elem_max_occurs = state.term.max_occurs();
        // `stopValue` arrays must terminate by matching an explicit stop value rather than EOF.
        if state.occ.is_stop_value && !state.found_stop_value {
            let msg = alloc::format!(
                "Parse Error: Stop value not found for element '{}' with dfdl:occursCountKind='stopValue'",
                state.term.name.local_name
            );
            return Err(DFDLError::parse(dfdl_core::ParseKind::General, &msg));
        }

        // For `implicit`/`fixed`, XSD `minOccurs` is a parse-time requirement (unlike `parsed`,
        // `stopValue`, and `expression`).
        if !state.occ.is_parsed
            && !state.occ.is_stop_value
            && state.occ.occurs_count_kind != OccursCountKind::Expression
            && state.count < elem_min_occurs
        {
            let msg = if let Some(ref cause) = state.last_parse_err {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {}): {}",
                    state.count, elem_min_occurs, cause
                )
            } else {
                alloc::format!(
                    "Parse Error: Array occurrences failed to meet minOccurs constraint (parsed {} < minOccurs {})",
                    state.count, elem_min_occurs
                )
            };
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::MinOccursViolation,
                &msg,
            ));
        }

        // For `parsed`, `expression`, and `stopValue`, `minOccurs`/`maxOccurs` are enforced only
        // as post-parse schema validation diagnostics when validation is active.
        if matches!(
            state.occ.occurs_count_kind,
            OccursCountKind::Parsed | OccursCountKind::Expression | OccursCountKind::StopValue
        ) && self.core.validation_mode != ValidationMode::Off
        {
            // Emit validation error if parsed count is below XSD `minOccurs`.
            if state.count < elem_min_occurs {
                // Format message with both bounds when `maxOccurs` is finite, or min-only when unbounded.
                let msg = if let Some(max) = elem_max_occurs {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}')",
                        state.term.name.local_name, state.count, elem_min_occurs, state.count, elem_min_occurs, max
                    )
                } else {
                    alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                        state.term.name.local_name, state.count, elem_min_occurs, state.count, elem_min_occurs
                    )
                };
                self.push_validation_error(DFDLError::validation(
                    dfdl_core::ValidationKind::MinOccurs,
                    &msg,
                ));
            }
            // Emit validation error if parsed count exceeds a finite XSD `maxOccurs`.
            if let Some(max) = elem_max_occurs {
                if state.count > max {
                    // When `maxOccurs == 0` (e.g., disabled choice branch), collect sibling choice
                    // alternatives to include helpful `expected:` hints in the validation message.
                    let expected_list = if max == 0 {
                        collect_enclosing_choice_expected_elements(
                            self.core.schema,
                            state.term.id,
                            &state.term.name.local_name,
                        )
                    } else {
                        alloc::vec::Vec::new()
                    };
                    let msg = if expected_list.is_empty() {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded)",
                            state.term.name.local_name, state.count, max, state.count, elem_min_occurs, max
                        )
                    } else {
                        alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, exceeding maxOccurs {} (occurred {} times, expected minimum of '{}' and maximum of '{}', maxOccurs exceeded; expected: {})",
                            state.term.name.local_name, state.count, max, state.count, elem_min_occurs, max, expected_list.join(", ")
                        )
                    };
                    self.push_validation_error(DFDLError::validation(
                        dfdl_core::ValidationKind::MinOccurs,
                        &msg,
                    ));
                }
            }
        }

        // Under `separatorSuppressionPolicy="never"` + `occursCountKind="implicit"`, every bounded
        // occurrence slot up to `maxOccurs` must have been processed (applies to `max > 1` arrays,
        // and to `max == 1` scalars whenever `slot_requires_sep` demands a non-empty separator).
        if let Some(sep) = state.sep_ctx.sep_opt {
            if !sep.is_empty()
                && state.sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                && state.occ.occurs_count_kind == OccursCountKind::Implicit
            {
                let needs_sep = self.slot_requires_sep(state);
                if let Some(max) = elem_max_occurs {
                    if (max > 1 || (max == 1 && needs_sep && !Self::is_empty_only_delimiter(sep)))
                        && state.slots_processed < max
                    {
                        let msg = alloc::format!(
                            "Parse Error: All maxOccurs ({}) occurrences are required when separatorSuppressionPolicy is 'never', but only {} occurrences were found",
                            max, state.slots_processed
                        );
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::SeparatorMismatch,
                            &msg,
                        ));
                    }
                }
            }
        }

        Ok((state.count, state.slots_processed))
    }
}
