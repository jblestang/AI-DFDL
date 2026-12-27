//! OutputValueCalc lookup, path normalization predicates, and AST reference checks.

use alloc::string::String;
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::path::InfosetPath;
use dfdl_core::expr::path::{paths_refer_to_same_node_with_ns, steps_match_node};
use dfdl_infoset::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::encoding_escape::*;
use crate::context::ExprContext;
use crate::eval_expr;

/// Formats `path` into a canonical Clark-notation map key using `ctx.in_scope_namespaces`
/// and `use_default_for_unprefixed` so lookups match `UnparserEngine` OVC and start-bit keys.
///
/// Steps are rendered as `/{uri}local[idx]` (or `/local[idx]` when unprefixed and
/// `use_default_for_unprefixed` is `false` or no default namespace is bound). Prefixed
/// steps resolve against `ctx.in_scope_namespaces` (innermost binding wins), falling
/// back to the raw QName if unbound.
///
/// # Canonical Key Format
///
/// ```text
/// Clark { uri: "urn:ex", local: "a" }      ──► "/{urn:ex}a"
/// Prefixed { prefix: "p", local: "a" }     ──► "/{bound_uri}a" (or "/p:a" if unbound)
/// Unprefixed("a") + default xmlns="urn:d"  ──► "/{urn:d}a"     (when use_default_for_unprefixed)
/// Unprefixed("a") + no default / false     ──► "/a"
/// Index predicate [2]                      ──► "...[2]"
/// ```
///
/// # Arguments
/// - `path`: Normalized `InfosetPath` to serialize into a map lookup key.
/// - `ctx`: Evaluation context supplying `in_scope_namespaces`.
/// - `use_default_for_unprefixed`: Whether unprefixed steps inherit the active `xmlns` default URI.
///
/// # Returns
///
/// Canonical `/` -separated path key string (`"/"` for the empty absolute root).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path step namespace resolution)
pub(super) fn format_ovc_lookup_key(
    path: &InfosetPath,
    ctx: &ExprContext,
    use_default_for_unprefixed: bool,
) -> alloc::string::String {
    use core::fmt::Write;
    let mut s = alloc::string::String::new();
    // Resolve the innermost default namespace (`prefix == ""`) if one is in scope.
    let default_ns = ctx
        .in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());
    for step in path.steps() {
        s.push('/');
        // Format each step target in canonical `{uri}local` Clark notation when resolved.
        match &step.target {
            dfdl_core::expr::path::StepTarget::Clark { uri, local, .. } => {
                let _ = write!(s, "{{{}}}{}", uri, local);
            }
            dfdl_core::expr::path::StepTarget::QName(q) if q.namespace.is_some() => {
                s.push_str(q.clark_or_local());
            }
            dfdl_core::expr::path::StepTarget::Prefixed { prefix, local, raw } => {
                // Reverse scan ensures shadowed prefix bindings resolve to the innermost scope.
                if let Some((_, uri)) = ctx
                    .in_scope_namespaces
                    .iter()
                    .rev()
                    .find(|(p, _)| p == prefix)
                {
                    let _ = write!(s, "{{{}}}{}", uri, local);
                } else {
                    s.push_str(raw);
                }
            }
            dfdl_core::expr::path::StepTarget::Unprefixed(local) => {
                // Unprefixed steps either inherit the default namespace or stay unqualified
                // depending on the active `UnqualifiedPathStepPolicy`.
                if use_default_for_unprefixed {
                    if let Some(def_uri) = default_ns {
                        let _ = write!(s, "{{{}}}{}", def_uri, local);
                    } else {
                        s.push_str(local);
                    }
                } else {
                    s.push_str(local);
                }
            }
            dfdl_core::expr::path::StepTarget::QName(q) => {
                // QName steps without an explicit namespace follow the same default-NS rule.
                if use_default_for_unprefixed {
                    if let Some(def_uri) = default_ns {
                        let _ = write!(s, "{{{}}}{}", def_uri, q.local_name);
                    } else {
                        s.push_str(&q.local_name);
                    }
                } else {
                    s.push_str(&q.local_name);
                }
            }
            _ => s.push_str(step.raw_target()),
        }
        // Preserve array index or unresolved predicate suffix for occurrence-specific keys.
        if let Some(idx) = step.index_predicate {
            let _ = write!(s, "[{}]", idx);
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = write!(s, "[{}]", pred);
        }
    }
    // Root path `/` has zero steps but must still serialize as `"/"`.
    if s.is_empty() && path.is_absolute() {
        s.push('/');
    }
    s
}

