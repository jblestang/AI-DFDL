//! Direction-parameterized execution of `dfdl:setVariable` and `dfdl:newVariableInstance`
//! statements shared between parser and unparser engines.
//!
//! # Architecture Role
//!
//! Eliminates duplication of variable-direction filtering, slot-vs-QName lookup, AST evaluation,
//! idempotent post-OVC `Read` handling, and LIFO rollback across `dfdl-parser` and
//! `dfdl-unparser`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`defineVariable`, `newVariableInstance`, `setVariable`)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement evaluation order)

use alloc::string::String;
use dfdl_core::expr::variables::{VarSlot, VariableDirection, VariableMap, VariableState};
use dfdl_core::expr::ExprAst;
use dfdl_core::infoset::DfdlValue;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};
use dfdl_types::error::DFDLResult;

/// Engine callback surface required by [`execute_set_variables`] and
/// [`execute_new_variable_instances`].
pub trait VariableStmtHost {
    /// Returns the active [`VariableMap`] for read-only direction and state checks.
    fn variable_map(&self) -> &VariableMap;

    /// Returns the mutable active [`VariableMap`] for variable writes and instance stack ops.
    fn variable_map_mut(&mut self) -> &mut VariableMap;

    /// Evaluates a compiled statement expression AST using the host engine's context.
    fn eval_stmt_ast(
        &mut self,
        ast: &ExprAst,
        source_line: Option<usize>,
        stmt_kind: &'static str,
    ) -> DFDLResult<DfdlValue>;

    /// Hook invoked before and after variable mutation so engines can invalidate caches.
    #[inline]
    fn on_var_cache_invalidate(&mut self) {}

    /// Hook invoked after each successful `dfdl:setVariable` write (e.g., draining warnings).
    #[inline]
    fn on_after_set_variable(&mut self) {}
}

/// Returns `true` if the variable identified by `slot` (preferred) or `var_name` carries
/// direction `dir`.
#[inline]
pub fn var_has_direction(
    vmap: &VariableMap,
    slot: Option<VarSlot>,
    var_name: &dfdl_core::QName,
    dir: VariableDirection,
) -> bool {
    slot.and_then(|s| vmap.get_var_by_slot(s))
        .or_else(|| {
            vmap.find_var_index_by_qname(var_name)
                .and_then(|idx| vmap.variables.get(idx))
        })
        .is_some_and(|var| var.direction == dir)
}

/// Executes all `dfdl:setVariable` statements attached to `term`, skipping variables restricted
/// to `skip_dir`.
///
/// # Arguments
///
/// - `schema`: Compiled `SemanticSchema` supplying statement plans and expression ASTs.
/// - `term`: Active `SemanticTerm` owning the statements.
/// - `skip_dir`: Opposite-direction filter (`UnparseOnly` during parse, `ParseOnly` during unparse).
/// - `is_parse`: Passed to `VariableMap::set_variable_validated*`.
/// - `allow_idempotent_read`: When `true` (post-OVC unparse hook), skips writes to variables
///   already in `Read` state whose current coerced value equals the newly evaluated value.
/// - `host`: Engine adapter executing expression ASTs and variable mutations.
pub fn execute_set_variables<H: VariableStmtHost>(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    skip_dir: VariableDirection,
    is_parse: bool,
    allow_idempotent_read: bool,
    host: &mut H,
) -> DFDLResult<()> {
    if !term.stmt_flags.has_set_variables() {
        return Ok(());
    }
    let Some(set_vars) = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.set_vars.as_deref())
    else {
        return Ok(());
    };
    if set_vars.is_empty() {
        return Ok(());
    }
    host.on_var_cache_invalidate();
    for stmt in set_vars {
        let slot_opt = stmt.slot();
        if var_has_direction(host.variable_map(), slot_opt, &stmt.var_name, skip_dir) {
            continue;
        }
        let ast_opt = stmt
            .expr_id()
            .and_then(|eid| schema.expr_entry(eid))
            .and_then(|e| e.ast.as_ref());
        let evaluated = if let Some(ast) = ast_opt {
            host.eval_stmt_ast(ast, stmt.source_line, "dfdl:setVariable")?
        } else {
            DfdlValue::String(stmt.literal_value().map(String::from).unwrap_or_default())
        };
        if allow_idempotent_read {
            let vmap = host.variable_map();
            let var_opt = slot_opt
                .and_then(|slot| vmap.get_var_by_slot(slot))
                .or_else(|| {
                    vmap.find_var_index_by_qname(&stmt.var_name)
                        .and_then(|var_idx| vmap.variables.get(var_idx))
                });
            if let Some(var) = var_opt {
                if var.state.get() == VariableState::Read {
                    let coerced = var
                        .var_type
                        .coerce_value(&evaluated)
                        .unwrap_or_else(|| evaluated.clone());
                    if var.current_value.as_ref() == Some(&coerced) {
                        continue;
                    }
                }
            }
        }
        host.on_var_cache_invalidate();
        if let Some(slot) = slot_opt {
            host.variable_map_mut()
                .set_variable_validated_slot(slot, evaluated, is_parse)?;
        } else {
            host.variable_map_mut()
                .set_variable_validated(&stmt.var_name, evaluated, is_parse)?;
        }
        host.on_after_set_variable();
    }
    Ok(())
}

