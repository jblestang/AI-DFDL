extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::ir::TermKind;

use super::{
    is_suspendable_ovc_error, term_can_suspend, ReplayMode, SequenceUnparseArgs,
    TailCaptureOrigin, UnorderedTailContinuation,
};
use crate::kernel::unparser::{suspensions, UnparserEngine};

impl<'a> UnparserEngine<'a> {
    /// Unparses children of an unordered sequence (`dfdl:sequenceKind="unordered"`, §14.3)
    /// in infoset document order, breaking cleanly when hitting an outer sibling.
    pub(super) fn unparse_unordered_sequence_members(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        total_element_count: &mut usize,
    ) -> DFDLResult<()> {
        let mut counts = alloc::vec![0usize; eval_ctx.seq.members.len()];
        let mut segments = Vec::new();
        self.unparse_unordered_sequence_members_with_counts(
            eval_ctx,
            &mut counts,
            total_element_count,
            &mut segments,
            true,
            0,
        )?;
        if !segments.is_empty() {
            let init_max_replays = segments.len().max(suspensions::MAX_SUSPENSION_PASSES);
            self.resolve_suspensions(ReplayMode::Unordered, eval_ctx, &segments, 0, init_max_replays)?;
        }
        Ok(())
    }

    /// Simulates remaining children and missing-occurrence synthesis in an unordered sequence
    /// to determine whether any subsequent non-empty output exists (`P1-57`).
    pub(super) fn unordered_has_subsequent_output(
        &self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        counts: &[usize],
    ) -> bool {
        let SequenceUnparseArgs {
            term,
            seq,
            parent_elem,
            sep_opt: _,
            sep_pos: _,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        let suppressible = term.properties.separator_suppression_policy
            != crate::schema::ir::SeparatorSuppressionPolicy::Never;
        let mut sim_counts = counts.to_vec();
        for c_node in parent_elem.children.get(self.child_cursor..).unwrap_or(&[]) {
            let InfosetNode::Element(ref c_elem) = c_node;
            let matched = seq.members.iter().enumerate().find(|&(_, &m_id)| {
                let Some(m_term) = self.schema.get_term(m_id) else {
                    return false;
                };
                if m_term.properties.is_hidden || !matches!(m_term.kind, TermKind::Element(_)) {
                    return false;
                }
                match (&m_term.name.namespace, &c_elem.name.namespace) {
                    (Some(m_ns), Some(c_ns)) => {
                        m_ns == c_ns && m_term.name.local_name == c_elem.name.local_name
                    }
                    (None, None) => m_term.name.local_name == c_elem.name.local_name,
                    _ => false,
                }
            });
            let Some((m_idx, &m_id)) = matched else {
                break;
            };
            let Some(m_term) = self.schema.get_term(m_id) else {
                continue;
            };
            let new_cnt = sim_counts.get(m_idx).copied().unwrap_or(0).saturating_add(1);
            if let Some(slot) = sim_counts.get_mut(m_idx) {
                *slot = new_cnt;
            }
            if m_term.properties.input_value_calc_prop.is_some()
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            let (is_arr, min_occ) = match &m_term.kind {
                TermKind::Element(el) => (
                    el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1),
                    el.min_occurs,
                ),
                _ => (false, 1),
            };
            let c_req = matches!(
                m_term.properties.occurs_count_kind,
                crate::schema::ir::OccursCountKind::Expression
                    | crate::schema::ir::OccursCountKind::Fixed
            ) || if is_arr {
                new_cnt <= min_occ
            } else {
                min_occ >= 1
            };
            if !suppressible || c_req || !self.is_empty_infoset_element(c_elem, m_id) {
                return true;
            }
        }
        for (m_idx, &m_id) in seq.members.iter().enumerate() {
            let Some(m_term) = self.schema.get_term(m_id) else {
                continue;
            };
            if m_term.properties.input_value_calc_prop.is_some()
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            let TermKind::Element(ref el) = m_term.kind else {
                continue;
            };
            let cnt = sim_counts.get(m_idx).copied().unwrap_or(0);
            let can_use_nil_default = el.is_nillable && m_term.properties.use_nil_for_default();
            let eff_def = crate::kernel::unparser::effective_default_value(el, &m_term.properties);
            let has_ovc = m_term.properties.output_value_calc_prop.is_some();
            let can_def_complex = self.element_can_default_complex(m_term);
            let target_min = if m_term.properties.is_hidden && has_ovc {
                el.min_occurs.max(1)
            } else {
                el.min_occurs
            };
            if !matches!(
                m_term.properties.occurs_count_kind,
                crate::schema::ir::OccursCountKind::Parsed
                    | crate::schema::ir::OccursCountKind::StopValue
                    | crate::schema::ir::OccursCountKind::Expression
            ) && cnt < target_min
                && (can_use_nil_default
                    || eff_def.is_some()
                    || has_ovc
                    || can_def_complex)
            {
                return true;
            }
        }
        false
    }

