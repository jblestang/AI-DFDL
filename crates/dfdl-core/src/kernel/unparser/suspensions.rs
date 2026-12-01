//! DFDL unparser variable map and runtime property evaluation.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::traits::{BitOrder, ByteOrder, ByteSink};
use crate::schema::{CompiledTerm, NodeId};
use crate::types::InfosetPath;
use super::UnparserEngine;

/// Maximum multi-pass iterations allowed when resolving chained DFDL §20 unparser suspensions.
pub(crate) const MAX_SUSPENSION_PASSES: usize = 16;

/// Captured state for a suspended `dfdl:outputValueCalc` element whose dependencies
/// were not yet ready during the initial document-order unparse pass.
pub(crate) struct SuspendedOvc {
    pub(crate) term_id: NodeId,
    pub(crate) base_path: InfosetPath,
    pub(crate) namespaces: Vec<(String, String)>,
    pub(crate) occurs_index: usize,
    pub(crate) bit_order: BitOrder,
    pub(crate) byte_order: ByteOrder,
    pub(crate) start_bit_pos: usize,
    pub(crate) child_elem: Option<InfosetElement>,
}

/// Buffered trailing DataOutputStream segment recorded after a [`SuspendedOvc`].
pub(crate) struct DeferredSegment {
    pub(crate) suspended: SuspendedOvc,
    pub(crate) trailing_bytes: Vec<u8>,
    pub(crate) trailing_bits: usize,
}