/// Executes all `dfdl:newVariableInstance` statements attached to `term`, unwinding already
/// pushed instances in reverse LIFO order if any entry fails.
pub fn execute_new_variable_instances<H: VariableStmtHost>(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    skip_dir: VariableDirection,
    host: &mut H,
) -> DFDLResult<()> {
    if !term.stmt_flags.has_new_variable_instances() {
        return Ok(());
    }
    let Some(nvi_vars) = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.nvi_vars.as_deref())
    else {
        return Ok(());
    };
    if nvi_vars.is_empty() {
        return Ok(());
    }
    host.on_var_cache_invalidate();
    for (idx, stmt) in nvi_vars.iter().enumerate() {
        let slot_opt = stmt.slot();
        if var_has_direction(host.variable_map(), slot_opt, &stmt.var_name, skip_dir) {
            continue;
        }
        let ast_opt = stmt
            .expr_id()
            .and_then(|eid| schema.expr_entry(eid))
            .and_then(|e| e.ast.as_ref());
        let eval_res = if let Some(ast) = ast_opt {
            host.eval_stmt_ast(ast, stmt.source_line, "dfdl:newVariableInstance")
                .map(Some)
        } else {
            Ok(stmt
                .literal_value()
                .map(|raw_str| DfdlValue::String(String::from(raw_str))))
        };
        let evaluated = match eval_res {
            Ok(val) => val,
            Err(e) => {
                pop_new_variable_instances_up_to(schema, term, idx, skip_dir, host);
                return Err(e);
            }
        };
        let nvi_res = if let Some(slot) = slot_opt {
            host.variable_map_mut()
                .new_variable_instance_slot(slot, evaluated)
        } else {
            host.variable_map_mut()
                .new_variable_instance(&stmt.var_name, evaluated)
        };
        if let Err(e) = nvi_res {
            pop_new_variable_instances_up_to(schema, term, idx, skip_dir, host);
            return Err(e);
        }
    }
    Ok(())
}

/// Pops the first `limit` `dfdl:newVariableInstance` bindings attached to `term` in reverse
/// LIFO order, skipping entries restricted to `skip_dir`.
pub fn pop_new_variable_instances_up_to<H: VariableStmtHost>(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    limit: usize,
    skip_dir: VariableDirection,
    host: &mut H,
) {
    if !term.stmt_flags.has_new_variable_instances() {
        return;
    }
    let Some(nvi_vars) = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.nvi_vars.as_deref())
    else {
        return;
    };
    let count = limit.min(nvi_vars.len());
    if count == 0 {
        return;
    }
    host.on_var_cache_invalidate();
    let slice = dfdl_core::util::get_slice_checked(nvi_vars, 0, count).unwrap_or(&[]);
    for stmt in slice.iter().rev() {
        if var_has_direction(host.variable_map(), stmt.slot(), &stmt.var_name, skip_dir) {
            continue;
        }
        if let Some(slot) = stmt.slot() {
            host.variable_map_mut().pop_variable_instance_slot(slot);
        } else {
            host.variable_map_mut()
                .pop_variable_instance(&stmt.var_name);
        }
    }
}

/// Pops all `dfdl:newVariableInstance` bindings attached to `term` in reverse LIFO order.
#[inline]
pub fn pop_new_variable_instances<H: VariableStmtHost>(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    skip_dir: VariableDirection,
    host: &mut H,
) {
    if !term.stmt_flags.has_new_variable_instances() {
        return;
    }
    let len = schema
        .statement_plan(term.id)
        .and_then(|sp| sp.nvi_vars.as_deref())
        .map_or(0, |v| v.len());
    if len == 0 {
        return;
    }
    pop_new_variable_instances_up_to(schema, term, len, skip_dir, host);
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::QName;

    #[test]
    fn direction_helper_matches_expected_direction() {
        let mut vmap = VariableMap::new();
        let q = QName::local("p");
        let missing = QName::local("missing");
        vmap.define_variable_with_direction(
            q.clone(),
            DfdlSimpleType::String,
            None,
            VariableDirection::ParseOnly,
        );
        assert!(var_has_direction(
            &vmap,
            None,
            &q,
            VariableDirection::ParseOnly
        ));
        assert!(!var_has_direction(
            &vmap,
            None,
            &q,
            VariableDirection::UnparseOnly
        ));
        assert!(!var_has_direction(
            &vmap,
            None,
            &missing,
            VariableDirection::ParseOnly
        ));
    }
}