    pub(super) fn unparse_unordered_sequence_members_with_counts(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        counts: &mut [usize],
        total_element_count: &mut usize,
        out_segs: &mut Vec<suspensions::DeferredSegment>,
        run_child_loop: bool,
        start_missing_m_idx: usize,
    ) -> DFDLResult<()> {
        let SequenceUnparseArgs {
            term,
            seq,
            parent_elem,
            sep_opt,
            sep_pos,
            seq_occurs_index: _,
            seq_in_array_context: _,
            sep_is_evaluated: _,
        } = *eval_ctx;
        let sep_is_dyn = term
            .properties
            .separator_prop
            .as_ref()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
        if run_child_loop {
            while let Some(InfosetNode::Element(ref child_elem)) =
                parent_elem.children.get(self.child_cursor)
            {
            let matched = seq.members.iter().enumerate().find(|&(_, &m_id)| {
                let Some(m_term) = self.schema.get_term(m_id) else {
                    return false;
                };
                if m_term.properties.is_hidden || !matches!(m_term.kind, TermKind::Element(_)) {
                    return false;
                }
                match (&m_term.name.namespace, &child_elem.name.namespace) {
                    (Some(m_ns), Some(c_ns)) => {
                        m_ns == c_ns && m_term.name.local_name == child_elem.name.local_name
                    }
                    (None, None) => m_term.name.local_name == child_elem.name.local_name,
                    _ => false,
                }
            });
            let Some((idx, &member_id)) = matched else {
                // Stop so enclosing sequences can consume following siblings; parent end check
                // still rejects truly unconsumed trailing elements.
                break;
            };
            let member_term = self.schema.get_term(member_id);
            let is_array = member_term.is_some_and(|m_term| match m_term.kind {
                TermKind::Element(ref el) => {
                    el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1)
                }
                _ => false,
            });
            let min_occurs = member_term
                .and_then(|m_term| match m_term.kind {
                    TermKind::Element(ref el) => Some(el.min_occurs),
                    _ => None,
                })
                .unwrap_or(1);

            let new_count = counts.get(idx).copied().unwrap_or(0).saturating_add(1);
            if let Some(slot) = counts.get_mut(idx) {
                *slot = new_count;
            }
            self.child_cursor = self.child_cursor.saturating_add(1);

            let prev_idx = self.current_occurs_index;
            let prev_arr = self.in_array_context;
            let occ_idx = if is_array {
                self.current_occurs_index = new_count;
                self.in_array_context = true;
                Some(new_count)
            } else {
                None
            };
            let is_non_repr = member_term.is_some_and(|m| {
                m.properties.input_value_calc_prop.is_some()
                    || !self.schema.term_has_representation(member_id)
            });
            if is_non_repr {
                let can_susp_nr = term_can_suspend(self.schema, member_id, 0);
                let writer_cp = self.writer.checkpoint();
                let vmap_cp = if can_susp_nr {
                    self.active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::checkpoint)
                } else {
                    None
                };
                let ovc_snap = can_susp_nr.then(|| self.ovc_values.clone());
                let val_err_len = self.validation_errors.len();
                let warn_len = self.warnings.len();
                let r = self.unparse_element_with_index(member_id, child_elem, occ_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = r {
                    if can_susp_nr && is_suspendable_ovc_error(&err) {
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
                        let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
                        return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: None,
    unordered_missing_m_idx: None,
    run_child_loop: true,
    start_missing_m_idx: 0,
},
total_element_count,
out_segs,);
                    }
                    return Err(err);
                }
                continue;
            }

