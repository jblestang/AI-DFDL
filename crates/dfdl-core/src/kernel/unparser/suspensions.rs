//! DFDL unparser variable map and runtime property evaluation.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::traits::{BitOrder, ByteOrder, ByteSink};
use crate::schema::{CompiledTerm, NodeId};
use crate::types::InfosetPath;
use super::UnparserEngine;

/// Maximum multi-pass iterations allowed when resolving chained DFDL §20 unparser suspensions.
pub(crate) const MAX_SUSPENSION_PASSES: usize = 16;

/// Remaining occurrences in a slice after a suspended infoset-present array OVC.
#[derive(Clone, Copy)]
pub(crate) struct RemainingMemberSlice {
    pub(crate) member_id: NodeId,
    pub(crate) c_start: usize,
    pub(crate) next_child_idx: usize,
    pub(crate) c_end: usize,
    pub(crate) is_array: bool,
    pub(crate) min_occurs: usize,
    pub(crate) has_subsequent_output: bool,
}

/// Remaining missing/synthesized occurrences after a suspended synthesized element.
#[derive(Clone)]
pub(crate) struct RemainingSynthSlice {
    pub(crate) member_id: NodeId,
    pub(crate) elem_name: crate::types::QName,
    pub(crate) next_occ: usize,
    pub(crate) end_occ: usize,
    pub(crate) is_array: bool,
    pub(crate) is_hidden: bool,
    pub(crate) synth_state_opt: Option<crate::infoset::state::ElementState>,
    pub(crate) has_subsequent_output: bool,
}

/// Captured variable state delta produced by resolving a suspended segment's own term.
#[derive(Clone, PartialEq)]
pub(crate) struct ResolvedVarUpdate {
    pub(crate) qname: crate::types::QName,
    pub(crate) value: Option<DfdlValue>,
    pub(crate) state: crate::expr::variables::VariableState,
}

/// Captured state for a suspended `dfdl:outputValueCalc` element whose dependencies
/// were not yet ready during the initial document-order unparse pass.
pub(crate) struct SuspendedOvc {
    pub(crate) term_id: NodeId,
    pub(crate) base_path: InfosetPath,
    pub(crate) namespaces: Vec<(String, String)>,
    /// Index predicate (`[i]`) for the suspended element itself when it is an array occurrence.
    pub(crate) occurs_index: Option<usize>,
    /// Active `dfdl:occursIndex()` value from the enclosing array context (may apply to scalar descendants).
    pub(crate) context_occurs_index: usize,
    pub(crate) in_array_context: bool,
    pub(crate) bit_order: BitOrder,
    pub(crate) byte_order: ByteOrder,
    pub(crate) start_bit_pos: usize,
    pub(crate) child_elem: Option<InfosetElement>,
    pub(crate) parent_child_cursor: usize,
}

/// Buffered trailing DataOutputStream segment recorded after a [`SuspendedOvc`].
pub(crate) struct DeferredSegment {
    pub(crate) suspended: SuspendedOvc,
    pub(crate) trailing_bytes: Vec<u8>,
    pub(crate) trailing_bits: usize,
    pub(crate) trailing_start_pad: usize,
    pub(crate) trailing_init_bit_order: BitOrder,
    pub(crate) trailing_bit_order: BitOrder,
    /// Speculative bit width assumed for the suspended OVC when capturing the tail.
    pub(crate) assumed_ovc_bits: usize,
    pub(crate) next_m_idx: usize,
    pub(crate) tail_start_cursor: usize,
    pub(crate) tail_start_total_count: usize,
    pub(crate) pre_sep_cp: Option<crate::io::traits::Checkpoint>,
    pub(crate) pre_sep_total_count: usize,
    pub(crate) write_leading_prefix_infix: bool,
    pub(crate) write_leading_postfix: bool,
    pub(crate) write_only_postfix: bool,
    pub(crate) leading_postfix_has_subsequent: bool,
    pub(crate) remaining_member_children: Option<RemainingMemberSlice>,
    pub(crate) remaining_synth: Option<RemainingSynthSlice>,
    pub(crate) remaining_omitted_slots: Option<(NodeId, usize, bool)>,
    pub(crate) tail_start_vmap: Option<crate::expr::variables::VariableMap>,
    pub(crate) tail_start_unparsed_start_bits:
        alloc::collections::BTreeMap<alloc::string::String, usize>,
    pub(crate) tail_start_ovc_values:
        alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    pub(crate) unordered_tail_counts: Option<Vec<usize>>,
    pub(crate) unordered_missing_m_idx: Option<usize>,
    /// Length of `validation_errors` immediately before speculative tail capture (`P2-34`).
    pub(crate) pre_tail_val_err_len: usize,
    /// Length of `warnings` immediately before speculative tail capture (`P2-34`).
    pub(crate) pre_tail_warn_len: usize,
}

