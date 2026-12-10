//! Sequence, choice, branch-matching, and deferred suspension unparsing helpers.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::schema::ir::{NodeId, TermKind};

use crate::kernel::unparser::{suspensions, UnparserEngine};

/// Returns `true` if `term_id` (or its `GroupRef` target) is a zero-member statement-carrier sequence (§14.2).
fn term_is_empty_statement_sequence(
    schema: &crate::schema::CompiledSchema,
    term_id: NodeId,
    depth: usize,
) -> bool {
    if depth >= 16 {
        return false;
    }
    let Some(term) = schema.get_term(term_id) else {
        return false;
    };
    match &term.kind {
        TermKind::Sequence(seq) => seq.members.is_empty(),
        TermKind::GroupRef(target_id) => {
            term_is_empty_statement_sequence(schema, *target_id, depth.saturating_add(1))
        }
        _ => false,
    }
}

/// Returns `true` only when an OVC evaluation error reflects an unresolved forward
/// dependency flagged via [`DFDLError::into_suspension_retryable`] that may resolve
/// once downstream sequence members are unparsed (§17, §23).
fn is_suspendable_ovc_error(err: &DFDLError) -> bool {
    err.kind != DFDLErrorKind::ImplementationLimit && err.is_suspension_retryable()
}

/// Returns `true` if `term_id` or any descendant within `depth < 16` declares
/// `dfdl:outputValueCalc`, `dfdl:setVariable`, `dfdl:newVariableInstance`, or any dynamic
/// runtime expression property that could suspend on a forward reference (§17, §20, §23).
pub(in crate::kernel::unparser) fn term_can_suspend(
    schema: &crate::schema::CompiledSchema,
    term_id: NodeId,
    _depth: usize,
) -> bool {
    schema.term_can_suspend(term_id)
}

/// Dispatch context allowing `emit_missing_element_occurrences` to suspend cleanly in both ordered and unordered sequences (`P2-33`).
enum MissingSynthSuspCtx<'a, 'b> {
    Ordered {
        eval_args: &'a SequenceUnparseArgs<'a>,
        m_idx: usize,
        has_subsequent_output: bool,
        out_segs: &'b mut Vec<suspensions::DeferredSegment>,
    },
    Unordered {
        eval_args: &'a SequenceUnparseArgs<'a>,
        m_idx: usize,
        counts: &'b mut Vec<usize>,
        out_segs: &'b mut Vec<suspensions::DeferredSegment>,
    },
}

/// Context describing a sequence term and its separator configuration during unparsing.
#[derive(Clone, Copy)]
pub(crate) struct SequenceUnparseArgs<'a> {
    pub(crate) term: &'a crate::schema::CompiledTerm,
    pub(crate) seq: &'a crate::schema::ir::CompiledSequence,
    pub(crate) parent_elem: &'a InfosetElement,
    pub(crate) sep_opt: Option<&'a str>,
    pub(crate) sep_pos: crate::schema::ir::SeparatorPosition,
    /// `dfdl:occursIndex()` active on the enclosing sequence itself (`P1-43`).
    pub(crate) seq_occurs_index: usize,
    /// Whether the enclosing sequence is in an array context for `dfdl:occursIndex()` (`P1-43`).
    pub(crate) seq_in_array_context: bool,
    /// Whether `sep_opt` has already been evaluated and must not be re-parsed as expression syntax (`P1-15`).
    pub(crate) sep_is_evaluated: bool,
}

type TailVarSnapshot = (
    usize,
    Option<DfdlValue>,
    crate::expr::variables::VariableState,
);


/// Request parameters for emitting synthesized missing element occurrences.
pub(super) struct MissingOccurrenceRequest<'a> {
    pub member_id: NodeId,
    pub elem_name: &'a crate::types::QName,
    pub start_occ: usize,
    pub end_occ: usize,
    pub is_array: bool,
    pub is_hidden: bool,
    pub synth_state_opt: Option<ElementState>,
}

/// Origin checkpoint and member state captured at the point a forward-referencing term suspends.
pub(super) struct TailCaptureOrigin {
    pub m_idx: usize,
    pub member_id: NodeId,
    pub writer_cp: crate::io::traits::Checkpoint,
    pub pre_sep_cp: Option<crate::io::traits::Checkpoint>,
    pub write_leading_prefix_infix: bool,
    pub write_only_postfix: bool,
    pub occurs_index: Option<usize>,
    pub child_elem: Option<InfosetElement>,
    pub parent_child_cursor: usize,
    pub leading_postfix_has_subsequent: bool,
}