/// Looks up normalized path `norm` in a canonical-path-keyed `BTreeMap`.
///
/// Shared lookup helper used for both `ovc_values` and `unparsed_start_bits`. Respects
/// `ctx.unqualified_path_step_policy`: under `PreferDefaultNamespace`, tries the
/// default-namespace Clark key first and falls back to the unqualified local key if
/// absent.
///
/// # Arguments
///
/// - `map`: Map keyed by canonical path strings (from `format_ovc_lookup_key`).
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// `Some(&V)` if a matching canonical key exists in `map`, otherwise `None`.
///
/// # Performance
///
/// Performs at most two `BTreeMap` lookups (`O(log N)` where `N` is the number of
/// recorded keys).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified path step policy)
pub(crate) fn lookup_path_map<'a, V>(
    map: &'a alloc::collections::BTreeMap<alloc::string::String, V>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a V> {
    // Apply default namespace to unprefixed steps unless policy is `NoNamespace`.
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        dfdl_types::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | dfdl_types::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    if let Some(v) = map.get(&primary) {
        return Some(v);
    }
    // Under `PreferDefaultNamespace`, retry without default namespace if primary missed.
    if ctx.unqualified_path_step_policy
        == dfdl_types::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if let Some(v) = map.get(&fallback_unqual) {
            return Some(v);
        }
    }
    None
}

/// Looks up a precomputed `dfdl:outputValueCalc` value for normalized path `norm`.
///
/// Thin typed wrapper around `lookup_path_map` for `BTreeMap<String, DfdlValue>`.
///
/// # Arguments
///
/// - `ovc_map`: Map of canonical path keys to evaluated `DfdlValue` results.
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// `Some(&DfdlValue)` if `norm` has a stored OVC entry in `ovc_map`, otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
pub fn lookup_ovc_map<'a>(
    ovc_map: &'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a DfdlValue> {
    lookup_path_map(ovc_map, norm, ctx)
}

/// Returns `true` when normalized expression path `norm` refers to the exact same element
/// instance as `curr` under `ctx`'s active namespace bindings and `occurs_index`.
///
/// Delegates to `paths_refer_to_same_node_with_ns`.
///
/// # Arguments
///
/// - `norm`: Normalized target `InfosetPath`.
/// - `curr`: Current element's `InfosetPath`.
/// - `ctx`: Active `ExprContext` supplying namespaces and `occurs_index`.
///
/// # Returns
///
/// `true` if `norm` addresses the same infoset node instance as `curr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Self-reference equivalence)
pub(crate) fn paths_refer_to_same_node(
    norm: &InfosetPath,
    curr: &InfosetPath,
    ctx: &ExprContext,
) -> bool {
    paths_refer_to_same_node_with_ns(norm, curr, ctx.in_scope_namespaces, ctx.occurs_index)
}

/// Returns `true` when `norm` names a strict ancestor of `curr`.
///
/// Verifies that `norm` is non-empty, strictly shorter than `curr`, and every step of
/// `norm` matches the corresponding prefix step of `curr` under `ctx.in_scope_namespaces`
/// (treating ancestor steps with `is_last_norm = false`).
///
/// # Arguments
///
/// - `norm`: Candidate ancestor `InfosetPath`.
/// - `curr`: Descendant `InfosetPath`.
/// - `ctx`: Active `ExprContext` supplying namespace bindings and `occurs_index`.
///
/// # Returns
///
/// `true` if `norm` is a strict prefix/ancestor of `curr` (indicating a circular
/// dependency when a descendant reads an incomplete ancestor's value).
///
/// # Edge Cases
///
/// - Returns `false` when `norm` is empty or has `norm.steps().len() >= curr.steps().len()`
///   (same-depth self-references are checked via `paths_refer_to_same_node` instead).
/// - Ancestor steps are matched with `is_last_norm = false` so unindexed ancestor steps
///   match `[1]` or unindexed occurrences.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular reference detection)
pub(crate) fn is_ancestor_path(norm: &InfosetPath, curr: &InfosetPath, ctx: &ExprContext) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    // Strict ancestor must be non-empty and strictly shallower than `curr`.
    if n_steps.is_empty() || n_steps.len() >= c_steps.len() {
        return false;
    }
    // Every step in `norm` acts as an ancestor step (`is_last_norm = false`).
    n_steps
        .iter()
        .zip(c_steps.iter())
        .all(|(a, b)| steps_match_node(a, b, ctx.in_scope_namespaces, false, ctx.occurs_index))
}