            let is_required = member_term.is_some_and(|m_term| {
                matches!(
                    m_term.properties.occurs_count_kind,
                    crate::schema::ir::OccursCountKind::Expression
                        | crate::schema::ir::OccursCountKind::Fixed
                )
            }) || if is_array {
                new_count <= min_occurs
            } else {
                min_occurs >= 1
            };
            let suppress_empty = sep_opt.is_some()
                && !is_required
                && self.is_empty_infoset_element(child_elem, member_id)
                && matches!(
                    term.properties.separator_suppression_policy,
                    crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
                )
                && (term.properties.separator_suppression_policy
                    == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                    || !self.unordered_has_subsequent_output(eval_ctx, counts));
            let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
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
            let pre_sep_cp = self.writer.checkpoint();
            if suppress_empty {
                let side_res =
                    self.run_suppressed_element_side_effects(member_id, child_elem, occ_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = side_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        if let (Some(ref mut vm), Some(cp)) = (&mut self.active_variable_map, vmap_cp) {
                            vm.rollback(cp);
                        }
                        if let Some(snap) = ovc_snap {
                            self.ovc_values = snap;
                        }
                        self.validation_errors.truncate(val_err_len);
                        self.warnings.truncate(warn_len);
                        return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: None,
    unordered_missing_m_idx: None,
    run_child_loop: true,
    start_missing_m_idx: 0,
},
total_element_count,
out_segs,);
                    }
                    return Err(err);
                }
                continue;
            }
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
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            self.child_cursor = self.child_cursor.saturating_sub(1);
                            if let Some(c) = counts.get_mut(idx) {
                                *c = new_count.saturating_sub(1);
                            }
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
                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: None,
    unordered_missing_m_idx: None,
    run_child_loop: true,
    start_missing_m_idx: 0,
},
total_element_count,
out_segs,);
                        }
                        self.current_occurs_index = prev_idx;
                        self.in_array_context = prev_arr;
                        return Err(err);
                    }
                }
            }
            let writer_cp = self.writer.checkpoint();
            let start_pos = writer_cp.bit_position.0;
            let elem_res = self.unparse_element_with_index(member_id, child_elem, occ_idx);
            self.current_occurs_index = prev_idx;
            self.in_array_context = prev_arr;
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
                    return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: Some(child_elem.clone()),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: None,
    unordered_missing_m_idx: None,
    run_child_loop: true,
    start_missing_m_idx: 0,
},
total_element_count,
out_segs,);
                }
                return Err(err);
            }
            let bits_written = self.writer.position().0.saturating_sub(start_pos);
            let suppress_prefix_infix = bits_written == 0
                && match term.properties.separator_suppression_policy {
                    crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                    crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => !is_required,
                    crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                        !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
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
                        !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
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
                if sep_pos == crate::schema::ir::SeparatorPosition::Postfix && !suppress_postfix {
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
                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: occ_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: None,
    unordered_missing_m_idx: None,
    run_child_loop: true,
    start_missing_m_idx: 0,
},
total_element_count,
out_segs,);
                        }
                        return Err(err);
                    }
                }
            }
            *total_element_count = total_element_count.saturating_add(1);
            }
        }

        // Enforce minOccurs/maxOccurs constraints for all unordered sequence members (§14.3).
        for (idx, &member_id) in seq.members.iter().enumerate().skip(start_missing_m_idx) {
            let Some(m_term) = self.schema.get_term(member_id) else {
                continue;
            };
            let TermKind::Element(ref el) = m_term.kind else {
                continue;
            };
            if m_term.properties.input_value_calc_prop.is_some() {
                continue;
            }
            let cnt = counts.get(idx).copied().unwrap_or(0);
            let can_use_nil_default = el.is_nillable && m_term.properties.use_nil_for_default();
            let eff_def = crate::kernel::unparser::effective_default_value(el, &m_term.properties);
            let has_ovc = m_term.properties.output_value_calc_prop.is_some();
            let can_def_complex = self.element_can_default_complex(m_term);
            let target_min = if m_term.properties.is_hidden && has_ovc {
                el.min_occurs.max(1)
            } else {
                el.min_occurs
            };
            if !matches!(
                m_term.properties.occurs_count_kind,
                crate::schema::ir::OccursCountKind::Parsed
                    | crate::schema::ir::OccursCountKind::StopValue
            ) {
                let is_expr_ock = m_term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::Expression;
                if cnt < target_min
                    && ((is_expr_ock && cnt == 0)
                        || (!is_expr_ock
                            && eff_def.is_none()
                            && !can_use_nil_default
                            && !has_ovc
                            && !can_def_complex))
                {
                    let msg = alloc::format!(
                        "Unparse Error: Required unordered element '{}' (minOccurs={}) has only {} occurrence(s)",
                        el.name.clark_notation(), el.min_occurs, cnt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                }
                if cnt < target_min && !is_expr_ock {
                    let synth_opt = if has_ovc {
                        Some(Some(
                            eff_def
                                .map(|dv| ElementState::Value(dv.clone()))
                                .unwrap_or(ElementState::NoValue),
                        ))
                    } else if can_use_nil_default {
                        Some(Some(ElementState::Nil))
                    } else if let Some(dv) = eff_def {
                        Some(Some(ElementState::Value(dv.clone())))
                    } else if can_def_complex {
                        Some(None)
                    } else {
                        None
                    };
                    if let Some(state_opt) = synth_opt {
                        let is_arr =
                            el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1);
                        let can_suspend = term_can_suspend(self.schema, member_id, 0);
                        for occ in cnt..target_min {
                            let vmap_cp = if can_suspend || sep_is_dyn {
                                self.active_variable_map
                                    .as_ref()
                                    .map(crate::expr::variables::VariableMap::checkpoint)
                            } else {
                                None
                            };
                            let ovc_snap =
                                (can_suspend || sep_is_dyn).then(|| self.ovc_values.clone());
                            let val_err_len = self.validation_errors.len();
                            let warn_len = self.warnings.len();
                            let dummy = match state_opt {
                                Some(ref state) => {
                                    if let ElementState::Value(ref def_val) = state {
                                        if m_term.properties.is_hidden {
                                            self.record_synth_hidden_value(
                                                &el.name,
                                                occ,
                                                is_arr,
                                                def_val,
                                            );
                                        }
                                    }
                                    let elem =
                                        InfosetElement::simple(el.name.clone(), state.clone());
                                    if m_term.properties.is_hidden {
                                        elem.with_hidden(true)
                                    } else {
                                        elem
                                    }
                                }
                                None => {
                                    let elem = InfosetElement::complex(el.name.clone());
                                    if m_term.properties.is_hidden {
                                        elem.with_hidden(true)
                                    } else {
                                        elem
                                    }
                                }
                            };
                            let prev_idx = self.current_occurs_index;
                            let prev_arr = self.in_array_context;
                            let occ_idx = if is_arr {
                                Some(occ.saturating_add(1))
                            } else {
                                None
                            };
                            let missing_has_subseq = occ.saturating_add(1) < target_min
                                || !seq.members.get(idx.saturating_add(1)..).is_none_or(|rem| {
                                    rem.is_empty()
                                });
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
                                            let rem_synth = Some(suspensions::RemainingSynthSlice {
                                                member_id,
                                                elem_name: el.name.clone(),
                                                next_occ: occ,
                                                end_occ: target_min,
                                                is_array: is_arr,
                                                is_hidden: m_term.properties.is_hidden,
                                                synth_state_opt: state_opt.clone(),
                                                has_subsequent_output: false,
                                            });
                                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: missing_has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(idx),
    run_child_loop: false,
    start_missing_m_idx: idx.saturating_add(1),
},
total_element_count,
out_segs,);
                                        }
                                        return Err(err);
                                    }
                                }
                            }
                            let writer_cp = self.writer.checkpoint();
                            if let Some(oi) = occ_idx {
                                self.current_occurs_index = oi;
                                self.in_array_context = true;
                            }
                            let m_res =
                                self.unparse_element_with_index(member_id, &dummy, occ_idx);
                            self.current_occurs_index = prev_idx;
                            self.in_array_context = prev_arr;
                            if let Err(err) = m_res {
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
                                    let rem_synth = (occ.saturating_add(1) < target_min).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: el.name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ: target_min,
                                            is_array: is_arr,
                                            is_hidden: m_term.properties.is_hidden,
                                            synth_state_opt: state_opt.clone(),
                                            has_subsequent_output: false,
                                        }
                                    });
                                    return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occ_idx,
    child_elem: Some(dummy),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: missing_has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(idx),
    run_child_loop: false,
    start_missing_m_idx: idx.saturating_add(1),
},
total_element_count,
out_segs,);
                                }
                                return Err(err);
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
                                            let rem_synth =
                                                (occ.saturating_add(1) < target_min).then(|| {
                                                    suspensions::RemainingSynthSlice {
                                                        member_id,
                                                        elem_name: el.name.clone(),
                                                        next_occ: occ.saturating_add(1),
                                                        end_occ: target_min,
                                                        is_array: is_arr,
                                                        is_hidden: m_term.properties.is_hidden,
                                                        synth_state_opt: state_opt.clone(),
                                                        has_subsequent_output: false,
                                                    }
                                                });
                                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: occ_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: missing_has_subseq,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(idx),
    run_child_loop: false,
    start_missing_m_idx: idx.saturating_add(1),
},
total_element_count,
out_segs,);
                                        }
                                        return Err(err);
                                    }
                                }
                            }
                            *total_element_count = total_element_count.saturating_add(1);
                        }
                    }
                }
                if is_expr_ock {
                    if self.validation_mode != crate::kernel::ValidationMode::Off {
                        if cnt < el.min_occurs {
                            let msg = alloc::format!(
                                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                el.name.local_name, cnt, el.min_occurs
                            );
                            let _ = crate::util::try_push(
                                &mut self.validation_errors,
                                DFDLError::new(DFDLErrorKind::Validation, &msg),
                            );
                        }
                        if let Some(max) = el.max_occurs {
                            if cnt > max {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                    el.name.local_name, cnt, max
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        }
                    }
                } else if let Some(max) = el.max_occurs {
                    if cnt > max {
                        let msg = alloc::format!(
                            "Unparse Error: Element '{}' occurrence count {} exceeds maxOccurs {}",
                            el.name.clark_notation(), cnt, max
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                    }
                }
            } else if self.validation_mode != crate::kernel::ValidationMode::Off {
                if cnt < el.min_occurs {
                    let msg = alloc::format!(
                        "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                        el.name.local_name, cnt, el.min_occurs
                    );
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    );
                }
                if let Some(max) = el.max_occurs {
                    if cnt > max {
                        let msg = alloc::format!(
                            "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                            el.name.local_name, cnt, max
                        );
                        let _ = crate::util::try_push(
                            &mut self.validation_errors,
                            DFDLError::new(DFDLErrorKind::Validation, &msg),
                        );
                    }
                }
            }
        }
        Ok(())
    }

}
