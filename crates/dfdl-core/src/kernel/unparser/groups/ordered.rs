//! Ordered sequence group unparsing, separator emission, suppression policies, and suspension integration.
//!
//! Normative reference: [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).

extern crate alloc;
use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::ir::{
    CompiledElement, NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy,
    TermKind,
};
use crate::schema::semantic::{
    separator_obligation, DefaultSynthesisKind, DelimiterKind, OccurrencePlan,
    OccurrenceReprState, SeparatorContext, SequenceMemberPlan,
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

        if start_m_idx == 0
            && eval_ctx.term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered
        {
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
        let seq_plan = self.schema.sequence_plan(eval_ctx.term.id);
        let sep_is_dyn =
            seq_plan.is_some_and(|sp| matches!(sp.separator, DelimiterKind::Dynamic));
        let sep_policy = eval_ctx.term.properties.separator_suppression_policy;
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
            Vec::new()
        };

        for (rel_idx, &member_id) in member_slice.iter().enumerate() {
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let member_plan = seq_plan.and_then(|sp| sp.members.get(m_idx));
            let occ_plan = self.schema.occurrence_plan(member_id);
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx).copied().unwrap_or(false)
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
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)> {
        if ctx.sep_is_evaluated {
            return Ok((ctx.sep_opt.map(Cow::Borrowed), true));
        }
        match ctx.term.properties.separator_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(c)) => {
                Ok((Some(Cow::Borrowed(c.as_str())).filter(|s| !s.is_empty()), true))
            }
            Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                self.eval_dynamic_separator_ast(ctx, &expr.ast, start_m_idx)
            }
            None => match ctx.sep_opt {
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
    ) -> DFDLResult<(Option<Cow<'s, str>>, bool)> {
        let prev_idx = self.current_occurs_index;
        let prev_arr = self.in_array_context;
        self.current_occurs_index = ctx.seq_occurs_index;
        self.in_array_context = ctx.seq_in_array_context;
        let eval_res = {
            let mut expr_ctx = self.try_make_expr_context()?;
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
                ctx.term
                    .properties
                    .separator_str()
                    .filter(|s| !s.is_empty())
                    .map(Cow::Borrowed),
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
            .get_term(member.member_id)
            .is_some_and(|m| !matches!(m.kind, TermKind::Element(_)))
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
        let sep_policy = eval_ctx.term.properties.separator_suppression_policy;

        if let Some(m_term) = self.schema.get_term(member.member_id) {
            if let TermKind::Element(ref el) = m_term.kind {
                let ock = member
                    .occ_plan
                    .map_or(m_term.properties.occurs_count_kind, |occ| occ.occurs_count_kind);
                if ock == OccursCountKind::StopValue {
                    if el.min_occurs > 0 {
                        self.record_min_occurs_validation(el, 0);
                    }
                    return self.emit_stop_value_if_needed(
                        eval_ctx,
                        member.m_idx,
                        member.member_id,
                        total_element_count,
                        Some(out_segments),
                    );
                }
                if ock == OccursCountKind::Parsed
                    && !m_term.properties.is_hidden
                    && m_term.properties.output_value_calc_prop.is_none()
                {
                    if el.min_occurs > 0 {
                        self.record_min_occurs_validation(el, 0);
                    }
                    return Ok(false);
                }
                if ock == OccursCountKind::Expression
                    && !m_term.properties.is_hidden
                    && el.min_occurs == 0
                {
                    return Ok(false);
                }
                let is_optional_empty_elem = el.min_occurs == 0
                    && (!m_term.properties.is_hidden
                        || m_term.properties.output_value_calc_prop.is_none());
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
                    .get_term(member.member_id)
                    .is_some_and(|t| !matches!(t.kind, TermKind::Element(_)));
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
        let can_suppress_empty_member = match self.schema.get_term(member.member_id) {
            Some(m_term) if matches!(m_term.kind, TermKind::Element(_)) => {
                member.occ_plan.map_or_else(
                    || {
                        let TermKind::Element(ref el) = m_term.kind else {
                            return false;
                        };
                        el.min_occurs == 0
                            && !matches!(
                                m_term.properties.occurs_count_kind,
                                OccursCountKind::Expression | OccursCountKind::Fixed
                            )
                    },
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
        let Some(m_term) = self.schema.get_term(member.member_id) else {
            return Ok(None);
        };
        let TermKind::Element(ref el) = m_term.kind else {
            return Ok(None);
        };
        let ock = member
            .occ_plan
            .map_or(m_term.properties.occurs_count_kind, |occ| occ.occurs_count_kind);
        if !m_term.properties.is_hidden
            && matches!(ock, OccursCountKind::Parsed | OccursCountKind::Expression)
        {
            return Ok(None);
        }
        let is_arr = member
            .occ_plan
            .map_or(el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1), |occ| {
                occ.is_array
            });
        let eff_def = crate::kernel::unparser::effective_default_value(el, &m_term.properties);
        let default_synth = member.occ_plan.map(|occ| occ.default_synthesis);
        let synth_spec = if m_term.properties.is_hidden {
            let target_cnt = if m_term.properties.output_value_calc_prop.is_some() {
                el.min_occurs.max(1)
            } else {
                el.min_occurs
            };
            if target_cnt > 1
                || (target_cnt == 1
                    && is_arr
                    && ock == OccursCountKind::Implicit
                    && sep_opt.is_some())
            {
                let state = if m_term.properties.output_value_calc_prop.is_some() {
                    eff_def
                        .map(|dv| ElementState::Value(dv.clone()))
                        .or(Some(ElementState::NoValue))
                } else if default_synth == Some(DefaultSynthesisKind::Nil)
                    || (default_synth.is_none()
                        && el.is_nillable
                        && m_term.properties.use_nil_for_default())
                {
                    Some(ElementState::Nil)
                } else {
                    eff_def.map(|dv| ElementState::Value(dv.clone()))
                };
                Some((target_cnt, is_arr, true, state))
            } else {
                None
            }
        } else if el.min_occurs > 1
            || (el.min_occurs == 1
                && is_arr
                && ock == OccursCountKind::Implicit
                && sep_opt.is_some())
        {
            if m_term.properties.output_value_calc_prop.is_some() {
                let state = eff_def
                    .map(|dv| ElementState::Value(dv.clone()))
                    .or(Some(ElementState::NoValue));
                Some((el.min_occurs, is_arr, false, state))
            } else if default_synth == Some(DefaultSynthesisKind::Nil)
                || (default_synth.is_none()
                    && el.is_nillable
                    && m_term.properties.use_nil_for_default())
            {
                Some((el.min_occurs, is_arr, false, Some(ElementState::Nil)))
            } else if let Some(dv) = eff_def {
                Some((el.min_occurs, is_arr, false, Some(ElementState::Value(dv.clone()))))
            } else if self.element_can_default_complex(m_term) {
                Some((el.min_occurs, is_arr, false, None))
            } else {
                None
            }
        } else {
            None
        };

        let Some((synth_count, synth_is_array, synth_hidden, synth_state_opt)) = synth_spec else {
            return Ok(None);
        };
        if synth_hidden
            && synth_state_opt.is_none()
            && matches!(el.type_ir, crate::schema::ir::CompiledType::Simple(_))
        {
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
        let Some(member_term) = self.schema.get_term(member_id) else {
            return Ok(());
        };
        let TermKind::Element(ref el) = member_term.kind else {
            return Ok(());
        };
        let occ = self.schema.occurrence_plan(member_id);
        let ock = occ.map_or(member_term.properties.occurs_count_kind, |o| o.occurs_count_kind);
        if matches!(ock, OccursCountKind::Parsed | OccursCountKind::StopValue) {
            self.record_bounds_validation(el, children_count);
            return Ok(());
        }
        let is_expr_ock = ock == OccursCountKind::Expression;
        if is_expr_ock {
            self.record_bounds_validation(el, children_count);
        } else if let Some(max) = el.max_occurs {
            if children_count > max {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                        el.name.local_name,
                        parent_elem.name.clark_notation(),
                        el.name.clark_notation(),
                        children_count,
                        max
                    ),
                ));
            }
        }
        let eff_def =
            crate::kernel::unparser::effective_default_value(el, &member_term.properties);
        let can_use_nil_default = occ.map_or_else(
            || el.is_nillable && member_term.properties.use_nil_for_default(),
            |o| o.default_synthesis == DefaultSynthesisKind::Nil,
        );
        let can_def_complex = self.element_can_default_complex(member_term);
        let has_ovc = member_term.properties.output_value_calc_prop.is_some();
        if !is_expr_ock
            && children_count < el.min_occurs
            && eff_def.is_none()
            && !can_use_nil_default
            && !can_def_complex
            && !has_ovc
        {
            let unexp = parent_elem.children.get(self.child_cursor).map(|node| match node {
                InfosetNode::Element(e) => e.name.clark_notation(),
            });
            let needed = el.min_occurs.saturating_sub(children_count);
            let msg = if let Some(found) = unexp {
                alloc::format!(
                    "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                    el.name.clark_notation(),
                    needed,
                    found
                )
            } else {
                alloc::format!(
                    "Unparse Error: Expected element start event '{}' (Expected {} additional), received array end event / received element end event for '{}' (but found {} occurrences, at least {} required)",
                    el.name.clark_notation(),
                    needed,
                    parent_elem.name.clark_notation(),
                    children_count,
                    el.min_occurs
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
        }
        Ok(())
    }

    #[inline]
    fn record_min_occurs_validation(&mut self, el: &CompiledElement, count: usize) {
        if self.validation_mode != crate::kernel::ValidationMode::Off && count < el.min_occurs {
            let msg = alloc::format!(
                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                el.name.local_name, count, el.min_occurs
            );
            let _ = crate::util::try_push(
                &mut self.validation_errors,
                DFDLError::new(DFDLErrorKind::Validation, &msg),
            );
        }
    }

    #[inline]
    fn record_bounds_validation(&mut self, el: &CompiledElement, count: usize) {
        if self.validation_mode == crate::kernel::ValidationMode::Off {
            return;
        }
        self.record_min_occurs_validation(el, count);
        if let Some(max) = el.max_occurs {
            if count > max {
                let msg = alloc::format!(
                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                    el.name.local_name, count, max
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
        let term = eval_ctx.term;
        let sep_opt = eval_ctx.sep_opt;
        let sep_pos = eval_ctx.sep_pos;
        let sep_policy = term.properties.separator_suppression_policy;
        let member_id = slice_info.member_id;
        let c_start = slice_info.c_start;
        let c_end = slice_info.c_end;
        let is_array = slice_info.is_array;
        let min_occurs = slice_info.min_occurs;
        let has_subsequent_output = slice_info.has_subsequent_output;
        let children_count = c_end.saturating_sub(c_start);
        let sep_is_dyn = self.schema.sequence_plan(term.id).map_or_else(
            || {
                term.properties
                    .separator_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression)
            },
            |sp| matches!(sp.separator, DelimiterKind::Dynamic),
        );
        let can_suspend = self.schema.term_can_suspend_refined(member_id);
        let occ_plan = self.schema.occurrence_plan(member_id);
        let ock = occ_plan.map_or_else(
            || {
                self.schema
                    .get_term(member_id)
                    .map_or(OccursCountKind::Implicit, |t| t.properties.occurs_count_kind)
            },
            |occ| occ.occurs_count_kind,
        );
        let is_stop_value = ock == OccursCountKind::StopValue;
        let has_following_output_or_stop = has_subsequent_output || is_stop_value;
        let ock_is_expr_or_fixed =
            matches!(ock, OccursCountKind::Expression | OccursCountKind::Fixed);
        let is_non_repr_ivc = self.schema.get_term(member_id).is_some_and(|m| {
            m.properties.input_value_calc_prop.is_some()
                || (matches!(m.kind, TermKind::Element(_))
                    && !self.schema.term_has_representation(member_id))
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
            if let Some(m_term) = self.schema.get_term(member.member_id) {
                if let TermKind::Element(ref el) = m_term.kind {
                    let ock = member
                        .occ_plan
                        .map_or(m_term.properties.occurs_count_kind, |o| o.occurs_count_kind);
                    if !matches!(
                        ock,
                        OccursCountKind::Parsed
                            | OccursCountKind::StopValue
                            | OccursCountKind::Expression
                    ) {
                        let eff_def = crate::kernel::unparser::effective_default_value(
                            el,
                            &m_term.properties,
                        );
                        let synth_opt = if m_term.properties.output_value_calc_prop.is_some() {
                            Some(Some(
                                eff_def
                                    .map(|dv| ElementState::Value(dv.clone()))
                                    .unwrap_or(ElementState::NoValue),
                            ))
                        } else if el.is_nillable && m_term.properties.use_nil_for_default() {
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
                                    elem_name: &el.name,
                                    start_occ: children_count,
                                    end_occ: min_occurs,
                                    is_array,
                                    is_hidden: m_term.properties.is_hidden,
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
        term: &crate::schema::CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
    ) -> DFDLResult<()> {
        use crate::schema::ir::{CompiledType, LengthKind, LengthUnits, Representation, SequenceKind};
        if seq.members.len() < 2
            || term.properties.sequence_kind != SequenceKind::Ordered
            || !term.properties.separator_str().is_none_or(str::is_empty)
        {
            return Ok(());
        }
        let mut known_bit_pos = self.writer.position().0;
        let mut known_bit_order = self.writer.bit_order();
        for &mid in &seq.members {
            let Some(mterm) = self.schema.get_term(mid) else {
                break;
            };
            let TermKind::Element(ref el) = mterm.kind else {
                break;
            };
            let props = &mterm.properties;
            let Some(explicit_len) = props.length else {
                break;
            };
            if el.min_occurs != 1
                || el.max_occurs != Some(1)
                || !matches!(el.type_ir, CompiledType::Simple(_))
                || el.is_nillable
                || props.representation != Representation::Binary
                || props.length_kind != LengthKind::Explicit
                || props.input_value_calc_prop.is_some()
                || props.output_value_calc_prop.is_some()
                || !props.initiator_str().is_none_or(str::is_empty)
                || !props.terminator_str().is_none_or(str::is_empty)
            {
                break;
            }
            let framing = self.require_framing_plan(mid)?;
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
            let len_bits = match props.length_units {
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
        term: &crate::schema::CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
        parent_elem: &InfosetElement,
    ) -> DFDLResult<()> {
        self.precheck_sequence_bit_order_boundaries(term, seq)?;
        let saved_delims_len = self.active_delimiters.len();
        self.sequence_depth = self.sequence_depth.saturating_add(1);
        let seq_res = (|| -> DFDLResult<()> {
            if let Some(sep) = term.properties.separator_str() {
                if !sep.is_empty() {
                    let is_dyn = term
                        .properties
                        .separator_prop
                        .as_ref()
                        .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                    match self.extract_delimiter_tokens("separator", sep, &term.properties) {
                        Ok(sep_tokens) => {
                            self.active_delimiters
                                .extend(sep_tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
                        }
                        Err(e) if is_dyn && e.is_suspension_retryable() => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            if let Some(term_str) = term.properties.terminator_str() {
                if !term_str.is_empty() {
                    let is_dyn = term
                        .properties
                        .terminator_prop
                        .as_ref()
                        .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                    match self.extract_delimiter_tokens("terminator", term_str, &term.properties) {
                        Ok(term_tokens) => {
                            self.active_delimiters
                                .extend(term_tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
                        }
                        Err(e) if is_dyn && e.is_suspension_retryable() => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            let sep_opt = term.properties.separator_str().filter(|s| !s.is_empty());
            let sep_pos = term.properties.separator_position;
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
        let seq_term = seq_args.term;
        let sep_pos = seq_args.sep_pos;
        let Some(sep) = seq_args.sep_opt else {
            return Ok(false);
        };
        let seq_policy = seq_term.properties.separator_suppression_policy;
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
        let Some(m_term) = self.schema.get_term(member_id) else {
            return Ok(false);
        };
        if m_term.properties.occurs_count_kind != OccursCountKind::Implicit
            || !self.schema.term_has_representation(member_id)
        {
            return Ok(false);
        }
        let TermKind::Element(ref el) = m_term.kind else {
            return Ok(false);
        };
        let Some(max) = el.max_occurs else {
            return Ok(false);
        };
        if present_count < max && present_count == 0 && max == 1 {
            // Single-slot absent elements keep their existing `unparse_term` empty handling.
            return Ok(false);
        }
        let sep_is_dyn = self.schema.sequence_plan(seq_term.id).map_or_else(
            || {
                seq_term
                    .properties
                    .separator_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression)
            },
            |sp| matches!(sp.separator, DelimiterKind::Dynamic),
        );
        for slot in present_count..max {
            if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                    && *total_element_count > 0)
                || sep_pos == crate::schema::ir::SeparatorPosition::Postfix
            {
                let cp = self.checkpoint_for_suspension();
                if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                    if sep_is_dyn && is_suspendable_ovc_error(&err) {
                        if let Some((m_idx, out_segs, did_susp)) = susp_ctx.take() {
                            self.rollback_for_suspension(&cp, true)?;
                            let is_postfix =
                                sep_pos == crate::schema::ir::SeparatorPosition::Postfix;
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
        props: &crate::schema::ResolvedProperties,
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
            self.eval_first_delimiter_alt(delim, props)?
        };
        if first_alt.is_empty()
            || (!crate::kernel::unparser::framing::delimiter_has_raw_byte_entity(&first_alt)
                && crate::kernel::unparser::framing::decode_unparse_delimiter(&first_alt, "\n").is_empty())
        {
            return Ok(());
        }
        self.align_for_delimiter(props)?;
        self.ensure_bit_order(props.bit_order)?;
        self.write_delimiter_first_alt(&first_alt, props)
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
        let res = self.write_delimiter_with_mta(
            sep,
            &seq_args.term.properties,
            seq_args.sep_is_evaluated,
        );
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
        use crate::infoset::{DfdlSimpleType, DfdlValue};
        use crate::io::traits::{BitOrder, ByteOrder};
        use crate::schema::semantic::FixedBinaryScalarCodec;

        if self.force_general_exec {
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(eval_ctx.term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            return Ok(false);
        };
        if self.validation_mode != crate::kernel::ValidationMode::Off && fb.any_step_has_facets {
            return Ok(false);
        }
        if self.writer.bit_order() != fb.bit_order
            || !self
                .writer
                .position()
                .0
                .is_multiple_of(fb.required_alignment_bits)
        {
            return Ok(false);
        }

        let Some(children) = eval_ctx.parent_elem.children.get(self.child_cursor..) else {
            return Ok(false);
        };

        // Read-only validation pre-scan: ensure every child matches step QName, type, and fits cleanly
        // before mutating the bitstream writer or advancing `child_cursor`.
        let mut scan_idx: usize = 0;
        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                let Some(InfosetNode::Element(ch)) = children.get(scan_idx) else {
                    return Ok(false);
                };
                if ch.name.local_name != step.name.local_name
                    || ch.name.namespace != step.name.namespace
                    || !ch.children.is_empty()
                {
                    return Ok(false);
                }
                let ElementState::Value(ref val) = ch.state else {
                    return Ok(false);
                };
                if !fixed_binary_value_fits_codec(&step.codec, val) {
                    return Ok(false);
                }
                scan_idx = scan_idx.saturating_add(1);
            }
        }

        let is_msbf = fb.bit_order == BitOrder::MostSignificantBitFirst;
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
                        let swap = byte_order == ByteOrder::LittleEndian && is_msbf;
                        let raw_u64 = match v {
                            DfdlValue::Byte(x) => u64::from(*x as u8),
                            DfdlValue::Short(x) => u64::from(*x as u16),
                            DfdlValue::Int(x) => u64::from(*x as u32),
                            DfdlValue::Long(x) => *x as u64,
                            DfdlValue::UnsignedByte(x) => u64::from(*x),
                            DfdlValue::UnsignedShort(x) => u64::from(*x),
                            DfdlValue::UnsignedInt(x) => u64::from(*x),
                            DfdlValue::UnsignedLong(x) => *x,
                            _ => 0,
                        };
                        if bits_usize <= 8 {
                            self.writer.write_bits(raw_u64, bits_usize)?;
                        } else {
                            self.write_ordered_binary_int(raw_u64, bits_usize, swap)?;
                        }
                    }
                    (FixedBinaryScalarCodec::Float32 { byte_order }, DfdlValue::Float(f)) => {
                        let swap = byte_order == ByteOrder::LittleEndian && is_msbf;
                        let raw_bits = f.to_bits();
                        let ordered = if swap { raw_bits.swap_bytes() } else { raw_bits };
                        self.writer.write_bits(u64::from(ordered), 32)?;
                    }
                    (FixedBinaryScalarCodec::Float64 { byte_order }, DfdlValue::Double(d)) => {
                        let swap = byte_order == ByteOrder::LittleEndian && is_msbf;
                        let raw_bits = d.to_bits();
                        let ordered = if swap { raw_bits.swap_bytes() } else { raw_bits };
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
                        let swap = byte_order == ByteOrder::LittleEndian && is_msbf;
                        let mask = if bits_usize >= 64 {
                            u64::MAX
                        } else {
                            (1u64 << bits_usize).wrapping_sub(1)
                        };
                        let raw_val = if *b {
                            if let Some(t) = true_rep {
                                t
                            } else {
                                false_rep.map_or(1 & mask, |f| (!f) & mask)
                            }
                        } else if let Some(f) = false_rep {
                            f
                        } else {
                            true_rep.map_or(0, |t| if t == 0 { (!t) & mask } else { 0 })
                        };
                        self.write_ordered_binary_int(raw_val, bits_usize, swap)?;
                    }
                    (FixedBinaryScalarCodec::FixedAsciiString { .. }, DfdlValue::String(s)) => {
                        self.writer.write_bytes(s.as_bytes())?;
                    }
                    (
                        FixedBinaryScalarCodec::BinaryBcdCalendar { .. },
                        DfdlValue::DateTime(s) | DfdlValue::Date(s) | DfdlValue::Time(s),
                    ) => {
                        let step_term = self.schema.get_term(step.term_id).ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Missing CompiledTerm for FixedBinaryFieldStep calendar field",
                            )
                        })?;
                        self.unparse_binary_calendar_val(val, s, &step_term.properties)?;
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
        let _ = DfdlSimpleType::Int;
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
        FixedBinaryScalarCodec::FixedAsciiString { byte_len, .. } => {
            matches!(val, DfdlValue::String(s) if usize::try_from(byte_len).ok() == Some(s.len()) && s.is_ascii())
        }
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (DfdlSimpleType::DateTime, DfdlValue::DateTime(_))
                | (DfdlSimpleType::Date, DfdlValue::Date(_))
                | (DfdlSimpleType::Time, DfdlValue::Time(_))
        ),
    }
}