/// Serializes `path` using only step local names and predicates, stripping namespace prefixes/URIs.
///
/// Useful for namespace-insensitive diagnostics or fallback key matching. Each step
/// becomes `/{local_name}` plus any `[index]` or `[predicate]` suffix; an empty path
/// formats as `"/"`.
///
/// # Arguments
///
/// - `path`: `InfosetPath` to strip namespaces from.
///
/// # Returns
///
/// `/`-delimited path string containing only local names and optional predicates.
///
/// # Edge Cases
///
/// - Returns `"/"` when `path` has zero steps.
/// - Retains `[index]` and `[predicate_expr]` suffixes so occurrence distinctions remain
///   visible after stripping namespace prefixes and Clark `{uri}` qualifiers.
pub fn strip_path_namespaces(path: &InfosetPath) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for step in path.steps() {
        s.push('/');
        // Emit only the unqualified local name per step.
        s.push_str(step.local_name());
        // Preserve index or unresolved predicate suffix for disambiguation.
        if let Some(idx) = step.index_predicate {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", idx));
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", pred));
        }
    }
    // Empty path corresponds to document root `"/"`.
    if s.is_empty() {
        s.push('/');
    }
    s
}

/// Evaluates the `dfdl:outputValueCalc` expression of the schema element addressed by `norm`.
///
/// Only runs during unparsing (`!ctx.is_parsing`) and within `MAX_EVAL_DEPTH`:
/// 1. Checks `ctx.ovc_values` first via `lookup_ovc_map` for a precomputed OVC result.
/// 2. Resolves the target `SemanticTerm` in `ctx.schema` (by full path or single-step
///    local name) and retrieves its compiled `ExprOrigin::OutputValueCalc` AST or
///    `ovc_fallback_raw` property expression.
/// 3. When `ctx.unparsed_start_bits.is_some()` (measurement/re-evaluation pass), skips
///    on-demand OVC evaluation if the target or any ancestor defines `newVariableInstance`
///    or if the OVC AST references variables or properties (avoiding stale variable state).
/// 4. Derives a sub-context anchored at `norm` with accurate `occurs_index`,
///    `in_array_context`, and term namespaces, evaluates the AST, and coerces the result
///    to the element's simple type.
///
/// # Arguments
///
/// - `ctx`: Active `ExprContext` (must have `is_parsing == false` and `schema.is_some()`).
/// - `norm`: Normalized `InfosetPath` of the element whose OVC value is requested.
///
/// # Returns
///
/// `Some(DfdlValue)` on success, or `None` when parsing, at max recursion depth, lacking
/// an OVC expression, blocked by variable/NVI guard, or if evaluation fails.
///
/// # Edge Cases
///
/// - `newVariableInstance` guard: when `ctx.unparsed_start_bits.is_some()`, speculative OVC
///   evaluation is suppressed if the target element or any ancestor defines
///   `newVariableInstance` or if the OVC AST reads variables or DFDL properties, preventing
///   mis-evaluation before variable scopes settle.
/// - Coercion failure falls back to returning `raw_val` rather than dropping the OVC result.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
pub fn eval_ovc_for_path(ctx: &ExprContext, norm: &InfosetPath) -> DFDLResult<Option<DfdlValue>> {
    // OVC applies solely to unparsing.
    if ctx.is_parsing {
        return Ok(None);
    }
    // Guard against recursive OVC chains exhausting the expression evaluation stack.
    if ctx.depth >= crate::context::MAX_EVAL_DEPTH {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Maximum expression evaluation depth exceeded while evaluating dfdl:outputValueCalc",
        ));
    }
    // Prefer already-materialized OVC results recorded by the unparser.
    // Precomputed OVC values already reflect the final variable and stream state.
    if let Some(ovc_map) = ctx.ovc_values {
        if !ovc_map.is_empty() {
            if let Some(val) = lookup_ovc_map(ovc_map, norm, ctx) {
                return Ok(Some(val.clone()));
            }
        }
    }
    let Some(schema) = ctx.schema else {
        return Ok(None);
    };
    // Resolve the target element term by full path, or by local name for single-step paths.
    let Some(term) = schema.find_term_by_path(norm).or_else(|| {
        if norm.steps().len() <= 1 {
            let clean_seg = norm.last_step()?.local_name();
            schema.semantic_term(schema.find_term_by_name(clean_seg)?)
        } else {
            None
        }
    }) else {
        return Ok(None);
    };
    // Detect circular `dfdl:outputValueCalc` dependencies via stack-linked frame traversal (`AUD2-F04`).
    let mut cur_ovc = ctx.active_ovc;
    while let Some(frame) = cur_ovc {
        if frame.term_id == term.id.0 && paths_refer_to_same_node(frame.path, norm, ctx) {
            return Err(DFDLError::unparse_static(
                dfdl_types::UnparseKind::DeadlockedSuspension,
                "Unparse Error: Circular dfdl:outputValueCalc dependency detected",
            ));
        }
        cur_ovc = frame.prev;
    }
    // Fetch precompiled SIR OVC AST, falling back to parsing `ovc_fallback_raw` when needed.
    let ast_cow = if let Some(sir_ast) =
        schema.term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::OutputValueCalc)
    {
        Some(alloc::borrow::Cow::Borrowed(sir_ast))
    } else if let Some(raw_ovc) = schema
        .term_extended_framing(term.id)
        .and_then(|e| e.ovc_fallback_raw.as_deref())
    {
        match dfdl_core::expr::PropertySyntax::parse(raw_ovc) {
            // `{ expr }`: parse dynamic DFDL expression body into an AST, propagating syntax SDEs.
            dfdl_core::expr::PropertySyntax::Expression(body) => {
                let parsed = dfdl_core::expr::parse_expr(body).map_err(|e| {
                    if e.kind == dfdl_types::error::DFDLErrorKind::SchemaDefinition
                        || e.is_suspension_retryable()
                    {
                        e
                    } else {
                        DFDLError::sde(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            &alloc::format!(
                                "Schema Definition Error: Invalid dfdl:outputValueCalc expression '{}': {}",
                                raw_ovc, e
                            ),
                        )
                    }
                })?;
                Some(alloc::borrow::Cow::Owned(parsed))
            }
            // Unclosed `{` is a static Schema Definition Error.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                    unterminated,
                ));
            }
            // Static string property: wrap as an `ExprAst::Literal` string value.
            dfdl_core::expr::PropertySyntax::Literal(_) => Some(alloc::borrow::Cow::Owned(
                dfdl_core::expr::ast::ExprAst::Literal(dfdl_infoset::value::DfdlValue::String(
                    String::from(raw_ovc),
                )),
            )),
        }
    } else {
        None
    };
    let Some(ast) = ast_cow else {
        return Ok(None);
    };
    // When measuring with `unparsed_start_bits`, avoid speculative OVC evaluation if
    // `newVariableInstance` scopes or variable/property references could observe stale bindings.
    if ctx.unparsed_start_bits.is_some() {
        let mut anc_has_nvi = term.stmt_flags.has_new_variable_instances();
        if !anc_has_nvi {
            // Walk ancestor elements up to root to check for enclosing `newVariableInstance` scopes.
            let mut cur = norm.clone();
            while let Some(p) = cur.parent_path() {
                if let Some(t) = schema.find_term_by_path(&p) {
                    if t.stmt_flags.has_new_variable_instances() {
                        anc_has_nvi = true;
                        break;
                    }
                }
                cur = p;
            }
        }
        // Bail out cleanly so the unparser suspends until the variable scope is active.
        if anc_has_nvi || ast.has_variable_or_property_ref() {
            return Ok(None);
        }
    }
    // Determine array context and 1-based occurrence index for the target OVC element.
    // Per DFDL 1.0 §18.5.3, `dfdl:occursIndex()` refers to the nearest enclosing array element
    // (e.g. `/ovc_08/b[2]/x` inherits `(2, true)` from enclosing array step `b[2]`).
    let (sub_occurs_index, sub_in_array) =
        if let Some(idx) = norm.last_step().and_then(|s| s.index_predicate) {
            // Explicit `[idx]` predicate on the target element fixes both occurrence index and array mode.
            (idx, true)
        } else if paths_refer_to_same_node(norm, ctx.current_path, ctx) {
            // Same-node evaluation inherits the caller's active occurrence index.
            (ctx.occurs_index, ctx.in_array_context)
        } else {
            let mut found = (1usize, false);
            let mut cur = norm.clone();
            let mut is_leaf = true;
            loop {
                if let Some(idx) = cur.last_step().and_then(|s| s.index_predicate) {
                    found = (idx, true);
                    break;
                }
                let t_opt = if is_leaf {
                    Some(term)
                } else {
                    schema.find_term_by_path(&cur)
                };
                if let Some(t) = t_opt {
                    let max_occ = t.max_occurs();
                    if t.is_element() && (max_occ.is_none() || max_occ > Some(1)) {
                        found = (1, true);
                        break;
                    }
                }
                is_leaf = false;
                let Some(parent) = cur.parent_path() else {
                    break;
                };
                cur = parent;
            }
            found
        };
    // Bind target term's namespaces so relative steps inside OVC resolve in its schema scope.
    let term_ns = schema.term_namespaces(term.id);
    let namespaces = if !term_ns.is_empty() {
        term_ns
    } else {
        ctx.in_scope_namespaces
    };
    let ovc_frame = crate::context::OvcEvalFrame {
        term_id: term.id.0,
        path: norm,
        prev: ctx.active_ovc,
    };
    let mut sub_ctx = ctx
        .derive_for_path(norm)
        .with_occurs_index(sub_occurs_index)
        .with_in_array(sub_in_array)
        .with_namespaces(namespaces)
        .with_current_term(term.id);
    sub_ctx.active_ovc = Some(&ovc_frame);
    // Propagate OVC expression evaluation errors, SDEs, and suspensions directly.
    let raw_val = eval_expr(&ast, &mut sub_ctx)?;
    // Coerce OVC result to the element's simple type strictly; never return uncoerced values on failure.
    if let Some(st) = term.simple_type() {
        let coerced = dfdl_kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
            &raw_val,
            &st,
            is_term_positive_int(term),
        )?;
        return Ok(Some(coerced));
    }
    Ok(Some(raw_val))
}

