//! Compile-time static variable propagation and pure constant expression folding (Lot S1).
//!
//! # Soundness & DFDL 1.0 Conformance Invariants
//!
//! - **Immutability (§7.7)**: Only variables that are NOT `external`, do NOT transitively depend
//!   on any external variable, are NOT predefined `$dfdl:*` variables, and are NEVER written by
//!   `dfdl:setVariable` or shadowed by `dfdl:newVariableInstance` qualify for static folding.
//!   Unresolved write QNames conservatively disqualify all variables sharing that local name.
//! - **Directionality (§7.6)**: `ParseOnly` variables fold only inside parse-only origins;
//!   `UnparseOnly` variables fold only inside `OutputValueCalc`. Cross-direction reads stay
//!   unfolded so runtime SDE checks remain exact.
//! - **Strict purity**: Only `Literal`, eligible `Variable`, `Unary`, `Binary`, `IfThenElse`,
//!   and an explicit allowlist of pure scalar built-in functions fold. Paths, UDFs, and
//!   context/side-effecting functions (`occursIndex`, `contentLength`, `valueLength`, `lookAhead`,
//!   `checkConstraints`, `property`, `testBit`, `trace`, `error`) never fold.
//! - **Single evaluator**: Folding delegates to `dfdl_expression::eval_expr` — zero duplicated
//!   XPath semantics.
//! - **Lazy error timing (§2.3)**: Any evaluation error returns `None`, leaving the expression
//!   dynamic so untaken choice/optional branches never fail schema compilation eagerly.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::fn_signatures::{resolve_fn_target_static, FnNamespace};
use dfdl_core::expr::variables::{VarSlot, VariableDirection, VariableMap, VariableState};
use dfdl_core::infoset::{DfdlValue, InfosetDocument};
use dfdl_core::types::{InfosetPath, QName};
use dfdl_expression::context::ExprContext;
use dfdl_sir::semantic::ExprOrigin;
use dfdl_sir::types::NodeId;

use crate::ir::CompiledTerm;

use super::dfs::resolve_var_expr_slot;

/// Predefined DFDL 1.0 namespace URI whose variables are runtime-controlled.
const DFDL_NS_URI: &str = "http://www.ogf.org/dfdl/dfdl-1.0/";

/// Immutable variable constant eligible for compile-time expression folding.
#[derive(Debug, Clone)]
pub(super) struct StaticVarConst {
    /// Folded constant value of the variable.
    pub(super) value: DfdlValue,
    /// Declared direction constraint (`Both`, `ParseOnly`, or `UnparseOnly`).
    pub(super) direction: VariableDirection,
}

/// Checks whether a variable's declared `direction` permits constant substitution inside `origin`.
#[inline]
const fn direction_allows_origin(dir: VariableDirection, origin: ExprOrigin) -> bool {
    match dir {
        VariableDirection::Both => true,
        VariableDirection::ParseOnly => matches!(
            origin,
            ExprOrigin::InputValueCalc
                | ExprOrigin::Assert(_)
                | ExprOrigin::AssertMessage(_)
                | ExprOrigin::Discriminator
                | ExprOrigin::DiscriminatorMessage
                | ExprOrigin::ChoiceDispatchKey
        ),
        VariableDirection::UnparseOnly => matches!(origin, ExprOrigin::OutputValueCalc),
    }
}

/// Immutable context passed through recursive constant-folding purity checks.
struct ConstFoldCtx<'a> {
    origin: ExprOrigin,
    root_element_id: NodeId,
    terms: &'a [CompiledTerm],
    ns_env: &'a [(String, String)],
    variable_map: &'a VariableMap,
    static_vars: &'a [Option<StaticVarConst>],
}

/// Returns `true` when `ast` is a pure, deterministic, context-free expression over `ctx.static_vars`.
fn is_pure_const_foldable(ast: &ExprAst, ctx: &ConstFoldCtx<'_>, depth: usize) -> bool {
    if depth > dfdl_expression::MAX_EVAL_DEPTH {
        return false;
    }
    let next_depth = depth.saturating_add(1);
    match ast {
        ExprAst::Literal(_) => true,
        ExprAst::Path(_) => false,
        ExprAst::Variable(qn) => {
            let Some(slot) = resolve_var_expr_slot(
                ctx.root_element_id,
                ctx.terms,
                ctx.ns_env,
                ctx.variable_map,
                qn,
            ) else {
                return false;
            };
            ctx.static_vars
                .get(slot.0 as usize)
                .and_then(Option::as_ref)
                .is_some_and(|sv| direction_allows_origin(sv.direction, ctx.origin))
        }
        ExprAst::Unary { expr, .. } => is_pure_const_foldable(expr, ctx, next_depth),
        ExprAst::Binary { left, right, .. } => {
            is_pure_const_foldable(left, ctx, next_depth)
                && is_pure_const_foldable(right, ctx, next_depth)
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            if !is_pure_const_foldable(cond, ctx, next_depth) {
                return false;
            }
            // Only require the taken branch to be pure when `cond` evaluates cleanly to a boolean EBV.
            let is_parsing = ctx.origin != ExprOrigin::OutputValueCalc;
            if let Some(cond_val) = eval_pure_ast(
                cond,
                ctx.ns_env,
                ctx.variable_map,
                ctx.static_vars,
                is_parsing,
            ) {
                let take_then = match cond_val {
                    DfdlValue::Boolean(b) => b,
                    DfdlValue::String(ref s) => !s.is_empty(),
                    _ => return false,
                };
                let branch = if take_then { then_expr } else { else_expr };
                return is_pure_const_foldable(branch, ctx, next_depth);
            }
            false
        }
        ExprAst::FnCall { name, args } => {
            if !is_pure_builtin_fn(name, ctx.ns_env) {
                return false;
            }
            args.iter()
                .all(|a| is_pure_const_foldable(a, ctx, next_depth))
        }
    }
}