/// Writes `total_bits` serialized from a flushed `BitWriter<VecByteSink>` buffer into `writer`.
pub(crate) fn write_bit_chunk<S: ByteSink>(
    writer: &mut BitWriter<S>,
    bytes: &[u8],
    total_bits: usize,
) -> DFDLResult<()> {
    let full_bytes = total_bits / 8;
    let rem_bits = total_bits % 8;
    if full_bytes > 0 {
        if let Some(whole) = bytes.get(..full_bytes) {
            writer.write_bytes(whole)?;
        }
    }
    if rem_bits > 0 {
        if let Some(&last) = bytes.get(full_bytes) {
            let val = match writer.bit_order() {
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
    Ok(())
}

impl<'a, S: ByteSink> UnparserEngine<'a, S> {
    pub(crate) fn make_expr_context(&mut self) -> crate::expr::ExprContext<'_> {
        let mut path = self.base_path.clone();
        for &(seg, idx) in &self.path_stack {
            let step = crate::types::PathStep {
                axis: crate::types::PathAxis::Child,
                target: crate::types::StepTarget::Unprefixed(alloc::string::ToString::to_string(seg)),
                index_predicate: idx,
                predicate_expr: None,
            };
            let _ = path.try_push_step(step);
        }
        self.current_path = path;

        let vmap = self
            .active_variable_map
            .as_ref()
            .unwrap_or(&self.schema.variable_map);
        crate::expr::ExprContext::with_variable_map(
            self.doc,
            &self.current_path,
            &[],
            Some(vmap),
        )
        .with_schema(self.schema)
        .with_occurs_index(self.current_occurs_index)
        .with_namespaces(self.current_namespaces)
        .with_ovc_values(Some(&self.ovc_values))
        .with_content_length_cache(Some(&self.content_length_cache))
        .for_unparsing()
    }

    pub(crate) fn execute_set_variables(&mut self, term: &CompiledTerm) -> DFDLResult<()> {
        if !term.properties.set_variables_compiled.is_empty() {
            for (var_name, ast_opt, raw_str) in &term.properties.set_variables_compiled {
                let evaluated = if let Some(ref ast) = ast_opt {
                    let mut ctx = self.make_expr_context();
                    crate::expr::eval_expr(ast, &mut ctx)?
                } else {
                    DfdlValue::String(raw_str.clone())
                };
                self.variable_map_mut()
                    .set_variable_validated(var_name, evaluated, false)?;
            }
        }
        Ok(())
    }

    /// Executes `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    pub(crate) fn execute_new_variable_instances(&mut self, term: &CompiledTerm) -> DFDLResult<()> {
        for (var_name, ast_opt, raw_str_opt) in &term.properties.new_variable_instances_compiled {
            let local = var_name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&var_name.local_name);
            let is_parse_only = self
                .variable_map()
                .variables
                .iter()
                .find(|v| v.name.local_name == local || v.name.local_name == var_name.local_name)
                .is_some_and(|var| var.direction == crate::expr::variables::VariableDirection::ParseOnly);
            if is_parse_only {
                continue;
            }
            let evaluated = if let Some(ref ast) = ast_opt {
                let mut ctx = self.make_expr_context();
                Some(crate::expr::eval_expr(ast, &mut ctx)?)
            } else if let Some(ref raw_str) = raw_str_opt {
                Some(DfdlValue::String(raw_str.clone()))
            } else {
                // DFDL §7.7 / §17: In unparsing, if no defaultValue was declared on newVariableInstance,
                // check if any member of the current sequence contains a forward dfdl:setVariable
                // for this variable instance that can be pre-computed from the input infoset.
                let mut pre_val = None;
                if let crate::schema::ir::TermKind::Sequence(ref seq) = term.kind {
                    let var_local = var_name
                        .local_name
                        .split(':')
                        .next_back()
                        .unwrap_or(&var_name.local_name);
                    'outer: for &m_id in &seq.members {
                        let Some(m_term) = self.schema.get_term(m_id) else {
                            continue;
                        };
                        for (set_var, ast_opt, val_expr) in &m_term.properties.set_variables_compiled {
                            let set_local = set_var
                                .local_name
                                .split(':')
                                .next_back()
                                .unwrap_or(&set_var.local_name);
                            if set_local == var_local || set_var.local_name == var_name.local_name {
                                if let Some(ref ast) = ast_opt {
                                    let mut ctx = self.make_expr_context();
                                    if let Ok(v) = crate::expr::eval_expr(ast, &mut ctx) {
                                        pre_val = Some(v);
                                        break 'outer;
                                    }
                                } else {
                                    let trimmed = val_expr.trim();
                                    if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
                                        let expr_body = trimmed
                                            .get(1..trimmed.len().saturating_sub(1))
                                            .unwrap_or("")
                                            .trim();
                                        if let Ok(ast) = crate::expr::parse_expr(expr_body) {
                                            let mut ctx = self.make_expr_context();
                                            if let Ok(v) = crate::expr::eval_expr(&ast, &mut ctx) {
                                                pre_val = Some(v);
                                                break 'outer;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                pre_val
            };
            self.variable_map_mut()
                .new_variable_instance(var_name, evaluated)?;
        }
        Ok(())
    }

    /// Pops `dfdl:newVariableInstance` statements attached to `term` (§7.7).
    pub(crate) fn pop_new_variable_instances(&mut self, term: &CompiledTerm) {
        for (var_name, _, _) in term.properties.new_variable_instances_compiled.iter().rev() {
            let local = var_name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&var_name.local_name);
            let is_parse_only = self
                .variable_map()
                .variables
                .iter()
                .find(|v| v.name.local_name == local || v.name.local_name == var_name.local_name)
                .is_some_and(|var| var.direction == crate::expr::variables::VariableDirection::ParseOnly);
            if is_parse_only {
                continue;
            }
            self.variable_map_mut().pop_variable_instance(var_name);
        }
    }


    pub(crate) fn eval_runtime_dfdl_prop<'p>(
        &mut self,
        prop: &'p crate::schema::ir::DfdlProp<String>,
    ) -> alloc::borrow::Cow<'p, str> {
        match prop {
            crate::schema::ir::DfdlProp::Constant(c) => alloc::borrow::Cow::Borrowed(c.as_str()),
            crate::schema::ir::DfdlProp::Expression(expr) => {
                let mut ctx = self.make_expr_context();
                if let Ok(val) = crate::expr::eval_expr(&expr.ast, &mut ctx) {
                    alloc::borrow::Cow::Owned(alloc::format!("{}", val))
                } else {
                    alloc::borrow::Cow::Borrowed(expr.raw.as_str())
                }
            }
        }
    }

    pub(crate) fn eval_runtime_prop_str<'p>(&mut self, raw: &'p str) -> alloc::borrow::Cow<'p, str> {
        let trimmed = raw.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
            if let Ok(prop) = crate::schema::ir::DfdlProp::parse_str(raw) {
                match prop {
                    crate::schema::ir::DfdlProp::Constant(_) => alloc::borrow::Cow::Borrowed(raw),
                    crate::schema::ir::DfdlProp::Expression(ref expr) => {
                        let mut ctx = self.make_expr_context();
                        if let Ok(val) = crate::expr::eval_expr(&expr.ast, &mut ctx) {
                            alloc::borrow::Cow::Owned(alloc::format!("{}", val))
                        } else {
                            alloc::borrow::Cow::Borrowed(raw)
                        }
                    }
                }
            } else {
                alloc::borrow::Cow::Borrowed(raw)
            }
        } else {
            alloc::borrow::Cow::Borrowed(raw)
        }
    }

}