/// Recursively checks whether compiled `ast` uses the unsupported XPath `attribute::` or `@` axis.
///
/// DFDL infoset navigation only supports elements (no XML attributes). Traverses path
/// steps, nested predicate ASTs, conditionals, unary/binary operators, and function call
/// arguments.
///
/// # Arguments
///
/// - `ast`: Compiled `ExprAst` subtree to inspect.
///
/// # Returns
///
/// `true` if any `PathStep` in `ast` starts with `@` or `attribute::`.
///
/// # Edge Cases
///
/// - Checks nested `predicate_ast` subexpressions on path steps as well as top-level
///   steps inside conditionals, operators, and function arguments.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Disallowed XPath axes)
pub(super) fn ast_has_attribute_axis(ast: &ExprAst) -> bool {
    match ast {
        // Constants and variable references contain no path steps.
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        // Check each step target and any nested predicate ASTs for `@` or `attribute::`.
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            let raw = s.raw_target();
            raw.starts_with('@')
                || raw.starts_with("attribute::")
                || s.predicate_ast
                    .as_deref()
                    .is_some_and(ast_has_attribute_axis)
        }),
        // Recurse into conditional branches, unary/binary subexpressions, and call args.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_has_attribute_axis(cond)
                || ast_has_attribute_axis(then_expr)
                || ast_has_attribute_axis(else_expr)
        }
        ExprAst::Unary { expr, .. } => ast_has_attribute_axis(expr),
        ExprAst::Binary { left, right, .. } => {
            ast_has_attribute_axis(left) || ast_has_attribute_axis(right)
        }
        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_attribute_axis),
    }
}

