//! Ordered sequence group unparsing, separator emission, suppression policies, and suspension integration.
//!
//! Normative reference: [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::semantic::{
    separator_obligation, DefaultSynthesisKind, DelimiterKind, EffectFlags,
    OccurrencePlan, OccurrenceReprState, SemanticTerm, SeparatorContext, SequenceMemberPlan,
    SequencePlan,
};
use crate::schema::types::{
    LengthKind, LengthUnits, NodeId, OccursCountKind, Representation, SeparatorPosition,
    SeparatorSuppressionPolicy, SequenceKind,
};

use super::{
    is_suspendable_ovc_error, MissingOccurrenceRequest, MissingSynthSuspCtx,
    OrderedTailContinuation, ReplayMode, SequenceUnparseArgs, TailCaptureOrigin,
};
use crate::kernel::unparser::{suspensions, UnparserEngine};

/// Shared per-member execution context threaded through ordered-sequence helpers so helper
/// signatures remain compact without suppressing `clippy::too_many_arguments`.
struct OrderedMemberCtx<'m> {
    eval_ctx: &'m SequenceUnparseArgs<'m>,
    m_idx: usize,
    member_id: NodeId,
    member_plan: Option<&'m SequenceMemberPlan>,
    occ_plan: Option<&'m OccurrencePlan>,
    has_subsequent_output: bool,
    sep_is_dyn: bool,
}

/// Per-occurrence execution state passed among `unparse_sequence_member_children` helpers.
struct ChildOccCtx<'c> {
    eval_ctx: &'c SequenceUnparseArgs<'c>,
    slice_info: suspensions::RemainingMemberSlice,
    m_idx: usize,
    idx: usize,
    occurs_idx: Option<usize>,
    child_has_subsequent: bool,
    sep_is_dyn: bool,
    can_suspend: bool,
    prev_idx: usize,
    prev_arr: bool,
}