/// Writes `total_bits` serialized from a flushed `BitWriter<VecByteSink>` sub-writer starting at
/// bit-in-byte offset `initial_pad_bits` (`0..8`) into `writer`, switching `writer.bit_order()`
/// at byte boundaries to preserve `initial_bit_order` and `final_bit_order` (§11.2, §17).
pub(crate) fn write_bit_chunk(
    writer: &mut BitWriter<dyn ByteSink + '_>,
    bytes: &[u8],
    total_bits: usize,
    initial_pad_bits: usize,
    initial_bit_order: BitOrder,
    final_bit_order: BitOrder,
) -> DFDLResult<()> {
    if total_bits == 0 {
        return Ok(());
    }
    let pad = initial_pad_bits % 8;
    let mut remaining = total_bits;
    let mut byte_idx = 0usize;

    if pad > 0 {
        if let Some(&first) = bytes.first() {
            let head_bits = remaining.min(8usize.saturating_sub(pad));
            if writer.is_byte_aligned() && writer.bit_order() != initial_bit_order {
                writer.set_bit_order(initial_bit_order);
            }
            let mask = ((1u16 << head_bits).saturating_sub(1)) as u8;
            let val = match initial_bit_order {
                BitOrder::MostSignificantBitFirst => {
                    let shift = 8usize.saturating_sub(pad.saturating_add(head_bits));
                    u64::from((first >> shift) & mask)
                }
                BitOrder::LeastSignificantBitFirst => u64::from((first >> pad) & mask),
            };
            writer.write_bits(val, head_bits)?;
            remaining = remaining.saturating_sub(head_bits);
            byte_idx = 1;
        }
    }

    let full_bytes = remaining / 8;
    if full_bytes > 0 {
        if let Some(whole) = bytes.get(byte_idx..byte_idx.saturating_add(full_bytes)) {
            if pad == 0 && writer.is_byte_aligned() && writer.bit_order() != initial_bit_order {
                writer.set_bit_order(initial_bit_order);
            }
            writer.write_bytes(whole)?;
        }
        byte_idx = byte_idx.saturating_add(full_bytes);
    }

    let rem_bits = remaining % 8;
    if rem_bits > 0 {
        if let Some(&last) = bytes.get(byte_idx) {
            if writer.is_byte_aligned() && writer.bit_order() != final_bit_order {
                writer.set_bit_order(final_bit_order);
            }
            let val = match final_bit_order {
                BitOrder::MostSignificantBitFirst => {
                    u64::from(last >> (8usize.saturating_sub(rem_bits)))
                }
                BitOrder::LeastSignificantBitFirst => {
                    let mask = ((1u16 << rem_bits).saturating_sub(1)) as u8;
                    u64::from(last & mask)
                }
            };
            writer.write_bits(val, rem_bits)?;
        }
    }

    if writer.is_byte_aligned() && writer.bit_order() != final_bit_order {
        writer.set_bit_order(final_bit_order);
    }
    Ok(())
}

impl<'a> UnparserEngine<'a> {
    pub(crate) fn make_expr_context(&mut self) -> crate::expr::ExprContext<'_> {
        let mut path = self.base_path.clone();
        for (seg, ns, idx) in &self.path_stack {
            let _ = path.try_push_step(super::path_step_from_stack(seg, ns, *idx));
        }
        self.current_path = path;