/// Returns `true` if compiled expression `ast` structurally references an element step
/// whose local name equals `target_local`.
///
/// Recursively inspects all path steps, nested predicate ASTs (parsing uncompiled
/// `predicate_expr` strings when `predicate_ast` is absent), conditionals, operators,
/// and function call arguments. Used by `check_truncate_length_circularity` to detect
/// mutual length/value dependencies.
///
/// # Arguments
///
/// - `ast`: Compiled `ExprAst` to search.
/// - `target_local`: Unqualified element local name to look for.
///
/// # Returns
///
/// `true` if `target_local` appears as a step name anywhere inside `ast`.
///
/// # Edge Cases
///
/// - When a `PathStep` carries an uncompiled `predicate_expr` without `predicate_ast`,
///   parses `predicate_expr` on demand via `dfdl_core::expr::parse_expr` and ignores parse
///   failures conservatively (returning `false` for that predicate).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular reference analysis)
pub(super) fn ast_references_local_name(ast: &ExprAst, target_local: &str) -> bool {
    match ast {
        // Literals and `$var` references never navigate infoset element steps.
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        // Match step local names and recurse into compiled or raw predicate expressions.
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            s.local_name() == target_local
                || if let Some(sub) = s.predicate_ast.as_deref() {
                    ast_references_local_name(sub, target_local)
                } else {
                    s.predicate_expr.as_deref().is_some_and(|pe| {
                        dfdl_core::expr::parse_expr(pe)
                            .is_ok_and(|sub| ast_references_local_name(&sub, target_local))
                    })
                }
        }),
        // Recurse across conditional, unary, binary, and function-argument subtrees.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_references_local_name(cond, target_local)
                || ast_references_local_name(then_expr, target_local)
                || ast_references_local_name(else_expr, target_local)
        }
        ExprAst::Unary { expr, .. } => ast_references_local_name(expr, target_local),
        ExprAst::Binary { left, right, .. } => {
            ast_references_local_name(left, target_local)
                || ast_references_local_name(right, target_local)
        }
        ExprAst::FnCall { args, .. } => args
            .iter()
            .any(|a| ast_references_local_name(a, target_local)),
    }
}