/// Returns `true` strictly for pure, deterministic scalar built-in functions.
fn is_pure_builtin_fn(name: &QName, ns_env: &[(String, String)]) -> bool {
    let (ns, _uri_opt) = resolve_fn_target_static(name, ns_env);
    let local = name.local_name.as_str();
    match ns {
        FnNamespace::Fn => matches!(
            local,
            "true"
                | "false"
                | "not"
                | "boolean"
                | "string"
                | "concat"
                | "string-length"
                | "substring"
                | "substring-before"
                | "substring-after"
                | "upper-case"
                | "lower-case"
                | "contains"
                | "starts-with"
                | "ends-with"
                | "translate"
                | "normalize-space"
                | "abs"
                | "ceiling"
                | "floor"
                | "round"
                | "round-half-to-even"
                | "number"
                | "year-from-dateTime"
                | "month-from-dateTime"
                | "day-from-dateTime"
                | "hours-from-dateTime"
                | "minutes-from-dateTime"
                | "seconds-from-dateTime"
                | "year-from-date"
                | "month-from-date"
                | "day-from-date"
                | "hours-from-time"
                | "minutes-from-time"
                | "seconds-from-time"
                | "exactly-one"
        ),
        FnNamespace::Xsd => matches!(
            local,
            "string"
                | "boolean"
                | "byte"
                | "short"
                | "int"
                | "long"
                | "integer"
                | "unsignedByte"
                | "unsignedShort"
                | "unsignedInt"
                | "unsignedLong"
                | "nonNegativeInteger"
                | "decimal"
                | "float"
                | "double"
                | "hexBinary"
                | "date"
                | "time"
                | "dateTime"
        ),
        FnNamespace::Math => matches!(
            local,
            "pow"
                | "sqrt"
                | "sin"
                | "cos"
                | "tan"
                | "asin"
                | "acos"
                | "atan"
                | "atan2"
                | "exp"
                | "exp10"
                | "log"
                | "log10"
                | "pi"
        ),
        FnNamespace::Dfdl => matches!(
            local,
            "hexBinary"
                | "byte"
                | "short"
                | "int"
                | "long"
                | "unsignedByte"
                | "unsignedShort"
                | "unsignedInt"
                | "unsignedLong"
        ),
        FnNamespace::Dfdlx => matches!(
            local,
            "bitAnd" | "bitOr" | "bitXor" | "bitNot" | "leftShift" | "rightShift"
        ),
        FnNamespace::Custom(_) | FnNamespace::Unresolved => false,
    }
}

/// Evaluates `ast` against an isolated zero-infoset `ExprContext` seeded only with `static_vars`.
fn eval_pure_ast(
    ast: &ExprAst,
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
    static_vars: &[Option<StaticVarConst>],
    is_parsing: bool,
) -> Option<DfdlValue> {
    let mut vm = variable_map.fresh_copy();
    for (idx, var) in vm.variables.iter_mut().enumerate() {
        if let Some(Some(sv)) = static_vars.get(idx) {
            var.current_value = Some(sv.value.clone());
            var.default_value = Some(sv.value.clone());
            var.state.set(VariableState::Defined);
            if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                *top_val = Some(sv.value.clone());
                top_state.set(VariableState::Defined);
            }
        } else {
            var.current_value = None;
            var.default_value = None;
            var.state.set(VariableState::Undefined);
            if let Some((top_val, top_state)) = var.instance_stack.last_mut() {
                *top_val = None;
                top_state.set(VariableState::Undefined);
            }
        }
    }
    let doc = InfosetDocument::default();
    let root_path = InfosetPath::root();
    let mut ctx = ExprContext::new(Some(&doc), &root_path, &[]);
    ctx.variable_map = Some(&vm);
    ctx.in_scope_namespaces = ns_env;
    ctx.is_parsing = is_parsing;
    // Purity check already verified direction compatibility per origin.
    dfdl_expression::eval_expr(ast, &mut ctx).ok()
}

