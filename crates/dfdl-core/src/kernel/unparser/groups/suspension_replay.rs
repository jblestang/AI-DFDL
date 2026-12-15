//! Suspension capture, isolated segment evaluation, and fixed-point replay resolution.
//!
//! Normative reference: [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::VecByteSink;
use crate::schema::ir::TermKind;

use super::{
    is_suspendable_ovc_error, term_is_empty_statement_sequence, EvaluatedSegment,
    MissingOccurrenceRequest, MissingSynthSuspCtx, OrderedTailContinuation, ReplayMode,
    SegmentEvalEnv, SequenceTailCaptureSpec, SequenceUnparseArgs, TailCaptureOrigin,
    TailVarSnapshot, UnorderedTailContinuation,
};
use crate::kernel::unparser::{suspensions, UnparserEngine};

struct PreparedTailCapture {
    suspended: suspensions::SuspendedOvc,
    assumed_ovc_bits: usize,
    tail_base_bit: usize,
    tail_init_bo: crate::io::traits::BitOrder,
    pre_sep_total_count: usize,
    write_leading_postfix: bool,
}

/// Upserts `deltas` into `base`, returning `true` if `base` changed.
fn upsert_delta_pairs<K: PartialEq, V: PartialEq>(
    base: &mut Vec<(K, V)>,
    deltas: Vec<(K, V)>,
) -> bool {
    let mut changed = false;
    for (k, v) in deltas {
        if let Some(existing) = base.iter_mut().find(|(ek, _)| *ek == k) {
            if existing.1 != v {
                existing.1 = v;
                changed = true;
            }
        } else {
            base.push((k, v));
            changed = true;
        }
    }
    changed
}

/// Captures variable values indexed by [`VarSlot`] without cloning `QName` keys.
fn snapshot_var_values(
    vm: Option<&crate::expr::variables::VariableMap>,
) -> Vec<Option<DfdlValue>> {
    vm.map_or_else(Vec::new, |m| {
        m.variables
            .iter()
            .map(|v| v.current_value.clone())
            .collect()
    })
}

/// Compares current [`VariableMap`] slot values against an earlier snapshot without allocation.
fn vars_match_snapshot(
    vm: Option<&crate::expr::variables::VariableMap>,
    snapshot: &[Option<DfdlValue>],
) -> bool {
    let Some(m) = vm else {
        return snapshot.is_empty();
    };
    m.variables.len() == snapshot.len()
        && m.variables
            .iter()
            .zip(snapshot.iter())
            .all(|(v, s)| v.current_value == *s)
}

/// Orders unresolved suspension segment indices by static dependency readiness using
/// [`SuspensionPlan`](crate::schema::semantic::SuspensionPlan).
///
/// Segments whose statically known forward targets and variable reads do not depend on
/// any other unresolved segment's subtree OVCs or variable writes are scheduled first
/// (preserving relative order) so producer segments resolve ahead of blocked consumers.
pub(crate) fn order_ready_segments(
    schema: &crate::schema::CompiledSchema,
    segments: &[suspensions::DeferredSegment],
    resolved: &[bool],
) -> Vec<usize> {
    let mut ready = Vec::with_capacity(segments.len());
    let mut deferred = Vec::with_capacity(segments.len());

    for (idx, seg) in segments.iter().enumerate() {
        if resolved.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let Some(sp_i) = schema.suspension_plan(seg.suspended.term_id) else {
            deferred.push(idx);
            continue;
        };
        if sp_i.has_unknown_dep {
            deferred.push(idx);
            continue;
        }
        let mut is_blocked = false;
        for (j, other) in segments.iter().enumerate() {
            if j == idx || resolved.get(j).copied().unwrap_or(false) {
                continue;
            }
            let other_id = other.suspended.term_id;
            let Some(sp_j) = schema.suspension_plan(other_id) else {
                continue;
            };
            let ovc_blocked = sp_i
                .forward_target_nodes
                .iter()
                .any(|t| *t == other_id || sp_j.subtree_ovc_nodes.contains(t));
            let var_blocked = sp_i
                .reads_vars
                .iter()
                .any(|v| sp_j.writes_vars.contains(v));
            if ovc_blocked || var_blocked {
                is_blocked = true;
                break;
            }
        }
        if is_blocked {
            deferred.push(idx);
        } else {
            ready.push(idx);
        }
    }

    ready.extend(deferred);
    ready
}

