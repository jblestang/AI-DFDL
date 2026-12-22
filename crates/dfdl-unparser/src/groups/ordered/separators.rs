//! Sequence separator resolution, dynamic evaluation, and MTA-aware emission.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_sir::semantic::{
    separator_obligation, DelimiterKind, OccurrenceReprState, SemanticTerm, SeparatorContext,
};
use dfdl_sir::types::{NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

use super::super::{
    is_suspendable_ovc_error, OrderedTailContinuation, SequenceUnparseArgs, TailCaptureOrigin,
};
use super::ChildOccCtx;
use crate::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Evaluates dynamic sequence `dfdl:separator` expressions once in the sequence's own
    /// `occursIndex` scope, returning `(resolved_separator, sep_is_evaluated)`.
    ///
    /// # Caching & Deferral Behavior
    ///
    /// - If `ctx.sep_is_evaluated` is already `true` (e.g., during tail replay after resolution),
    ///   returns `ctx.sep_opt` immediately without re-parsing or re-evaluating expressions.
    /// - Static delimiters borrow directly from the compiled `StaticDelimiter` table.
    /// - Dynamic delimiters prefer the precompiled SIR AST (`ExprOrigin::DynamicProperty("separator")`)
    ///   and otherwise fall back to `PropertySyntax::parse` on `ctx.sep_opt`.
    /// - Empty static or evaluated separator strings normalize to `None` so downstream code treats
    ///   the sequence as unseparated.
    /// - If evaluating a dynamic separator fails with a suspendable OVC error while members
    ///   remain (`start_m_idx < ctx.seq.members.len()`), returns the un-evaluated raw expression
    ///   with `sep_is_evaluated = false` so the first member/separator write site can suspend and
    ///   capture the tail cleanly.
    ///
    /// # Precedence Order
    ///
    /// 1. Pre-evaluated separator cache (`ctx.sep_is_evaluated == true`).
    /// 2. Static delimiter lookup (`DelimiterKind::Static(sd_id)`).
    /// 3. Precompiled SIR AST (`ExprOrigin::DynamicProperty("separator")`).
    /// 4. Runtime `PropertySyntax::parse` fallback on `ctx.sep_opt`.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Enclosing sequence context holding `term`, `sep_opt`, and `sep_is_evaluated`.
    /// * `start_m_idx` - 0-based resume member index used to guard deferred dynamic evaluation.
    ///
    /// # Returns
    ///
    /// `(Some(sep), true)` when a non-empty separator is ready, `(None, true)` when the static or
    /// evaluated separator is empty, or `(raw_opt, false)` when evaluation was deferred to the
    /// write site.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` on invalid separator expression syntax, unterminated `{ ... }` delimiters,
    /// invalid DFDL entities in the evaluated string, or non-suspendable expression errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and entities)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separator`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    pub(super) fn resolve_sequence_separator_for_unparse<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        // Fast path: caller (e.g., suspension replay) already evaluated `sep_opt`.
        if ctx.sep_is_evaluated {
            return Ok((ctx.sep_opt.map(Cow::Borrowed), true));
        }
        match ctx.term.framing.separator {
            DelimiterKind::Static(sd_id) => {
                // Static separator: borrow raw text from compiled schema table; empty means none.
                let sep = self
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty());
                Ok((sep.map(Cow::Borrowed), true))
            }
            DelimiterKind::Dynamic => {
                // Prefer precompiled SIR AST when available to avoid re-parsing expression text.
                if let Some(sir_ast) = self.schema.term_expr_ast(
                    ctx.term.id,
                    dfdl_sir::semantic::ExprOrigin::DynamicProperty("separator"),
                ) {
                    return self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx);
                }
                // Fallback when no SIR AST exists: inspect raw `sep_opt` as expression vs. literal.
                match ctx.sep_opt {
                    Some(raw_sep) => match dfdl_core::expr::PropertySyntax::parse(raw_sep) {
                        dfdl_core::expr::PropertySyntax::Expression(inner) => {
                            // Preserve existing SDEs and retryable suspension errors; wrap generic
                            // parser errors as SchemaDefinition diagnostics with raw property text.
                            let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable()
                                {
                                    e
                                } else {
                                    DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!(
                                            "Schema Definition Error: Invalid separator expression '{}': {}",
                                            raw_sep, e
                                        ),
                                    )
                                }
                            })?;
                            self.eval_dynamic_separator_ast(ctx, &ast, start_m_idx)
                        }
                        dfdl_core::expr::PropertySyntax::Literal(lit) => {
                            // Escaped literal `{{...}}` or plain text: treat empty string as None.
                            Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            // Unclosed `{` in `dfdl:separator` is always a Schema Definition Error.
                            Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                                unterminated,
                            ))
                        }
                    },
                    // No raw separator text recorded despite Dynamic kind: treat as unseparated.
                    None => Ok((None, false)),
                }
            }
            DelimiterKind::None => match ctx.sep_opt {
                // Even when `framing.separator` is `None`, callers may supply an override `sep_opt`
                // (e.g., via test harnesses or synthetic sequence wrappers).
                Some(raw_sep) => {
                    // Check SIR AST first in case dynamic property metadata was attached separately.
                    if let Some(sir_ast) = self.schema.term_expr_ast(
                        ctx.term.id,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty("separator"),
                    ) {
                        self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx)
                    } else {
                        // Parse override separator string for `{ ... }` expression vs literal text.
                        match dfdl_core::expr::PropertySyntax::parse(raw_sep) {
                            dfdl_core::expr::PropertySyntax::Expression(inner) => {
                                // Normalize expression parse failures into SchemaDefinition errors.
                                let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                                    if e.kind == DFDLErrorKind::SchemaDefinition
                                        || e.is_suspension_retryable()
                                    {
                                        e
                                    } else {
                                        DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: Invalid separator expression '{}': {}",
                                                raw_sep, e
                                            ),
                                        )
                                    }
                                })?;
                                self.eval_dynamic_separator_ast(ctx, &ast, start_m_idx)
                            }
                            dfdl_core::expr::PropertySyntax::Literal(lit) => {
                                // Empty literal collapses to `None` so no separator overhead is paid.
                                Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                            }
                            dfdl_core::expr::PropertySyntax::UnterminatedExpression(
                                unterminated,
                            ) => {
                                // Propagate unterminated-expression SDE diagnostics verbatim.
                                Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                                    unterminated,
                                ))
                            }
                        }
                    }
                }
                // Neither framing nor caller supplied a separator: remain unseparated.
                None => Ok((None, false)),
            },
        }
    }

    /// Evaluates a compiled separator AST inside `ctx`'s sequence `occursIndex` scope.
    ///
    /// Restores the caller's `current_occurs_index` and `in_array_context` immediately after
    /// evaluation so any sibling member or expression state remains uncorrupted.
    ///
    /// # Scoping Invariant
    ///
    /// `self.current_occurs_index` and `self.in_array_context` are switched to `ctx.seq_occurs_index`
    /// and `ctx.seq_in_array_context` before `try_make_expr_context_opt` so relative XPath context
    /// and `dfdl:occursIndex()` reflect the sequence itself rather than any inner member array, and
    /// are unconditionally restored before evaluating the `match eval_res` arms.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Enclosing sequence context providing `seq_occurs_index`, `seq_in_array_context`,
    ///   and fallback `sep_opt`.
    /// * `ast` - Compiled DFDL expression AST for `dfdl:separator`.
    /// * `start_m_idx` - 0-based member resume index; when `< ctx.seq.members.len()`, suspendable
    ///   OVC errors defer evaluation to the separator emission checkpoint.
    ///
    /// # Returns
    ///
    /// `(Some(Cow::Owned(s)), true)` for a non-empty evaluated separator, `(None, true)` when the
    /// expression evaluates to `""`, or `(raw_opt, false)` when suspended on an OVC dependency.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if building the expression context fails, entity validation on the
    /// evaluated separator fails, or evaluation fails with a non-suspendable error (or with no
    /// remaining members to suspend against).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property entity validation)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()`)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Suspensions)
    pub(super) fn eval_dynamic_separator_ast<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        ast: &dfdl_core::expr::ExprAst,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        // Switch temporarily into the enclosing sequence's own `dfdl:occursIndex()` scope.
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = ctx.seq_occurs_index;
        self.in_array_context = ctx.seq_in_array_context;
        // Request full current infoset path only when the compiled AST accesses relative paths.
        let eval_res = {
            let mut expr_ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            dfdl_expression::eval_expr(ast, &mut expr_ctx)
        };
        // Always restore the prior array context before inspecting or propagating `eval_res`.
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        match eval_res {
            Ok(val) => {
                // Coerce scalar result to string before validating entity escapes (e.g., `%NL;`).
                let evaluated = crate::value_into_string(val);
                // Validate DFDL character entities produced by the dynamic expression (DFDL §6.3).
                dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    "separator",
                    &evaluated,
                )?;
                // Normalize empty string to `None` so downstream loops skip separator emission.
                let opt = if evaluated.is_empty() {
                    None
                } else {
                    Some(Cow::Owned(evaluated))
                };
                Ok((opt, true))
            }
            // If an OVC forward reference is not yet ready and at least one member remains, leave
            // `sep_is_evaluated = false` so the separator write site captures the suspension.
            Err(e) if is_suspendable_ovc_error(&e) && start_m_idx < ctx.seq.members.len() => Ok((
                ctx.sep_opt.filter(|s| !s.is_empty()).map(Cow::Borrowed),
                false,
            )),
            Err(e) => Err(e),
        }
    }

    /// Emits a leading `Prefix` or `Infix` separator before a member child occurrence, handling
    /// `skip_next_leading_sep` (when replaying after a suspended leading separator) and dynamic
    /// separator suspension.
    ///
    /// When a dynamic separator expression suspends on an OVC forward reference, sets
    /// `write_leading_prefix_infix = true` and `next_child_idx = ctx.idx` (retrying the current
    /// element itself at the start of the captured tail with `skip_next_leading_sep = true`), and
    /// restores `ctx.prev_idx` / `ctx.prev_arr` before returning.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution context.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    /// * `cp` - Checkpoint taken immediately before writing this leading separator.
    /// * `total_element_count` - Running separated-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on dynamic separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if dynamic separator evaluation suspended and captured the tail, or `Ok(false)`
    /// if the separator was written (or skipped via `skip_next_leading_sep`).
    ///
    /// # Errors
    ///
    /// Restores `ctx.prev_idx`/`ctx.prev_arr` and propagates any non-suspendable delimiter or
    /// rollback error.
    pub(super) fn write_member_child_leading_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        cp: &suspensions::UnparseCheckpoint,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Consume one-shot skip flag set when a previously suspended leading separator starts a tail.
        let skipped = if self.skip_next_leading_sep {
            self.skip_next_leading_sep = false;
            None
        } else {
            self.write_sequence_separator(ctx.eval_ctx, sep).err()
        };
        if let Some(err) = skipped {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                // Roll back partial delimiter bytes/variables (`is_sep = true`).
                self.rollback_for_suspension(cp, true)?;
                // Keep `next_child_idx = ctx.idx` so the captured tail executes this element body.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx,
                    ..ctx.slice_info
                };
                let susp_res = self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind target before the failed leading separator write.
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        // Deferred segment emits ONLY the Prefix/Infix separator once resolved.
                        write_leading_prefix_infix: true,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        // No element node yet: the tail starts by unparsing `ctx.idx`.
                        child_elem: None,
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        // Tail begins at `ctx.idx` with `skip_next_leading_sep = true`.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                );
                // Restore enclosing array context regardless of whether tail capture succeeded.
                self.current_occurs_index = ctx.prev_idx;
                self.in_array_context = ctx.prev_arr;
                susp_res?;
                return Ok(true);
            }
            // Restore enclosing array context before propagating non-suspendable separator errors.
            self.current_occurs_index = ctx.prev_idx;
            self.in_array_context = ctx.prev_arr;
            return Err(err);
        }
        // Leading separator succeeded synchronously (or was skipped cleanly).
        Ok(false)
    }

    /// Emits a trailing `Postfix` separator after a member child occurrence has succeeded,
    /// suspending if a dynamic separator expression references an unresolved OVC value.
    ///
    /// Sets `write_only_postfix = true` and advances `next_child_idx = ctx.idx + 1` in
    /// `RemainingMemberSlice` because the element body itself has already been written.
    ///
    /// # Arguments
    ///
    /// * `ctx` - Per-occurrence execution context.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    /// * `total_element_count` - Running separated-slot counter forwarded to tail capture.
    /// * `out_segments` - Output vector receiving deferred segments on dynamic separator suspension.
    ///
    /// # Returns
    ///
    /// `Ok(true)` if dynamic separator evaluation suspended and captured the tail, or `Ok(false)`
    /// if the postfix separator wrote synchronously.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable delimiter or rollback errors.
    pub(super) fn write_member_child_postfix_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        // Snapshot before writing the trailing Postfix separator in case dynamic eval suspends.
        let post_cp = self.checkpoint_for_suspension();
        if let Err(err) = self.write_sequence_separator(ctx.eval_ctx, sep) {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                // Roll back partial separator bytes/variables (`is_sep = true`) to `post_cp`.
                self.rollback_for_suspension(&post_cp, true)?;
                // Element `ctx.idx` is already written; resume remaining array items at `ctx.idx + 1`.
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        // Rewind writer to post-element checkpoint immediately before Postfix.
                        writer_cp: post_cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        // Deferred segment emits ONLY the trailing Postfix separator.
                        write_only_postfix: true,
                        occurs_index: ctx.occurs_idx,
                        child_elem: None,
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.child_has_subsequent,
                    },
                    OrderedTailContinuation {
                        // Tail continues with `[ctx.idx + 1 .. c_end)` after the deferred Postfix.
                        remaining_member_children: Some(rem),
                        remaining_synth: None,
                        remaining_omitted_slots: None,
                    },
                    total_element_count,
                    out_segments,
                )?;
                return Ok(true);
            }
            // Non-suspendable or static-separator write failure propagates immediately.
            return Err(err);
        }
        // Postfix separator wrote synchronously.
        Ok(false)
    }

    /// Emits separators for omitted positional array slots up to `maxOccurs` when
    /// `separatorSuppressionPolicy` is `never` or non-trailing under `trailingEmpty*`.
    ///
    /// Applies only to represented `OccursCountKind::Implicit` elements with a bounded
    /// `maxOccurs`. Single-slot absent elements (`present_count == 0 && max == 1`) are skipped
    /// here because `unparse_absent_sequence_member` runs `unparse_term` directly on them. Each
    /// slot in `[present_count..max)` emits a separator according to `sep_pos` (`Prefix`,
    /// `Postfix`, or `Infix` when `*total_element_count > 0`) and increments `*total_element_count`.
    ///
    /// # Invariants & Edge Cases
    ///
    /// - Single-slot absent elements (`present_count == 0 && max == 1`) return `Ok(false)` so the
    ///   caller's `unparse_term` fallback preserves empty/default handling.
    /// - Unbounded arrays (`maxOccurs == None`) and non-`Implicit` arrays return `Ok(false)`.
    /// - On dynamic separator suspension at `slot`, consumes `susp_ctx` via `.take()`, rolls back
    ///   the failed separator write, and records `remaining_omitted_slots: Some((member_id, slot + 1, has_subsequent_output))`.
    ///
    /// # Suspension Details
    ///
    /// - When `sep_pos == SeparatorPosition::Postfix`, `write_only_postfix` is `true` and
    ///   `write_leading_prefix_infix` is `false`.
    /// - When `sep_pos` is `Prefix` or `Infix`, `write_leading_prefix_infix` is `true` and
    ///   `write_only_postfix` is `false`.
    /// - `leading_postfix_has_subsequent` carries `has_subsequent_output` so postfix suppression
    ///   during replay knows whether trailing empty rules allow suppression.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence arguments holding `sep_opt`, `sep_pos`, and `seq`.
    /// * `member_id` - Schema `NodeId` of the array element whose omitted slots are emitted.
    /// * `present_count` - 0-based count of already-present or synthesized occurrences.
    /// * `has_subsequent_output` - `true` when non-empty output follows this member in the
    ///   sequence, preventing `TrailingEmpty`/`TrailingEmptyStrict` suppression.
    /// * `total_element_count` - Running separated-slot counter incremented per emitted slot.
    /// * `susp_ctx` - Optional `(m_idx, out_segments, &mut did_susp)` used to capture a tail
    ///   suspension if a dynamic separator expression suspends mid-loop.
    ///
    /// # Returns
    ///
    /// When `did_susp` is triggered, sets `*did_susp = true` and returns `Ok(true)`. Otherwise
    /// returns `Ok(present_count < max)` indicating whether any omitted slots were processed, or
    /// `Ok(false)` when ineligible or suppressed.
    ///
    /// # Errors
    ///
    /// Propagates non-suspendable separator write or checkpoint rollback errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separatorPosition`)
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`separatorSuppressionPolicy="never"` and `trailingEmpty*`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="implicit"`)
    pub(in crate::groups) fn emit_omitted_implicit_slots(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        member_id: NodeId,
        present_count: usize,
        has_subsequent_output: bool,
        total_element_count: &mut usize,
        mut susp_ctx: Option<(usize, &mut Vec<suspensions::DeferredSegment>, &mut bool)>,
    ) -> DFDLResult<bool> {
        let sep_pos = seq_args.sep_pos;
        // Unseparated sequences never emit omitted positional separator slots.
        let Some(sep) = seq_args.sep_opt else {
            return Ok(false);
        };
        let seq_policy = seq_args.seq.separator_policy;
        // Emit omitted slots when `separator_obligation(Absent, ...)` requires them, or when
        // `TrailingEmpty*` is active and subsequent non-empty output follows this member.
        let emit_omitted = !separator_obligation(
            OccurrenceReprState::Absent,
            SeparatorContext {
                // Omitted slots are optional placeholders (`is_required: false`).
                is_required: false,
                is_trailing: !has_subsequent_output,
                is_non_nil_complex_empty: false,
            },
            seq_policy,
            sep_pos,
        )
        .is_suppress()
            || (matches!(
                seq_policy,
                SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) && has_subsequent_output);
        if !emit_omitted {
            return Ok(false);
        }
        // Only represented elements with `occursCountKind="implicit"` and finite `maxOccurs` qualify.
        let Some(m_term) = self.schema.semantic_term(member_id) else {
            return Ok(false);
        };
        // Non-element groups and non-represented (`inputValueCalc`) elements never pad omitted slots.
        if !m_term.is_element() || !self.schema.term_has_representation(member_id) {
            return Ok(false);
        }
        let Some(occ) = m_term.occurrence() else {
            return Ok(false);
        };
        // `Fixed`, `Parsed`, `StopValue`, and `Expression` never emit omitted implicit placeholders.
        if occ.occurs_count_kind != OccursCountKind::Implicit {
            return Ok(false);
        }
        // Unbounded arrays (`maxOccurs="unbounded"`) have no finite upper slot boundary to pad.
        let Some(max) = occ.max_occurs else {
            return Ok(false);
        };
        if present_count < max && present_count == 0 && max == 1 {
            // Single-slot absent elements keep their existing `unparse_term` empty handling.
            return Ok(false);
        }
        let sep_is_dyn = matches!(seq_args.seq.separator, DelimiterKind::Dynamic);
        // Emit one separator per omitted positional slot `[present_count..max)`.
        for slot in present_count..max {
            // `Prefix` and `Postfix` emit for every slot; `Infix` emits once a prior slot exists.
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
                || sep_pos == SeparatorPosition::Postfix
            {
                let cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                    if sep_is_dyn && is_suspendable_ovc_error(&err) {
                        // Consume `susp_ctx` once and capture a tail continuing at `slot + 1`.
                        if let Some((m_idx, out_segs, did_susp)) = susp_ctx.take() {
                            // Roll back any partial separator side effects (`is_sep = true`).
                            self.rollback_for_suspension(&cp, true)?;
                            let is_postfix = sep_pos == SeparatorPosition::Postfix;
                            // Resume remaining omitted slots at `slot + 1` after this deferred sep.
                            let rem_slots =
                                Some((member_id, slot.saturating_add(1), has_subsequent_output));
                            // Configure `write_leading_prefix_infix` / `write_only_postfix` according
                            // to the sequence's `separatorPosition` so replay writes the right role.
                            self.suspend_ovc_and_capture_tail(
                                seq_args,
                                TailCaptureOrigin {
                                    m_idx,
                                    member_id,
                                    // Rewind writer to checkpoint before the suspended omitted-slot separator.
                                    writer_cp: cp.writer_cp,
                                    pre_sep_cp: None,
                                    write_leading_prefix_infix: !is_postfix,
                                    write_only_postfix: is_postfix,
                                    occurs_index: None,
                                    // Omitted slots have no infoset element node.
                                    child_elem: None,
                                    parent_child_cursor: self.child_cursor,
                                    leading_postfix_has_subsequent: has_subsequent_output,
                                },
                                OrderedTailContinuation {
                                    remaining_member_children: None,
                                    remaining_synth: None,
                                    // Continue `[slot + 1 .. max)` after the deferred separator resolves.
                                    remaining_omitted_slots: rem_slots,
                                },
                                total_element_count,
                                out_segs,
                            )?;
                            *did_susp = true;
                            return Ok(true);
                        }
                    }
                    return Err(err);
                }
            }
            // Count every omitted slot so subsequent Infix items emit separating delimiters.
            *total_element_count = total_element_count.saturating_add(1);
        }
        // Return `true` when at least one omitted slot was iterated (`present_count < max`).
        Ok(present_count < max)
    }

    /// Writes a delimiter after aligning to mandatory text alignment (§12.1.2).
    ///
    /// Empty delimiter strings are treated as a no-op. When `pre_evaluated` is `true`, uses the
    /// first whitespace-separated delimiter alternative directly without expression parsing;
    /// otherwise evaluates `delim` via `eval_first_delimiter_alt` before writing with mandatory
    /// text alignment (`write_delimiter_first_alt_with_mta`).
    ///
    /// # Alternatives & Alignment
    ///
    /// - Per DFDL §6.3, a delimiter property may list multiple whitespace-separated alternatives
    ///   for parsing; unparsing always emits the first alternative (`first_delimiter_alternative`).
    /// - `write_delimiter_first_alt_with_mta` aligns the writer to mandatory text alignment (`MTA`)
    ///   before encoding the delimiter characters in `term`'s resolved character encoding.
    ///
    /// # Arguments
    ///
    /// * `delim` - Raw or pre-evaluated delimiter string (possibly space-separated alternatives).
    /// * `term` - Semantic term owning the delimiter encoding and alignment properties.
    /// * `pre_evaluated` - `true` when `delim` was already evaluated (`P1-15`) and must not be
    ///   re-interpreted as `{ ... }` expression syntax.
    ///
    /// # Returns
    ///
    /// `Ok(())` on empty delimiter or successful alignment + write.
    ///
    /// # Errors
    ///
    /// Propagates expression evaluation, entity decoding, alignment, or writer errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Delimiter alternatives and entities)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory text alignment)
    pub(in crate::groups) fn write_delimiter_with_mta(
        &mut self,
        delim: &str,
        term: &SemanticTerm,
        pre_evaluated: bool,
    ) -> DFDLResult<()> {
        // Empty delimiter strings produce no alignment padding and no output bytes.
        if delim.is_empty() {
            return Ok(());
        }
        // DFDL allows whitespace-separated delimiter alternatives; unparsing always emits the first.
        let first_alt = if pre_evaluated {
            alloc::borrow::Cow::Borrowed(
                dfdl_kernel::shared::delimiters::first_delimiter_alternative(delim),
            )
        } else {
            self.eval_first_delimiter_alt(delim, term)?
        };
        // Align to mandatory text alignment (`MTA`) and emit `first_alt` in `term`'s encoding.
        self.write_delimiter_first_alt_with_mta(&first_alt, term, true)
    }

    /// Writes a sequence separator inside the sequence's own `dfdl:occursIndex()` context (`P1-43`).
    ///
    /// Temporarily switches `self.current_occurs_index` and `self.in_array_context` to
    /// `seq_args.seq_occurs_index` / `seq_args.seq_in_array_context` before calling
    /// `write_delimiter_with_mta`, then restores the caller's values.
    ///
    /// # Scoping (`P1-43`)
    ///
    /// Preserves and restores `self.current_occurs_index` and `self.in_array_context` around
    /// `write_delimiter_with_mta` so dynamic delimiter expressions inside an array sequence see
    /// the sequence's own occurrence context rather than the current child element's index.
    ///
    /// # Arguments
    ///
    /// * `seq_args` - Enclosing sequence arguments supplying `term`, `sep_is_evaluated`, and
    ///   sequence `occursIndex` state.
    /// * `sep` - Raw or pre-evaluated separator string to emit.
    ///
    /// # Returns
    ///
    /// `Ok(())` if the separator was emitted (or empty).
    ///
    /// # Errors
    ///
    /// Propagates delimiter evaluation, alignment, or writer errors after restoring context.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`dfdl:separator`)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (`dfdl:occursIndex()` scoping)
    pub(in crate::groups) fn write_sequence_separator(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        sep: &str,
    ) -> DFDLResult<()> {
        // Temporarily switch into the sequence's own `occursIndex` scope (`P1-43`).
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = seq_args.seq_occurs_index;
        self.in_array_context = seq_args.seq_in_array_context;
        let res = self.write_delimiter_with_mta(sep, seq_args.term, seq_args.sep_is_evaluated);
        // Always restore the member's `occursIndex` scope before returning.
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        res
    }
}
