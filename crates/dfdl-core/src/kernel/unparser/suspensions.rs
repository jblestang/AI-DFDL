//! DFDL unparser variable map and runtime property evaluation.
//!
//! Normative reference: [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228).

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::traits::{BitOrder, ByteOrder, ByteSink};
use crate::schema::semantic::SemanticTerm;
use crate::schema::types::{DfdlProp, NodeId};
use crate::types::InfosetPath;
use super::UnparserEngine;

/// Maximum multi-pass iterations allowed when resolving chained DFDL §9.7 / §18.6 unparser suspensions.
pub(crate) const MAX_SUSPENSION_PASSES: usize = 16;

/// `BTreeMap` wrapper with an append-only undo log for allocation-free speculative
/// checkpointing and O(k) rollback during unparser suspension handling.
#[derive(Debug, Clone)]
pub(crate) struct UndoMap<K, V> {
    map: BTreeMap<K, V>,
    undo_log: Vec<(K, Option<V>)>,
}

impl<K, V> Default for UndoMap<K, V> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> core::ops::Deref for UndoMap<K, V> {
    type Target = BTreeMap<K, V>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<K, V> UndoMap<K, V> {
    /// Constructs an empty [`UndoMap`].
    #[inline]
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            map: BTreeMap::new(),
            undo_log: Vec::new(),
        }
    }
}

impl<K: Ord + Clone, V> UndoMap<K, V> {

    /// Wraps an existing `BTreeMap` with an empty undo log.
    #[inline]
    #[must_use]
    pub(crate) const fn from_map(map: BTreeMap<K, V>) -> Self {
        Self {
            map,
            undo_log: Vec::new(),
        }
    }

    /// Consumes the wrapper and returns the underlying `BTreeMap`.
    #[inline]
    #[must_use]
    pub(crate) fn into_map(self) -> BTreeMap<K, V> {
        self.map
    }

    /// Borrows the underlying `BTreeMap`.
    #[inline]
    #[must_use]
    pub(crate) const fn as_map(&self) -> &BTreeMap<K, V> {
        &self.map
    }

    /// Replaces the entire map and clears any prior undo entries.
    #[inline]
    pub(crate) fn replace_map(&mut self, map: BTreeMap<K, V>) {
        self.map = map;
        self.undo_log.clear();
    }

    /// Returns a cloned snapshot of the underlying `BTreeMap`.
    #[inline]
    #[must_use]
    pub(crate) fn clone_map(&self) -> BTreeMap<K, V>
    where
        V: Clone,
    {
        self.map.clone()
    }

    /// Inserts or replaces `key`, recording the prior state in the undo log.
    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        V: Clone,
    {
        let prev = self.map.insert(key.clone(), value);
        self.undo_log.push((key, prev.clone()));
        prev
    }

    /// Returns an O(1) allocation-free checkpoint marker.
    #[inline]
    #[must_use]
    pub(crate) fn checkpoint(&self) -> usize {
        self.undo_log.len()
    }

    /// Rolls back map entries to the state captured at `cp`.
    pub(crate) fn rollback(&mut self, cp: usize) {
        while self.undo_log.len() > cp {
            if let Some((k, prev)) = self.undo_log.pop() {
                match prev {
                    Some(v) => {
                        self.map.insert(k, v);
                    }
                    None => {
                        self.map.remove(&k);
                    }
                }
            }
        }
    }

    /// Discards accumulated rollback history when no speculative checkpoint is active.
    #[cfg(test)]
    #[inline]
    pub(crate) fn clear_undo_log(&mut self) {
        self.undo_log.clear();
    }
}