impl<'a> UnparserEngine<'a> {
    pub(crate) fn unparse_sequence_members(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        start_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let (resolved_sep, sep_is_evaluated) =
            self.resolve_sequence_separator_for_unparse(ctx, start_m_idx)?;
        let eval_ctx = SequenceUnparseArgs {
            sep_opt: resolved_sep.as_deref(),
            sep_is_evaluated,
            ..*ctx
        };

        if start_m_idx == 0 && eval_ctx.seq.kind == SequenceKind::Unordered {
            return self.unparse_unordered_sequence_members(&eval_ctx, total_element_count);
        }
        if start_m_idx == 0
            && eval_ctx.sep_opt.is_none()
            && self.try_unparse_fixed_binary_sequence(&eval_ctx, total_element_count)?
        {
            return Ok(());
        }

        let Some(member_slice) = eval_ctx.seq.members.get(start_m_idx..) else {
            return Ok(());
        };
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        let sep_policy = eval_ctx.seq.separator_policy;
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
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let member_id = member_plan.member_id;
            let member_plan = Some(member_plan);
            let occ_plan = self.schema.occurrence_plan(member_id);
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx)
            } else {
                true
            };
            let sibling_cap = member_plan.and_then(|mp| mp.sibling_name_cap);
            let (c_start, c_end) = self.find_child_elements_range_capped(
                eval_ctx.parent_elem,
                member_id,
                sibling_cap,
            );
            let children_count = c_end.saturating_sub(c_start);
            let member = OrderedMemberCtx {
                eval_ctx: &eval_ctx,
                m_idx,
                member_id,
                member_plan,
                occ_plan,
                has_subsequent_output,
                sep_is_dyn,
            };

            let is_non_repr_ivc = member_plan.is_some_and(|mp| mp.is_non_repr_ivc);
            if is_non_repr_ivc {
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

            if children_count == 0 {
                if self.unparse_absent_sequence_member(
                    &member,
                    total_element_count,
                    out_segments,
                )? {
                    return Ok(());
                }
                continue;
            }

            self.validate_present_element_bounds(member_id, eval_ctx.parent_elem, children_count)?;
            let is_array = children_count > 1 || occ_plan.is_some_and(|occ| occ.is_array);
            let min_occurs = occ_plan.map_or(1, |occ| occ.min_occurs);
            self.unparse_sequence_member_children(
                &eval_ctx,
                suspensions::RemainingMemberSlice {
                    member_id,
                    c_start,
                    next_child_idx: 0,
                    c_end,
                    is_array,
                    min_occurs,
                    has_subsequent_output,
                },
                m_idx,
                total_element_count,
                out_segments,
            )?;
            if !out_segments.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Evaluates dynamic sequence `dfdl:separator` expressions once in the sequence's own
    /// `occursIndex` scope, returning `(resolved_separator, sep_is_evaluated)`.
    fn resolve_sequence_separator_for_unparse<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        if ctx.sep_is_evaluated {
            return Ok((ctx.sep_opt.map(Cow::Borrowed), true));
        }
        match ctx.term.framing.separator {
            DelimiterKind::Static(sd_id) => {
                let sep = self
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty());
                Ok((sep.map(Cow::Borrowed), true))
            }
            DelimiterKind::Dynamic => {
                if let Some(sir_ast) = self.schema.term_expr_ast(
                    ctx.term.id,
                    crate::schema::semantic::ExprOrigin::DynamicProperty("separator"),
                ) {
                    return self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx);
                }
                match ctx.sep_opt {
                    Some(raw_sep) => match crate::expr::PropertySyntax::parse(raw_sep) {
                        crate::expr::PropertySyntax::Expression(inner) => {
                            let ast = crate::expr::parse_expr(inner).map_err(|e| {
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
                        crate::expr::PropertySyntax::Literal(lit) => {
                            Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                        }
                        crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
                        }
                    },
                    None => Ok((None, false)),
                }
            }
            DelimiterKind::None => match ctx.sep_opt {
                Some(raw_sep) => {
                    if let Some(sir_ast) = self.schema.term_expr_ast(
                        ctx.term.id,
                        crate::schema::semantic::ExprOrigin::DynamicProperty("separator"),
                    ) {
                        self.eval_dynamic_separator_ast(ctx, sir_ast, start_m_idx)
                    } else {
                        match crate::expr::PropertySyntax::parse(raw_sep) {
                            crate::expr::PropertySyntax::Expression(inner) => {
                                let ast = crate::expr::parse_expr(inner).map_err(|e| {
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
                            crate::expr::PropertySyntax::Literal(lit) => {
                                Ok((Some(Cow::Borrowed(lit)).filter(|s| !s.is_empty()), true))
                            }
                            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                                Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
                            }
                        }
                    }
                }
                None => Ok((None, false)),
            },
        }
    }

    /// Evaluates a compiled separator AST inside `ctx`'s sequence `occursIndex` scope.
    fn eval_dynamic_separator_ast<'s>(
        &mut self,
        ctx: &SequenceUnparseArgs<'s>,
        ast: &crate::expr::ExprAst,
        start_m_idx: usize,
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)>
    where
        'a: 's,
    {
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = ctx.seq_occurs_index;
        self.in_array_context = ctx.seq_in_array_context;
        let eval_res = {
            let mut expr_ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            crate::expr::eval_expr(ast, &mut expr_ctx)
        };
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        match eval_res {
            Ok(val) => {
                let evaluated = crate::kernel::unparser::value_into_string(val);
                crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    "separator",
                    &evaluated,
                )?;
                let opt = if evaluated.is_empty() {
                    None
                } else {
                    Some(Cow::Owned(evaluated))
                };
                Ok((opt, true))
            }
            Err(e) if is_suspendable_ovc_error(&e) && start_m_idx < ctx.seq.members.len() => Ok((
                ctx.sep_opt.filter(|s| !s.is_empty()).map(Cow::Borrowed),
                false,
            )),
            Err(e) => Err(e),
        }
    }

    /// Unparses a non-represented member (`inputValueCalc` or zero-representation group),
    /// returning `Ok(true)` if an OVC dependency caused suspension of the remaining sequence tail.
    fn unparse_non_repr_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        c_start: usize,
        c_end: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        let children_count = c_end.saturating_sub(c_start);
        if self
            .schema
            .semantic_term(member.member_id)
            .is_some_and(|m| !m.is_element())
        {
            let start_child_cursor = self.child_cursor;
            let cp = self.checkpoint_for_suspension();
            if let Err(err) = self.unparse_term(member.member_id, member.eval_ctx.parent_elem) {
                if can_suspend && is_suspendable_ovc_error(&err) {
                    self.rollback_for_suspension(&cp, false)?;
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        member.eval_ctx.parent_elem,
                        start_child_cursor,
                    );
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

        let is_arr_ivc = children_count > 1 || member.occ_plan.is_some_and(|occ| occ.is_array);
        if let Some(children_slice) = member.eval_ctx.parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate() {
                let InfosetNode::Element(ref child_elem) = child_node;
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                let occurs_idx = if is_arr_ivc {
                    let oi = idx.saturating_add(1);
                    self.current_occurs_index = oi;
                    self.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                let cp = self.checkpoint_for_suspension();
                let elem_res =
                    self.unparse_element_with_index(member.member_id, child_elem, occurs_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
                        let rem = suspensions::RemainingMemberSlice {
                            member_id: member.member_id,
                            c_start,
                            next_child_idx: idx.saturating_add(1),
                            c_end,
                            is_array: is_arr_ivc,
                            min_occurs: 0,
                            has_subsequent_output: member.has_subsequent_output,
                        };
                        self.suspend_ovc_and_capture_tail(
                            member.eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                writer_cp: cp.writer_cp,
                                pre_sep_cp: None,
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
                                parent_child_cursor: self.child_cursor,
                                leading_postfix_has_subsequent: member.has_subsequent_output,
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
            }
        }
        Ok(false)
    }

    /// Handles a member with zero matching infoset children (`stopValue`, `parsed`, suppressed
    /// optional empty slots, multi-occurrence default synthesis, or empty-group execution).
    /// Returns `Ok(true)` if suspended and tail capture completed.
    fn unparse_absent_sequence_member(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;

        if let Some(m_term) = self.schema.semantic_term(member.member_id) {
            if m_term.is_element() {
                let min_occurs = m_term.min_occurs();
                let ock = member
                    .occ_plan
                    .map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
                let has_ovc = m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                if ock == OccursCountKind::StopValue {
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    return self.emit_stop_value_if_needed(
                        eval_ctx,
                        member.m_idx,
                        member.member_id,
                        total_element_count,
                        Some(out_segments),
                    );
                }
                if ock == OccursCountKind::Parsed && !m_term.framing.is_hidden && !has_ovc {
                    if min_occurs > 0 {
                        self.record_min_occurs_validation(m_term, 0);
                    }
                    return Ok(false);
                }
                if ock == OccursCountKind::Expression
                    && !m_term.framing.is_hidden
                    && min_occurs == 0
                {
                    return Ok(false);
                }
                let is_optional_empty_elem =
                    min_occurs == 0 && (!m_term.framing.is_hidden || !has_ovc);
                if is_optional_empty_elem {
                    let sep_ctx = SeparatorContext {
                        is_required: false,
                        is_trailing: !member.has_subsequent_output,
                        is_non_nil_complex_empty: false,
                    };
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
                    if suppress && sep_opt.is_some() {
                        return Ok(false);
                    }
                    if !suppress {
                        let mut did_susp = false;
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

        if let Some(did_susp) =
            self.try_synthesize_absent_member_occurrences(member, total_element_count, out_segments)?
        {
            return Ok(did_susp);
        }

        let can_suspend = member.member_plan.map_or_else(
            || self.schema.term_can_suspend_refined(member.member_id),
            |mp| mp.can_suspend,
        );
        let start_child_cursor = self.child_cursor;
        let cp = self.checkpoint_for_suspension();
        let pre_sep_cp = cp.writer_cp;
        if let Some(sep) = sep_opt {
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
            {
                let skipped = if self.skip_next_leading_sep {
                    self.skip_next_leading_sep = false;
                    None
                } else {
                    self.write_sequence_separator(eval_ctx, sep).err()
                };
                if let Some(err) = skipped {
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, true)?;
                        self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx: member.m_idx,
                                member_id: member.member_id,
                                writer_cp: pre_sep_cp,
                                pre_sep_cp: None,
                                write_leading_prefix_infix: true,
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
            }
        }
        let writer_cp = self.writer.checkpoint();
        let start_pos = writer_cp.bit_position.0;
        let term_res = self.unparse_term(member.member_id, eval_ctx.parent_elem);
        if let Err(err) = term_res {
            if can_suspend && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&cp, false)?;
                let is_non_elem = self
                    .schema
                    .semantic_term(member.member_id)
                    .is_some_and(|t| !t.is_element());
                if is_non_elem {
                    self.child_cursor = self.skip_term_children(
                        member.member_id,
                        eval_ctx.parent_elem,
                        start_child_cursor,
                    );
                }
                self.suspend_ovc_and_capture_tail(
                    eval_ctx,
                    TailCaptureOrigin {
                        m_idx: member.m_idx,
                        member_id: member.member_id,
                        writer_cp,
                        pre_sep_cp: Some(pre_sep_cp),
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

        let bits_written = self.writer.position().0.saturating_sub(start_pos);
        let can_suppress_empty_member = match self.schema.semantic_term(member.member_id) {
            Some(m_term) if m_term.is_element() => {
                member.occ_plan.or_else(|| m_term.occurrence()).map_or(
                    m_term.min_occurs() == 0,
                    |occ| {
                        occ.min_occurs == 0
                            && !matches!(
                                occ.occurs_count_kind,
                                OccursCountKind::Expression | OccursCountKind::Fixed
                            )
                    },
                )
            }
            _ => !member.member_plan.is_some_and(|mp| mp.is_empty_statement_sequence),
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
            self.writer.rollback(pre_sep_cp)?;
            return Ok(false);
        }
        if let Some(sep) = sep_opt {
            if sep_pos == SeparatorPosition::Postfix {
                let post_cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                    if member.sep_is_dyn && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&post_cp, true)?;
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
        *total_element_count = total_element_count.saturating_add(1);
        Ok(false)
    }

    /// Synthesizes multi-occurrence absent defaults/hidden/nil/OVC/complex arrays so per-occurrence
    /// separators are emitted between every synthesized slot (§14.2, §16).
    fn try_synthesize_absent_member_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<Option<bool>> {
        let eval_ctx = member.eval_ctx;
        let sep_opt = eval_ctx.sep_opt;
        let Some(m_term) = self.schema.semantic_term(member.member_id) else {
            return Ok(None);
        };
        let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) else {
            return Ok(None);
        };
        let ock = occ.occurs_count_kind;
        if !m_term.framing.is_hidden
            && matches!(ock, OccursCountKind::Parsed | OccursCountKind::Expression)
        {
            return Ok(None);
        }
        let min_occurs = occ.min_occurs;
        let is_arr = occ.is_array;
        let eff_def = m_term.effective_default_value();
        let default_synth = occ.default_synthesis;
        let has_ovc = m_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        let synth_spec = if m_term.framing.is_hidden {
            let target_cnt = if has_ovc { min_occurs.max(1) } else { min_occurs };
            if target_cnt > 1
                || (target_cnt == 1
                    && is_arr
                    && ock == OccursCountKind::Implicit
                    && sep_opt.is_some())
            {
                let state = if has_ovc {
                    eff_def
                        .map(|dv| ElementState::Value(dv.clone()))
                        .or(Some(ElementState::NoValue))
                } else if default_synth == DefaultSynthesisKind::Nil
                    || (m_term.is_nillable() && occ.use_nil_for_default)
                {
                    Some(ElementState::Nil)
                } else {
                    eff_def.map(|dv| ElementState::Value(dv.clone()))
                };
                Some((target_cnt, is_arr, true, state))
            } else {
                None
            }
        } else if min_occurs > 1
            || (min_occurs == 1
                && is_arr
                && ock == OccursCountKind::Implicit
                && sep_opt.is_some())
        {
            if has_ovc {
                let state = eff_def
                    .map(|dv| ElementState::Value(dv.clone()))
                    .or(Some(ElementState::NoValue));
                Some((min_occurs, is_arr, false, state))
            } else if default_synth == DefaultSynthesisKind::Nil
                || (m_term.is_nillable() && occ.use_nil_for_default)
            {
                Some((min_occurs, is_arr, false, Some(ElementState::Nil)))
            } else if let Some(dv) = eff_def {
                Some((min_occurs, is_arr, false, Some(ElementState::Value(dv.clone()))))
            } else if self.element_can_default_complex(m_term) {
                Some((min_occurs, is_arr, false, None))
            } else {
                None
            }
        } else {
            None
        };

        let Some((synth_count, synth_is_array, synth_hidden, synth_state_opt)) = synth_spec else {
            return Ok(None);
        };
        if synth_hidden && synth_state_opt.is_none() && m_term.simple_type().is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Required hidden simple element '{}' has no value and no default",
                    m_term.name.local_name
                ),
            ));
        }
        if self.emit_missing_element_occurrences(
            eval_ctx,
            MissingOccurrenceRequest {
                member_id: member.member_id,
                elem_name: &m_term.name,
                start_occ: 0,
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
    fn validate_present_element_bounds(
        &mut self,
        member_id: NodeId,
        parent_elem: &InfosetElement,
        children_count: usize,
    ) -> DFDLResult<()> {
        let Some(member_term) = self.schema.semantic_term(member_id) else {
            return Ok(());
        };
        let Some(occ) = member_term.occurrence() else {
            return Ok(());
        };
        let ock = occ.occurs_count_kind;
        if matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue) {
            self.record_bounds_validation(member_term, children_count);
            return Ok(());
        }
        let min_occurs = occ.min_occurs;
        let is_expr_ock = ock == OccursCountKind::Expression;
        if is_expr_ock {
            self.record_bounds_validation(member_term, children_count);
        } else if let Some(max) = occ.max_occurs {
            if children_count > max {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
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
        let eff_def = member_term.effective_default_value();
        let can_use_nil_default = occ.default_synthesis == DefaultSynthesisKind::Nil;
        let can_def_complex = self.element_can_default_complex(member_term);
        let has_ovc = member_term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
        if !is_expr_ock
            && children_count < min_occurs
            && eff_def.is_none()
            && !can_use_nil_default
            && !can_def_complex
            && !has_ovc
        {
            let unexp = parent_elem.children.get(self.child_cursor).map(|node| match node {
                InfosetNode::Element(e) => e.name.clark_notation(),
            });
            let needed = min_occurs.saturating_sub(children_count);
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
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
        Ok(())
    }

    #[inline]
    fn record_min_occurs_validation(&mut self, term: &SemanticTerm, count: usize) {
        let min_occurs = term.min_occurs();
        if self.validation_mode != crate::kernel::ValidationMode::Off && count < min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                term.name.local_name, count, min_occurs
            );
            let _ = crate::util::try_push(
                &mut self.validation_errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            );
        }
    }

    #[inline]
    fn record_bounds_validation(&mut self, term: &SemanticTerm, count: usize) {
        if self.validation_mode == crate::kernel::ValidationMode::Off {
            return;
        }
        self.record_min_occurs_validation(term, count);
        if let Some(max) = term.max_occurs() {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    term.name.local_name, count, max
                );
                let _ = crate::util::try_push(
                    &mut self.validation_errors,
                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                );
            }
        }
    }

    pub(super) fn current_ovc_base_path(&self) -> DFDLResult<crate::types::InfosetPath> {
        self.try_current_infoset_path()
    }

    /// Unparses a contiguous slice of infoset occurrences `[next_child_idx..c_end)` for one member,
    /// suspending cleanly on forward-referencing infoset-present `dfdl:outputValueCalc` elements.
    pub(super) fn unparse_sequence_member_children(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        slice_info: suspensions::RemainingMemberSlice,
        m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = eval_ctx.seq.separator_policy;
        let member_id = slice_info.member_id;
        let c_start = slice_info.c_start;
        let c_end = slice_info.c_end;
        let is_array = slice_info.is_array;
        let min_occurs = slice_info.min_occurs;
        let has_subsequent_output = slice_info.has_subsequent_output;
        let children_count = c_end.saturating_sub(c_start);
        let sep_is_dyn = matches!(eval_ctx.seq.separator, DelimiterKind::Dynamic);
        let can_suspend = self.schema.term_can_suspend_refined(member_id);
        let occ_plan = self.schema.occurrence_plan(member_id);
        let ock = occ_plan.map_or(OccursCountKind::Implicit, |occ| occ.occurs_count_kind);
        let is_stop_value = ock == OccursCountKind::StopValue;
        let has_following_output_or_stop = has_subsequent_output || is_stop_value;
        let ock_is_expr_or_fixed =
            matches!(ock, OccursCountKind::Expression | OccursCountKind::Fixed);
        let is_non_repr_ivc = self.schema.semantic_term(member_id).is_some_and(|m| {
            m.analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || (m.is_element() && !self.schema.term_has_representation(member_id))
        });

        if let Some(children_slice) = eval_ctx.parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice
                .iter()
                .enumerate()
                .skip(slice_info.next_child_idx)
            {
                let InfosetNode::Element(ref child_elem) = child_node;
                let prev_idx = self.current_occurs_index;
                let prev_arr = self.in_array_context;
                let occurs_idx = if is_array {
                    let oi = idx.saturating_add(1);
                    self.current_occurs_index = oi;
                    self.in_array_context = true;
                    Some(oi)
                } else {
                    None
                };
                let child_ctx = ChildOccCtx {
                    eval_ctx,
                    slice_info,
                    m_idx,
                    idx,
                    occurs_idx,
                    child_has_subsequent: has_subsequent_output,
                    sep_is_dyn,
                    can_suspend,
                    prev_idx,
                    prev_arr,
                };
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

                let is_required = ock_is_expr_or_fixed
                    || if is_array { idx < min_occurs } else { min_occurs >= 1 };
                let rest_empty = children_slice.get(idx.saturating_add(1)..).is_none_or(|rem| {
                    rem.iter().all(|node| match node {
                        InfosetNode::Element(ref c) => self.is_empty_infoset_element(c, member_id),
                    })
                });
                let is_trailing_slot = !has_following_output_or_stop && rest_empty;
                let suppress_sep = if sep_opt.is_some() && !is_required {
                    if self.is_empty_infoset_element(child_elem, member_id) {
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
                let child_ctx = ChildOccCtx {
                    child_has_subsequent: has_subsequent_output || !rest_empty,
                    ..child_ctx
                };
                if suppress_sep {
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

                let cp = self.checkpoint_for_suspension();
                let pre_sep_cp = cp.writer_cp;
                if let Some(sep) = sep_opt {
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
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                let elem_res = self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
                        let rem = suspensions::RemainingMemberSlice {
                            next_child_idx: idx.saturating_add(1),
                            ..slice_info
                        };
                        return self.suspend_ovc_and_capture_tail(
                            eval_ctx,
                            TailCaptureOrigin {
                                m_idx,
                                member_id,
                                writer_cp,
                                pre_sep_cp: Some(pre_sep_cp),
                                write_leading_prefix_infix: false,
                                write_only_postfix: false,
                                occurs_index: occurs_idx,
                                child_elem: Some(child_elem.clone()),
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

                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                let repr_state = if bits_written > 0 {
                    OccurrenceReprState::RepresentedNonEmpty
                } else {
                    OccurrenceReprState::RepresentedEmpty
                };
                if let Some(sep) = sep_opt {
                    let post_ctx = SeparatorContext {
                        is_required,
                        is_trailing: is_trailing_slot,
                        is_non_nil_complex_empty: bits_written == 0
                            && self.is_non_nil_complex_element(child_elem, member_id),
                    };
                    if matches!(sep_pos, SeparatorPosition::Prefix | SeparatorPosition::Infix)
                        && separator_obligation(repr_state, post_ctx, sep_policy, sep_pos)
                            .is_suppress()
                    {
                        self.writer.rollback(pre_sep_cp)?;
                        continue;
                    }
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
                        return Ok(());
                    }
                }
                *total_element_count = total_element_count.saturating_add(1);
            }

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

    fn unparse_member_child_non_repr(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let cp = self.checkpoint_for_suspension();
        let elem_res =
            self.unparse_element_with_index(ctx.slice_info.member_id, child_elem, ctx.occurs_idx);
        self.current_occurs_index = ctx.prev_idx;
        self.in_array_context = ctx.prev_arr;
        if let Err(err) = elem_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&cp, false)?;
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        child_elem: Some(child_elem.clone()),
                        parent_child_cursor: 0,
                        leading_postfix_has_subsequent: ctx.slice_info.has_subsequent_output,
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

    fn run_suppressed_member_child_side_effects(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        child_elem: &InfosetElement,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let susp_cp = self.checkpoint_for_suspension();
        let side_res = self.run_suppressed_element_side_effects(
            ctx.slice_info.member_id,
            child_elem,
            ctx.occurs_idx,
        );
        self.current_occurs_index = ctx.prev_idx;
        self.in_array_context = ctx.prev_arr;
        if let Err(err) = side_res {
            if ctx.can_suspend && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&susp_cp, false)?;
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        writer_cp: susp_cp.writer_cp,
                        pre_sep_cp: Some(susp_cp.writer_cp),
                        write_leading_prefix_infix: false,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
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

    fn write_member_child_leading_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        cp: &suspensions::UnparseCheckpoint,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let skipped = if self.skip_next_leading_sep {
            self.skip_next_leading_sep = false;
            None
        } else {
            self.write_sequence_separator(ctx.eval_ctx, sep).err()
        };
        if let Some(err) = skipped {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(cp, true)?;
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx,
                    ..ctx.slice_info
                };
                let susp_res = self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        writer_cp: cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: true,
                        write_only_postfix: false,
                        occurs_index: ctx.occurs_idx,
                        child_elem: None,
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
                );
                self.current_occurs_index = ctx.prev_idx;
                self.in_array_context = ctx.prev_arr;
                susp_res?;
                return Ok(true);
            }
            self.current_occurs_index = ctx.prev_idx;
            self.in_array_context = ctx.prev_arr;
            return Err(err);
        }
        Ok(false)
    }

    fn write_member_child_postfix_sep(
        &mut self,
        ctx: &ChildOccCtx<'_>,
        sep: &str,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<bool> {
        let post_cp = self.checkpoint_for_suspension();
        if let Err(err) = self.write_sequence_separator(ctx.eval_ctx, sep) {
            if ctx.sep_is_dyn && is_suspendable_ovc_error(&err) {
                self.rollback_for_suspension(&post_cp, true)?;
                let rem = suspensions::RemainingMemberSlice {
                    next_child_idx: ctx.idx.saturating_add(1),
                    ..ctx.slice_info
                };
                self.suspend_ovc_and_capture_tail(
                    ctx.eval_ctx,
                    TailCaptureOrigin {
                        m_idx: ctx.m_idx,
                        member_id: ctx.slice_info.member_id,
                        writer_cp: post_cp.writer_cp,
                        pre_sep_cp: None,
                        write_leading_prefix_infix: false,
                        write_only_postfix: true,
                        occurs_index: ctx.occurs_idx,
                        child_elem: None,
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

    fn synthesize_trailing_missing_occurrences(
        &mut self,
        member: &OrderedMemberCtx<'_>,
        children_count: usize,
        min_occurs: usize,
        is_array: bool,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let effective_present = if children_count < min_occurs {
            if let Some(m_term) = self.schema.semantic_term(member.member_id) {
                if let Some(occ) = member.occ_plan.or_else(|| m_term.occurrence()) {
                    let ock = occ.occurs_count_kind;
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
                        let synth_opt = if has_ovc {
                            Some(Some(
                                eff_def
                                    .map(|dv| ElementState::Value(dv.clone()))
                                    .unwrap_or(ElementState::NoValue),
                            ))
                        } else if m_term.is_nillable() && occ.use_nil_for_default {
                            Some(Some(ElementState::Nil))
                        } else if let Some(dv) = eff_def {
                            Some(Some(ElementState::Value(dv.clone())))
                        } else if self.element_can_default_complex(m_term) {
                            Some(None)
                        } else {
                            None
                        };
                        if let Some(synth_state_opt) = synth_opt {
                            if self.emit_missing_element_occurrences(
                                member.eval_ctx,
                                MissingOccurrenceRequest {
                                    member_id: member.member_id,
                                    elem_name: &m_term.name,
                                    start_occ: children_count,
                                    end_occ: min_occurs,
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
                                return Ok(());
                            }
                            min_occurs
                        } else {
                            children_count
                        }
                    } else {
                        children_count
                    }
                } else {
                    children_count
                }
            } else {
                children_count
            }
        } else {
            children_count
        };
        let mut did_susp = false;
        let _ = self.emit_omitted_implicit_slots(
            member.eval_ctx,
            member.member_id,
            effective_present,
            member.has_subsequent_output,
            total_element_count,
            Some((member.m_idx, out_segments, &mut did_susp)),
        )?;
        if did_susp {
            return Ok(());
        }
        let _ = self.emit_stop_value_if_needed(
            member.eval_ctx,
            member.m_idx,
            member.member_id,
            total_element_count,
            Some(out_segments),
        )?;
        Ok(())
    }

    /// Pre-checks static fixed-width binary members of an ordered unseparated sequence so
    /// invalid `dfdl:bitOrder` transitions off a byte boundary report an SDE before data validation (§11.3, §11.4).
    pub(super) fn precheck_sequence_bit_order_boundaries(
        &self,
        term: &SemanticTerm,
        seq: &SequencePlan,
    ) -> DFDLResult<()> {
        if seq.members.len() < 2
            || seq.kind != SequenceKind::Ordered
            || !term.framing.separator.is_none()
        {
            return Ok(());
        }
        let mut known_bit_pos = self.writer.position().0;
        let mut known_bit_order = self.writer.bit_order();
        for member in &seq.members {
            let mid = member.member_id;
            let Some(mterm) = self.schema.semantic_term(mid) else {
                break;
            };
            if mterm.simple_type().is_none() {
                break;
            }
            let Some(explicit_len) = mterm.framing.explicit_length else {
                break;
            };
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
            let saved_member_bit_order = known_bit_order;
            if framing.bit_order != known_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = framing.bit_order;
            }
            known_bit_pos = known_bit_pos.saturating_add(framing.leading_skip_bits);
            known_bit_pos =
                known_bit_pos.saturating_add(framing.alignment_pad_bits(known_bit_pos));
            if framing.bit_order != known_bit_order {
                crate::kernel::shared::framing::check_bit_order_byte_boundary(known_bit_pos)?;
                known_bit_order = framing.bit_order;
            }
            let len_bits = match framing.length_units {
                LengthUnits::Bits => explicit_len,
                LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
            };
            known_bit_pos = known_bit_pos
                .saturating_add(len_bits)
                .saturating_add(framing.trailing_skip_bits);
            if known_bit_order != saved_member_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = saved_member_bit_order;
            }
        }
        Ok(())
    }

    /// Emits the sequence body (delimiter scopes, member traversal, and OVC suspension resolution).
    pub(crate) fn unparse_sequence_body(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        if !self.force_general_exec && seq.fixed_binary.is_some() {
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt: None,
                sep_pos: seq.separator_position,
                seq_occurs_index: self.current_occurs_index,
                seq_in_array_context: self.in_array_context,
                sep_is_evaluated: false,
            };
            let mut total_element_count: usize = 0;
            if self.try_unparse_fixed_binary_sequence(&seq_args, &mut total_element_count)? {
                return Ok(());
            }
        }
        self.precheck_sequence_bit_order_boundaries(term, seq)?;
        let saved_delims_len = self.active_delimiters.len();
        self.sequence_depth = self.sequence_depth.saturating_add(1);
        let seq_res = (|| -> DFDLResult<()> {
            self.push_term_active_delimiters(
                "separator",
                term.framing.separator,
                term,
                true,
            )?;
            self.push_term_active_delimiters(
                "terminator",
                term.framing.terminator,
                term,
                true,
            )?;
            let sep_opt = match term.framing.separator {
                DelimiterKind::Static(sd_id) => self
                    .schema
                    .static_delim(sd_id)
                    .map(|sd| sd.raw.as_ref())
                    .filter(|s| !s.is_empty()),
                DelimiterKind::Dynamic => self
                    .schema
                    .term_property_introspection(term.id)
                    .and_then(|pi| pi.separator_dyn_raw.as_deref())
                    .filter(|s| !s.is_empty()),
                DelimiterKind::None => None,
            };
            let sep_pos = seq.separator_position;
            let mut total_element_count: usize = 0;

            let mut collected_segments: Vec<suspensions::DeferredSegment> = Vec::new();
            let seq_args = SequenceUnparseArgs {
                term,
                seq,
                parent_elem,
                sep_opt,
                sep_pos,
                seq_occurs_index: self.current_occurs_index,
                seq_in_array_context: self.in_array_context,
                sep_is_evaluated: false,
            };
            self.unparse_sequence_members(
                &seq_args,
                0,
                &mut total_element_count,
                &mut collected_segments,
            )?;
            if !collected_segments.is_empty() {
                let init_max_replays =
                    collected_segments.len().max(suspensions::MAX_SUSPENSION_PASSES);
                self.resolve_suspensions(ReplayMode::Ordered,
                    &seq_args,
                    &collected_segments,
                    0,
                    init_max_replays,
                )?;
            }
            Ok(())
        })();
        self.sequence_depth = self.sequence_depth.saturating_sub(1);
        self.active_delimiters.truncate(saved_delims_len);
        seq_res
    }

    /// Emits separators for omitted positional array slots up to `maxOccurs` when
    /// `separatorSuppressionPolicy` is `never` or non-trailing under `trailingEmpty*`.
    pub(super) fn emit_omitted_implicit_slots(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        member_id: NodeId,
        present_count: usize,
        has_subsequent_output: bool,
        total_element_count: &mut usize,
        mut susp_ctx: Option<(usize, &mut Vec<suspensions::DeferredSegment>, &mut bool)>,
    ) -> DFDLResult<bool> {
        let sep_pos = seq_args.sep_pos;
        let Some(sep) = seq_args.sep_opt else {
            return Ok(false);
        };
        let seq_policy = seq_args.seq.separator_policy;
        let emit_omitted = !separator_obligation(
            OccurrenceReprState::Absent,
            SeparatorContext {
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
        let Some(m_term) = self.schema.semantic_term(member_id) else {
            return Ok(false);
        };
        if !m_term.is_element() || !self.schema.term_has_representation(member_id) {
            return Ok(false);
        }
        let Some(occ) = m_term.occurrence() else {
            return Ok(false);
        };
        if occ.occurs_count_kind != OccursCountKind::Implicit {
            return Ok(false);
        }
        let Some(max) = occ.max_occurs else {
            return Ok(false);
        };
        if present_count < max && present_count == 0 && max == 1 {
            // Single-slot absent elements keep their existing `unparse_term` empty handling.
            return Ok(false);
        }
        let sep_is_dyn = matches!(seq_args.seq.separator, DelimiterKind::Dynamic);
        for slot in present_count..max {
            if sep_pos == SeparatorPosition::Prefix
                || (sep_pos == SeparatorPosition::Infix && *total_element_count > 0)
                || sep_pos == SeparatorPosition::Postfix
            {
                let cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                    if sep_is_dyn && is_suspendable_ovc_error(&err) {
                        if let Some((m_idx, out_segs, did_susp)) = susp_ctx.take() {
                            self.rollback_for_suspension(&cp, true)?;
                            let is_postfix = sep_pos == SeparatorPosition::Postfix;
                            let rem_slots =
                                Some((member_id, slot.saturating_add(1), has_subsequent_output));
                            self.suspend_ovc_and_capture_tail(
seq_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: cp.writer_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: !is_postfix,
    write_only_postfix: is_postfix,
    occurs_index: None,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: rem_slots,
},
total_element_count,
out_segs,)?;
                            *did_susp = true;
                            return Ok(true);
                        }
                    }
                    return Err(err);
                }
            }
            *total_element_count = total_element_count.saturating_add(1);
        }
        Ok(present_count < max)
    }

    /// Writes a delimiter after aligning to mandatory text alignment (§12.1.2).
    pub(super) fn write_delimiter_with_mta(
        &mut self,
        delim: &str,
        term: &SemanticTerm,
        pre_evaluated: bool,
    ) -> DFDLResult<()> {
        if delim.is_empty() {
            return Ok(());
        }
        let first_alt = if pre_evaluated {
            alloc::borrow::Cow::Borrowed(
                crate::kernel::shared::delimiters::first_delimiter_alternative(delim),
            )
        } else {
            self.eval_first_delimiter_alt(delim, term)?
        };
        self.write_delimiter_first_alt_with_mta(&first_alt, term, true)
    }

    /// Writes a sequence separator inside the sequence's own `dfdl:occursIndex()` context (`P1-43`).
    pub(super) fn write_sequence_separator(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        sep: &str,
    ) -> DFDLResult<()> {
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = seq_args.seq_occurs_index;
        self.in_array_context = seq_args.seq_in_array_context;
        let res = self.write_delimiter_with_mta(sep, seq_args.term, seq_args.sep_is_evaluated);
        self.current_occurs_index = prev_idx;
        self.in_array_context = prev_arr;
        res
    }

    /// Executes the fused Phase B fixed-binary sequence unparser when eligible and all child
    /// infoset values match the compiled steps cleanly.
    ///
    /// Returns `Ok(true)` if all child elements were written into `self.writer` and `self.child_cursor`
    /// advanced, or `Ok(false)` BEFORE any state mutation to hand off cleanly to the general unparser.
    fn try_unparse_fixed_binary_sequence(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<bool> {
        use crate::infoset::DfdlValue;
        use crate::kernel::shared::binary_scalar::{
            encode_aligned_int_slice, encode_bcd_layout, encode_binary_boolean_bits,
            encode_fixed_ascii_padded, encode_ieee_float32_bits, encode_ieee_float64_bits,
            extract_binary_int_raw_u64, needs_byte_swap_unparse,
        };
        use crate::schema::semantic::FixedBinaryScalarCodec;

        if self.force_general_exec {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(eval_ctx.term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        };
        if self.schema.needs_unparsed_start_bits()
            || (self.validation_mode != crate::kernel::ValidationMode::Off
                && fb.any_step_has_facets)
            || self.writer.bit_order() != fb.bit_order
            || !self
                .writer
                .position()
                .0
                .is_multiple_of(fb.required_alignment_bits)
        {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }

        let Some(children) = eval_ctx.parent_elem.children.get(self.child_cursor..) else {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        };

        // Single-pass validate+encode into a local stack buffer for aligned sequences <= 256 bytes.
        let total_bytes = fb.total_bits / 8;
        if fb.all_byte_aligned
            && self.writer.is_byte_aligned()
            && total_bytes > 0
            && total_bytes <= 256
        {
            let mut stack_buf = [0u8; 256];
            let mut off: usize = 0;
            let mut write_idx: usize = 0;
            for step in &fb.steps {
                let occ_bytes = step.bits_per_occ / 8;
                for _occ in 0..step.repeat_count {
                    let Some(InfosetNode::Element(ch)) = children.get(write_idx) else {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    if ch.name != step.name || !ch.children.is_empty() {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    let ElementState::Value(ref val) = ch.state else {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    if !fixed_binary_value_fits_codec(&step.codec, val) {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    };
                    let encoded = match (step.codec, val) {
                        (FixedBinaryScalarCodec::Int { byte_order, .. }, v) => {
                            let raw_u64 = extract_binary_int_raw_u64(v).unwrap_or(0);
                            encode_aligned_int_slice(dst, raw_u64, byte_order)
                        }
                        (FixedBinaryScalarCodec::Float32 { byte_order }, DfdlValue::Float(f)) => {
                            let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                            let ordered = encode_ieee_float32_bits(*f, swap);
                            if let Some(arr_dst) = dst.first_chunk_mut::<4>() {
                                *arr_dst = ordered.to_be_bytes();
                                true
                            } else {
                                false
                            }
                        }
                        (FixedBinaryScalarCodec::Float64 { byte_order }, DfdlValue::Double(d)) => {
                            let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                            let ordered = encode_ieee_float64_bits(*d, swap);
                            if let Some(arr_dst) = dst.first_chunk_mut::<8>() {
                                *arr_dst = ordered.to_be_bytes();
                                true
                            } else {
                                false
                            }
                        }
                        (
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            },
                            DfdlValue::Boolean(b),
                        ) => {
                            let raw_val = encode_binary_boolean_bits(
                                *b,
                                step.bits_per_occ,
                                true_rep,
                                false_rep,
                            );
                            encode_aligned_int_slice(dst, raw_val, byte_order)
                        }
                        (
                            FixedBinaryScalarCodec::FixedAsciiString {
                                pad_byte,
                                justification,
                                ..
                            },
                            DfdlValue::String(s),
                        ) => encode_fixed_ascii_padded(dst, s, pad_byte, justification),
                        (
                            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. },
                            DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_),
                        ) => self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|cal| cal.bcd_layout.as_ref())
                            .is_some_and(|layout| encode_bcd_layout(layout, val, dst)),
                        _ => false,
                    };
                    if !encoded {
                        self.fused_sequence_fallbacks =
                            self.fused_sequence_fallbacks.saturating_add(1);
                        return Ok(false);
                    }
                    off = off.saturating_add(occ_bytes);
                    write_idx = write_idx.saturating_add(1);
                }
            }
            if off == total_bytes {
                self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
                self.writer
                    .write_bytes(stack_buf.get(..total_bytes).unwrap_or(&[]))?;
                self.child_cursor = self.child_cursor.saturating_add(write_idx);
                *total_element_count = total_element_count.saturating_add(write_idx);
                return Ok(true);
            }
        }

        // Read-only validation pre-scan for unaligned or >256-byte sequences before mutating `writer`.
        let mut scan_idx: usize = 0;
        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                let Some(InfosetNode::Element(ch)) = children.get(scan_idx) else {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                };
                if ch.name != step.name || !ch.children.is_empty() {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                }
                let ElementState::Value(ref val) = ch.state else {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                };
                if !fixed_binary_value_fits_codec(&step.codec, val) {
                    self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
                    return Ok(false);
                }
                scan_idx = scan_idx.saturating_add(1);
            }
        }

        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);

        let mut write_idx: usize = 0;
        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                let Some(InfosetNode::Element(ch)) = children.get(write_idx) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Fixed-binary sequence child disappeared after pre-scan",
                    ));
                };
                let ElementState::Value(ref val) = ch.state else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Fixed-binary sequence child value disappeared after pre-scan",
                    ));
                };
                match (step.codec, val) {
                    (
                        FixedBinaryScalarCodec::Int {
                            bits, byte_order, ..
                        },
                        v,
                    ) => {
                        let bits_usize = usize::from(bits);
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let raw_u64 = extract_binary_int_raw_u64(v).unwrap_or(0);
                        if bits_usize <= 8 {
                            self.writer.write_bits(raw_u64, bits_usize)?;
                        } else {
                            self.write_ordered_binary_int(raw_u64, bits_usize, swap)?;
                        }
                    }
                    (FixedBinaryScalarCodec::Float32 { byte_order }, DfdlValue::Float(f)) => {
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let ordered = encode_ieee_float32_bits(*f, swap);
                        self.writer.write_bits(u64::from(ordered), 32)?;
                    }
                    (FixedBinaryScalarCodec::Float64 { byte_order }, DfdlValue::Double(d)) => {
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let ordered = encode_ieee_float64_bits(*d, swap);
                        self.writer.write_bits(ordered, 64)?;
                    }
                    (
                        FixedBinaryScalarCodec::Bool {
                            bits,
                            byte_order,
                            true_rep,
                            false_rep,
                        },
                        DfdlValue::Boolean(b),
                    ) => {
                        let bits_usize = usize::from(bits);
                        let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                        let raw_val =
                            encode_binary_boolean_bits(*b, bits_usize, true_rep, false_rep);
                        self.write_ordered_binary_int(raw_val, bits_usize, swap)?;
                    }
                    (
                        FixedBinaryScalarCodec::FixedAsciiString {
                            byte_len,
                            pad_byte,
                            justification,
                            ..
                        },
                        DfdlValue::String(s),
                    ) => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        if s.len() == len_usize {
                            self.writer.write_bytes(s.as_bytes())?;
                        } else {
                            let mut stack_buf = [0u8; 64];
                            let mut heap_buf = Vec::new();
                            let dst: &mut [u8] = if let Some(sub) = stack_buf.get_mut(..len_usize) {
                                sub
                            } else {
                                heap_buf.resize(len_usize, 0);
                                heap_buf.as_mut_slice()
                            };
                            if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::InternalInvariant,
                                    "Fixed-binary ASCII padding rejected after pre-scan",
                                ));
                            }
                            self.writer.write_bytes(dst)?;
                        }
                    }
                    (
                        FixedBinaryScalarCodec::BinaryBcdCalendar { .. },
                        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_),
                    ) => {
                        let Some(step_term) = self.schema.semantic_term(step.term_id) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Term NodeId missing from compiled schema graph",
                            ));
                        };
                        let mut cal_buf = crate::infoset::IsoStackBuf::new();
                        let s = match val {
                            DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf),
                            DfdlValue::Date(d) => d.as_str_in(&mut cal_buf),
                            DfdlValue::Time(t) => t.as_str_in(&mut cal_buf),
                            _ => "",
                        };
                        self.unparse_binary_calendar_val(val, s, step_term)?;
                    }
                    _ => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Fixed-binary sequence value variant mismatch after pre-scan",
                        ));
                    }
                }
                write_idx = write_idx.saturating_add(1);
            }
        }

        self.child_cursor = self.child_cursor.saturating_add(scan_idx);
        *total_element_count = total_element_count.saturating_add(scan_idx);
        Ok(true)
    }

}