/// Checks for circular length dependencies on `dfdl:truncateSpecifiedLengthString="yes"` targets.
///
/// When element `A` reads the value of element `B` (`norm`), and `B` has
/// `truncateSpecifiedLengthString="yes"` with a `dfdl:length` expression that references
/// `A`, `B`'s value cannot be resolved until `A` is known (and vice versa). Returns a
/// retryable `CircularReference` error so the unparser/scheduler can detect or suspend
/// the cycle rather than returning an un-truncated or stale value.
///
/// # Arguments
///
/// - `ctx`: Active `ExprContext` (referencing `current_path` and `schema`).
/// - `norm`: Normalized `InfosetPath` of the target element being read.
///
/// # Returns
///
/// `Ok(())` when no circular `truncateSpecifiedLengthString` length dependency exists.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` (`DFDLErrorCode::CircularReference`, marked
/// suspension-retryable) if `target_term` has `truncate_specified_length_string` enabled
/// and its `ExprOrigin::Length` AST references `ctx.current_path`'s leaf local name.
///
/// # Edge Cases
///
/// - Returns `Ok(())` immediately if `ctx.schema` is `None`, `clean_curr` is empty, or
///   `clean_target == clean_curr` (direct self-references are checked in `resolve_path`).
/// - Only triggers when `target_term.framing.truncate_specified_length_string` is `true`
///   and `ExprOrigin::Length` structurally references `clean_curr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references)
pub(crate) fn check_truncate_length_circularity(
    ctx: &ExprContext,
    norm: &InfosetPath,
) -> DFDLResult<()> {
    // Without a semantic schema, truncate-length metadata is unavailable.
    let Some(sch) = ctx.schema else {
        return Ok(());
    };
    // Build target local name and current element local name for circularity comparison.
    let clean_target = norm.last_step().map(|s| s.local_name()).unwrap_or("");
    let clean_curr = ctx
        .current_path
        .last_step()
        .map(|s| s.local_name())
        .unwrap_or("");
    // Direct self-references are handled separately by `resolve_path`.
    if clean_curr.is_empty() || clean_target == clean_curr {
        return Ok(());
    }
    // Look up the target element term by full path, or by local name if path lacks schema context.
    let Some(target_term) = sch.find_term_by_path(norm).or_else(|| {
        sch.find_term_by_name(clean_target)
            .and_then(|id| sch.semantic_term(id))
    }) else {
        return Ok(());
    };
    // Only elements with `truncateSpecifiedLengthString="yes"` defer truncation to length evaluation.
    if target_term.framing.truncate_specified_length_string {
        // Inspect the target's `dfdl:length` AST for a back-reference to the current element.
        if let Some(ast) = sch.term_expr_ast(target_term.id, dfdl_sir::semantic::ExprOrigin::Length)
        {
            if ast_references_local_name(ast, clean_curr) {
                // Report a retryable circular reference so unparser scheduling can suspend.
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference / circular dependency: element '{}' does not have a value because its length depends on '{}'",
                    clean_target, clean_curr
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::Syntax, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::CircularReference)
                    .into_suspension_retryable());
            }
        }
    }
    Ok(())
}