/// Allocation-free composite checkpoint marker for speculative unparse / suspension rollback.
#[derive(Debug, Clone, Copy)]
pub(crate) struct UnparseCheckpoint {
    pub(crate) writer_cp: crate::io::Checkpoint,
    pub(crate) vmap_cp: Option<crate::expr::variables::VariableCheckpoint>,
    pub(crate) ovc_cp: usize,
    pub(crate) val_err_len: usize,
    pub(crate) warn_len: usize,
    pub(crate) skip_next_leading_sep: bool,
}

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
/// at byte boundaries to preserve `initial_bit_order` and `final_bit_order` (§11.3, §11.4, §17).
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
    pub(crate) fn try_make_expr_context(&mut self) -> DFDLResult<crate::expr::ExprContext<'_>> {
        self.current_path = self.try_current_infoset_path()?;
        if self.active_variable_map.is_none() && self.schema.has_runtime_variables() {
            self.active_variable_map = Some(self.schema.variable_map().fresh_copy());
        }

        let mut ctx = crate::expr::ExprContext::with_variable_map(
            self.doc,
            &self.current_path,
            &[],
            self.active_variable_map.as_ref(),
        )
        .with_schema(self.schema)
        .with_occurs_index(self.current_occurs_index)
        .with_in_array(self.in_array_context)
        .with_current_bit_pos(self.writer.position().0)
        .with_namespaces(self.current_namespaces)
        .with_ovc_values(Some(self.ovc_values.as_map()))
        .with_unparsed_start_bits(Some(&self.unparsed_start_bits))
        .with_content_length_cache(Some(&self.content_length_cache))
        .with_function_registry_opt(self.function_registry)
        .with_layer_registry_opt(self.layer_registry)
        .for_unparsing();
        if let Some(cp) = self.current_props {
            ctx = ctx.with_current_props(cp);
        }
        Ok(ctx)
    }

    /// Runs `dfdl:setVariable` bindings for `term` normally (non-OVC elements).
    pub(crate) fn execute_set_variables(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, false)
    }

    /// Runs `dfdl:setVariable` bindings after OVC evaluation, treating an idempotent write to
    /// an already-`Read` variable with the same coerced value as a no-op (TDML parity P2-22
    /// excluded: required by `test_dfdlschema_pcap` where `dfdl:byteOrder` is read before
    /// `MagicNumber` OVC re-asserts it).
    pub(crate) fn execute_set_variables_after_ovc(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        self.execute_set_variables_inner(term, true)
    }

    fn execute_set_variables_inner(&mut self, term: &SemanticTerm, allow_idempotent_read: bool) -> DFDLResult<()> {
        let props = self.term_props(term.id)?;
        if !props.set_variables_compiled.is_empty() {
            let set_var_slots = self
                .schema
                .expr_plan(term.id)
                .map(|p| p.set_var_slots.as_slice());
            for (idx, (var_name, ast_opt, raw_str)) in
                props.set_variables_compiled.iter().enumerate()
            {
                let slot_opt = set_var_slots.and_then(|slots| slots.get(idx).copied().flatten());
                let vmap = self.variable_map();
                let var_opt = slot_opt
                    .and_then(|slot| vmap.get_var_by_slot(slot))
                    .or_else(|| {
                        vmap.find_var_index_by_qname(var_name)
                            .and_then(|v_idx| vmap.variables.get(v_idx))
                    });
                let is_parse_only = var_opt.is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::ParseOnly
                });
                if is_parse_only {
                    continue;
                }
                let evaluated = if let Some(ref ast) = ast_opt {
                    let mut ctx = self.try_make_expr_context()?;
                    crate::expr::eval_expr(ast, &mut ctx)?
                } else {
                    DfdlValue::String(raw_str.clone())
                };
                if allow_idempotent_read {
                    let vmap = self.variable_map();
                    let var_opt = slot_opt
                        .and_then(|slot| vmap.get_var_by_slot(slot))
                        .or_else(|| {
                            vmap.find_var_index_by_qname(var_name)
                                .and_then(|var_idx| vmap.variables.get(var_idx))
                        });
                    if let Some(var) = var_opt {
                        if var.state.get() == crate::expr::variables::VariableState::Read {
                            let coerced = var.var_type.coerce_value(&evaluated).unwrap_or_else(|| evaluated.clone());
                            if var.current_value.as_ref() == Some(&coerced) {
                                continue;
                            }
                        }
                    }
                }
                if let Some(slot) = slot_opt {
                    self.variable_map_mut()
                        .set_variable_validated_slot(slot, evaluated, false)?;
                } else {
                    self.variable_map_mut()
                        .set_variable_validated(var_name, evaluated, false)?;
                }
            }
        }
        Ok(())
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term` (§7.7),
    /// rolling back already-pushed instances if a later instance fails.
    pub(crate) fn execute_new_variable_instances(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let props = self.term_props(term.id)?;
        if props.new_variable_instances_compiled.is_empty() {
            return Ok(());
        }
        let nvi_var_slots = self
            .schema
            .expr_plan(term.id)
            .map(|p| p.nvi_var_slots.as_slice());
        for (idx, (var_name, ast_opt, raw_str_opt)) in
            props.new_variable_instances_compiled.iter().enumerate()
        {
            let slot_opt = nvi_var_slots.and_then(|slots| slots.get(idx).copied().flatten());
            let vmap = self.variable_map();
            let is_parse_only = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::ParseOnly
                });
            if is_parse_only {
                continue;
            }
            let eval_res = if let Some(ref ast) = ast_opt {
                let mut ctx = self.try_make_expr_context()?;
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
            let nvi_res = if let Some(slot) = slot_opt {
                self.variable_map_mut().new_variable_instance_slot(slot, evaluated)
            } else {
                self.variable_map_mut().new_variable_instance(var_name, evaluated)
            };
            if let Err(e) = nvi_res {
                self.pop_new_variable_instances_up_to(term, idx);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Pops the first `limit` `dfdl:newVariableInstance` bindings attached to `term` in reverse order.
    fn pop_new_variable_instances_up_to(&mut self, term: &SemanticTerm, limit: usize) {
        let Some(props) = self.schema.cold_format_props(term.id) else {
            return;
        };
        let count = limit.min(props.new_variable_instances_compiled.len());
        if count == 0 {
            return;
        }
        let slice = crate::util::get_slice_checked(
            &props.new_variable_instances_compiled,
            0,
            count,
        )
        .unwrap_or(&[]);
        let nvi_var_slots = self
            .schema
            .expr_plan(term.id)
            .map(|p| p.nvi_var_slots.as_slice());
        for (idx, (var_name, _, _)) in slice.iter().enumerate().rev() {
            let slot_opt = nvi_var_slots.and_then(|slots| slots.get(idx).copied().flatten());
            let vmap = self.variable_map();
            let is_parse_only = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(var_name)
                        .and_then(|v_idx| vmap.variables.get(v_idx))
                })
                .is_some_and(|var| {
                    var.direction == crate::expr::variables::VariableDirection::ParseOnly
                });
            if is_parse_only {
                continue;
            }
            if let Some(slot) = slot_opt {
                self.variable_map_mut().pop_variable_instance_slot(slot);
            } else {
                self.variable_map_mut().pop_variable_instance(var_name);
            }
        }
    }

    /// Pops `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    #[inline]
    pub(crate) fn pop_new_variable_instances(&mut self, term: &SemanticTerm) {
        let len = self
            .schema
            .cold_format_props(term.id)
            .map_or(0, |p| p.new_variable_instances_compiled.len());
        if len == 0 {
            return;
        }
        self.pop_new_variable_instances_up_to(term, len);
    }


    /// Evaluates a dynamic `DfdlProp<String>` runtime property with in-scope namespaces, propagating expression errors (§9.7, §18.6).
    pub(crate) fn eval_runtime_dfdl_prop<'p>(
        &mut self,
        prop: &'p DfdlProp<String>,
        ns: &[(alloc::string::String, alloc::string::String)],
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match prop {
            DfdlProp::Constant(c) => Ok(alloc::borrow::Cow::Borrowed(c.as_str())),
            DfdlProp::Expression(expr) => {
                let mut ctx = self.try_make_expr_context()?;
                ctx.in_scope_namespaces = ns;
                let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                Ok(alloc::borrow::Cow::Owned(alloc::format!("{}", val)))
            }
        }
    }

    /// Evaluates a raw property string that may contain a `{ ... }` expression, propagating errors (§9.7, §18.6).
    pub(crate) fn eval_runtime_prop_str<'p>(
        &mut self,
        raw: &'p str,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(inner) => {
                // Standalone raw escape-scheme strings lack DfdlProp/NodeId AST backing.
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
                let mut ctx = self.try_make_expr_context()?;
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::infoset::DfdlSimpleType;
    use crate::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledElement, CompiledSchema, CompiledType, TermKind};
    use crate::types::QName;

    fn minimal_unparse_schema() -> CompiledSchema {
        let mut builder = SchemaBuilder::new();
        let root_id = builder
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        builder.set_root(root_id);
        builder.build().unwrap()
    }

    #[test]
    fn test_undo_map_nested_checkpoints_and_replace() {
        let mut map = UndoMap::<String, i32>::new();
        map.insert("a".into(), 1);
        let cp1 = map.checkpoint();

        map.insert("a".into(), 2);
        map.insert("b".into(), 20);
        let cp2 = map.checkpoint();

        map.insert("a".into(), 3);
        map.insert("c".into(), 30);
        assert_eq!(map.get("a"), Some(&3));
        assert_eq!(map.get("b"), Some(&20));
        assert_eq!(map.get("c"), Some(&30));

        // Rollback to inner checkpoint restores `a` and removes `c`, keeping `b`.
        map.rollback(cp2);
        assert_eq!(map.get("a"), Some(&2));
        assert_eq!(map.get("b"), Some(&20));
        assert_eq!(map.get("c"), None);

        // Rollback to outer checkpoint restores `a = 1` and removes `b`.
        map.rollback(cp1);
        assert_eq!(map.get("a"), Some(&1));
        assert_eq!(map.get("b"), None);

        map.clear_undo_log();
        assert_eq!(map.checkpoint(), 0);

        let mut replacement = BTreeMap::new();
        replacement.insert("x".into(), 99);
        map.replace_map(replacement);
        assert_eq!(map.checkpoint(), 0);
        assert_eq!(map.get("a"), None);
        assert_eq!(map.get("x"), Some(&99));
    }

    #[test]
    fn test_unparse_checkpoint_and_conditional_skip_sep_rollback() {
        let schema = minimal_unparse_schema();
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.ovc_values.insert("/a".into(), DfdlValue::Int(1));
        unparser.unparsed_start_bits.insert("/a".into(), 0);
        unparser.warnings.push("pre-warn".into());
        unparser
            .validation_errors
            .push(DFDLError::new_static(DFDLErrorKind::Validation, "pre-err"));
        unparser.skip_next_leading_sep = true;
        let var_qn = QName::local("x");
        unparser
            .variable_map_mut()
            .define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(7)));

        // Case 1: rollback_writer == false restores OVC/diags/vars, keeps writer + cleared flag + monotonic start_bits.
        let cp_no_writer = unparser.checkpoint_for_suspension();
        unparser.writer.write_bits(0xAB, 8).unwrap();
        unparser.skip_next_leading_sep = false;
        unparser.ovc_values.insert("/b".into(), DfdlValue::Int(2));
        unparser.unparsed_start_bits.insert("/b".into(), 8);
        unparser.warnings.push("spec-warn".into());
        unparser
            .validation_errors
            .push(DFDLError::new_static(DFDLErrorKind::Validation, "spec-err"));
        unparser
            .variable_map_mut()
            .set_variable(&var_qn, DfdlValue::Int(99))
            .unwrap();

        unparser.rollback_for_suspension(&cp_no_writer, false).unwrap();
        assert_eq!(unparser.writer.position().0, 8);
        assert!(!unparser.skip_next_leading_sep);
        assert_eq!(unparser.ovc_values.get("/b"), None);
        assert_eq!(unparser.unparsed_start_bits.get("/b"), Some(&8));
        assert_eq!(unparser.warnings.len(), 1);
        assert_eq!(unparser.validation_errors.len(), 1);
        assert_eq!(
            unparser
                .active_variable_map
                .as_ref()
                .and_then(|vm| vm.get_variable_qname(&var_qn)),
            Some(&DfdlValue::Int(7))
        );

        // Case 2: rollback_writer == true restores writer position AND `skip_next_leading_sep`.
        unparser.skip_next_leading_sep = true;
        let cp_with_writer = unparser.checkpoint_for_suspension();
        unparser.writer.write_bits(0xCD, 8).unwrap();
        unparser.skip_next_leading_sep = false;
        unparser.ovc_values.insert("/a".into(), DfdlValue::Int(42));

        unparser.rollback_for_suspension(&cp_with_writer, true).unwrap();
        assert_eq!(unparser.writer.position().0, 8);
        assert!(unparser.skip_next_leading_sep);
        assert_eq!(unparser.ovc_values.get("/a"), Some(&DfdlValue::Int(1)));
    }
}