#[inline]
fn fixed_binary_value_fits_codec(
    codec: &crate::schema::semantic::FixedBinaryScalarCodec,
    val: &crate::infoset::DfdlValue,
) -> bool {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::schema::semantic::FixedBinaryScalarCodec;
    use crate::schema::types::TextJustification;

    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            let fits_signed = |v: i128| -> bool {
                if bits >= 64 {
                    return true;
                }
                let half = 1i128.checked_shl(u32::from(bits.saturating_sub(1))).unwrap_or(i128::MAX);
                let min = 0i128.saturating_sub(half);
                let max = half.saturating_sub(1);
                v >= min && v <= max
            };
            let fits_unsigned = |v: u64| -> bool {
                if bits >= 64 {
                    return true;
                }
                v <= (1u64 << u32::from(bits)).saturating_sub(1)
            };
            match (simple_type, val) {
                (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Short, DfdlValue::Short(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Int, DfdlValue::Int(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::Long, DfdlValue::Long(v)) => fits_signed(i128::from(*v)),
                (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
                    fits_unsigned(u64::from(*v))
                }
                (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => fits_unsigned(*v),
                _ => false,
            }
        }
        FixedBinaryScalarCodec::Float32 { .. } => matches!(val, DfdlValue::Float(_)),
        FixedBinaryScalarCodec::Float64 { .. } => matches!(val, DfdlValue::Double(_)),
        FixedBinaryScalarCodec::Bool { .. } => matches!(val, DfdlValue::Boolean(_)),
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => matches!(
            val,
            DfdlValue::String(s)
                if s.is_ascii()
                    && usize::try_from(byte_len).ok().is_some_and(|len| {
                        s.len() == len
                            || (pad_byte.is_some()
                                && justification != TextJustification::None
                                && s.len() < len)
                    })
        ),
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
                | (DfdlSimpleType::Date, DfdlValue::Date(_))
                | (DfdlSimpleType::Time, DfdlValue::Time(_))
        ),
    }
}