impl<'a> UnparserEngine<'a> {
    /// Rolls back the writer to `origin.writer_cp`, constructs the [`suspensions::SuspendedOvc`]
    /// descriptor, and computes the speculative bit offset/order for downstream tail capture.
    fn prepare_tail_capture(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        origin: TailCaptureOrigin,
        reserve_leading_omitted: bool,
    ) -> DFDLResult<(PreparedTailCapture, usize, Option<crate::io::traits::Checkpoint>, bool, bool, bool)>
    {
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
        self.writer.rollback(writer_cp)?;
        let start_pos = writer_cp.bit_position.0;
        let m_props = self.schema.get_term(member_id).map(|m| &m.properties);
        let ovc_term_bo = m_props.map_or(self.writer.bit_order(), |p| p.bit_order);
        let susp_bit_order = if !start_pos.is_multiple_of(8) {
            self.writer.bit_order()
        } else {
            ovc_term_bo
        };
        let suspended = suspensions::SuspendedOvc {
            term_id: member_id,
            base_path: self.current_ovc_base_path()?,
            namespaces: self.current_namespaces.to_vec(),
            occurs_index,
            context_occurs_index: occurs_index.unwrap_or(self.current_occurs_index),
            in_array_context: self.in_array_context || occurs_index.is_some(),
            bit_order: susp_bit_order,
            byte_order: m_props.map_or(self.writer.byte_order(), |p| p.byte_order),
            start_bit_pos: start_pos,
            child_elem,
            parent_child_cursor,
        };
        let assumed_ovc_bits = if write_leading_prefix_infix || write_only_postfix {
            0
        } else {
            Self::fixed_term_bit_width(self.schema, member_id).unwrap_or(0)
        };
        let tail_base_bit = start_pos.saturating_add(assumed_ovc_bits);
        let tail_init_bo = if !tail_base_bit.is_multiple_of(8) {
            ovc_term_bo
        } else {
            self.writer.bit_order()
        };
        let term_is_non_repr = self.schema.get_term(member_id).is_some_and(|m| {
            m.properties.input_value_calc_prop.is_some()
                || !self.schema.term_has_representation(member_id)
        });
        let pre_sep_total_count = 0; // filled by caller from `*total_element_count`
        let advance_count = (!write_leading_prefix_infix || reserve_leading_omitted)
            && (!term_is_non_repr || write_only_postfix);
        let write_leading_postfix = !write_leading_prefix_infix
            && !write_only_postfix
            && !term_is_non_repr
            && eval_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Postfix;
        let _ = pre_sep_total_count;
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
    pub(super) fn suspend_unordered_tail(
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
        let pre_sep_total_count = *total_element_count;
        let leading_postfix_has_subsequent = origin.leading_postfix_has_subsequent;
        let member_id = origin.member_id;
        let term_is_non_repr = self.schema.get_term(member_id).is_some_and(|m| {
            m.properties.input_value_calc_prop.is_some()
                || !self.schema.term_has_representation(member_id)
        });
        let (mut prep, m_idx, pre_sep_cp, write_leading_prefix_infix, write_only_postfix, _) =
            self.prepare_tail_capture(eval_ctx, origin, false)?;
        prep.pre_sep_total_count = pre_sep_total_count;
        if !write_leading_prefix_infix && (!term_is_non_repr || write_only_postfix) {
            *total_element_count = total_element_count.saturating_add(1);
        }
        let pre_tail_val_err_len = self.validation_errors.len();
        let pre_tail_warn_len = self.warnings.len();
        let tail_start_cursor = self.child_cursor;
        let tail_start_total_count = *total_element_count;
        let tail_start_vmap = self
            .active_variable_map
            .as_ref()
            .map(crate::expr::variables::VariableMap::clone_without_undo_log);
        let tail_start_unparsed_start_bits = self.unparsed_start_bits.clone();
        let tail_start_ovc_values = self.ovc_values.clone_map();
        let unordered_tail_counts = Some(counts.to_vec());
        let mut tail_counts = counts.to_vec();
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
            let mut sub = UnparserEngine::new(self.schema, &mut tail_writer);
            sub.doc = self.doc;
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.current_occurs_index = eval_ctx.seq_occurs_index;
            sub.in_array_context = eval_ctx.seq_in_array_context;
            sub.active_variable_map = self.active_variable_map.take();
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            sub.skip_next_leading_sep = write_leading_prefix_infix;
            sub.child_cursor = self.child_cursor;
            sub.validation_mode = self.validation_mode;
            sub.sequence_depth = self.sequence_depth;
            sub.current_props = Some(&eval_ctx.term.properties);
            sub.function_registry = self.function_registry;
            sub.layer_registry = self.layer_registry;
            *sub.content_length_cache.borrow_mut() =
                core::mem::take(&mut *self.content_length_cache.borrow_mut());
            let sep_is_dyn = eval_ctx
                .term
                .properties
                .separator_prop
                .as_ref()
                .is_some_and(crate::schema::ir::DfdlProp::is_expression);
            let mut skipped_leading_postfix = false;
            let r = (|| -> DFDLResult<()> {
                if prep.write_leading_postfix {
                    if let Some(sep) = eval_ctx.sep_opt {
                        let p_cp = sub.checkpoint_for_suspension();
                        if let Err(err) = sub.write_sequence_separator(eval_ctx, sep) {
                            if sep_is_dyn && is_suspendable_ovc_error(&err) {
                                sub.rollback_for_suspension(&p_cp, true)?;
                                skipped_leading_postfix = true;
                            } else {
                                return Err(err);
                            }
                        }
                    }
                }
                let mut is_tail_suspended = false;
                if let Some(ref rem) = remaining_synth {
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
            self.active_variable_map = sub.active_variable_map;
            self.ovc_values = sub.ovc_values;
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
            self.validation_errors.extend(sub.validation_errors);
            self.warnings.extend(sub.warnings);
            (r, skipped_leading_postfix)
        };
        tail_res.0?;
        let eff_assumed_bits = if tail_res.1 {
            usize::MAX
        } else {
            prep.assumed_ovc_bits
        };
        let trailing_bits = tail_writer.position().0.saturating_sub(prep.tail_base_bit);
        let trailing_bit_order = tail_writer.bit_order();
        if trailing_bits > 0 {
            tail_writer.flush()?;
        }
        tail_segs.insert(
            0,
            suspensions::DeferredSegment {
                suspended: prep.suspended,
                trailing_bytes: tail_writer.into_sink().into_vec(),
                trailing_bits,
                trailing_start_pad: prep.tail_base_bit % 8,
                trailing_init_bit_order: prep.tail_init_bo,
                trailing_bit_order,
                assumed_ovc_bits: eff_assumed_bits,
                next_m_idx: m_idx,
                tail_start_cursor,
                tail_start_total_count,
                pre_sep_cp,
                pre_sep_total_count: prep.pre_sep_total_count,
                write_leading_prefix_infix,
                write_leading_postfix: prep.write_leading_postfix,
                write_only_postfix,
                leading_postfix_has_subsequent,
                remaining_member_children: None,
                remaining_synth,
                remaining_omitted_slots: None,
                tail_start_vmap,
                tail_start_unparsed_start_bits,
                tail_start_ovc_values,
                unordered_tail_counts,
                unordered_missing_m_idx,
                pre_tail_val_err_len,
                pre_tail_warn_len,
            },
        );
        out_segs.extend(tail_segs);
        Ok(())
    }

    /// Captures the remaining sequence tail after a suspended forward-referencing OVC element.
    pub(super) fn suspend_ovc_and_capture_tail(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        origin: TailCaptureOrigin,
        cont: OrderedTailContinuation,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let pre_sep_total_count = *total_element_count;
        let leading_postfix_has_subsequent = origin.leading_postfix_has_subsequent;
        let member_id = origin.member_id;
        let reserve_omitted = cont.remaining_omitted_slots.is_some();
        let term_is_non_repr = self.schema.get_term(member_id).is_some_and(|m| {
            m.properties.input_value_calc_prop.is_some()
                || !self.schema.term_has_representation(member_id)
        });
        let (prep, m_idx, pre_sep_cp, write_leading_prefix_infix, write_only_postfix, _) =
            self.prepare_tail_capture(eval_ctx, origin, reserve_omitted)?;
        if (!write_leading_prefix_infix || reserve_omitted)
            && (!term_is_non_repr || write_only_postfix)
        {
            *total_element_count = total_element_count.saturating_add(1);
        }
        let tail_start_cursor = self.child_cursor;
        let tail_start_total_count = *total_element_count;
        let tail_start_vmap = self
            .active_variable_map
            .as_ref()
            .map(crate::expr::variables::VariableMap::clone_without_undo_log);
        let tail_start_unparsed_start_bits = self.unparsed_start_bits.clone();
        let tail_start_ovc_values = self.ovc_values.clone_map();
        let next_m_idx = if write_leading_prefix_infix
            && cont.remaining_member_children.is_none()
            && cont.remaining_synth.is_none()
            && cont.remaining_omitted_slots.is_none()
        {
            m_idx
        } else {
            m_idx.saturating_add(1)
        };
        let pre_tail_val_err_len = self.validation_errors.len();
        let pre_tail_warn_len = self.warnings.len();
        let tail_cont_clone = OrderedTailContinuation {
            remaining_member_children: cont.remaining_member_children,
            remaining_synth: cont.remaining_synth.clone(),
            remaining_omitted_slots: cont.remaining_omitted_slots,
        };
        let (trailing_bytes, trailing_bits, trailing_bit_order, skipped_leading_postfix) = self
            .capture_sequence_tail(
                eval_ctx,
                SequenceTailCaptureSpec {
                    next_m_idx,
                    cont: tail_cont_clone,
                    total_element_count,
                    out_segments,
                    write_leading_postfix: prep.write_leading_postfix,
                    skip_next_leading_sep: write_leading_prefix_infix && !reserve_omitted,
                    tail_base_bit: prep.tail_base_bit,
                    tail_init_bo: prep.tail_init_bo,
                },
            )?;
        let eff_assumed_bits = if skipped_leading_postfix {
            usize::MAX
        } else {
            prep.assumed_ovc_bits
        };
        out_segments.insert(
            0,
            suspensions::DeferredSegment {
                suspended: prep.suspended,
                trailing_bytes,
                trailing_bits,
                trailing_start_pad: prep.tail_base_bit % 8,
                trailing_init_bit_order: prep.tail_init_bo,
                trailing_bit_order,
                assumed_ovc_bits: eff_assumed_bits,
                next_m_idx,
                tail_start_cursor,
                tail_start_total_count,
                pre_sep_cp,
                pre_sep_total_count,
                write_leading_prefix_infix,
                write_leading_postfix: prep.write_leading_postfix,
                write_only_postfix,
                leading_postfix_has_subsequent,
                remaining_member_children: cont.remaining_member_children,
                remaining_synth: cont.remaining_synth,
                remaining_omitted_slots: cont.remaining_omitted_slots,
                tail_start_vmap,
                tail_start_unparsed_start_bits,
                tail_start_ovc_values,
                unordered_tail_counts: None,
                unordered_missing_m_idx: None,
                pre_tail_val_err_len,
                pre_tail_warn_len,
            },
        );
        Ok(())
    }

    fn capture_sequence_tail(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        spec: SequenceTailCaptureSpec<'_, '_>,
    ) -> DFDLResult<(Vec<u8>, usize, crate::io::traits::BitOrder, bool)> {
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
            let mut sub = UnparserEngine::new(self.schema, &mut tail_writer);
            sub.doc = self.doc;
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.current_occurs_index = seq_occurs_index;
            sub.in_array_context = seq_in_array_context;
            sub.active_variable_map = self.active_variable_map.take();
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.unparsed_start_bits = self.unparsed_start_bits.clone();
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            sub.skip_next_leading_sep = skip_next_leading_sep;
            sub.child_cursor = self.child_cursor;
            sub.validation_mode = self.validation_mode;
            sub.sequence_depth = self.sequence_depth;
            sub.current_props = Some(&term.properties);
            sub.function_registry = self.function_registry;
            sub.layer_registry = self.layer_registry;
            *sub.content_length_cache.borrow_mut() =
                core::mem::take(&mut *self.content_length_cache.borrow_mut());

            let sep_is_dyn = term
                .properties
                .separator_prop
                .as_ref()
                .is_some_and(crate::schema::ir::DfdlProp::is_expression);
            let mut skipped_leading_postfix = false;
            let run_res = (|| -> DFDLResult<()> {
                if write_leading_postfix {
                    if let Some(sep) = sep_opt {
                        let p_cp = sub.checkpoint_for_suspension();
                        if let Err(err) = sub.write_sequence_separator(ctx, sep) {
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
                if let Some((om_mid, om_present, om_has_sub)) = cont.remaining_omitted_slots {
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
                    sub.unparse_sequence_member_children(
                        ctx,
                        rem,
                        next_m_idx.saturating_sub(1),
                        total_element_count,
                        &mut tail_segs,
                    )?;
                }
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

            self.active_variable_map = sub.active_variable_map;
            self.ovc_values = sub.ovc_values;
            for (k, v) in sub.unparsed_start_bits {
                self.unparsed_start_bits.insert(k, v);
            }
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
            self.validation_errors.extend(sub.validation_errors);
            self.warnings.extend(sub.warnings);
            (run_res, skipped_leading_postfix)
        };
        tail_res.0?;
        out_segments.extend(tail_segs);
        let total_bits = tail_writer.position().0.saturating_sub(tail_base_bit);
        let trailing_bit_order = tail_writer.bit_order();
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
    fn collect_seg0_var_updates(
        pre_states: &[crate::expr::variables::VariableState],
        post_vm: &crate::expr::variables::VariableMap,
        out: &mut Vec<suspensions::ResolvedVarUpdate>,
    ) {
        use crate::expr::variables::VariableState;
        for (v_i, v) in post_vm.variables.iter().enumerate() {
            if let Some(prev_state) = pre_states.get(v_i) {
                let post_state = v.state.get();
                let updated = (post_state == VariableState::Set && *prev_state != VariableState::Set)
                    || (*prev_state == VariableState::Undefined
                        && post_state != VariableState::Undefined)
                    || (*prev_state == VariableState::Defined
                        && matches!(
                            post_state,
                            VariableState::Read | VariableState::ReadDefault
                        ));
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
    fn apply_seg0_var_updates(
        vm: &mut crate::expr::variables::VariableMap,
        updates: &[suspensions::ResolvedVarUpdate],
    ) {
        for upd in updates {
            if let Some(var_idx) = vm.find_var_index_by_qname(&upd.qname) {
                if let Some(var) = vm.variables.get_mut(var_idx) {
                    var.current_value = upd.value.clone();
                    var.state.set(upd.state);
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
    fn prepare_suspended_seg_vmap(
        active_vm: Option<&crate::expr::variables::VariableMap>,
        start_vm: Option<&crate::expr::variables::VariableMap>,
        reset_var_qnames: &[crate::types::QName],
    ) -> (Option<crate::expr::variables::VariableMap>, Vec<TailVarSnapshot>) {
        use crate::expr::variables::VariableState;
        let Some(active) = active_vm else {
            return (None, Vec::new());
        };
        let mut cloned = active.clone();
        let mut tail_mutated_vars = Vec::new();
        if let Some(start) = start_vm {
            for (v_i, (v, sv)) in cloned
                .variables
                .iter_mut()
                .zip(start.variables.iter())
                .enumerate()
            {
                let sv_state = sv.state.get();
                let explicit_reset = reset_var_qnames.contains(&v.name);
                if explicit_reset
                    || (sv_state == VariableState::Defined && v.state.get() != VariableState::Defined)
                {
                    tail_mutated_vars.push((v_i, v.current_value.clone(), v.state.get()));
                    v.current_value = sv.current_value.clone();
                    v.state.set(sv_state);
                    if let Some((top_val, top_state)) = v.instance_stack.last_mut() {
                        *top_val = sv.current_value.clone();
                        top_state.set(sv_state);
                    }
                }
            }
        }
        (Some(cloned), tail_mutated_vars)
    }

    /// Restores tail variable state cleared by [`Self::prepare_suspended_seg_vmap`] when the
    /// resolved segment left a variable untouched in `Defined` state (`P0-12`).
    fn restore_unupdated_tail_vars(
        vm: &mut crate::expr::variables::VariableMap,
        tail_mutated_vars: &[TailVarSnapshot],
    ) {
        use crate::expr::variables::VariableState;
        for &(v_i, ref prev_val, prev_state) in tail_mutated_vars {
            if let Some(v) = vm.variables.get_mut(v_i) {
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
    fn should_suppress_seg_separator(
        &self,
        seq_args: &SequenceUnparseArgs<'_>,
        seg: &suspensions::DeferredSegment,
        ovc_bits: usize,
        is_postfix: bool,
    ) -> bool {
        if seg.write_only_postfix || ovc_bits != 0 || seq_args.sep_opt.is_none() {
            return false;
        }
        let Some(m_term) = self.schema.get_term(seg.suspended.term_id) else {
            return false;
        };
        match &m_term.kind {
            TermKind::Element(el) => {
                let occ_num = seg.suspended.occurs_index.unwrap_or(1);
                let is_required = matches!(
                    m_term.properties.occurs_count_kind,
                    crate::schema::ir::OccursCountKind::Expression
                        | crate::schema::ir::OccursCountKind::Fixed
                ) || occ_num <= el.min_occurs;
                let allow_req_complex_any_empty = seg
                    .suspended
                    .child_elem
                    .as_ref()
                    .is_some_and(|ce| self.is_non_nil_complex_element(ce, seg.suspended.term_id));
                match seq_args.term.properties.separator_suppression_policy {
                    crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                    crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => {
                        !is_required || (is_postfix && allow_req_complex_any_empty)
                    }
                    crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                        !is_required && !seg.leading_postfix_has_subsequent
                    }
                }
            }
            _ => {
                let can_suppress = self.schema.term_has_representation(seg.suspended.term_id)
                    && !term_is_empty_statement_sequence(self.schema, seg.suspended.term_id, 0);
                match seq_args.term.properties.separator_suppression_policy {
                    crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                    crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => can_suppress,
                    crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                        can_suppress && !seg.leading_postfix_has_subsequent
                    }
                }
            }
        }
    }

    /// Evaluates one suspended segment in an isolated bit writer and returns its serialized chunk
    /// plus variable, OVC, start-bit, cursor, and diagnostic deltas.
    fn eval_suspended_segment(
        &self,
        seq_args: &SequenceUnparseArgs<'_>,
        seg: &suspensions::DeferredSegment,
        env: SegmentEvalEnv<'_>,
    ) -> DFDLResult<EvaluatedSegment> {
        use crate::expr::variables::VariableState;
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
        let mut seg_writer = BitWriter::with_bit_offset(
            VecByteSink::new(),
            ovc.bit_order,
            ovc.byte_order,
            ovc.start_bit_pos,
        );
        let mut replayed_group_cursor = None;
        let mut sub = UnparserEngine::new(self.schema, &mut seg_writer);
        sub.doc = self.doc;
        sub.base_path = ovc.base_path.clone();
        sub.current_namespaces = &ovc.namespaces;
        sub.current_occurs_index = ovc.context_occurs_index;
        sub.in_array_context = ovc.in_array_context;
        let (prepared_vm, tail_mutated_vars) = Self::prepare_suspended_seg_vmap(
            active_vmap,
            seg.tail_start_vmap.as_ref(),
            reset_var_qnames,
        );
        let pre_vmap_states = prepared_vm
            .as_ref()
            .map(|vm| vm.variables.iter().map(|v| v.state.get()).collect::<Vec<_>>());
        sub.active_variable_map = prepared_vm;
        if !ovc_values.is_empty() {
            sub.ovc_values = super::suspensions::UndoMap::from_map(ovc_values.clone());
        }
        if self.schema.needs_unparsed_start_bits() && !unparsed_start_bits.is_empty() {
            sub.unparsed_start_bits = unparsed_start_bits.clone();
        }
        sub.active_delimiters = core::mem::take(shared_delims);
        sub.validation_mode = self.validation_mode;
        sub.sequence_depth = self.sequence_depth;
        sub.function_registry = self.function_registry;
        sub.layer_registry = self.layer_registry;
        if let Some(cache) = clen_cache {
            if !cache.is_empty() {
                *sub.content_length_cache.borrow_mut() = cache.clone();
            }
        }

        let is_nested_group = allow_empty_parent_fallback
            && ovc.child_elem.is_none()
            && !matches!(
                self.schema.get_term(ovc.term_id).map(|t| &t.kind),
                Some(TermKind::Element(_))
            );
        let res = (|| -> DFDLResult<()> {
            if seg.write_only_postfix {
                if let Some(raw_sep) = seq_args.sep_opt {
                    sub.write_sequence_separator(seq_args, raw_sep)?;
                }
                return Ok(());
            }
            if seg.write_leading_prefix_infix {
                if let Some(raw_sep) = seq_args.sep_opt {
                    if seq_args.sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        || (seq_args.sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && seg.pre_sep_total_count > 0)
                    {
                        sub.write_sequence_separator(seq_args, raw_sep)?;
                    }
                }
                return Ok(());
            }
            if let Some(ref ce) = ovc.child_elem {
                sub.unparse_element_with_index(ovc.term_id, ce, ovc.occurs_index)?;
            } else if is_nested_group {
                sub.child_cursor = ovc.parent_child_cursor;
                sub.unparse_term(ovc.term_id, seq_args.parent_elem)?;
            } else if allow_empty_parent_fallback {
                let empty_parent = InfosetElement::complex(crate::types::QName::local("parent"));
                sub.unparse_term(ovc.term_id, &empty_parent)?;
            } else {
                sub.unparse_term(ovc.term_id, seq_args.parent_elem)?;
            }
            if is_nested_group {
                replayed_group_cursor = Some(sub.child_cursor);
            }
            Ok(())
        })();
        *shared_delims = sub.active_delimiters;
        res?;

        let mut var_updates = Vec::new();
        if let (Some(ref pre_states), Some(ref post_vm)) =
            (&pre_vmap_states, &sub.active_variable_map)
        {
            Self::collect_seg0_var_updates(pre_states, post_vm, &mut var_updates);
        }
        let later_var_conflict = tail_mutated_vars.iter().any(|&(v_i, ..)| {
            sub.active_variable_map
                .as_ref()
                .and_then(|vm| vm.variables.get(v_i))
                .is_some_and(|v| v.state.get() != VariableState::Defined)
        });
        let post_vm = sub.active_variable_map.map(|mut vm| {
            Self::restore_unupdated_tail_vars(&mut vm, &tail_mutated_vars);
            vm
        });
        let ovc_updates = sub
            .ovc_values
            .into_map()
            .into_iter()
            .filter(|(k, v)| ovc_values.get(k) != Some(v))
            .collect::<Vec<_>>();
        let start_bits_updates = sub
            .unparsed_start_bits
            .into_iter()
            .filter(|(k, v)| unparsed_start_bits.get(k) != Some(v))
            .collect::<Vec<_>>();
        let diags = (sub.validation_errors, sub.warnings);
        let post_clen_cache = sub.content_length_cache.into_inner();
        let bits = seg_writer.position().0.saturating_sub(ovc.start_bit_pos);
        let src_bit_order = seg_writer.bit_order();
        if bits > 0 {
            seg_writer.flush()?;
        }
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
        })
    }

    /// Resolves deferred forward-referencing OVC segments across ordered and unordered sequences
    /// and replays any variable-width or separator-suppressed tails until fixed point convergence.
    pub(super) fn resolve_suspensions(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        segments: &[suspensions::DeferredSegment],
        replay_depth: usize,
        initial_max_replays: usize,
    ) -> DFDLResult<()> {
        let allow_empty_parent_fallback = mode == ReplayMode::Ordered;
        let mut resolved: Vec<Option<super::SuspendedChunk>> = alloc::vec![None; segments.len()];
        let mut resolved_diags: Vec<Option<super::SuspendedDiagnostics>> =
            alloc::vec![None; segments.len()];
        let mut seg0_var_updates: Vec<suspensions::ResolvedVarUpdate> = Vec::new();
        let mut seg0_ovc_updates: Vec<(alloc::string::String, DfdlValue)> = Vec::new();
        let mut seg0_start_bits: Vec<(alloc::string::String, usize)> = Vec::new();
        let mut resolved_seg0_group_cursor: Option<usize> = None;
        let mut any_later_seg_var_conflict = false;
        let mut remaining = segments.len();
        let mut resolved_flags = alloc::vec![false; segments.len()];
        let mut shared_delims = core::mem::take(&mut self.active_delimiters);
        let mut last_err: Option<DFDLError> = None;

        for _pass in 0..segments.len().max(suspensions::MAX_SUSPENSION_PASSES) {
            if remaining == 0 {
                break;
            }
            let mut made_progress = false;
            let order = order_ready_segments(self.schema, segments, &resolved_flags);
            for idx in order {
                let Some(seg) = segments.get(idx) else {
                    continue;
                };
                if resolved_flags.get(idx).copied().unwrap_or(false) {
                    continue;
                }
                let clen_snapshot = (!self.content_length_cache.borrow().is_empty())
                    .then(|| self.content_length_cache.borrow().clone());
                let eval_res = self.eval_suspended_segment(
                    seq_args,
                    seg,
                    SegmentEvalEnv {
                        shared_delims: &mut shared_delims,
                        active_vmap: self.active_variable_map.as_ref(),
                        ovc_values: self.ovc_values.as_map(),
                        unparsed_start_bits: &self.unparsed_start_bits,
                        clen_cache: clen_snapshot.as_ref(),
                        reset_var_qnames: &[],
                        allow_empty_parent_fallback,
                    },
                );
                match eval_res {
                    Ok(ev) => {
                        for (k, v) in ev.ovc_updates {
                            if idx == 0 {
                                seg0_ovc_updates.push((k.clone(), v.clone()));
                            }
                            self.ovc_values.insert(k, v);
                        }
                        for (k, v) in ev.start_bits_updates {
                            if idx == 0 {
                                seg0_start_bits.push((k.clone(), v));
                            }
                            self.unparsed_start_bits.insert(k, v);
                        }
                        if idx == 0 {
                            seg0_var_updates = ev.var_updates;
                            if mode == ReplayMode::Ordered && ev.replayed_group_cursor.is_some() {
                                resolved_seg0_group_cursor = ev.replayed_group_cursor;
                            }
                        } else if ev.later_var_conflict {
                            any_later_seg_var_conflict = true;
                        }
                        self.active_variable_map = ev.post_vm;
                        *self.content_length_cache.borrow_mut() = ev.post_clen_cache;
                        if let Some(slot) = resolved_diags.get_mut(idx) {
                            *slot = Some(ev.diags);
                        }
                        if let Some(slot) = resolved.get_mut(idx) {
                            *slot = Some(ev.chunk);
                        }
                        if let Some(flag) = resolved_flags.get_mut(idx) {
                            *flag = true;
                        }
                        remaining = remaining.saturating_sub(1);
                        made_progress = true;
                    }
                    Err(err) => {
                        if !is_suspendable_ovc_error(&err) {
                            self.active_delimiters = shared_delims;
                            return Err(err);
                        }
                        last_err = Some(err);
                    }
                }
            }
            if !made_progress {
                break;
            }
        }
        self.active_delimiters = shared_delims;

        if remaining > 0 {
            return Err(Self::deadlock_error(mode, self.sequence_depth, last_err));
        }

        let seg0_suppress_prefix_infix = segments
            .first()
            .zip(resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                matches!(
                    seq_args.sep_pos,
                    crate::schema::ir::SeparatorPosition::Prefix
                        | crate::schema::ir::SeparatorPosition::Infix
                ) && !seg0.write_leading_prefix_infix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, false)
            });
        let seg0_suppress_postfix = segments
            .first()
            .zip(resolved.first().and_then(|r| r.as_ref()))
            .is_some_and(|(seg0, (_, ovc_bits, ..))| {
                seg0.write_leading_postfix
                    && self.should_suppress_seg_separator(seq_args, seg0, *ovc_bits, true)
            });
        let any_later_seg_suppressed = segments.iter().enumerate().skip(1).any(|(i, seg)| {
            resolved
                .get(i)
                .and_then(|r| r.as_ref())
                .is_some_and(|(_, bits, ..)| {
                    self.should_suppress_seg_separator(
                        seq_args,
                        seg,
                        *bits,
                        seq_args.sep_pos == crate::schema::ir::SeparatorPosition::Postfix,
                    )
                })
        });
        let cursor_mismatch = mode == ReplayMode::Ordered
            && segments.first().is_some_and(|seg0| {
                resolved_seg0_group_cursor.is_some_and(|c| c != seg0.tail_start_cursor)
            });
        let any_width_mismatch = seg0_suppress_prefix_infix
            || seg0_suppress_postfix
            || any_later_seg_suppressed
            || cursor_mismatch
            || any_later_seg_var_conflict
            || !seg0_var_updates.is_empty()
            || segments.iter().enumerate().any(|(i, seg)| {
                resolved
                    .get(i)
                    .and_then(|r| r.as_ref())
                    .is_some_and(|(_, bits, ..)| *bits != seg.assumed_ovc_bits)
            });
        let max_replays = initial_max_replays
            .max(segments.len())
            .max(suspensions::MAX_SUSPENSION_PASSES);
        if any_width_mismatch {
            if replay_depth >= max_replays {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    match mode {
                        ReplayMode::Unordered => {
                            "Unparse Error: Exceeded maximum suspension replay passes in unordered sequence"
                        }
                        ReplayMode::Ordered => {
                            "Unparse Error: Exceeded maximum suspension replay passes while resolving variable-width outputValueCalc"
                        }
                    },
                ));
            }
            if let (Some(seg0), Some(mut cur_chunk)) =
                (segments.first(), resolved.first().and_then(|r| r.clone()))
            {
                let mut seg0_diags = resolved_diags.first_mut().and_then(Option::take);
                let pre_seg0_writer_cp = self.writer.checkpoint();
                let mut rolled_back_pre_sep = false;
                let track_start_bits = self.schema.needs_unparsed_start_bits();
                let mut last_seg0_start_bits = if track_start_bits {
                    self.unparsed_start_bits.clone()
                } else {
                    alloc::collections::BTreeMap::new()
                };
                let mut last_seg0_ovc_values = self.ovc_values.clone_map();
                let mut last_seg0_var_snapshot =
                    snapshot_var_values(self.active_variable_map.as_ref());
                for _fp_iter in 0..max_replays {
                    self.validation_errors.truncate(seg0.pre_tail_val_err_len);
                    self.warnings.truncate(seg0.pre_tail_warn_len);
                    if let Some((ref errs, ref warns)) = seg0_diags {
                        self.validation_errors.extend(errs.iter().cloned());
                        self.warnings.extend(warns.iter().cloned());
                    }
                    let (ref ovc_bytes, ovc_bits, ovc_pad, ovc_init_bo, ovc_end_bo) = cur_chunk;
                    let suppress_pi = matches!(
                        seq_args.sep_pos,
                        crate::schema::ir::SeparatorPosition::Prefix
                            | crate::schema::ir::SeparatorPosition::Infix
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
                                if seq_args.sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                                    || (seq_args.sep_pos == crate::schema::ir::SeparatorPosition::Infix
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
                        ReplayMode::Ordered => {
                            resolved_seg0_group_cursor.unwrap_or(seg0.tail_start_cursor)
                        }
                        ReplayMode::Unordered => seg0.tail_start_cursor,
                    };
                    self.active_variable_map = seg0
                        .tail_start_vmap
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::clone_without_undo_log);
                    if let Some(ref mut vm) = self.active_variable_map {
                        Self::apply_seg0_var_updates(vm, &seg0_var_updates);
                    }
                    if track_start_bits {
                        self.unparsed_start_bits = seg0.tail_start_unparsed_start_bits.clone();
                        for (k, v) in &seg0_start_bits {
                            self.unparsed_start_bits.insert(k.clone(), *v);
                        }
                    }
                    self.ovc_values
                        .replace_map(seg0.tail_start_ovc_values.clone());
                    for (k, v) in &seg0_ovc_updates {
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
                    let prev_skip_sep = self.skip_next_leading_sep;
                    self.skip_next_leading_sep =
                        seg0.write_leading_prefix_infix && seg0.remaining_omitted_slots.is_none();
                    let replay_res = self.replay_tail_continuation(
                        mode,
                        seq_args,
                        seg0,
                        &mut replay_total_count,
                        &mut replay_segs,
                    );
                    self.skip_next_leading_sep = prev_skip_sep;
                    replay_res?;
                    if !replay_segs.is_empty() {
                        self.resolve_suspensions(
                            mode,
                            seq_args,
                            &replay_segs,
                            replay_depth.saturating_add(1),
                            max_replays,
                        )?;
                    }
                    if (!track_start_bits || self.unparsed_start_bits == last_seg0_start_bits)
                        && *self.ovc_values == last_seg0_ovc_values
                        && vars_match_snapshot(
                            self.active_variable_map.as_ref(),
                            &last_seg0_var_snapshot,
                        )
                    {
                        return Ok(());
                    }
                    let reset_qnames = seg0_var_updates
                        .iter()
                        .map(|u| u.qname.clone())
                        .collect::<Vec<_>>();
                    let mut fp_delims = self.active_delimiters.clone();
                    let new_eval = self.eval_suspended_segment(
                        seq_args,
                        seg0,
                        SegmentEvalEnv {
                            shared_delims: &mut fp_delims,
                            active_vmap: self.active_variable_map.as_ref(),
                            ovc_values: self.ovc_values.as_map(),
                            unparsed_start_bits: &self.unparsed_start_bits,
                            clen_cache: None,
                            reset_var_qnames: &reset_qnames,
                            allow_empty_parent_fallback,
                        },
                    )?;
                    let cursor_unchanged = mode == ReplayMode::Unordered
                        || new_eval.replayed_group_cursor == resolved_seg0_group_cursor;
                    let mut next_ovc_updates = seg0_ovc_updates.clone();
                    let ovc_changed = upsert_delta_pairs(&mut next_ovc_updates, new_eval.ovc_updates);
                    let mut next_start_bits = seg0_start_bits.clone();
                    upsert_delta_pairs(&mut next_start_bits, new_eval.start_bits_updates);
                    if new_eval.chunk == cur_chunk
                        && cursor_unchanged
                        && new_eval.var_updates == seg0_var_updates
                        && !ovc_changed
                    {
                        return Ok(());
                    }
                    let rollback_target = if rolled_back_pre_sep {
                        seg0.pre_sep_cp.unwrap_or(pre_seg0_writer_cp)
                    } else {
                        pre_seg0_writer_cp
                    };
                    self.writer.rollback(rollback_target)?;
                    cur_chunk = new_eval.chunk;
                    seg0_var_updates = new_eval.var_updates;
                    seg0_ovc_updates = next_ovc_updates;
                    seg0_start_bits = next_start_bits;
                    if mode == ReplayMode::Ordered && new_eval.replayed_group_cursor.is_some() {
                        resolved_seg0_group_cursor = new_eval.replayed_group_cursor;
                    }
                    seg0_diags = Some(new_eval.diags);
                    if track_start_bits {
                        last_seg0_start_bits = self.unparsed_start_bits.clone();
                        for (k, v) in &seg0_start_bits {
                            last_seg0_start_bits.insert(k.clone(), *v);
                        }
                    }
                    last_seg0_ovc_values = self.ovc_values.clone_map();
                    for (k, v) in &seg0_ovc_updates {
                        last_seg0_ovc_values.insert(k.clone(), v.clone());
                    }
                    let mut post_vmap = self
                        .active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::clone_without_undo_log);
                    if let Some(ref mut vm) = post_vmap {
                        Self::apply_seg0_var_updates(vm, &seg0_var_updates);
                    }
                    last_seg0_var_snapshot = snapshot_var_values(post_vmap.as_ref());
                }
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    match mode {
                        ReplayMode::Unordered => {
                            "Unparse Error: Variable-width suspended unordered outputValueCalc did not converge to a fixed point"
                        }
                        ReplayMode::Ordered => {
                            "Unparse Error: Variable-width suspended outputValueCalc did not converge to a fixed point"
                        }
                    },
                ));
            }
        }

        for diag in resolved_diags.into_iter().flatten() {
            self.validation_errors.extend(diag.0);
            self.warnings.extend(diag.1);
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

    fn deadlock_error(
        mode: ReplayMode,
        sequence_depth: usize,
        last_err: Option<DFDLError>,
    ) -> DFDLError {
        if sequence_depth > 1 {
            if let Some(err) = last_err {
                return err.into_suspension_retryable();
            }
            return DFDLError::new_static(
                DFDLErrorKind::Unparse,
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
        if let Some(err) = last_err {
            let msg = alloc::format!(
                "Unparse Error: Circular dependency / suspension deadlock while evaluating {}: {}",
                match mode {
                    ReplayMode::Unordered => "unordered outputValueCalc",
                    ReplayMode::Ordered => "outputValueCalc",
                },
                err.message.as_str()
            );
            return DFDLError::new(DFDLErrorKind::Unparse, &msg);
        }
        DFDLError::new_static(
            DFDLErrorKind::Unparse,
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

    fn replay_tail_continuation(
        &mut self,
        mode: ReplayMode,
        seq_args: &SequenceUnparseArgs<'_>,
        seg0: &suspensions::DeferredSegment,
        replay_total_count: &mut usize,
        replay_segs: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        match mode {
            ReplayMode::Unordered => {
                let mut replay_counts = seg0
                    .unordered_tail_counts
                    .clone()
                    .unwrap_or_else(|| alloc::vec![0usize; seq_args.seq.members.len()]);
                let mut is_tail_susp = false;
                if let Some(ref rem_s) = seg0.remaining_synth {
                    let susp_m_idx = seg0.unordered_missing_m_idx.unwrap_or(seg0.next_m_idx);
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
                if !is_tail_susp {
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
                if let Some((om_mid, om_present, om_has_sub)) = seg0.remaining_omitted_slots {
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
                    self.unparse_sequence_member_children(
                        seq_args,
                        rem,
                        seg0.next_m_idx.saturating_sub(1),
                        replay_total_count,
                        replay_segs,
                    )?;
                }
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
