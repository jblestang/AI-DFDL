//! Phase 3 of schema lowering: `dfdl:defineVariable` registration and fixed-point evaluation.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;

use super::helpers;
use crate::xsd_ast::XsdSchema;

/// Registers all `dfdl:defineVariable` declarations on `builder` and evaluates their
/// default values to a fixed point with cycle and undefined-reference diagnostics.
pub(super) fn register_and_resolve_variables(
    schema: &XsdSchema,
    builder: &mut SchemaBuilder,
    _target_root: Option<&str>,
) -> DFDLResult<()> {
        // Phase 3a: Pre-register all `dfdl:defineVariable` declarations with `None`
        // defaults so expressions referencing later variables can locate their definitions.
        for var_def in &schema.defined_variables {
            builder.define_variable_full(
                var_def.name.clone(),
                var_def.var_type,
                None,
                var_def.direction,
                var_def.external,
            );
        }

        // Phase 3b: Resolve variable `defaultValue` literals and expressions using bounded
        // fixed-point passes (at most `N + 1` iterations for `N` variables).
        // Each slot tracks whether `defined_variables[i]` has already been evaluated.
        let mut resolved_defaults: Vec<Option<DfdlValue>> =
            alloc::vec![None; schema.defined_variables.len()];
        // An acyclic chain of `N` variables converges in at most `N` passes; `+ 1` ensures
        // we always execute at least once and terminate cleanly even when `N == 0`.
        let max_passes = schema.defined_variables.len().saturating_add(1);
        for _ in 0..max_passes {
            let mut progress = false;
            for (i, var_def) in schema.defined_variables.iter().enumerate() {
                // Skip variables whose default value was already resolved in an earlier pass.
                if resolved_defaults
                    .get(i)
                    .and_then(|opt| opt.as_ref())
                    .is_some()
                {
                    continue;
                }
                if let Some(ref def_str) = var_def.default_value {
                    // Attempt evaluation against the current `variable_map`; returns `None`
                    // if a referenced dependency has not been resolved yet or fails coercion.
                    if let Some(val) = helpers::parse_default_value_with_namespaces(
                        def_str,
                        var_def.var_type,
                        Some(&builder.variable_map),
                        &var_def.namespaces,
                    ) {
                        // Overwrite the pre-registered variable entry with its concrete default.
                        builder.define_variable_full(
                            var_def.name.clone(),
                            var_def.var_type,
                            Some(val.clone()),
                            var_def.direction,
                            var_def.external,
                        );
                        if let Some(slot) = resolved_defaults.get_mut(i) {
                            *slot = Some(val);
                        }
                        progress = true;
                    }
                }
            }
            // Stop once a pass makes no further progress (either all resolved or stuck).
            if !progress {
                break;
            }
        }

        // Phase 3c: Evaluating a variable default that reads another variable transitions
        // that target variable to `VariableState::Read`. Reset those compile-time reads to
        // `ReadDefault` so runtime `setVariable` / read-state checks behave per DFDL §7.4.
        for v in &mut builder.variable_map.variables {
            if v.state.get() == dfdl_core::expr::variables::VariableState::Read {
                v.state
                    .set(dfdl_core::expr::variables::VariableState::ReadDefault);
                // Keep the top frame of `instance_stack` synchronized with `v.state`.
                if let Some((_, top_state)) = v.instance_stack.last_mut() {
                    top_state.set(dfdl_core::expr::variables::VariableState::ReadDefault);
                }
            }
        }

        /// Recursively collects all `$var` references appearing anywhere in `ast`.
        ///
        /// Used during post-fixed-point variable diagnostics to build the dependency
        /// graph for unresolved `defaultValue` expressions.
        ///
        /// # Arguments
        ///
        /// - `ast`: Parsed DFDL/XPath expression AST node to traverse.
        /// - `out`: Accumulator receiving every `QName` from `ExprAst::Variable` nodes
        ///   in left-to-right traversal order (duplicates preserved).
        ///
        /// # Edge Cases
        ///
        /// - Path steps (`ExprAst::Path`) and literal expressions cannot reference
        ///   variables directly and therefore contribute no entries to `out`.
        fn collect_expr_vars(ast: &dfdl_core::expr::ExprAst, out: &mut Vec<QName>) {
            match ast {
                // Leaf variable reference `$pfx:name` or `$name`.
                dfdl_core::expr::ExprAst::Variable(q) => out.push(q.clone()),
                // Conditional `if (cond) then then_expr else else_expr`.
                dfdl_core::expr::ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    collect_expr_vars(cond, out);
                    collect_expr_vars(then_expr, out);
                    collect_expr_vars(else_expr, out);
                }
                // Unary prefix operators (`+`, `-`, etc.).
                dfdl_core::expr::ExprAst::Unary { expr, .. } => collect_expr_vars(expr, out),
                // Binary arithmetic, comparison, and boolean operators.
                dfdl_core::expr::ExprAst::Binary { left, right, .. } => {
                    collect_expr_vars(left, out);
                    collect_expr_vars(right, out);
                }
                // Function calls may reference variables in any argument position.
                dfdl_core::expr::ExprAst::FnCall { args, .. } => {
                    for a in args {
                        collect_expr_vars(a, out);
                    }
                }
                // Recurse into path step predicate expressions (e.g. `../arr[$undef]`, `AUD-08`).
                dfdl_core::expr::ExprAst::Path(path) => {
                    for step in path.steps() {
                        if let Some(ref pred_src) = step.predicate_expr {
                            if let Ok(pred_ast) = dfdl_core::expr::parse_expr(pred_src) {
                                collect_expr_vars(&pred_ast, out);
                            }
                        }
                    }
                }
                // Literals do not introduce variable dependencies.
                _ => {}
            }
        }
        /// Resolves a variable `QName` reference to its 0-based index in
        /// `schema.defined_variables`, or `None` if no matching variable exists.
        ///
        /// Uses the innermost matching prefix (or default namespace when unprefixed)
        /// from `schema.global_format.in_scope_namespaces()` before falling back to
        /// `q.namespace`.
        ///
        /// # Arguments
        ///
        /// - `q`: Variable `QName` extracted from an `ExprAst::Variable` node.
        /// - `schema`: Parsed schema containing `global_format` namespace bindings and
        ///   `defined_variables`.
        ///
        /// # Returns
        ///
        /// `Some(index)` (0-based into `schema.defined_variables`) on match, or `None`.
        ///
        /// # Edge Cases
        ///
        /// - Uses `.rfind(...)` on `in_scope_namespaces()` so inner shadowed prefix
        ///   declarations win over outer schema bindings.
        /// - Variables declared with `namespace: None` only match unprefixed references
        ///   when no default namespace binding is active.
        fn resolve_var_index(
            q: &QName,
            local_ns: &[(String, String)],
            schema: &XsdSchema,
        ) -> Option<usize> {
            // Prefer the defining variable's own in-scope namespaces (imported schemas),
            // then fall back to root schema namespaces (`AUD-08`).
            let resolved_ns = if let Some(ref pfx) = q.prefix {
                local_ns
                    .iter()
                    .rfind(|(p, _)| p == pfx)
                    .or_else(|| {
                        schema
                            .global_format
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(p, _)| p == pfx)
                    })
                    .map(|(_, uri)| uri.as_str())
                    .or(q.namespace.as_deref())
            } else {
                // Unprefixed variable names inherit any explicit `q.namespace`, or else the
                // innermost default (`""` prefix) namespace binding if declared.
                q.namespace
                    .as_deref()
                    .or_else(|| {
                        local_ns
                            .iter()
                            .rfind(|(p, _)| p.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
                    .or_else(|| {
                        schema
                            .global_format
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(p, _)| p.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
            };
            // Match both namespace URI (or lack thereof) and local name.
            if let Some(ns) = resolved_ns {
                schema.defined_variables.iter().position(|v| {
                    v.name.local_name == q.local_name && v.name.namespace.as_deref() == Some(ns)
                })
            } else {
                schema
                    .defined_variables
                    .iter()
                    .position(|v| v.name.local_name == q.local_name && v.name.namespace.is_none())
                    .or_else(|| {
                        // Match `dfdl-expression::lookup_variable` fallback: when no default xmlns
                        // is declared, unprefixed variable references fall back to schema tns (`AUD-C02`).
                        let tns = schema.target_namespace.as_deref()?;
                        schema.defined_variables.iter().position(|v| {
                            v.name.local_name == q.local_name
                                && v.name.namespace.as_deref() == Some(tns)
                        })
                    })
            }
        }
        /// Failure mode discovered while walking `dfdl:defineVariable` default dependencies.
        #[derive(Clone, Copy)]
        enum DepFailure<'a> {
            /// A referenced upstream variable has no `defaultValue` at all; carries the
            /// borrowed local name of that unset variable.
            Unset(&'a str),
            /// A cycle exists in the `defaultValue` reference graph.
            Circular,
        }
        /// Performs DFS cycle and unset-dependency detection on `schema.defined_variables[var_idx]`.
        ///
        /// Returns `Ok(Some(DepFailure))` for unset or circular dependencies, `Ok(None)` if
        /// the subgraph is acyclic and all dependencies specify a `defaultValue`, or `Err` on
        /// malformed expression syntax or undefined variable references.
        ///
        /// # Arguments
        ///
        /// - `var_idx`: 0-based index into `schema.defined_variables` to inspect.
        /// - `schema`: Parsed schema owning variable definitions and namespace bindings.
        /// - `visiting`: Active DFS ancestor stack of variable indices (grey nodes).
        /// - `done`: Memoized set of already-verified acyclic variable indices (black nodes).
        ///
        /// # Returns
        ///
        /// - `Ok(Some(DepFailure::Unset(name)))` when a dependency lacks `defaultValue`.
        /// - `Ok(Some(DepFailure::Circular))` when a cycle is detected via `visiting`.
        /// - `Ok(None)` when `var_idx` and all transitive dependencies have valid,
        ///   acyclic `defaultValue` declarations.
        ///
        /// # Errors
        ///
        /// Returns `DFDLErrorKind::SchemaDefinition` if `defaultValue` has unterminated
        /// `{` delimiters, invalid XPath expression syntax, or references an undefined `$var`.
        fn inspect_var_dep<'a>(
            var_idx: usize,
            schema: &'a XsdSchema,
            visiting: &mut Vec<usize>,
            done: &mut Vec<usize>,
        ) -> DFDLResult<Option<DepFailure<'a>>> {
            // Active ancestor in the current DFS stack indicates a circular definition.
            if visiting.contains(&var_idx) {
                return Ok(Some(DepFailure::Circular));
            }
            // Already-verified acyclic subgraph can be skipped immediately.
            if done.contains(&var_idx) {
                return Ok(None);
            }
            // Bounds guard: ignore out-of-range indices defensively.
            let Some(var_def) = schema.defined_variables.get(var_idx) else {
                return Ok(None);
            };
            // A dependency without `defaultValue` cannot be read during compile-time default evaluation.
            let Some(ref def_str) = var_def.default_value else {
                return Ok(Some(DepFailure::Unset(var_def.name.local_name.as_str())));
            };
            // Only braced `{ ... }` expressions can reference other variables; literals are leaves.
            let inner = match dfdl_core::expr::PropertySyntax::parse(def_str) {
                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(_) => return Ok(None),
            };
            // Parse the XPath/DFDL expression AST so we can inspect its variable references.
            let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid DFDL expression '{}' in defaultValue of variable '{}': {}",
                    def_str, var_def.name.local_name, e
                );
                DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg)
            })?;
            // Mark `var_idx` as active on the DFS stack before descending into dependencies.
            visiting.push(var_idx);
            let mut deps = Vec::new();
            collect_expr_vars(&ast, &mut deps);
            // Recursively inspect every referenced variable in declaration order.
            for dep in deps {
                let Some(dep_idx) = resolve_var_index(&dep, &var_def.namespaces, schema) else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undefined variable '{}' referenced in defaultValue of variable '{}'",
                        dep.local_name, var_def.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::UndefinedVariable, &msg));
                };
                if let Some(fail) = inspect_var_dep(dep_idx, schema, visiting, done)? {
                    return Ok(Some(fail));
                }
            }
            // Pop from active DFS path and record as acyclic once all dependencies succeed.
            visiting.pop();
            done.push(var_idx);
            Ok(None)
        }

        // Phase 3d: Diagnose any variable whose `default_value` remained unresolved after
        // the fixed-point loop (missing dependency, cycle, syntax error, or bad coercion).
        // Also retain compiled `default_expr` ASTs for variables whose defaults reference an
        // `external="true"` variable so runtime external overrides propagate lazily (`AUD-H07`).
        type VarDefaultAst = (dfdl_core::expr::ExprAst, Vec<(String, String)>);
        let mut ext_dep_flags: Vec<bool> = alloc::vec![false; schema.defined_variables.len()];
        let mut var_default_asts: Vec<Option<VarDefaultAst>> =
            alloc::vec![None; schema.defined_variables.len()];
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if let Some(ref def_str) = var_def.default_value {
                if let dfdl_core::expr::PropertySyntax::Expression(inner) =
                    dfdl_core::expr::PropertySyntax::parse(def_str)
                {
                    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                        let mut deps = Vec::new();
                        collect_expr_vars(&ast, &mut deps);
                        let touches_ext = deps.iter().any(|dep| {
                            resolve_var_index(dep, &var_def.namespaces, schema)
                                .and_then(|di| schema.defined_variables.get(di))
                                .is_some_and(|dv| dv.external)
                        });
                        if touches_ext {
                            if let Some(f) = ext_dep_flags.get_mut(i) {
                                *f = true;
                            }
                            if let Some(slot) = var_default_asts.get_mut(i) {
                                *slot = Some((ast, var_def.namespaces.clone()));
                            }
                        }
                    }
                }
            }
        }
        // Propagate `ext_dep_flags` transitively across variable default dependencies.
        for _ in 0..schema.defined_variables.len() {
            let mut changed = false;
            for (i, var_def) in schema.defined_variables.iter().enumerate() {
                if ext_dep_flags.get(i).copied().unwrap_or(false) {
                    continue;
                }
                if let Some(ref def_str) = var_def.default_value {
                    if let dfdl_core::expr::PropertySyntax::Expression(inner) =
                        dfdl_core::expr::PropertySyntax::parse(def_str)
                    {
                        if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                            let mut deps = Vec::new();
                            collect_expr_vars(&ast, &mut deps);
                            let touches_ext = deps.iter().any(|dep| {
                                resolve_var_index(dep, &var_def.namespaces, schema)
                                    .and_then(|di| ext_dep_flags.get(di).copied())
                                    .unwrap_or(false)
                            });
                            if touches_ext {
                                if let Some(f) = ext_dep_flags.get_mut(i) {
                                    *f = true;
                                }
                                if let Some(slot) = var_default_asts.get_mut(i) {
                                    *slot = Some((ast, var_def.namespaces.clone()));
                                }
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if ext_dep_flags.get(i).copied().unwrap_or(false) {
                if let Some(ast_ns) = var_default_asts.get(i).and_then(|o| o.clone()) {
                    if let Some(idx) = builder.variable_map.find_var_index_by_qname(&var_def.name) {
                        if let Some(v) = builder.variable_map.variables.get_mut(idx) {
                            v.default_expr = Some(ast_ns);
                            v.default_depends_on_external = true;
                        }
                    }
                }
            }
        }
        for (i, var_def) in schema.defined_variables.iter().enumerate() {
            if let Some(ref def_str) = var_def.default_value {
                // Only inspect variables whose default failed to resolve in Phase 3b.
                if resolved_defaults.get(i).is_none_or(|opt| opt.is_none()) {
                    match dfdl_core::expr::PropertySyntax::parse(def_str) {
                        // Braced `{ ... }` expression: run DFS dependency analysis to pinpoint root cause.
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let mut visiting = Vec::new();
                            let mut done = Vec::new();
                            // Classify expression failure as unset upstream var vs circular reference.
                            if let Some(fail) =
                                inspect_var_dep(i, schema, &mut visiting, &mut done)?
                            {
                                match fail {
                                    // An upstream dependency exists but declared no `defaultValue`.
                                    DepFailure::Unset(unset_name) => {
                                        // Allow deferring to runtime when the unset upstream var is
                                        // `external="true"` (`AUD-H07`).
                                        let unset_is_external =
                                            schema.defined_variables.iter().any(|dv| {
                                                dv.external && dv.name.local_name == unset_name
                                            });
                                        if unset_is_external
                                            && ext_dep_flags.get(i).copied().unwrap_or(false)
                                        {
                                            continue;
                                        }
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable '{}' has no value. It was not set, and has no default value.",
                                            unset_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::RuntimeSde,
                                            &msg,
                                        ));
                                    }
                                    // Cyclic dependency chain among `defineVariable` defaults.
                                    DepFailure::Circular => {
                                        let msg = alloc::format!(
                                            "Runtime Schema Definition Error: Variable ${} is part of a circular definition.",
                                            var_def.name.local_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::CircularReference,
                                            &msg,
                                        ));
                                    }
                                }
                            }
                            // Dependencies existed and were acyclic, so the evaluated result failed type coercion.
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                        // Unclosed `{` expression delimiter in `defaultValue`.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Static literal value that failed conversion to `var_def.var_type`.
                        dfdl_core::expr::PropertySyntax::Literal(_) => {
                            // Literal string could not be parsed as the declared `var_type`.
                            let msg = alloc::format!(
                                "Schema Definition Error: Unable to convert logical value '{}' to type {:?}",
                                def_str,
                                var_def.var_type
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
            }
        }


    Ok(())
}
