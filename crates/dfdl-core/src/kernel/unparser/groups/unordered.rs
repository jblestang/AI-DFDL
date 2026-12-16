//! Unordered sequence group unparsing with member occurrence grouping and separator suppression.
//!
//! Normative reference: [DFDL 1.0 §14.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570190).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::semantic::EffectFlags;
use crate::schema::types::{
    DfdlProp, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy,
};

use super::{
    is_suspendable_ovc_error, ReplayMode, SequenceUnparseArgs, TailCaptureOrigin,
    UnorderedTailContinuation,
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
        let suppressible = seq.separator_policy != SeparatorSuppressionPolicy::Never;
        let mut sim_counts = counts.to_vec();
        for c_node in parent_elem.children.get(self.child_cursor..).unwrap_or(&[]) {
            let InfosetNode::Element(ref c_elem) = c_node;
            let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                let Some(m_term) = self.schema.semantic_term(m.member_id) else {
                    return false;
                };
                if m_term.framing.is_hidden || !m_term.is_element() {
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
            let Some((m_idx, matched_member)) = matched else {
                break;
            };
            let m_id = matched_member.member_id;
            let Some(m_term) = self.schema.semantic_term(m_id) else {
                continue;
            };
            let new_cnt = sim_counts.get(m_idx).copied().unwrap_or(0).saturating_add(1);
            if let Some(slot) = sim_counts.get_mut(m_idx) {
                *slot = new_cnt;
            }
            if m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            let max_occ = m_term.max_occurs();
            let min_occ = if m_term.is_element() {
                m_term.min_occurs()
            } else {
                1
            };
            let is_arr =
                m_term.is_element() && (max_occ.is_none() || max_occ.is_some_and(|m| m > 1));
            let c_req = matches!(
                m_term.occurrence().map(|o| o.occurs_count_kind),
                Some(OccursCountKind::Expression | OccursCountKind::Fixed)
            ) || if is_arr {
                new_cnt <= min_occ
            } else {
                min_occ >= 1
            };
            if !suppressible || c_req || !self.is_empty_infoset_element(c_elem, m_id) {
                return true;
            }
        }
        let _ = term;
        for (m_idx, member) in seq.members.iter().enumerate() {
            let m_id = member.member_id;
            let Some(m_term) = self.schema.semantic_term(m_id) else {
                continue;
            };
            if !m_term.is_element()
                || m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                || !self.schema.term_has_representation(m_id)
            {
                continue;
            }
            let Some(m_props) = self.schema.cold_format_props(m_id) else {
                continue;
            };
            let cnt = sim_counts.get(m_idx).copied().unwrap_or(0);
            let can_use_nil_default = m_term.is_nillable() && m_props.use_nil_for_default();
            let eff_def = crate::kernel::unparser::effective_default_value(m_term, m_props);
            let has_ovc = m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
            let can_def_complex = self.element_can_default_complex(m_term);
            let min_occ = m_term.min_occurs();
            let target_min = if m_term.framing.is_hidden && has_ovc {
                min_occ.max(1)
            } else {
                min_occ
            };
            if !matches!(
                m_term.occurrence().map(|o| o.occurs_count_kind),
                Some(
                    OccursCountKind::Parsed
                        | OccursCountKind::StopValue
                        | OccursCountKind::Expression
                )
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
        let sep_is_dyn = self
            .term_props(term.id)?
            .separator_prop
            .as_ref()
            .is_some_and(DfdlProp::is_expression);
        if run_child_loop {
            while let Some(InfosetNode::Element(ref child_elem)) =
                parent_elem.children.get(self.child_cursor)
            {
            let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                let Some(m_term) = self.schema.semantic_term(m.member_id) else {
                    return false;
                };
                if m_term.framing.is_hidden || !m_term.is_element() {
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
            let Some((idx, matched_member)) = matched else {
                // Stop so enclosing sequences can consume following siblings; parent end check
                // still rejects truly unconsumed trailing elements.
                break;
            };
            let member_id = matched_member.member_id;
            let member_term = self.schema.semantic_term(member_id);
            let is_array = member_term.is_some_and(|m_term| {
                m_term.is_element()
                    && (m_term.max_occurs().is_none()
                        || m_term.max_occurs().is_some_and(|m| m > 1))
            });
            let min_occurs = member_term
                .filter(|m_term| m_term.is_element())
                .map_or(1, |m_term| m_term.min_occurs());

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
                m.analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(member_id)
            });
            if is_non_repr {
                let can_susp_nr = self.schema.term_can_suspend_refined(member_id);
                let cp = self.checkpoint_for_suspension();
                let r = self.unparse_element_with_index(member_id, child_elem, occ_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = r {
                    if can_susp_nr && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
                        let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
                        return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: cp.writer_cp,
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
                    m_term.occurrence().map(|o| o.occurs_count_kind),
                    Some(OccursCountKind::Expression | OccursCountKind::Fixed)
                )
            }) || if is_array {
                new_count <= min_occurs
            } else {
                min_occurs >= 1
            };
            let has_subseq = self.unordered_has_subsequent_output(eval_ctx, counts);
            let sep_ctx = crate::schema::semantic::SeparatorContext {
                is_required,
                is_trailing: !has_subseq,
                is_non_nil_complex_empty: false,
            };
            let suppress_empty = sep_opt.is_some()
                && !is_required
                && self.is_empty_infoset_element(child_elem, member_id)
                && crate::schema::semantic::separator_obligation(
                    crate::schema::semantic::OccurrenceReprState::RepresentedEmpty,
                    sep_ctx,
                    seq.separator_policy,
                    eval_ctx.sep_pos,
                )
                .is_suppress();
            let can_suspend = self.schema.term_can_suspend_refined(member_id);
            let cp = self.checkpoint_for_suspension();
            let pre_sep_cp = cp.writer_cp;
            if suppress_empty {
                let side_res =
                    self.run_suppressed_element_side_effects(member_id, child_elem, occ_idx);
                self.current_occurs_index = prev_idx;
                self.in_array_context = prev_arr;
                if let Err(err) = side_res {
                    if can_suspend && is_suspendable_ovc_error(&err) {
                        self.rollback_for_suspension(&cp, false)?;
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
                            self.rollback_for_suspension(&cp, true)?;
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
                    self.rollback_for_suspension(&cp, false)?;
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
                && match seq.separator_policy {
                    SeparatorSuppressionPolicy::Never => false,
                    SeparatorSuppressionPolicy::AnyEmpty => !is_required,
                    SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                        !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
                    }
                };
            let suppress_postfix = bits_written == 0
                && match seq.separator_policy {
                    SeparatorSuppressionPolicy::Never => false,
                    SeparatorSuppressionPolicy::AnyEmpty => {
                        !is_required || self.is_non_nil_complex_element(child_elem, member_id)
                    }
                    SeparatorSuppressionPolicy::TrailingEmpty
                    | SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                        !is_required && !self.unordered_has_subsequent_output(eval_ctx, counts)
                    }
                };
            if let Some(sep) = sep_opt {
                if matches!(
                    sep_pos,
                    SeparatorPosition::Prefix | SeparatorPosition::Infix
                ) && suppress_prefix_infix
                {
                    self.writer.rollback(pre_sep_cp)?;
                    continue;
                }
                if sep_pos == SeparatorPosition::Postfix && !suppress_postfix {
                    let post_cp = self.checkpoint_for_suspension();
                    if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                        if sep_is_dyn && is_suspendable_ovc_error(&err) {
                            self.rollback_for_suspension(&post_cp, true)?;
                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: post_cp.writer_cp,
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
        for (idx, member) in seq.members.iter().enumerate().skip(start_missing_m_idx) {
            let member_id = member.member_id;
            let Some(m_term) = self.schema.semantic_term(member_id) else {
                continue;
            };
            if !m_term.is_element()
                || m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
            {
                continue;
            }
            let m_props = self.term_props(member_id)?;
            let cnt = counts.get(idx).copied().unwrap_or(0);
            let can_use_nil_default = m_term.is_nillable() && m_props.use_nil_for_default();
            let eff_def = crate::kernel::unparser::effective_default_value(m_term, m_props);
            let has_ovc = m_term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
            let can_def_complex = self.element_can_default_complex(m_term);
            let min_occ = m_term.min_occurs();
            let max_occ = m_term.max_occurs();
            let m_hidden = m_term.framing.is_hidden;
            let ock = m_term
                .occurrence()
                .map_or(OccursCountKind::Implicit, |o| o.occurs_count_kind);
            let target_min = if m_hidden && has_ovc {
                min_occ.max(1)
            } else {
                min_occ
            };
            if !matches!(
                ock,
                OccursCountKind::Parsed | OccursCountKind::StopValue
            ) {
                let is_expr_ock = ock == OccursCountKind::Expression;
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
                        m_term.name.clark_notation(), min_occ, cnt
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
                        let is_arr = max_occ.is_none() || max_occ.is_some_and(|m| m > 1);
                        let can_suspend = self.schema.term_can_suspend_refined(member_id);
                        for occ in cnt..target_min {
                            let cp = self.checkpoint_for_suspension();
                            let dummy = match state_opt {
                                Some(ref state) => {
                                    if let ElementState::Value(ref def_val) = state {
                                        if m_hidden {
                                            self.record_synth_hidden_value(
                                                &m_term.name,
                                                occ,
                                                is_arr,
                                                def_val,
                                            )?;
                                        }
                                    }
                                    let elem = InfosetElement::simple(
                                        m_term.name.clone(),
                                        state.clone(),
                                    );
                                    if m_hidden {
                                        elem.with_hidden(true)
                                    } else {
                                        elem
                                    }
                                }
                                None => {
                                    let elem = InfosetElement::complex(m_term.name.clone());
                                    if m_hidden {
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
                            let pre_sep_cp = cp.writer_cp;
                            if let Some(sep) = sep_opt {
                                if sep_pos == SeparatorPosition::Prefix
                                    || (sep_pos == SeparatorPosition::Infix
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
                                            self.rollback_for_suspension(&cp, true)?;
                                            let rem_synth = Some(suspensions::RemainingSynthSlice {
                                                member_id,
                                                elem_name: m_term.name.clone(),
                                                next_occ: occ,
                                                end_occ: target_min,
                                                is_array: is_arr,
                                                is_hidden: m_hidden,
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
                                    self.rollback_for_suspension(&cp, false)?;
                                    let rem_synth = (occ.saturating_add(1) < target_min).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: m_term.name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ: target_min,
                                            is_array: is_arr,
                                            is_hidden: m_hidden,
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
                                if sep_pos == SeparatorPosition::Postfix {
                                    let post_cp = self.checkpoint_for_suspension();
                                    if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                                        if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                            self.rollback_for_suspension(&post_cp, true)?;
                                            let rem_synth =
                                                (occ.saturating_add(1) < target_min).then(|| {
                                                    suspensions::RemainingSynthSlice {
                                                        member_id,
                                                        elem_name: m_term.name.clone(),
                                                        next_occ: occ.saturating_add(1),
                                                        end_occ: target_min,
                                                        is_array: is_arr,
                                                        is_hidden: m_hidden,
                                                        synth_state_opt: state_opt.clone(),
                                                        has_subsequent_output: false,
                                                    }
                                                });
                                            return self.suspend_unordered_tail(
eval_ctx,
TailCaptureOrigin {
    m_idx: idx,
    member_id,
    writer_cp: post_cp.writer_cp,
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
                        if cnt < m_term.min_occurs() {
                            let msg = alloc::format!(
                                "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                                m_term.name.local_name, cnt, m_term.min_occurs()
                            );
                            let _ = crate::util::try_push(
                                &mut self.validation_errors,
                                DFDLError::new(DFDLErrorKind::Validation, &msg),
                            );
                        }
                        if let Some(max) = m_term.max_occurs() {
                            if cnt > max {
                                let msg = alloc::format!(
                                    "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                                    m_term.name.local_name, cnt, max
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        }
                    }
                } else if let Some(max) = m_term.max_occurs() {
                    if cnt > max {
                        let msg = alloc::format!(
                            "Unparse Error: Element '{}' occurrence count {} exceeds maxOccurs {}",
                            m_term.name.clark_notation(), cnt, max
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                    }
                }
            } else if self.validation_mode != crate::kernel::ValidationMode::Off {
                if cnt < m_term.min_occurs() {
                    let msg = alloc::format!(
                        "Validation Error: element '{}' occurs {} times, less than minOccurs {}",
                        m_term.name.local_name, cnt, m_term.min_occurs()
                    );
                    let _ = crate::util::try_push(
                        &mut self.validation_errors,
                        DFDLError::new(DFDLErrorKind::Validation, &msg),
                    );
                }
                if let Some(max) = m_term.max_occurs() {
                    if cnt > max {
                        let msg = alloc::format!(
                            "Validation Error: element '{}' occurs {} times, exceeding maxOccurs {}",
                            m_term.name.local_name, cnt, max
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