/// Remaining continuation slices after an ordered-sequence suspension.
pub(super) struct OrderedTailContinuation {
    pub remaining_member_children: Option<suspensions::RemainingMemberSlice>,
    pub remaining_synth: Option<suspensions::RemainingSynthSlice>,
    pub remaining_omitted_slots: Option<(NodeId, usize, bool)>,
}

/// Remaining continuation state after an unordered-sequence suspension.
pub(super) struct UnorderedTailContinuation<'a> {
    pub counts: &'a mut [usize],
    pub remaining_synth: Option<suspensions::RemainingSynthSlice>,
    pub unordered_missing_m_idx: Option<usize>,
    pub run_child_loop: bool,
    pub start_missing_m_idx: usize,
}

/// Parameters for capturing the serialized bytes and bit metadata of an ordered tail.
pub(super) struct SequenceTailCaptureSpec<'a, 'b> {
    pub next_m_idx: usize,
    pub cont: OrderedTailContinuation,
    pub total_element_count: &'a mut usize,
    pub out_segments: &'b mut Vec<suspensions::DeferredSegment>,
    pub write_leading_postfix: bool,
    pub skip_next_leading_sep: bool,
    pub tail_base_bit: usize,
    pub tail_init_bo: crate::io::traits::BitOrder,
}

/// Shared execution environment passed into [`UnparserEngine::eval_suspended_segment`].
pub(super) struct SegmentEvalEnv<'a> {
    pub shared_delims: &'a mut Vec<(alloc::string::String, bool, bool)>,
    pub active_vmap: Option<&'a crate::expr::variables::VariableMap>,
    pub ovc_values: &'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    pub unparsed_start_bits: &'a alloc::collections::BTreeMap<alloc::string::String, usize>,
    pub clen_cache: &'a crate::expr::eval::context::ContentLengthCache,
    pub reset_var_qnames: &'a [crate::types::QName],
    pub allow_empty_parent_fallback: bool,
}

/// Output chunk and state deltas produced by evaluating one deferred suspension segment.
pub(super) type SuspendedChunk = (
    Vec<u8>,
    usize,
    usize,
    crate::io::traits::BitOrder,
    crate::io::traits::BitOrder,
);
pub(super) type SuspendedDiagnostics = (Vec<DFDLError>, Vec<alloc::string::String>);

pub(super) struct EvaluatedSegment {
    pub chunk: SuspendedChunk,
    pub var_updates: Vec<suspensions::ResolvedVarUpdate>,
    pub ovc_updates: Vec<(alloc::string::String, DfdlValue)>,
    pub start_bits_updates: Vec<(alloc::string::String, usize)>,
    pub replayed_group_cursor: Option<usize>,
    pub diags: (Vec<DFDLError>, Vec<alloc::string::String>),
    pub later_var_conflict: bool,
    pub post_vm: Option<crate::expr::variables::VariableMap>,
    pub post_clen_cache: crate::expr::eval::context::ContentLengthCache,
}

/// Replay mode differentiating ordered and unordered sequence suspension resolution.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplayMode {
    Ordered,
    Unordered,
}

mod choice;
mod emptiness;
mod ordered;
mod suspension_replay;
mod unordered;