/// Counts scalar (`base_key`) and indexed array (`base_key[digits]`) entries in `ovc_map`
/// using an `O(log N + K)` `BTreeMap::range` scan.
///
/// Stops scanning as soon as keys cease to start with `"{base_key}["`, and verifies
/// that the suffix inside `[` and `]` consists solely of one or more ASCII digits.
///
/// # Arguments
///
/// - `ovc_map`: Sorted map of canonical path keys to OVC values.
/// - `base_key`: Canonical unindexed path key prefix produced by `format_ovc_lookup_key`.
///
/// # Returns
///
/// Total number of matching scalar and array-occurrence keys in `ovc_map`.
/// # Performance & Edge Cases
///
/// - Runs in `O(log N + K)` where `N` is the total map size and `K` is the number of
///   keys sharing the `"{base_key}["` prefix.
/// - Child paths under an array element (e.g. `"/a/b[1]/c"`) also start with `"/a/b["`,
///   so `strip_suffix(']')` plus all-ASCII-digit validation is required to exclude them.
pub(super) fn count_ovc_key_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    base_key: &str,
) -> usize {
    // Count an exact scalar match first if present.
    let mut count = usize::from(ovc_map.contains_key(base_key));
    let mut bracket_prefix = alloc::string::String::with_capacity(base_key.len().saturating_add(1));
    bracket_prefix.push_str(base_key);
    bracket_prefix.push('[');
    // Range-scan sorted keys starting at `base_key[` until the prefix no longer matches.
    for (key, _) in ovc_map.range::<str, _>((
        core::ops::Bound::Included(bracket_prefix.as_str()),
        core::ops::Bound::Unbounded,
    )) {
        // Keys are lexicographically sorted; once the prefix mismatches, no further matches exist.
        let Some(rest) = key.strip_prefix(bracket_prefix.as_str()) else {
            break;
        };
        // Only accept direct array occurrences `base_key[<digits>]`, ignoring nested child paths.
        if rest
            .strip_suffix(']')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            count = count.saturating_add(1);
        }
    }
    count
}

/// Counts precomputed `dfdl:outputValueCalc` entries in `ovc_map` matching `norm`.
///
/// If the terminal step carries an explicit `[index]` predicate, returns `0` or `1` via
/// `lookup_ovc_map`. Otherwise scans for both scalar and `[1..N]` indexed entries via
/// `count_ovc_key_matches`, honoring `ctx.unqualified_path_step_policy` (with fallback
/// from default namespace to unqualified under `PreferDefaultNamespace`).
///
/// # Arguments
///
/// - `ovc_map`: Map of canonical path keys to precomputed OVC `DfdlValue`s.
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// Count of matching OVC entries (`0` if `ovc_map` or `norm` is empty).
///
/// # Edge Cases
///
/// - Under `UnqualifiedPathStepPolicy::PreferDefaultNamespace`, an unindexed path whose
///   default-namespace Clark key matches `0` entries retries with `use_default_for_unprefixed = false`
///   provided the resulting fallback key differs from `primary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`fn:count` / `fn:exists`)
#[doc(hidden)]
pub fn count_ovc_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> usize {
    if ovc_map.is_empty() || norm.steps().is_empty() {
        return 0;
    }
    // Indexed path targets a single occurrence, so count is at most 1.
    if norm
        .last_step()
        .is_some_and(|s| s.index_predicate.is_some())
    {
        return usize::from(lookup_ovc_map(ovc_map, norm, ctx).is_some());
    }
    // Unindexed path aggregates scalar and `[1..N]` array keys under the active NS policy.
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        dfdl_types::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | dfdl_types::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    let cnt = count_ovc_key_matches(ovc_map, &primary);
    if cnt > 0 {
        return cnt;
    }
    // Under `PreferDefaultNamespace`, fall back to unqualified keys if primary yielded 0.
    if ctx.unqualified_path_step_policy
        == dfdl_types::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if fallback_unqual != primary {
            let cnt = count_ovc_key_matches(ovc_map, &fallback_unqual);
            if cnt > 0 {
                return cnt;
            }
        }
    }
    0
}