        let vmap = self
            .active_variable_map
            .as_ref()
            .unwrap_or(&self.schema.variable_map);
        let mut ctx = crate::expr::ExprContext::with_variable_map(
            self.doc,
            &self.current_path,
            &[],
            Some(vmap),
        )
        .with_schema(self.schema)
        .with_occurs_index(self.current_occurs_index)
        .with_in_array(self.in_array_context)
        .with_current_bit_pos(self.writer.position().0)
        .with_namespaces(self.current_namespaces)
        .with_ovc_values(Some(&self.ovc_values))
        .with_unparsed_start_bits(Some(&self.unparsed_start_bits))
        .with_content_length_cache(Some(&self.content_length_cache))
        .with_function_registry_opt(self.function_registry)
        .with_layer_registry_opt(self.layer_registry)
        .for_unparsing();
        if let Some(cp) = self.current_props {
            ctx = ctx.with_current_props(cp);
        }
        ctx
    }

    /// Runs `dfdl:setVariable` bindings for `term` normally (non-OVC elements).
    pub(crate) fn execute_set_variables(&mut self, term: &CompiledTerm) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, false)
    }

    /// Runs `dfdl:setVariable` bindings after OVC evaluation, treating an idempotent write to
    /// an already-`Read` variable with the same coerced value as a no-op (TDML parity P2-22
    /// excluded: required by `test_dfdlschema_pcap` where `dfdl:byteOrder` is read before
    /// `MagicNumber` OVC re-asserts it).
    pub(crate) fn execute_set_variables_after_ovc(&mut self, term: &CompiledTerm) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, true)
    }

    fn execute_set_variables_inner(&mut self, term: &CompiledTerm, allow_idempotent_read: bool) -> DFDLResult<()> {
        if !term.properties.set_variables_compiled.is_empty() {
            for (var_name, ast_opt, raw_str) in &term.properties.set_variables_compiled {
                let is_parse_only = self
                    .variable_map()
                    .find_var_index_by_qname(var_name)
                    .and_then(|v_idx| self.variable_map().variables.get(v_idx))
                    .is_some_and(|var| {
                        var.direction == crate::expr::variables::VariableDirection::ParseOnly
                    });
                if is_parse_only {
                    continue;
                }
                let evaluated = if let Some(ref ast) = ast_opt {
                    let mut ctx = self.make_expr_context();
                    crate::expr::eval_expr(ast, &mut ctx)?
                } else {
                    DfdlValue::String(raw_str.clone())
                };
                if allow_idempotent_read {
                    let vmap = self.variable_map();
                    if let Some(var_idx) = vmap.find_var_index_by_qname(var_name) {
                        if let Some(var) = vmap.variables.get(var_idx) {
                            if var.state.get() == crate::expr::variables::VariableState::Read {
                                let coerced = var.var_type.coerce_value(&evaluated).unwrap_or_else(|| evaluated.clone());
                                if var.current_value.as_ref() == Some(&coerced) {
                                    continue;
                                }
                            }
                        }
                    }
                }
                self.variable_map_mut()
                    .set_variable_validated(var_name, evaluated, false)?;
            }
        }
        Ok(())
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term` (§7.7),
    /// rolling back already-pushed instances if a later instance fails.
    pub(crate) fn execute_new_variable_instances(&mut self, term: &CompiledTerm) -> DFDLResult<()> {
        for (idx, (var_name, ast_opt, raw_str_opt)) in
            term.properties.new_variable_instances_compiled.iter().enumerate()
        {
            let is_parse_only = self
                .variable_map()
                .find_var_index_by_qname(var_name)
                .and_then(|v_idx| self.variable_map().variables.get(v_idx))
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::ParseOnly
                });
            if is_parse_only {
                continue;
            }
            let eval_res = if let Some(ref ast) = ast_opt {
                let mut ctx = self.make_expr_context();
                crate::expr::eval_expr(ast, &mut ctx).map(Some)
            } else {
                // Without defaultValue, initialize in Undefined state (§7.8); downstream
                // suspensions resolve any forward dfdl:setVariable cleanly.
                Ok(raw_str_opt
                    .as_ref()
                    .map(|raw_str| DfdlValue::String(raw_str.clone())))
            };
            let evaluated = match eval_res {
                Ok(val) => val,
                Err(e) => {
                    self.pop_new_variable_instances_up_to(term, idx);
                    return Err(e);
                }
            };
            if let Err(e) = self.variable_map_mut().new_variable_instance(var_name, evaluated) {
                self.pop_new_variable_instances_up_to(term, idx);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Pops the first `limit` `dfdl:newVariableInstance` bindings attached to `term` in reverse order.
    fn pop_new_variable_instances_up_to(&mut self, term: &CompiledTerm, limit: usize) {
        let count = limit.min(term.properties.new_variable_instances_compiled.len());
        let slice = crate::util::get_slice_checked(
            &term.properties.new_variable_instances_compiled,
            0,
            count,
        )
        .unwrap_or(&[]);
        for (var_name, _, _) in slice.iter().rev() {
            let is_parse_only = self
                .variable_map()
                .find_var_index_by_qname(var_name)
                .and_then(|idx| self.variable_map().variables.get(idx))
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::ParseOnly
                });
            if is_parse_only {
                continue;
            }
            self.variable_map_mut().pop_variable_instance(var_name);
        }
    }

    /// Pops `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    pub(crate) fn pop_new_variable_instances(&mut self, term: &CompiledTerm) {
        self.pop_new_variable_instances_up_to(
            term,
            term.properties.new_variable_instances_compiled.len(),
        );
    }


    /// Evaluates a dynamic `DfdlProp<String>` runtime property with in-scope namespaces, propagating expression errors (§20, §23).
    pub(crate) fn eval_runtime_dfdl_prop<'p>(
        &mut self,
        prop: &'p crate::schema::ir::DfdlProp<String>,
        ns: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match prop {
            crate::schema::ir::DfdlProp::Constant(c) => Ok(alloc::borrow::Cow::Borrowed(c.as_str())),
            crate::schema::ir::DfdlProp::Expression(expr) => {
                let mut ctx = self.make_expr_context();
                ctx.in_scope_namespaces = ns;
                let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                Ok(alloc::borrow::Cow::Owned(alloc::format!("{}", val)))
            }
        }
    }

    /// Evaluates a raw property string that may contain a `{ ... }` expression, propagating errors (§20, §23).
    pub(crate) fn eval_runtime_prop_str<'p>(
        &mut self,
        raw: &'p str,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(inner) => {
                let ast = crate::expr::parse_expr(inner).map_err(|e| {
                    if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() {
                        e
                    } else {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Invalid expression in property '{}': {}",
                                raw, e
                            ),
                        )
                    }
                })?;
                let mut ctx = self.make_expr_context();
                let val = crate::expr::eval_expr(&ast, &mut ctx)?;
                Ok(alloc::borrow::Cow::Owned(alloc::format!("{}", val)))
            }
            crate::expr::PropertySyntax::Literal(lit) => Ok(alloc::borrow::Cow::Borrowed(lit)),
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
            }
        }
    }

}
