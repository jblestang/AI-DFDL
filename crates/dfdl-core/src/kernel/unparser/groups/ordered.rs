extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::ir::{NodeId, TermKind};

use super::{
    is_suspendable_ovc_error, term_can_suspend, term_is_empty_statement_sequence,
    MissingOccurrenceRequest, MissingSynthSuspCtx, OrderedTailContinuation, ReplayMode,
    SequenceUnparseArgs, TailCaptureOrigin,
};
use crate::kernel::unparser::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    pub(crate) fn unparse_sequence_members(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        start_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let SequenceUnparseArgs {
            term,
            seq,
            parent_elem,
            sep_opt,
            sep_pos,
            seq_occurs_index,
            seq_in_array_context,
            sep_is_evaluated,
        } = *ctx;
        // Evaluate any dynamic sequence separator expression once in the sequence's own occursIndex scope.
        let evaluated_sep_owned;
        let (sep_opt, sep_is_evaluated) = if sep_is_evaluated {
            (sep_opt, true)
        } else {
            match term.properties.separator_prop.as_ref() {
                Some(crate::schema::ir::DfdlProp::Constant(c)) => {
                    (Some(c.as_str()).filter(|s| !s.is_empty()), true)
                }
                Some(crate::schema::ir::DfdlProp::Expression(expr)) => {
                    let prev_idx = self.current_occurs_index;
                    let prev_arr = self.in_array_context;
                    self.current_occurs_index = seq_occurs_index;
                    self.in_array_context = seq_in_array_context;
                    let eval_res = {
                        let mut expr_ctx = self.make_expr_context();
                        crate::expr::eval_expr(&expr.ast, &mut expr_ctx)
                    };
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    match eval_res {
                        Ok(val) => {
                            evaluated_sep_owned = crate::kernel::unparser::value_into_string(val);
                            crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                                "separator",
                                &evaluated_sep_owned,
                            )?;
                            (Some(evaluated_sep_owned.as_str()).filter(|s| !s.is_empty()), true)
                        }
                        Err(e)
                            if is_suspendable_ovc_error(&e) && start_m_idx < seq.members.len() =>
                        {
                            (term.properties.separator_str().filter(|s| !s.is_empty()), false)
                        }
                        Err(e) => return Err(e),
                    }
                }
                None => match sep_opt {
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
                            let prev_idx = self.current_occurs_index;
                            let prev_arr = self.in_array_context;
                            self.current_occurs_index = seq_occurs_index;
                            self.in_array_context = seq_in_array_context;
                            let eval_res = {
                                let mut expr_ctx = self.make_expr_context();
                                crate::expr::eval_expr(&ast, &mut expr_ctx)
                            };
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            match eval_res {
                                Ok(val) => {
                                    evaluated_sep_owned = crate::kernel::unparser::value_into_string(val);
                                    crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                                        "separator",
                                        &evaluated_sep_owned,
                                    )?;
                                    (
                                        Some(evaluated_sep_owned.as_str())
                                            .filter(|s| !s.is_empty()),
                                        true,
                                    )
                                }
                                Err(e)
                                    if is_suspendable_ovc_error(&e)
                                        && start_m_idx < seq.members.len() =>
                                {
                                    (term.properties.separator_str().filter(|s| !s.is_empty()), false)
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        crate::expr::PropertySyntax::Literal(lit) => {
                            (Some(lit).filter(|s| !s.is_empty()), true)
                        }
                        crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(
                                unterminated,
                            ));
                        }
                    },
                    None => (None, false),
                },
            }
        };
        let eval_ctx = SequenceUnparseArgs {
            sep_opt,
            sep_is_evaluated,
            ..*ctx
        };

        if start_m_idx == 0
            && term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered
        {
            return self.unparse_unordered_sequence_members(&eval_ctx, total_element_count);
        }

        let Some(member_slice) = seq.members.get(start_m_idx..) else {
            return Ok(());
        };
        let needs_trailing_check = sep_opt.is_some()
            && term.properties.separator_suppression_policy
                != crate::schema::ir::SeparatorSuppressionPolicy::Never;
        let subsequent_flags = if needs_trailing_check {
            self.compute_subsequent_output_flags(
                parent_elem,
                member_slice,
                self.child_cursor,
                term.properties.separator_suppression_policy,
            )
        } else {
            Vec::new()
        };
        for (rel_idx, &member_id) in member_slice.iter().enumerate() {
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx).copied().unwrap_or(false)
            } else {
                true
            };
            let cap_for_following_sibling = self.schema.get_term(member_id).and_then(|m_term| {
                if let TermKind::Element(ref el) = m_term.kind {
                    if let Some(max) = el.max_occurs {
                        let rem = member_slice.get(rel_idx.saturating_add(1)..).unwrap_or(&[]);
                        let mut visited = Vec::new();
                        if rem.iter().any(|&next_id| {
                            visited.clear();
                            self.term_can_match_element_name(next_id, &m_term.name, &mut visited)
                        }) {
                            return Some(max);
                        }
                    }
                }
                None
            });
            let (c_start, c_end) =
                self.find_child_elements_range_capped(parent_elem, member_id, cap_for_following_sibling);
            let children_count = c_end.saturating_sub(c_start);
            let is_non_repr_ivc = self
                .schema
                .get_term(member_id)
                .is_some_and(|m| {
                    m.properties.input_value_calc_prop.is_some()
                        || (!self.schema.term_has_representation(member_id)
                            && !term_is_empty_statement_sequence(self.schema, member_id, 0))
                });
            if is_non_repr_ivc {
                let can_susp_ivc = term_can_suspend(self.schema, member_id, 0);
                if self
                    .schema
                    .get_term(member_id)
                    .is_some_and(|m| !matches!(m.kind, TermKind::Element(_)))
                {
                    let start_child_cursor = self.child_cursor;
                    let writer_cp = self.writer.checkpoint();
                    let vmap_cp = if can_susp_ivc {
                        self.active_variable_map
                            .as_ref()
                            .map(crate::expr::variables::VariableMap::checkpoint)
                    } else {
                        None
                    };
                    let ovc_snap = can_susp_ivc.then(|| self.ovc_values.clone());
                    let val_err_len = self.validation_errors.len();
                    let warn_len = self.warnings.len();
                    let term_res = self.unparse_term(member_id, parent_elem);
                    if let Err(err) = term_res {
                        if can_susp_ivc && is_suspendable_ovc_error(&err) {
                            if let (Some(ref mut vm), Some(cp)) =
                                (&mut self.active_variable_map, vmap_cp)
                            {
                                vm.rollback(cp);
                            }
                            if let Some(snap) = ovc_snap {
                                self.ovc_values = snap;
                            }
                            self.validation_errors.truncate(val_err_len);
                            self.warnings.truncate(warn_len);
                            self.child_cursor =
                                self.skip_term_children(member_id, parent_elem, start_child_cursor);
                            return self.suspend_ovc_and_capture_tail(
&eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: None,
    child_elem: None,
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                        }
                        return Err(err);
                    }
                    continue;
                }
                let is_arr_ivc = children_count > 1
                    || self.schema.get_term(member_id).is_some_and(|m_term| {
                        matches!(
                            m_term.kind,
                            TermKind::Element(ref el)
                                if el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1)
                        )
                    });
                if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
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
                        let writer_cp = self.writer.checkpoint();
                        let vmap_cp = if can_susp_ivc {
                            self.active_variable_map
                                .as_ref()
                                .map(crate::expr::variables::VariableMap::checkpoint)
                        } else {
                            None
                        };
                        let ovc_snap = can_susp_ivc.then(|| self.ovc_values.clone());
                        let val_err_len = self.validation_errors.len();
                        let warn_len = self.warnings.len();
                        let elem_res =
                            self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                        self.current_occurs_index = prev_idx;
                        self.in_array_context = prev_arr;
                        if let Err(err) = elem_res {
                            if can_susp_ivc && is_suspendable_ovc_error(&err) {
                                if let (Some(ref mut vm), Some(cp)) =
                                    (&mut self.active_variable_map, vmap_cp)
                                {
                                    vm.rollback(cp);
                                }
                                if let Some(snap) = ovc_snap {
                                    self.ovc_values = snap;
                                }
                                self.validation_errors.truncate(val_err_len);
                                self.warnings.truncate(warn_len);
                                let rem = suspensions::RemainingMemberSlice {
                                    member_id,
                                    c_start,
                                    next_child_idx: idx.saturating_add(1),
                                    c_end,
                                    is_array: is_arr_ivc,
                                    min_occurs: 0,
                                    has_subsequent_output,
                                };
                                return self.suspend_ovc_and_capture_tail(
&eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                            }
                            return Err(err);
                        }
                    }
                }
                continue;
            }
            if children_count == 0 {
                if self.schema.get_term(member_id).is_some_and(|m| {
                    m.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::StopValue
                }) {
                    if let Some(m_term) = self.schema.get_term(member_id) {
                        if let TermKind::Element(ref el) = m_term.kind {
                            if el.min_occurs > 0 && self.validation_mode != crate::kernel::ValidationMode::Off {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs 0 times, less than minOccurs {}",
                                    el.name.local_name, el.min_occurs
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        }
                    }
                    if self.emit_stop_value_if_needed(
                        &eval_ctx,
                        m_idx,
                        member_id,
                        total_element_count,
                        Some(out_segments),
                    )? {
                        return Ok(());
                    }
                    continue;
                }
                if let Some(m_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = m_term.kind {
                        if m_term.properties.occurs_count_kind
                            == crate::schema::ir::OccursCountKind::Parsed
                            && !m_term.properties.is_hidden
                            && m_term.properties.output_value_calc_prop.is_none()
                        {
                            if el.min_occurs > 0
                                && self.validation_mode != crate::kernel::ValidationMode::Off
                            {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs 0 times, less than minOccurs {}",
                                    el.name.local_name, el.min_occurs
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                            continue;
                        }
                    }
                }
                let is_optional_empty_elem = if let Some(m_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = m_term.kind {
                        if m_term.properties.occurs_count_kind
                            == crate::schema::ir::OccursCountKind::Expression
                            && !m_term.properties.is_hidden
                            && el.min_occurs == 0
                        {
                            continue;
                        }
                        el.min_occurs == 0
                            && (!m_term.properties.is_hidden
                                || m_term.properties.output_value_calc_prop.is_none())
                    } else {
                        false
                    }
                } else {
                    false
                };
                if is_optional_empty_elem {
                    let is_trailing = !has_subsequent_output;
                    let suppress = match term.properties.separator_suppression_policy {
                        crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            is_trailing
                        }
                    };
                    if suppress && sep_opt.is_some() {
                        continue;
                    }
                    if !suppress {
                        let mut did_susp = false;
                        if self.emit_omitted_implicit_slots(
                            &eval_ctx,
                            member_id,
                            0,
                            has_subsequent_output,
                            total_element_count,
                            Some((m_idx, out_segments, &mut did_susp)),
                        )? {
                            if did_susp {
                                return Ok(());
                            }
                            continue;
                        }
                    }
                }

                // Synthesize multi-occurrence absent defaults/hidden/nil/OVC/complex arrays directly in groups.rs
                // so per-occurrence sequence separators are emitted between every item (DFDL §14.2 / §16).
                if let Some((synth_count, synth_is_array, synth_hidden, synth_state_opt)) =
                    self.schema.get_term(member_id).and_then(|m_term| {
                        let TermKind::Element(ref el) = m_term.kind else {
                            return None;
                        };
                        if !m_term.properties.is_hidden
                            && matches!(
                                m_term.properties.occurs_count_kind,
                                crate::schema::ir::OccursCountKind::Parsed
                                    | crate::schema::ir::OccursCountKind::Expression
                            )
                        {
                            return None;
                        }
                        let is_arr =
                            el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1);
                        let eff_def = crate::kernel::unparser::effective_default_value(el, &m_term.properties);
                        if m_term.properties.is_hidden {
                            let target_cnt = if m_term.properties.output_value_calc_prop.is_some() {
                                el.min_occurs.max(1)
                            } else {
                                el.min_occurs
                            };
                            if target_cnt > 1
                                || (target_cnt == 1
                                    && is_arr
                                    && m_term.properties.occurs_count_kind
                                        == crate::schema::ir::OccursCountKind::Implicit
                                    && sep_opt.is_some())
                            {
                                let state = if m_term.properties.output_value_calc_prop.is_some() {
                                    eff_def
                                        .map(|dv| ElementState::Value(dv.clone()))
                                        .or(Some(ElementState::NoValue))
                                } else if el.is_nillable && m_term.properties.use_nil_for_default() {
                                    Some(ElementState::Nil)
                                } else {
                                    eff_def.map(|dv| ElementState::Value(dv.clone()))
                                };
                                Some(Ok::<_, crate::error::DFDLError>((
                                    target_cnt,
                                    is_arr,
                                    true,
                                    state,
                                )))
                            } else {
                                None
                            }
                        } else if el.min_occurs > 1
                            || (el.min_occurs == 1
                                && is_arr
                                && m_term.properties.occurs_count_kind
                                    == crate::schema::ir::OccursCountKind::Implicit
                                && sep_opt.is_some())
                        {
                            if m_term.properties.output_value_calc_prop.is_some() {
                                let state = eff_def
                                    .map(|dv| ElementState::Value(dv.clone()))
                                    .or(Some(ElementState::NoValue));
                                Some(Ok((el.min_occurs, is_arr, false, state)))
                            } else if el.is_nillable && m_term.properties.use_nil_for_default() {
                                Some(Ok((el.min_occurs, is_arr, false, Some(ElementState::Nil))))
                            } else if let Some(dv) = eff_def {
                                Some(Ok((el.min_occurs, is_arr, false, Some(ElementState::Value(dv.clone())))))
                            } else if self.element_can_default_complex(m_term) {
                                Some(Ok((el.min_occurs, is_arr, false, None)))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    })
                    .transpose()?
                {
                    if synth_hidden
                        && synth_state_opt.is_none()
                        && self.schema.get_term(member_id).is_some_and(|t| {
                            matches!(
                                t.kind,
                                TermKind::Element(ref el)
                                    if matches!(el.type_ir, crate::schema::ir::CompiledType::Simple(_))
                            )
                        })
                    {
                        let ename = self
                            .schema
                            .get_term(member_id)
                            .map_or("element", |t| t.name.local_name.as_str());
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Required hidden simple element '{}' has no value and no default",
                                ename
                            ),
                        ));
                    }
                    let m_name = self
                        .schema
                        .get_term(member_id)
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| crate::types::QName::local("item"));
                    if self.emit_missing_element_occurrences(
&eval_ctx,
MissingOccurrenceRequest {
    member_id,
    elem_name: &m_name,
    start_occ: 0,
    end_occ: synth_count,
    is_array: synth_is_array,
    is_hidden: synth_hidden,
    synth_state_opt,
},
total_element_count,
Some(MissingSynthSuspCtx::Ordered {
                            eval_args: &eval_ctx,
                            m_idx,
                            has_subsequent_output,
                            out_segs: out_segments,
                        }),)? {
                        return Ok(());
                    }
                    let mut did_susp = false;
                    let _ = self.emit_omitted_implicit_slots(
                        &eval_ctx,
                        member_id,
                        synth_count,
                        has_subsequent_output,
                        total_element_count,
                        Some((m_idx, out_segments, &mut did_susp)),
                    )?;
                    if did_susp {
                        return Ok(());
                    }
                    continue;
                }

                let sep_is_dyn = term
                    .properties
                    .separator_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression);
                let can_suspend = term_can_suspend(self.schema, member_id, 0);
                let vmap_cp = if can_suspend || sep_is_dyn {
                    self.active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::checkpoint)
                } else {
                    None
                };
                let ovc_snap = (can_suspend || sep_is_dyn).then(|| self.ovc_values.clone());
                let val_err_len = self.validation_errors.len();
                let warn_len = self.warnings.len();
                let start_child_cursor = self.child_cursor;
                let pre_sep_cp = self.writer.checkpoint();
                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && *total_element_count > 0)
                    {
                        let skipped = if self.skip_next_leading_sep {
                            self.skip_next_leading_sep = false;
                            None
                        } else {
                            self.write_sequence_separator(&eval_ctx, sep).err()
                        };
                        if let Some(err) = skipped {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                self.writer.rollback(pre_sep_cp)?;
                                if let (Some(ref mut vm), Some(cp)) =
                                    (&mut self.active_variable_map, vmap_cp)
                                {
                                    vm.rollback(cp);
                                }
                                if let Some(snap) = ovc_snap {
                                    self.ovc_values = snap;
                                }
                                self.validation_errors.truncate(val_err_len);
                                self.warnings.truncate(warn_len);
                                return self.suspend_ovc_and_capture_tail(
&eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: None,
    child_elem: None,
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                            }
                            return Err(err);
                        }
                    }
                }
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                let term_res = self.unparse_term(member_id, parent_elem);
                if let Err(err) = term_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        if let (Some(ref mut vm), Some(cp)) = (&mut self.active_variable_map, vmap_cp) {
                            vm.rollback(cp);
                        }
                        if let Some(snap) = ovc_snap {
                            self.ovc_values = snap;
                        }
                        self.validation_errors.truncate(val_err_len);
                        self.warnings.truncate(warn_len);
                        let is_non_elem = self.schema.get_term(member_id).is_some_and(|t| {
                            !matches!(t.kind, TermKind::Element(_))
                        });
                        if is_non_elem {
                            self.child_cursor = self.skip_term_children(
                                member_id,
                                parent_elem,
                                start_child_cursor,
                            );
                        }
                        return self.suspend_ovc_and_capture_tail(
&eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: None,
    child_elem: None,
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                    }
                    return Err(err);
                }
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                let can_suppress_empty_member = match self.schema.get_term(member_id).map(|t| &t.kind) {
                    Some(TermKind::Element(el)) => {
                        el.min_occurs == 0
                            && !matches!(
                                self.schema
                                    .get_term(member_id)
                                    .map(|t| t.properties.occurs_count_kind),
                                Some(
                                    crate::schema::ir::OccursCountKind::Expression
                                        | crate::schema::ir::OccursCountKind::Fixed
                                )
                            )
                    }
                    _ => !term_is_empty_statement_sequence(self.schema, member_id, 0),
                };
                let suppress_empty_member = sep_opt.is_some()
                    && bits_written == 0
                    && can_suppress_empty_member
                    && match term.properties.separator_suppression_policy {
                        crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            !has_subsequent_output
                        }
                    };
                if suppress_empty_member {
                    self.writer.rollback(pre_sep_cp)?;
                    continue;
                }
                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                        let post_vmap_cp = if sep_is_dyn {
                            self.active_variable_map
                                .as_ref()
                                .map(crate::expr::variables::VariableMap::checkpoint)
                        } else {
                            None
                        };
                        let post_ovc_snap = sep_is_dyn.then(|| self.ovc_values.clone());
                        let post_val_err_len = self.validation_errors.len();
                        let post_warn_len = self.warnings.len();
                        let post_sep_cp = self.writer.checkpoint();
                        if let Err(err) = self.write_sequence_separator(&eval_ctx, sep) {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                self.writer.rollback(post_sep_cp)?;
                                if let (Some(ref mut vm), Some(cp)) =
                                    (&mut self.active_variable_map, post_vmap_cp)
                                {
                                    vm.rollback(cp);
                                }
                                if let Some(snap) = post_ovc_snap {
                                    self.ovc_values = snap;
                                }
                                self.validation_errors.truncate(post_val_err_len);
                                self.warnings.truncate(post_warn_len);
                                return self.suspend_ovc_and_capture_tail(
&eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: None,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                            }
                            return Err(err);
                        }
                    }
                }
                *total_element_count = total_element_count.saturating_add(1);
            } else {
                if let Some(member_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = member_term.kind {
                        let eff_def =
                            crate::kernel::unparser::effective_default_value(el, &member_term.properties);
                        if !matches!(
                            member_term.properties.occurs_count_kind,
                            crate::schema::ir::OccursCountKind::Parsed
                                | crate::schema::ir::OccursCountKind::StopValue
                        ) {
                            let is_expr_ock = member_term.properties.occurs_count_kind
                                == crate::schema::ir::OccursCountKind::Expression;
                            if is_expr_ock {
                                if self.validation_mode != crate::kernel::ValidationMode::Off {
                                    if children_count < el.min_occurs {
                                        let msg = alloc::format!(
                                            "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                            el.name.local_name, children_count, el.min_occurs
                                        );
                                        let _ = crate::util::try_push(
                                            &mut self.validation_errors,
                                            DFDLError::new(DFDLErrorKind::Validation, &msg),
                                        );
                                    }
                                    if let Some(max) = el.max_occurs {
                                        if children_count > max {
                                            let msg = alloc::format!(
                                                "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                                el.name.local_name, children_count, max
                                            );
                                            let _ = crate::util::try_push(
                                                &mut self.validation_errors,
                                                DFDLError::new(DFDLErrorKind::Validation, &msg),
                                            );
                                        }
                                    }
                                }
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
                            let can_use_nil_default =
                                el.is_nillable && member_term.properties.use_nil_for_default();
                            let can_def_complex = self.element_can_default_complex(member_term);
                            let has_ovc = member_term.properties.output_value_calc_prop.is_some();
                            if !is_expr_ock
                                && children_count < el.min_occurs
                                && eff_def.is_none()
                                && !can_use_nil_default
                                && !can_def_complex
                                && !has_ovc
                            {
                                let unexp = parent_elem.children.get(self.child_cursor).map(
                                    |node| match node {
                                        InfosetNode::Element(e) => e.name.clark_notation(),
                                    },
                                );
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
                        } else if self.validation_mode != crate::kernel::ValidationMode::Off {
                            if children_count < el.min_occurs {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                    el.name.local_name, children_count, el.min_occurs
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                            if let Some(max) = el.max_occurs {
                                if children_count > max {
                                    let msg = alloc::format!(
                                        "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                        el.name.local_name, children_count, max
                                    );
                                    let _ = crate::util::try_push(
                                        &mut self.validation_errors,
                                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                                    );
                                }
                            }
                        }
                    }
                }
                let member_term = self.schema.get_term(member_id);
                let is_array = children_count > 1
                    || member_term.is_some_and(|m_term| match m_term.kind {
                        TermKind::Element(ref el) => {
                            el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1)
                        }
                        _ => false,
                    });
                let min_occurs = member_term
                    .and_then(|m| match m.kind {
                        TermKind::Element(ref el) => Some(el.min_occurs),
                        _ => None,
                    })
                    .unwrap_or(1);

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
        }
        Ok(())
    }

    pub(super) fn current_ovc_base_path(&self) -> crate::types::InfosetPath {
        let mut base_path = self.base_path.clone();
        for (seg, ns, idx) in &self.path_stack {
            let _ = base_path.try_push_step(crate::kernel::unparser::path_step_from_stack(seg, ns, *idx));
        }
        base_path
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
        let SequenceUnparseArgs {
            term,
            seq: _,
            parent_elem,
            sep_opt,
            sep_pos,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        let suspensions::RemainingMemberSlice {
            member_id,
            c_start,
            next_child_idx,
            c_end,
            is_array,
            min_occurs,
            has_subsequent_output,
        } = slice_info;
        let children_count = c_end.saturating_sub(c_start);
        let sep_is_dyn = term
            .properties
            .separator_prop
            .as_ref()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
        let can_suspend = term_can_suspend(self.schema, member_id, 0);
        let is_stop_value = self.schema.get_term(member_id).is_some_and(|m_term| {
            m_term.properties.occurs_count_kind == crate::schema::ir::OccursCountKind::StopValue
        });
        let has_following_output_or_stop = has_subsequent_output || is_stop_value;
        let ock_is_expr_or_fixed = self.schema.get_term(member_id).is_some_and(|m_term| {
            matches!(
                m_term.properties.occurs_count_kind,
                crate::schema::ir::OccursCountKind::Expression
                    | crate::schema::ir::OccursCountKind::Fixed
            )
        });

        let is_non_repr_ivc = self.schema.get_term(member_id).is_some_and(|m| {
            m.properties.input_value_calc_prop.is_some()
                || (matches!(m.kind, TermKind::Element(_))
                    && !self.schema.term_has_representation(member_id))
        });

        if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
            for (idx, child_node) in children_slice.iter().enumerate().skip(next_child_idx) {
                let InfosetNode::Element(ref child_elem) = child_node;
                if is_non_repr_ivc {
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
                    let writer_cp = self.writer.checkpoint();
                    let vmap_cp = if can_suspend {
                        self.active_variable_map
                            .as_ref()
                            .map(crate::expr::variables::VariableMap::checkpoint)
                    } else {
                        None
                    };
                    let ovc_snap = can_suspend.then(|| self.ovc_values.clone());
                    let val_err_len = self.validation_errors.len();
                    let warn_len = self.warnings.len();
                    let elem_res =
                        self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    if let Err(err) = elem_res {
                        if can_suspend && is_suspendable_ovc_error(&err) {
                            if let (Some(ref mut vm), Some(cp)) =
                                (&mut self.active_variable_map, vmap_cp)
                            {
                                vm.rollback(cp);
                            }
                            if let Some(snap) = ovc_snap {
                                self.ovc_values = snap;
                            }
                            self.validation_errors.truncate(val_err_len);
                            self.warnings.truncate(warn_len);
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
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: 0,
    leading_postfix_has_subsequent: has_subsequent_output,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                        }
                        return Err(err);
                    }
                    continue;
                }
                let is_required = ock_is_expr_or_fixed
                    || if is_array {
                        idx < min_occurs
                    } else {
                        min_occurs >= 1
                    };

                let rest_empty = children_slice
                    .get(idx.saturating_add(1)..)
                    .is_none_or(|rem| {
                        rem.iter().all(|node| match node {
                            InfosetNode::Element(ref c) => {
                                self.is_empty_infoset_element(c, member_id)
                            }
                        })
                    });

                let suppress_sep = if sep_opt.is_some() && !is_required {
                    let is_empty = self.is_empty_infoset_element(child_elem, member_id);
                    if is_empty {
                        match term.properties.separator_suppression_policy {
                            crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                            crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                            crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                            | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                                !has_following_output_or_stop && rest_empty
                            }
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };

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
                let child_has_subsequent = has_subsequent_output || !rest_empty;
                if suppress_sep {
                    let susp_cp = self.writer.checkpoint();
                    let susp_vmap_cp = if can_suspend {
                        self.active_variable_map
                            .as_ref()
                            .map(crate::expr::variables::VariableMap::checkpoint)
                    } else {
                        None
                    };
                    let susp_ovc_snap = can_suspend.then(|| self.ovc_values.clone());
                    let susp_val_err_len = self.validation_errors.len();
                    let susp_warn_len = self.warnings.len();
                    let side_res =
                        self.run_suppressed_element_side_effects(member_id, child_elem, occurs_idx);
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    if let Err(err) = side_res {
                        if can_suspend && is_suspendable_ovc_error(&err) {
                            if let (Some(ref mut vm), Some(cp)) =
                                (&mut self.active_variable_map, susp_vmap_cp)
                            {
                                vm.rollback(cp);
                            }
                            if let Some(snap) = susp_ovc_snap {
                                self.ovc_values = snap;
                            }
                            self.validation_errors.truncate(susp_val_err_len);
                            self.warnings.truncate(susp_warn_len);
                            let rem = suspensions::RemainingMemberSlice {
                                next_child_idx: idx.saturating_add(1),
                                ..slice_info
                            };
                            return self.suspend_ovc_and_capture_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: susp_cp,
    pre_sep_cp: Some(susp_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: 0,
    leading_postfix_has_subsequent: child_has_subsequent,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                        }
                        return Err(err);
                    }
                    continue;
                }
                let vmap_cp = if can_suspend || sep_is_dyn {
                    self.active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::checkpoint)
                } else {
                    None
                };
                let ovc_snap = (can_suspend || sep_is_dyn).then(|| self.ovc_values.clone());
                let val_err_len = self.validation_errors.len();
                let warn_len = self.warnings.len();
                let pre_sep_cp = self.writer.checkpoint();
                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && *total_element_count > 0)
                    {
                        let skipped = if self.skip_next_leading_sep {
                            self.skip_next_leading_sep = false;
                            None
                        } else {
                            self.write_sequence_separator(eval_ctx, sep).err()
                        };
                        if let Some(err) = skipped {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                self.writer.rollback(pre_sep_cp)?;
                                if let (Some(ref mut vm), Some(cp)) =
                                    (&mut self.active_variable_map, vmap_cp)
                                {
                                    vm.rollback(cp);
                                }
                                if let Some(snap) = ovc_snap {
                                    self.ovc_values = snap;
                                }
                                self.validation_errors.truncate(val_err_len);
                                self.warnings.truncate(warn_len);
                                let rem = suspensions::RemainingMemberSlice {
                                    next_child_idx: idx,
                                    ..slice_info
                                };
                                let susp_res = self.suspend_ovc_and_capture_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: 0,
    leading_postfix_has_subsequent: child_has_subsequent,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                                self.current_occurs_index = prev_idx;
                                self.in_array_context = prev_arr;
                                return susp_res;
                            }
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            return Err(err);
                        }
                    }
                }
                let writer_cp = self.writer.checkpoint();
                let start_pos = writer_cp.bit_position.0;
                let elem_res =
                    self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                if let Err(err) = elem_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        if let (Some(ref mut vm), Some(cp)) = (&mut self.active_variable_map, vmap_cp) {
                            vm.rollback(cp);
                        }
                        if let Some(snap) = ovc_snap {
                            self.ovc_values = snap;
                        }
                        self.validation_errors.truncate(val_err_len);
                        self.warnings.truncate(warn_len);
                        let rem = suspensions::RemainingMemberSlice {
                            next_child_idx: idx.saturating_add(1),
                            ..slice_info
                        };
                        let susp_res = self.suspend_ovc_and_capture_tail(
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
    leading_postfix_has_subsequent: child_has_subsequent,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                        self.current_occurs_index = prev_idx;
                        self.in_array_context = prev_arr;
                        return susp_res;
                    }
                    self.current_occurs_index = prev_idx;
                    self.in_array_context = prev_arr;
                    return Err(err);
                }
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                let suppress_prefix_infix = bits_written == 0
                    && match term.properties.separator_suppression_policy {
                        crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => !is_required,
                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            !is_required && rest_empty && !has_following_output_or_stop
                        }
                    };
                let suppress_postfix = bits_written == 0
                    && match term.properties.separator_suppression_policy {
                        crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => {
                            !is_required || self.is_non_nil_complex_element(child_elem, member_id)
                        }
                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            !is_required && rest_empty && !has_following_output_or_stop
                        }
                    };
                if let Some(sep) = sep_opt {
                    if matches!(
                        sep_pos,
                        crate::schema::ir::SeparatorPosition::Prefix
                            | crate::schema::ir::SeparatorPosition::Infix
                    ) && suppress_prefix_infix
                    {
                        self.writer.rollback(pre_sep_cp)?;
                        continue;
                    }
                    if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                        // DFDL §14.2.3: anyEmpty suppresses optional empty elements (and empty
                        // non-nil complex elements for postfix), keeping required empty prefix/infix intact.
                        if !suppress_postfix {
                            let post_vmap_cp = if sep_is_dyn {
                                self.active_variable_map
                                    .as_ref()
                                    .map(crate::expr::variables::VariableMap::checkpoint)
                            } else {
                                None
                            };
                            let post_ovc_snap = sep_is_dyn.then(|| self.ovc_values.clone());
                            let post_val_err_len = self.validation_errors.len();
                            let post_warn_len = self.warnings.len();
                            let post_sep_cp = self.writer.checkpoint();
                            if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                                if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                    self.writer.rollback(post_sep_cp)?;
                                    if let (Some(ref mut vm), Some(cp)) =
                                        (&mut self.active_variable_map, post_vmap_cp)
                                    {
                                        vm.rollback(cp);
                                    }
                                    if let Some(snap) = post_ovc_snap {
                                        self.ovc_values = snap;
                                    }
                                    self.validation_errors.truncate(post_val_err_len);
                                    self.warnings.truncate(post_warn_len);
                                    let rem = suspensions::RemainingMemberSlice {
                                        next_child_idx: idx.saturating_add(1),
                                        ..slice_info
                                    };
                                    return self.suspend_ovc_and_capture_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: 0,
    leading_postfix_has_subsequent: child_has_subsequent,
},
OrderedTailContinuation {
    remaining_member_children: Some(rem),
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
out_segments,);
                                }
                                return Err(err);
                            }
                        }
                    }
                }
                *total_element_count = total_element_count.saturating_add(1);
            }
            let effective_present = if children_count < min_occurs {
                if let Some(m_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = m_term.kind {
                        if !matches!(
                            m_term.properties.occurs_count_kind,
                            crate::schema::ir::OccursCountKind::Parsed
                                | crate::schema::ir::OccursCountKind::StopValue
                                | crate::schema::ir::OccursCountKind::Expression
                        ) {
                            let eff_def =
                                crate::kernel::unparser::effective_default_value(el, &m_term.properties);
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
eval_ctx,
MissingOccurrenceRequest {
    member_id,
    elem_name: &el.name,
    start_occ: children_count,
    end_occ: min_occurs,
    is_array,
    is_hidden: m_term.properties.is_hidden,
    synth_state_opt,
},
total_element_count,
Some(MissingSynthSuspCtx::Ordered {
                                        eval_args: eval_ctx,
                                        m_idx,
                                        has_subsequent_output,
                                        out_segs: out_segments,
                                    }),)? {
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
                eval_ctx,
                member_id,
                effective_present,
                has_subsequent_output,
                total_element_count,
                Some((m_idx, out_segments, &mut did_susp)),
            )?;
            if did_susp {
                return Ok(());
            }
            if self.emit_stop_value_if_needed(
                eval_ctx,
                m_idx,
                member_id,
                total_element_count,
                Some(out_segments),
            )? {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Pre-checks static fixed-width binary members of an ordered unseparated sequence so
    /// invalid `dfdl:bitOrder` transitions off a byte boundary report an SDE before data validation (§11.2).
    pub(super) fn precheck_sequence_bit_order_boundaries(
        &self,
        term: &crate::schema::CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
    ) -> DFDLResult<()> {
        use crate::schema::ir::{AlignmentKind, AlignmentUnits, CompiledType, LengthKind, LengthUnits, Representation, SequenceKind};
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
            let saved_member_bit_order = known_bit_order;
            if props.bit_order != known_bit_order && known_bit_pos.is_multiple_of(8) {
                known_bit_order = props.bit_order;
            }
            let lead_bits = match props.alignment_units {
                AlignmentUnits::Bits => props.leading_skip,
                AlignmentUnits::Bytes => props.leading_skip.saturating_mul(8),
            };
            known_bit_pos = known_bit_pos.saturating_add(lead_bits);
            let align_bits = if props.alignment_kind == AlignmentKind::Manual {
                1
            } else {
                props.alignment_in_bits()
            };
            if align_bits > 1 {
                let rem = known_bit_pos.checked_rem(align_bits).unwrap_or(0);
                if rem > 0 {
                    known_bit_pos = known_bit_pos.saturating_add(align_bits.saturating_sub(rem));
                }
            }
            if props.bit_order != known_bit_order {
                crate::kernel::shared::framing::check_bit_order_byte_boundary(known_bit_pos)?;
                known_bit_order = props.bit_order;
            }
            let len_bits = match props.length_units {
                LengthUnits::Bits => explicit_len,
                LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
            };
            let trail_bits = match props.alignment_units {
                AlignmentUnits::Bits => props.trailing_skip,
                AlignmentUnits::Bytes => props.trailing_skip.saturating_mul(8),
            };
            known_bit_pos = known_bit_pos.saturating_add(len_bits).saturating_add(trail_bits);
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
        let emit_omitted = seq_term.properties.separator_suppression_policy
            == crate::schema::ir::SeparatorSuppressionPolicy::Never
            || (matches!(
                seq_term.properties.separator_suppression_policy,
                crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) && has_subsequent_output);
        if !emit_omitted {
            return Ok(false);
        }
        let Some(m_term) = self.schema.get_term(member_id) else {
            return Ok(false);
        };
        if m_term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Implicit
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
        let sep_is_dyn = seq_term
            .properties
            .separator_prop
            .as_ref()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
        for slot in present_count..max {
            if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                    && *total_element_count > 0)
                || sep_pos == crate::schema::ir::SeparatorPosition::Postfix
            {
                let vmap_cp = if sep_is_dyn && susp_ctx.is_some() {
                    self.active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::checkpoint)
                } else {
                    None
                };
                let ovc_snap =
                    (sep_is_dyn && susp_ctx.is_some()).then(|| self.ovc_values.clone());
                let val_err_len = self.validation_errors.len();
                let warn_len = self.warnings.len();
                let pre_cp = self.writer.checkpoint();
                if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                    if sep_is_dyn && is_suspendable_ovc_error(&err) {
                        if let Some((m_idx, out_segs, did_susp)) = susp_ctx.take() {
                            self.writer.rollback(pre_cp)?;
                            if let (Some(ref mut vm), Some(cp)) =
                                (&mut self.active_variable_map, vmap_cp)
                            {
                                vm.rollback(cp);
                            }
                            if let Some(snap) = ovc_snap {
                                self.ovc_values = snap;
                            }
                            self.validation_errors.truncate(val_err_len);
                            self.warnings.truncate(warn_len);
                            let is_postfix =
                                sep_pos == crate::schema::ir::SeparatorPosition::Postfix;
                            let rem_slots =
                                Some((member_id, slot.saturating_add(1), has_subsequent_output));
                            self.suspend_ovc_and_capture_tail(
seq_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: pre_cp,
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

    /// Writes a delimiter after aligning to mandatory text alignment (§12.1.4).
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

}