/// Identifies all immutable, non-external, non-predefined variables with known constant values.
pub(super) fn build_static_var_table(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
) -> Vec<Option<StaticVarConst>> {
    let n = variable_map.variables.len();
    if n == 0 {
        return Vec::new();
    }
    let mut mutated = vec![false; n];
    // Mark every variable slot targeted by `setVariable` or shadowed by `newVariableInstance`.
    for term in terms {
        for (qn, _, _) in term
            .properties
            .set_variables_compiled
            .iter()
            .map(|(q, a, r)| (q, a.as_ref(), Some(r.as_str())))
            .chain(
                term.properties
                    .new_variable_instances_compiled
                    .iter()
                    .map(|(q, a, r)| (q, a.as_ref(), r.as_deref())),
            )
        {
            if let Some(VarSlot(idx)) = variable_map.resolve_slot(qn) {
                if let Some(flag) = mutated.get_mut(idx as usize) {
                    *flag = true;
                }
            } else {
                // Conservative fallback: unresolved write QName disqualifies matching local names.
                for (i, v) in variable_map.variables.iter().enumerate() {
                    if v.name.local_name == qn.local_name {
                        if let Some(flag) = mutated.get_mut(i) {
                            *flag = true;
                        }
                    }
                }
            }
        }
    }

    let mut table: Vec<Option<StaticVarConst>> = vec![None; n];
    for (i, v) in variable_map.variables.iter().enumerate() {
        let is_mutated = mutated.get(i).copied().unwrap_or(true);
        let is_predefined = v.name.namespace.as_deref() == Some(DFDL_NS_URI)
            || v.name.prefix.as_deref() == Some("dfdl");
        if is_mutated || is_predefined || v.external || v.default_depends_on_external {
            continue;
        }
        if let Some(ref def_val) = v.default_value {
            if let Some(slot) = table.get_mut(i) {
                *slot = Some(StaticVarConst {
                    value: def_val.clone(),
                    direction: v.direction,
                });
            }
        }
    }

    // Bounded fixed-point pass for pure non-external `default_expr` not yet materialized.
    for _ in 0..n {
        let mut changed = false;
        for (i, v) in variable_map.variables.iter().enumerate() {
            if table.get(i).is_some_and(Option::is_some) {
                continue;
            }
            let is_mutated = mutated.get(i).copied().unwrap_or(true);
            let is_predefined = v.name.namespace.as_deref() == Some(DFDL_NS_URI)
                || v.name.prefix.as_deref() == Some("dfdl");
            if is_mutated || is_predefined || v.external || v.default_depends_on_external {
                continue;
            }
            if let Some((ref ast, ref ns)) = v.default_expr {
                let origin = match v.direction {
                    VariableDirection::UnparseOnly => ExprOrigin::OutputValueCalc,
                    VariableDirection::ParseOnly | VariableDirection::Both => {
                        ExprOrigin::InputValueCalc
                    }
                };
                let is_parsing = origin != ExprOrigin::OutputValueCalc;
                let fold_ctx = ConstFoldCtx {
                    origin,
                    root_element_id,
                    terms,
                    ns_env: ns,
                    variable_map,
                    static_vars: &table,
                };
                if is_pure_const_foldable(ast, &fold_ctx, 0) {
                    if let Some(val) = eval_pure_ast(ast, ns, variable_map, &table, is_parsing) {
                        if let Some(coerced) = v.var_type.coerce_value(&val) {
                            if let Some(slot) = table.get_mut(i) {
                                *slot = Some(StaticVarConst {
                                    value: coerced,
                                    direction: v.direction,
                                });
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    table
}

/// Attempts to constant-fold `ast` into a single [`DfdlValue`] while preserving DFDL §2.3
/// lazy error semantics and §7.6/§7.7 variable direction/immutability rules.
///
/// Returns `None` if `ast` is impure, references any dynamic/mutated/external/wrong-direction
/// variable, or raises an error during evaluation.
pub(super) fn try_fold_const_expr(
    ast: &ExprAst,
    origin: ExprOrigin,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
    static_vars: &[Option<StaticVarConst>],
) -> Option<DfdlValue> {
    let fold_ctx = ConstFoldCtx {
        origin,
        root_element_id,
        terms,
        ns_env,
        variable_map,
        static_vars,
    };
    if !is_pure_const_foldable(ast, &fold_ctx, 0) {
        return None;
    }
    // Fast-path bare literals without constructing an `ExprContext` or cloning `VariableMap`.
    if let ExprAst::Literal(val) = ast {
        return Some(val.clone());
    }
    eval_pure_ast(
        ast,
        ns_env,
        variable_map,
        static_vars,
        origin != ExprOrigin::OutputValueCalc,
    )
}