impl<'a> UnparserEngine<'a> {
    fn emit_missing_element_occurrences(
        &mut self,
        seq_args: &SequenceUnparseArgs<'_>,
        req: MissingOccurrenceRequest<'_>,
        total_element_count: &mut usize,
        mut susp_ctx: Option<MissingSynthSuspCtx<'_, '_>>,
    ) -> DFDLResult<bool> {
        let seq_term = seq_args.term;
        let sep_opt = seq_args.sep_opt;
        let sep_pos = seq_args.sep_pos;
        let MissingOccurrenceRequest {
            member_id,
            elem_name,
            start_occ,
            end_occ,
            is_array,
            is_hidden,
            synth_state_opt,
        } = req;
        let can_suspend = term_can_suspend(self.schema, member_id, 0);
        let sep_is_dyn = seq_term
            .properties
            .separator_prop
            .as_ref()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
        for occ in start_occ..end_occ {
            let vmap_cp = if can_suspend || (sep_is_dyn && susp_ctx.is_some()) {
                self.active_variable_map
                    .as_ref()
                    .map(crate::expr::variables::VariableMap::checkpoint)
            } else {
                None
            };
            let ovc_snap = (can_suspend || (sep_is_dyn && susp_ctx.is_some()))
                .then(|| self.ovc_values.clone());
            let val_err_len = self.validation_errors.len();
            let warn_len = self.warnings.len();
            let dummy = match synth_state_opt {
                Some(ref state) => {
                    if let ElementState::Value(ref def_val) = state {
                        if is_hidden {
                            self.record_synth_hidden_value(elem_name, occ, is_array, def_val);
                        }
                    }
                    let elem = InfosetElement::simple(elem_name.clone(), state.clone());
                    if is_hidden { elem.with_hidden(true) } else { elem }
                }
                None => {
                    let elem = InfosetElement::complex(elem_name.clone());
                    if is_hidden { elem.with_hidden(true) } else { elem }
                }
            };
            let prev_idx = self.current_occurs_index;
            let prev_arr = self.in_array_context;
            let occurs_idx = if is_array {
                Some(occ.saturating_add(1))
            } else {
                None
            };
            let pre_sep_cp = self.writer.checkpoint();
            if let Some(sep) = sep_opt {
                if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                    || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                        && *total_element_count > 0)
                {
                    if self.skip_next_leading_sep {
                        self.skip_next_leading_sep = false;
                    } else if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                        if sep_is_dyn && susp_ctx.is_some() && is_suspendable_ovc_error(&err) {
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
                            match susp_ctx.take() {
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args,
                                    m_idx,
                                    has_subsequent_output,
                                    out_segs,
                                }) => {
                                    let rem_synth = Some(suspensions::RemainingSynthSlice {
                                        member_id,
                                        elem_name: elem_name.clone(),
                                        next_occ: occ,
                                        end_occ,
                                        is_array,
                                        is_hidden,
                                        synth_state_opt: synth_state_opt.clone(),
                                        has_subsequent_output,
                                    });
                                    let start_child_cursor = self.child_cursor;
                                    self.suspend_ovc_and_capture_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output || occ.saturating_add(1) < end_occ,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: rem_synth,
    remaining_omitted_slots: None,
},
total_element_count,
out_segs,)?;
                                    return Ok(true);
                                }
                                Some(MissingSynthSuspCtx::Unordered {
                                    eval_args,
                                    m_idx,
                                    counts,
                                    out_segs,
                                }) => {
                                    let rem_synth = Some(suspensions::RemainingSynthSlice {
                                        member_id,
                                        elem_name: elem_name.clone(),
                                        next_occ: occ,
                                        end_occ,
                                        is_array,
                                        is_hidden,
                                        synth_state_opt: synth_state_opt.clone(),
                                        has_subsequent_output: false,
                                    });
                                    self.suspend_unordered_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: pre_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: true,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: occ.saturating_add(1) < end_occ,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(m_idx),
    run_child_loop: false,
    start_missing_m_idx: m_idx.saturating_add(1),
},
total_element_count,
out_segs,)?;
                                    return Ok(true);
                                }
                                None => {}
                            }
                        }
                        return Err(err);
                    }
                }
            }
            let writer_cp = self.writer.checkpoint();
            if let Some(oi) = occurs_idx {
                self.current_occurs_index = oi;
                self.in_array_context = true;
            }
            let res = self.unparse_element_with_index(member_id, &dummy, occurs_idx);
            self.current_occurs_index = prev_idx;
            self.in_array_context = prev_arr;
            if let Err(err) = res {
                if can_suspend && is_suspendable_ovc_error(&err) {
                    if let (Some(ref mut vm), Some(cp)) = (&mut self.active_variable_map, vmap_cp) {
                        vm.rollback(cp);
                    }
                    if let Some(snap) = ovc_snap {
                        self.ovc_values = snap;
                    }
                    self.validation_errors.truncate(val_err_len);
                    self.warnings.truncate(warn_len);
                    match susp_ctx.take() {
                        Some(MissingSynthSuspCtx::Ordered {
                            eval_args,
                            m_idx,
                            has_subsequent_output,
                            out_segs,
                        }) => {
                            let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                suspensions::RemainingSynthSlice {
                                    member_id,
                                    elem_name: elem_name.clone(),
                                    next_occ: occ.saturating_add(1),
                                    end_occ,
                                    is_array,
                                    is_hidden,
                                    synth_state_opt: synth_state_opt.clone(),
                                    has_subsequent_output,
                                }
                            });
                            let start_child_cursor = self.child_cursor;
                            self.suspend_ovc_and_capture_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: Some(dummy),
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output || occ.saturating_add(1) < end_occ,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: rem_synth,
    remaining_omitted_slots: None,
},
total_element_count,
out_segs,)?;
                            return Ok(true);
                        }
                        Some(MissingSynthSuspCtx::Unordered {
                            eval_args,
                            m_idx,
                            counts,
                            out_segs,
                        }) => {
                            let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                suspensions::RemainingSynthSlice {
                                    member_id,
                                    elem_name: elem_name.clone(),
                                    next_occ: occ.saturating_add(1),
                                    end_occ,
                                    is_array,
                                    is_hidden,
                                    synth_state_opt: synth_state_opt.clone(),
                                    has_subsequent_output: false,
                                }
                            });
                            self.suspend_unordered_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp,
    pre_sep_cp: Some(pre_sep_cp),
    write_leading_prefix_infix: false,
    write_only_postfix: false,
    occurs_index: occurs_idx,
    child_elem: Some(dummy),
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: occ.saturating_add(1) < end_occ,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(m_idx),
    run_child_loop: false,
    start_missing_m_idx: m_idx.saturating_add(1),
},
total_element_count,
out_segs,)?;
                            return Ok(true);
                        }
                        None => {}
                    }
                }
                return Err(err);
            }
            let post_vmap_cp = if sep_is_dyn && susp_ctx.is_some() {
                self.active_variable_map
                    .as_ref()
                    .map(crate::expr::variables::VariableMap::checkpoint)
            } else {
                None
            };
            let post_ovc_snap =
                (sep_is_dyn && susp_ctx.is_some()).then(|| self.ovc_values.clone());
            let post_val_err_len = self.validation_errors.len();
            let post_warn_len = self.warnings.len();
            let post_sep_cp = self.writer.checkpoint();
            if let Some(sep) = sep_opt {
                if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                    if let Err(err) = self.write_sequence_separator(seq_args, sep) {
                        if sep_is_dyn && susp_ctx.is_some() && is_suspendable_ovc_error(&err) {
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
                            match susp_ctx.take() {
                                Some(MissingSynthSuspCtx::Ordered {
                                    eval_args,
                                    m_idx,
                                    has_subsequent_output,
                                    out_segs,
                                }) => {
                                    let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: elem_name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ,
                                            is_array,
                                            is_hidden,
                                            synth_state_opt: synth_state_opt.clone(),
                                            has_subsequent_output,
                                        }
                                    });
                                    let start_child_cursor = self.child_cursor;
                                    self.suspend_ovc_and_capture_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: start_child_cursor,
    leading_postfix_has_subsequent: has_subsequent_output || occ.saturating_add(1) < end_occ,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: rem_synth,
    remaining_omitted_slots: None,
},
total_element_count,
out_segs,)?;
                                    return Ok(true);
                                }
                                Some(MissingSynthSuspCtx::Unordered {
                                    eval_args,
                                    m_idx,
                                    counts,
                                    out_segs,
                                }) => {
                                    let rem_synth = (occ.saturating_add(1) < end_occ).then(|| {
                                        suspensions::RemainingSynthSlice {
                                            member_id,
                                            elem_name: elem_name.clone(),
                                            next_occ: occ.saturating_add(1),
                                            end_occ,
                                            is_array,
                                            is_hidden,
                                            synth_state_opt: synth_state_opt.clone(),
                                            has_subsequent_output: false,
                                        }
                                    });
                                    self.suspend_unordered_tail(
eval_args,
TailCaptureOrigin {
    m_idx,
    member_id,
    writer_cp: post_sep_cp,
    pre_sep_cp: None,
    write_leading_prefix_infix: false,
    write_only_postfix: true,
    occurs_index: occurs_idx,
    child_elem: None,
    parent_child_cursor: self.child_cursor,
    leading_postfix_has_subsequent: occ.saturating_add(1) < end_occ,
},
UnorderedTailContinuation {
    counts,
    remaining_synth: rem_synth,
    unordered_missing_m_idx: Some(m_idx),
    run_child_loop: false,
    start_missing_m_idx: m_idx.saturating_add(1),
},
total_element_count,
out_segs,)?;
                                    return Ok(true);
                                }
                                None => {}
                            }
                        }
                        return Err(err);
                    }
                }
            }
            *total_element_count = total_element_count.saturating_add(1);
        }
        Ok(false)
    }


    pub(crate) fn record_synth_hidden_value(
        &mut self,
        name: &crate::types::QName,
        occ_idx_0: usize,
        is_array: bool,
        val: &DfdlValue,
    ) {
        let mut path = self.base_path.clone();
        for (seg, ns, idx) in &self.path_stack {
            let _ = path.try_push_step(super::path_step_from_stack(seg, ns, *idx));
        }
        let occ_pred = is_array.then_some(occ_idx_0.saturating_add(1));
        let _ = path.try_push_step(super::path_step_from_stack(
            &name.local_name,
            &name.namespace,
            occ_pred,
        ));
        self.ovc_values.insert(alloc::format!("{}", path), val.clone());
    }

    /// Emits a synthetic `dfdl:occursStopValue` element with `execute_set_variables` and
    /// facet validation side effects suppressed (§16.1.5).
    pub(crate) fn emit_direct_stop_value(&mut self, member_id: NodeId) -> DFDLResult<()> {
        let Some(m_term) = self.schema.get_term(member_id) else {
            return Ok(());
        };
        let Some(raw_stop) = m_term.properties.occurs_stop_value() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: occursCountKind='stopValue' requires dfdl:occursStopValue",
            ));
        };
        let first_tok = raw_stop.split_whitespace().next().unwrap_or("");
        let prev_raw_stop = self.raw_stop_bytes_override.take();
        let stop_val = if first_tok == "%ES;" {
            let empty = alloc::string::String::new();
            match &m_term.kind {
                TermKind::Element(el) => match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(st) => match st {
                        crate::infoset::DfdlSimpleType::Date => DfdlValue::Date(empty),
                        crate::infoset::DfdlSimpleType::Time => DfdlValue::Time(empty),
                        crate::infoset::DfdlSimpleType::DateTime => DfdlValue::DateTime(empty),
                        _ => crate::kernel::shared::coercion::parse_typed_literal_token(
                            &empty,
                            st,
                            &m_term.properties,
                        )
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Invalid dfdl:occursStopValue '{}' for {:?}",
                                    first_tok, st
                                ),
                            )
                        })?,
                    },
                    crate::schema::ir::CompiledType::Complex(_) => DfdlValue::String(empty),
                },
                _ => DfdlValue::String(empty),
            }
        } else if super::framing::delimiter_has_raw_byte_entity(first_tok) {
            let raw_bytes = self.encode_unparse_delimiter_bytes(first_tok, &m_term.properties)?;
            let is_hex_binary = matches!(
                &m_term.kind,
                TermKind::Element(el)
                    if matches!(
                        el.type_ir,
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::HexBinary
                        )
                    )
            );
            if is_hex_binary {
                DfdlValue::HexBinary(raw_bytes)
            } else {
                self.raw_stop_bytes_override = Some(raw_bytes);
                match &m_term.kind {
                    TermKind::Element(el) => match el.type_ir {
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::Int
                            | crate::infoset::DfdlSimpleType::Long
                            | crate::infoset::DfdlSimpleType::Short
                            | crate::infoset::DfdlSimpleType::Byte
                            | crate::infoset::DfdlSimpleType::Integer,
                        ) => DfdlValue::Int(0),
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::UnsignedInt
                            | crate::infoset::DfdlSimpleType::UnsignedLong
                            | crate::infoset::DfdlSimpleType::UnsignedShort
                            | crate::infoset::DfdlSimpleType::UnsignedByte
                            | crate::infoset::DfdlSimpleType::NonNegativeInteger,
                        ) => DfdlValue::UnsignedInt(0),
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::Boolean,
                        ) => DfdlValue::Boolean(false),
                        _ => DfdlValue::String(alloc::string::String::new()),
                    },
                    _ => DfdlValue::String(alloc::string::String::new()),
                }
            }
        } else {
            let nl = if first_tok.contains("%NL;") {
                self.resolve_output_new_line(&m_term.properties)?
            } else {
                alloc::string::String::from("\n")
            };
            let mut stop_str = alloc::string::String::new();
            for piece in super::framing::decode_unparse_delimiter_pieces(first_tok, &nl) {
                if let super::framing::UnparseDelimPiece::Text(t) = piece {
                    stop_str.push_str(&t);
                }
            }
            match &m_term.kind {
                TermKind::Element(el) => match el.type_ir {
                    crate::schema::ir::CompiledType::Simple(st) => match st {
                        crate::infoset::DfdlSimpleType::Date => DfdlValue::Date(stop_str),
                        crate::infoset::DfdlSimpleType::Time => DfdlValue::Time(stop_str),
                        crate::infoset::DfdlSimpleType::DateTime => DfdlValue::DateTime(stop_str),
                        _ => crate::kernel::shared::coercion::parse_typed_literal_token(
                            &stop_str,
                            st,
                            &m_term.properties,
                        )
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Invalid dfdl:occursStopValue '{}' for {:?}",
                                    first_tok, st
                                ),
                            )
                        })?,
                    },
                    crate::schema::ir::CompiledType::Complex(_) => DfdlValue::String(stop_str),
                },
                _ => DfdlValue::String(stop_str),
            }
        };
        let stop_elem = InfosetElement::simple(
            m_term.name.clone(),
            ElementState::Value(stop_val),
        );
        let prev_suppress = self.suppress_stop_value_side_effects;
        self.suppress_stop_value_side_effects = true;
        let res = self.unparse_element_with_index(member_id, &stop_elem, None);
        self.suppress_stop_value_side_effects = prev_suppress;
        self.raw_stop_bytes_override = prev_raw_stop;
        res
    }

    /// Emits the first configured `dfdl:occursStopValue` token after unparsing an element with
    /// `dfdl:occursCountKind="stopValue"` (DFDL v1.0 §16.1.5).
    pub(super) fn emit_stop_value_if_needed(
        &mut self,
        eval_ctx: &SequenceUnparseArgs<'_>,
        m_idx: usize,
        member_id: NodeId,
        total_element_count: &mut usize,
        out_segments: Option<&mut Vec<suspensions::DeferredSegment>>,
    ) -> DFDLResult<bool> {
        let Some(m_term) = self.schema.get_term(member_id) else {
            return Ok(false);
        };
        if m_term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::StopValue {
            return Ok(false);
        }
        let sep_is_dyn = eval_ctx
            .term
            .properties
            .separator_prop
            .as_ref()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression);
        if let Some(sep) = eval_ctx.sep_opt {
            if eval_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                || (eval_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Infix
                    && *total_element_count > 0)
            {
                self.write_sequence_separator(eval_ctx, sep)?;
            }
        }
        self.emit_direct_stop_value(member_id)?;
        if let Some(sep) = eval_ctx.sep_opt {
            if eval_ctx.sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                let post_vmap_cp = if sep_is_dyn && out_segments.is_some() {
                    self.active_variable_map
                        .as_ref()
                        .map(crate::expr::variables::VariableMap::checkpoint)
                } else {
                    None
                };
                let post_ovc_snap =
                    (sep_is_dyn && out_segments.is_some()).then(|| self.ovc_values.clone());
                let post_val_err_len = self.validation_errors.len();
                let post_warn_len = self.warnings.len();
                let post_sep_cp = self.writer.checkpoint();
                if let Err(err) = self.write_sequence_separator(eval_ctx, sep) {
                    if let Some(segs) = out_segments {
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
                            self.suspend_ovc_and_capture_tail(
eval_ctx,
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
    leading_postfix_has_subsequent: false,
},
OrderedTailContinuation {
    remaining_member_children: None,
    remaining_synth: None,
    remaining_omitted_slots: None,
},
total_element_count,
segs,)?;
                            return Ok(true);
                        }
                    }
                    return Err(err);
                }
            }
        }
        *total_element_count = total_element_count.saturating_add(1);
        Ok(false)
    }

    /// Returns `true` if `member_id` is a non-nilled complex element whose empty children
    /// allow postfix suppression under `anyEmpty` (§14.2.3).
    pub(super) fn is_non_nil_complex_element(&self, child_elem: &InfosetElement, member_id: NodeId) -> bool {
        !child_elem.state.is_nil()
            && child_elem.nil_attribute != Some(true)
            && self.schema.get_term(member_id).is_some_and(|mt| {
                matches!(
                    mt.kind,
                    TermKind::Element(ref el)
                        if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
                )
            })
    }

}
