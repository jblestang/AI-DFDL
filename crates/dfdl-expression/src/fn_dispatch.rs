//! Function-call AST dispatch, node-target unwrapping, and special-form evaluators.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::types::QName;

use crate::context::ExprContext;
use crate::functions::namespace::{resolve_fn_target, resolve_fn_uri};
use crate::functions::{eval_fn_call_with_resolved, get_global_function_registry, FnNamespace};
use crate::navigation::path_node_exists;
use crate::navigation::resolve_path;
use crate::{eval_expr, eval_expr_ebv, functions, navigation, value_length, MAX_EVAL_DEPTH};

/// Unwraps nested `dfdlx:trace(expr)` and `if (cond) then A else B` wrappers when evaluating
/// node-taking functions.
///
/// DFDL node-inspecting functions (`fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one`,
/// `fn:local-name`, `fn:nilled`, `fn:namespace-uri`, `dfdl:valueLength`, `dfdl:contentLength`,
/// `dfdl:checkConstraints`, and Effective Boolean Value path checks) require the underlying
/// `ExprAst::Path` node rather than a scalar value. When a path is wrapped in `dfdlx:trace(...)`
/// for debugging or selected conditionally via `if (cond) then pathA else pathB`, this helper
/// iteratively peels those wrappers (evaluating conditional predicates eagerly) until a concrete
/// target AST node is exposed.
///
/// # Arguments
/// - `target`: Borrowed expression AST node passed as a node-taking argument.
/// - `ctx`: Mutable expression evaluation context used to evaluate `if` conditions and resolve
///   the `dfdlx` namespace prefix.
///
/// # Returns
/// The innermost unwrapped `&ExprAst` (typically `ExprAst::Path` if the expression yields a node).
///
/// # Errors
/// Propagates any `DFDLError` raised while evaluating an `if` condition expression or computing
/// its Effective Boolean Value via `eval_xpath_ebv`.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub(crate) fn unwrap_node_target<'a>(
    mut target: &'a ExprAst,
    ctx: &mut ExprContext,
) -> DFDLResult<&'a ExprAst> {
    // Iteratively peel transparent wrappers until a leaf AST (usually `ExprAst::Path`) remains.
    let mut wrap_depth: usize = 0;
    loop {
        ctx.charge_work()?;
        if wrap_depth >= MAX_EVAL_DEPTH {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::NestingDepth,
                "Implementation Limit: expression evaluation depth limit exceeded",
            ));
        }
        wrap_depth = wrap_depth.saturating_add(1);
        match target {
            // `dfdlx:trace(inner)` is transparent for node identity; descend into its first arg.
            ExprAst::FnCall {
                name: inner_name,
                args: inner_args,
            } if inner_name.local_name == "trace" && is_dfdlx_ns(inner_name, ctx) => {
                // Only unwrap when at least one argument is present; 0-arg calls exit the loop.
                if let Some(inner) = inner_args.first() {
                    target = inner;
                    continue;
                }
            }
            // Evaluate conditional branches lazily so the chosen branch retains its AST node shape.
            ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                if ctx.depth >= MAX_EVAL_DEPTH {
                    return Err(DFDLError::limit_static(
                        dfdl_types::LimitKind::NestingDepth,
                        "Implementation Limit: expression evaluation depth limit exceeded",
                    ));
                }
                // Increment depth and disallow multi-node paths inside `if` conditions (DFDL §18.4).
                ctx.depth = ctx.depth.saturating_add(1);
                let ebv_res = eval_expr_ebv(cond, ctx, false);
                ctx.depth = ctx.depth.saturating_sub(1);
                let is_true = ebv_res?;
                target = if is_true {
                    // Select `then` branch AST without evaluating it yet.
                    then_expr.as_ref()
                } else {
                    // Select `else` branch AST without evaluating it yet.
                    else_expr.as_ref()
                };
                continue;
            }
            // Stop unwrapping once a non-wrapper AST node (e.g., `ExprAst::Path`) is reached.
            _ => {}
        }
        break;
    }
    Ok(target)
}

/// Normalizes a path argument for XPath/DFDL metadata functions, propagating schema and expression
/// errors.
///
/// Resolves relative steps against `ctx.current_path` and validates namespace prefixes against
/// `ctx.in_scope_namespaces` using `navigation::normalize_infoset_path`.
///
/// # Arguments
/// - `path`: Raw parsed `InfosetPath` from an AST node or function argument.
/// - `ctx`: Active `ExprContext` supplying `current_path`, `doc`, and namespace bindings.
///
/// # Returns
/// A canonicalized `InfosetPath` ready for infoset or schema lookup.
///
/// # Errors
/// Propagates `SchemaDefinition` or `ExpressionError` failures from path normalization (such as
/// unbound prefixes or invalid axis combinations).
#[inline]
pub(crate) fn normalize_fn_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<InfosetPath> {
    // Pass `ctx.doc` so absolute/relative root steps align with the active document root.
    navigation::normalize_infoset_path(path, ctx, ctx.doc)
}

/// Converts a measured bit length into requested `dfdl:lengthUnits` for `dfdl:contentLength` and
/// `dfdl:valueLength`.
///
/// # Unit Conversion Rules
///
/// - `LengthUnits::Bits`: identity cast to `i64`.
/// - `LengthUnits::Characters`: integer division by `unit_bits.max(1)` (truncating partial chars).
/// - `LengthUnits::Bytes`: ceiling division (`div_ceil(8)`) when `round_up_bytes` is `true`, or
///   truncating division (`checked_div(8)`) when `round_up_bytes` is `false`.
///
/// # Arguments
/// - `bit_len`: Measured length in bits (`0`-based count, unit: bits).
/// - `req_units`: Target DFDL length unit (`Bits`, `Characters`, or `Bytes`).
/// - `unit_bits`: Bit width of a single character in the active encoding (clamped to `>= 1` to
///   prevent division by zero on variable-width or unconfigured encodings).
/// - `round_up_bytes`: When `true` and `req_units` is `Bytes`, uses ceiling division (`div_ceil(8)`)
///   so partial trailing bits count as a full byte; when `false`, truncates fractional bits.
///
/// # Returns
/// The converted length as a signed 64-bit integer (`xs:unsignedLong` / `xs:long` compatible).
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Units)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
#[inline]
pub(crate) fn bits_to_requested_units(
    bit_len: usize,
    req_units: dfdl_sir::types::LengthUnits,
    unit_bits: usize,
    round_up_bytes: bool,
) -> i64 {
    match req_units {
        // Bits require no unit conversion.
        dfdl_sir::types::LengthUnits::Bits => bit_len as i64,
        // Convert bits to fixed-width character counts, guarding against a 0-bit character width.
        dfdl_sir::types::LengthUnits::Characters => {
            (bit_len.checked_div(unit_bits.max(1)).unwrap_or(0)) as i64
        }
        // Convert bits to octets, rounding up or truncating depending on caller semantics.
        dfdl_sir::types::LengthUnits::Bytes => {
            if round_up_bytes {
                // Round up trailing sub-byte bit remainder so byte-length covers all encoded bits.
                bit_len.div_ceil(8) as i64
            } else {
                // Floor division when caller expects whole octets only.
                (bit_len.checked_div(8).unwrap_or(0)) as i64
            }
        }
    }
}

/// Checks whether `name` resolves to the DFDL extension namespace (`dfdlx:`).
///
/// Resolves `name` against `ctx.in_scope_namespaces` using `resolve_fn_uri` and classifies the
/// resulting URI via `FnNamespace::from_uri`.
///
/// # Arguments
/// - `name`: Function or symbol `QName` to classify.
/// - `ctx`: Evaluation context holding `in_scope_namespaces`.
///
/// # Returns
/// `true` if `name` belongs to `FnNamespace::Dfdlx`, `false` otherwise.
#[inline]
pub(crate) fn is_dfdlx_ns(name: &QName, ctx: &ExprContext) -> bool {
    // Compare resolved namespace URI classification against the DFDL extension namespace.
    resolve_fn_uri(name, ctx.in_scope_namespaces).map(FnNamespace::from_uri)
        == Some(FnNamespace::Dfdlx)
}


fn try_eval_fn_count(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // Enforce strict 1-argument arity per XPath 2.0 `fn:count($arg)`.
    if args.len() != 1 {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: The fn:count function requires 1 argument(s).",
        ));
    }
    // Keep borrowed element slice alive across `present_count` calculation.
    let evaled_branch;
    if let Some(first) = args.first() {
        // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) to reach the path AST.
        let target = unwrap_node_target(first, ctx)?;
        if let ExprAst::Path(path) = target {
            // Zero-allocation fast path for simple `local` / `./local` / `../local` counts
            // against a materialized `InfosetDocument`.
            if ctx.builder.is_none() {
                let fast_count = if let Some(doc) = ctx.doc {
                    dfdl_core::infoset::tree::query::count_simple_relative_siblings(
                        doc,
                        ctx.current_path,
                        path,
                        ctx.unqualified_path_step_policy,
                        ctx.in_scope_namespaces,
                    )
                } else if let Some(arena) = ctx.arena {
                    dfdl_core::infoset::InfosetArenaQueryExt::count_simple_relative_siblings(
                        arena,
                        ctx.current_path,
                        path,
                        ctx.unqualified_path_step_policy,
                        ctx.in_scope_namespaces,
                    )
                } else {
                    None
                };
                if let Some(n) = fast_count {
                    if n > 0 || ctx.ovc_values.is_none() {
                        return Ok(Some(DfdlValue::Long(n as i64)));
                    }
                }
            }
            // Without an active infoset, builder, or OVC map, fall through to scalar count.
            if ctx.has_infoset() || ctx.ovc_values.is_some() {
                // Preserve schema-definition and retryable errors; fall back to syntactic
                // normalization so relative paths still work without full schema/infoset metadata.
                let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                    Ok(n) => n,
                    Err(e) if e.is_fatal() || e.is_suspension_retryable() => {
                        return Err(e);
                    }
                    Err(_) => path.try_normalized_against(ctx.current_path)?,
                };
                // Exclude `Absent` slots (optional/unpopulated placeholders).
                evaled_branch = ctx.find_nodes_sequence(&norm)?;
                let mut present_count =
                    evaled_branch.iter().filter(|e| !e.is_absent()).count();
                // During unparsing, OVC elements may reside in `ovc_values` before materialization.
                if present_count == 0 {
                    if let Some(m) = ctx.ovc_values {
                        present_count = navigation::count_ovc_matches(m, &norm, ctx);
                    }
                }
                // Return count as `xs:long` (matching DFDL/XPath integer return convention).
                return Ok(Some(DfdlValue::Long(present_count as i64)));
            }
        }
    }
    // Non-path or context-free arguments fall through to standard `fn:count` evaluation.
    Ok(None)
}

fn try_eval_fn_exactly_one(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // Enforce strict 1-argument arity per XPath 2.0 `fn:exactly-one($arg)`.
    if args.len() != 1 {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: The function fn:exactly-one requires 1 argument",
        ));
    }
    if let Some(first) = args.first() {
        // Unwrap transparent wrappers to expose any underlying `ExprAst::Path`.
        let target = unwrap_node_target(first, ctx)?;
        if let ExprAst::Path(path) = target {
            // Only inspect node sequences when an infoset or builder is active.
            if ctx.has_infoset() {
                // Normalize path; keep SchemaDefinition and retryable suspension errors intact.
                let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                    Ok(n) => n,
                    Err(e) if e.is_fatal() || e.is_suspension_retryable() => {
                        return Err(e);
                    }
                    Err(_) => path.try_normalized_against(ctx.current_path)?,
                };
                // Filter out `Absent` placeholders before verifying singleton cardinality.
                let matches: Vec<dfdl_core::infoset::InfosetNodeRef<'_>> = ctx
                    .find_nodes_sequence(&norm)?
                    .into_iter()
                    .filter(|e| !e.is_absent())
                    .collect();
                // Require strictly one non-absent element per XPath `fn:exactly-one` (FORG0005).
                if matches.len() != 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: fn:exactly-one sequence does not contain exactly one item (found {})",
                        matches.len()
                    );
                    return Err(DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &msg,
                    ));
                }
                if let Some(&elem) = matches.first() {
                    // Populated simple element: return its typed scalar value directly.
                    if let Some(v) = elem.value_cow()? {
                        return Ok(Some(v.into_owned()));
                    }
                    // Empty simple elements return empty bytes/string when typed as hexBinary or string.
                    if elem.is_empty_state() && !elem.has_children() {
                        match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                            Some(t) => match t.kind {
                                dfdl_sir::semantic::SemanticTermKind::SimpleElement {
                                    simple_type,
                                    ..
                                } => match simple_type {
                                    // Empty `xs:hexBinary` has value `[]`.
                                    dfdl_infoset::DfdlSimpleType::HexBinary => {
                                        return Ok(Some(DfdlValue::HexBinary(alloc::vec![])));
                                    }
                                    // Empty `xs:string` has value `""`.
                                    dfdl_infoset::DfdlSimpleType::String => {
                                        return Ok(Some(DfdlValue::String(String::new())));
                                    }
                                    // Numeric, boolean, and calendar simple types have no empty value.
                                    _ => {
                                        let elem_name = norm
                                            .last_step()
                                            .map(|s| s.raw_target())
                                            .unwrap_or("");
                                        let msg = alloc::format!(
                                            "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                            elem_name
                                        );
                                        return Err(DFDLError::expr(
                                            dfdl_types::ExprKind::NodeHasNoValue,
                                            &msg,
                                        ));
                                    }
                                },
                                // Empty complex elements fall through to the NotSimpleValue error below.
                                dfdl_sir::semantic::SemanticTermKind::ComplexElement {
                                    ..
                                } => {}
                                // Non-element terms without simple type default to empty string.
                                _ => return Ok(Some(DfdlValue::String(String::new()))),
                            },
                            // Without schema metadata, treat empty leaf as empty string.
                            None => return Ok(Some(DfdlValue::String(String::new()))),
                        }
                    }
                    // Nilled simple element carries no atomic value (not a complex-element error).
                    if elem.is_nil() && !elem.has_children() {
                        let elem_name =
                            norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                        let msg = alloc::format!(
                            "Expression Evaluation Error: Nilled element '{}' has no value",
                            elem_name
                        );
                        return Err(DFDLError::expr(
                            dfdl_types::ExprKind::NodeHasNoValue,
                            &msg,
                        )
                        .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue));
                    }
                    // Complex elements (or empty complex terms) cannot yield a simple atomic value.
                    let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                    let msg = alloc::format!(
                        "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                        elem_name
                    );
                    return Err(DFDLError::expr(
                        dfdl_types::ExprKind::NotSimpleValue,
                        &msg,
                    )
                    .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue));
                }
            }
        }
    }
    // Non-path or context-free arguments fall through to standard `fn:exactly-one` handling.
    Ok(None)
}

fn try_eval_fn_local_name(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // Reject > 1 argument per XPath 2.0 `fn:local-name($arg?)`.
    if args.len() > 1 {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: fn:local-name accepts at most 1 argument",
        ));
    }
    // Resolve optional path argument or default to `ctx.current_path` when 0-arg.
    // Returns `(is_self_only, normalized_path)` or `None` if argument is not a path.
    let target_path = match args.first() {
        Some(first) => {
            let target = unwrap_node_target(first, ctx)?;
            if let ExprAst::Path(path) = target {
                Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
            } else {
                // Non-path argument falls through to standard XPath argument error handling.
                None
            }
        }
        None => Some((true, ctx.current_path.clone())),
    };
    if let Some((is_self_only, norm)) = target_path {
        // Identify whether the path targets the current evaluation node so `find_element_with_policy_checked`
        // permits inspecting an element still open on the active builder.
        let is_self_ref = args.is_empty()
            || is_self_only
            || norm == *ctx.current_path
            || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
        // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
        let elem_opt =
            ctx.find_node_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
        let local = if let Some(elem) = elem_opt {
            // Materialized element: return its actual XML local name.
            elem.name()
                .map(|q| q.local_name.clone())
                .unwrap_or_default()
        } else {
            // For self-references or pending OVC nodes not yet in the infoset, derive local
            // name from the schema term or final path step; non-existent nodes return "".
            let in_ovc = ctx
                .ovc_values
                .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
            if is_self_ref || in_ovc {
                ctx.schema
                    .and_then(|s| s.find_term_by_path(&norm))
                    .map(|t| t.name.local_name.clone())
                    .or_else(|| {
                        norm.last_step()
                            .map(|s| alloc::string::ToString::to_string(s.local_name()))
                    })
                    .unwrap_or_default()
            } else {
                // Per XPath 2.0 `fn:local-name(())`, an empty sequence yields `""`.
                String::new()
            }
        };
        return Ok(Some(DfdlValue::String(local)));
    }
    Ok(None)
}

fn try_eval_fn_nilled(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // XPath 2.0 F&O §2.5 requires exactly 1 argument (`fn:nilled($arg as node()?)`).
    if args.len() != 1 {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: fn:nilled requires exactly 1 argument",
        ));
    }
    // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) before checking path shape.
    let target_path = if let Some(first) = args.first() {
        let target = unwrap_node_target(first, ctx)?;
        if let ExprAst::Path(path) = target {
            // Normalize against `current_path` while preserving self-only status.
            Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
        } else {
            // Non-path arguments fall through to standard arity/type validation.
            None
        }
    } else {
        None
    };
    if let Some((is_self_only, norm)) = target_path {
        // Allow self-reference lookup even when the current node is still open on the builder.
        let is_self_ref = is_self_only
            || norm == *ctx.current_path
            || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
        // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
        let elem_opt =
            ctx.find_node_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
        if let Some(elem) = elem_opt {
            // Check both runtime `Nil` state and explicit `xsi:nil="true"` metadata.
            let is_nilled = elem.is_nil() || elem.nil_attribute() == Some(true);
            return Ok(Some(DfdlValue::Boolean(is_nilled)));
        }
        // Precomputed OVC scalar values are non-nil by definition.
        let in_ovc = ctx
            .ovc_values
            .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
        if in_ovc {
            return Ok(Some(DfdlValue::Boolean(false)));
        }
        // Missing node: mark retryable so unparsing can suspend if target appears later.
        let step_name = norm
            .last_step()
            .map(|s| s.local_name())
            .unwrap_or("element");
        let msg = alloc::format!(
            "Expression Evaluation Error: Element '{}' does not exist",
            step_name
        );
        return Err(DFDLError::expr(dfdl_types::ExprKind::MissingNode, &msg)
            .with_code(dfdl_types::error::DFDLErrorCode::MissingNode)
            .into_suspension_retryable());
    }
    Ok(None)
}

fn try_eval_fn_namespace_uri(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // Reject > 1 argument per XPath 2.0 `fn:namespace-uri($arg?)`.
    if args.len() > 1 {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: fn:namespace-uri accepts at most 1 argument",
        ));
    }
    // Unlike `local-name`/`nilled`, a non-path explicit argument is a schema definition error.
    let target_path = match args.first() {
        Some(first) => {
            // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) before checking path shape.
            let target = unwrap_node_target(first, ctx)?;
            if let ExprAst::Path(path) = target {
                // Normalize against `current_path` while preserving self-only status.
                Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
            } else {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: fn:namespace-uri argument is not an element",
                ));
            }
        }
        None => Some((true, ctx.current_path.clone())),
    };
    if let Some((is_self_only, norm)) = target_path {
        // Allow self-reference resolution when inspecting the current element.
        let is_self_ref = args.is_empty()
            || is_self_only
            || norm == *ctx.current_path
            || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
        // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
        let elem_opt =
            ctx.find_node_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
        let ns_uri = if let Some(elem) = elem_opt {
            // Materialized element: return its namespace URI or `""` for no-namespace nodes.
            elem.name()
                .and_then(|q| q.namespace.as_ref())
                .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                .unwrap_or_default()
        } else {
            // For self-references or pending OVC targets, resolve namespace via schema term
            // first, then Clark URI or prefix lookup in `ctx.in_scope_namespaces`.
            let in_ovc = ctx
                .ovc_values
                .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
            if is_self_ref || in_ovc {
                ctx.schema
                    .and_then(|s| s.find_term_by_path(&norm))
                    .and_then(|t| t.name.namespace.as_ref())
                    .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                    .or_else(|| {
                        // Fall back to the syntactic step target (Clark `{uri}` or `prefix:local`).
                        norm.last_step().and_then(|step| match &step.target {
                            dfdl_core::expr::path::StepTarget::Clark { uri, .. } => {
                                Some(uri.clone())
                            }
                            dfdl_core::expr::path::StepTarget::QName(q) => q
                                .namespace
                                .as_ref()
                                .map(|ns| alloc::string::ToString::to_string(ns.as_str())),
                            // Scan in reverse so inner `xmlns:prefix` bindings shadow outer ones.
                            dfdl_core::expr::path::StepTarget::Prefixed {
                                prefix, ..
                            } => ctx
                                .in_scope_namespaces
                                .iter()
                                .rev()
                                .find(|(p, _)| p == prefix)
                                .map(|(_, u)| u.clone()),
                            _ => None,
                        })
                    })
                    .unwrap_or_default()
            } else {
                // Per XPath 2.0 `fn:namespace-uri(())`, an empty sequence yields `""`.
                String::new()
            }
        };
        return Ok(Some(DfdlValue::String(ns_uri)));
    }
    Ok(None)
}

fn try_eval_fn_check_constraints(args: &[ExprAst], ctx: &mut ExprContext<'_>) -> DFDLResult<Option<DfdlValue>> {
    // Reject > 1 argument per DFDL 1.0 §18.5.3 `dfdl:checkConstraints($arg?)`.
    if args.len() > 1 {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::InvalidFacetRestriction,
            "Schema Definition Error: dfdl:checkConstraints requires at most 1 argument",
        ));
    }
    // Extract path argument (if provided); scalar non-path arguments are rejected per DFDL §18.5.3.
    let (path_arg, selected_ast): (Option<&InfosetPath>, Option<&ExprAst>) = match args
        .first()
    {
        // 0-argument `dfdl:checkConstraints()` validates the current context node `.`.
        None => (None, None),
        Some(first) => {
            // Peel `dfdlx:trace` and conditional wrappers to reach the node path AST.
            let target = unwrap_node_target(first, ctx)?;
            match target {
                ExprAst::Path(path) => (Some(path), Some(target)),
                _ => {
                    return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: dfdl:checkConstraints argument must be a path expression",
                        ));
                }
            }
        }
    };
    // Normalize explicit path against `current_path`, or use `current_path` for 0-arg call.
    // Preserve SchemaDefinition and retryable suspension errors; fall back to syntactic
    // normalization if runtime infoset resolution reports a non-fatal lookup issue.
    let norm = if let Some(path) = path_arg {
        match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
            Ok(n) => n,
            Err(e) if e.is_fatal() || e.is_suspension_retryable() => {
                return Err(e);
            }
            Err(_) => path.try_normalized_against(ctx.current_path)?,
        }
    } else {
        ctx.current_path.clone()
    };
    // Reject complex elements statically per DFDL 1.0 §18.5.3.
    if let Some(sch) = ctx.schema {
        if let Some(term) = sch.find_term_by_path(&norm) {
            if matches!(
                term.kind,
                dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. }
            ) {
                return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: dfdl:checkConstraints cannot be applied to complex element",
                    ));
            }
        }
    }
    // Per DFDL 1.0 §18.5.3, nilled elements always satisfy `dfdl:checkConstraints`.
    if let Some(elem) = ctx.find_node_with_context(&norm, ctx.occurs_index) {
        if elem.is_nil() {
            return Ok(Some(DfdlValue::Boolean(true)));
        }
    }
    // Without an active infoset or builder, self-only constraint checks default to true.
    if let Some(path) = path_arg {
        if path.is_self_only() && !ctx.has_infoset() {
            return Ok(Some(DfdlValue::Boolean(true)));
        }
    }
    // Extract the target's scalar value from the AST, infoset node, or OVC map.
    // Explicit path args evaluate through `eval_expr` to reuse standard path resolution;
    // missing optional nodes return `false` per DFDL 1.0 §18.5.3 Table 66 during parsing.
    let target_val = if let Some(arg_ast) = selected_ast {
        match eval_expr(arg_ast, ctx) {
            Ok(v) => v,
            Err(e)
                if (ctx.is_parsing
                    || (ctx.doc.is_some()
                        && ctx.builder.is_none()
                        && ctx.arena.is_none()))
                    && e.code == Some(dfdl_types::error::DFDLErrorCode::MissingNode) =>
            {
                return Ok(Some(DfdlValue::Boolean(false)));
            }
            Err(e) => return Err(e),
        }
    } else if let Some(val) = ctx
        .find_node_with_context(&norm, ctx.occurs_index)
        .and_then(|elem| elem.value_cow().ok().flatten().map(|c| c.into_owned()))
        .or_else(|| {
            // Fall back to precomputed `dfdl:outputValueCalc` values during unparsing.
            ctx.ovc_values
                .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                .cloned()
        })
    {
        val
    } else {
        // Self-reference has no materialized value yet; mark retryable for unparsing.
        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
        let msg = alloc::format!(
                "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                elem_name
            );
        return Err(DFDLError::expr(dfdl_types::ExprKind::General, &msg)
            .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue)
            .into_suspension_retryable());
    };
    // Run schema facet / `fixed` checks when the term exists in `ctx.schema`.
    if let Some(sch) = ctx.schema {
        if let Some(term) = sch.find_term_by_path(&norm) {
            // Validate min/max inclusive/exclusive, length, pattern, enumeration, and fixed.
            return Ok(Some(DfdlValue::Boolean(functions::check_term_constraints(
                sch,
                term,
                &target_val,
            )?)));
        }
    }
    // No schema term found (e.g., schema-less test context): constraints pass vacuously.
    Ok(Some(DfdlValue::Boolean(true)))
}

/// Evaluates a DFDL/XPath function call AST node without bloating `eval_expr`'s stack frame.
///
/// Marked `#[inline(never)]` to keep recursive `eval_expr` stack frames compact under
/// `MAX_EVAL_DEPTH`. Execution proceeds in two phases:
/// 1. **Target resolution & special forms**: Resolves the active `FunctionRegistry` and classifies
///    the function `QName` via `resolve_fn_target`. Functions that require unevaluated AST path
///    arguments, node metadata, lazy evaluation, or special error semantics are handled directly:
///    - `fn:trace` (unsupported -> `SchemaDefinition`), `dfdlx:trace` (returns path value or element
///      name for complex elements).
///    - `fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one` (sequence/node existence & cardinality).
///    - `fn:not`, `fn:boolean` (node-aware Effective Boolean Value).
///    - Zero-argument `fn:string` and `fn:string-length` (defaults to `.` context node).
///    - `fn:local-name`, `fn:nilled`, `fn:namespace-uri` (node metadata with OVC and schema fallback).
///    - `dfdl:valueLength`, `dfdl:contentLength` (delegated to `value_length::eval_value_or_content_length`).
///    - `dfdl:checkConstraints` (validates schema facets, enumerations, patterns, and `fixed` value).
/// 2. **Standard eager call dispatch**: Evaluates all argument ASTs at `ctx.depth + 1` (restoring
///    depth even on early error) and delegates to `eval_fn_call_with_resolved`.
///
/// # Arguments
/// - `name`: Function `QName` from the parsed `ExprAst::FnCall`.
/// - `args`: Slice of unevaluated argument `ExprAst` nodes.
/// - `ctx`: Mutable `ExprContext` for namespace resolution, infoset access, registries, and depth.
///
/// # Returns
/// The resulting `DfdlValue` of the function invocation.
///
/// # Errors
/// Returns `SchemaDefinition` on invalid arity or unsupported functions, `ExpressionError` (often
/// retryable during unparse) for missing/complex nodes, or propagates errors from arguments and
/// built-in/UDF handlers.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[inline(never)]
pub(crate) fn eval_expr_fn_call<'a>(
    name: &QName,
    args: &[ExprAst],
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<DfdlValue> {
    // Only query the global UDF registry if the context does not already provide one.
    let global_reg = if ctx.function_registry.is_none() {
        get_global_function_registry()
    } else {
        None
    };
    // Prefer context-scoped registry over the global fallback for isolated UDF overrides.
    let active_registry = ctx.function_registry.or(global_reg.as_deref());
    // Classify function namespace (`Fn`, `Xsd`, `Dfdl`, `Dfdlx`, `Math`, `Udf`) and canonical URI.
    let (ns, resolved_uri) = resolve_fn_target(name, ctx.in_scope_namespaces, active_registry);

    match (ns, name.local_name.as_str()) {
        // Reject all `dfdlx:*` / extension functions at runtime when `disallow_extensions` is set (`AUD-H05`).
        (FnNamespace::Dfdlx, _) if ctx.disallow_extensions => {
            let msg = alloc::format!(
                "Schema Definition Error: Extension function '{}' is disallowed when disallow_extensions is enabled",
                name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::DisallowedExtension,
                &msg,
            ));
        }
        // Standard `fn:trace` is explicitly unsupported in DFDL 1.0; users must use `dfdlx:trace`.
        (FnNamespace::Fn, "trace") => {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::DisallowedExtension,
                "Schema Definition Error: Unsupported function: fn:trace",
            ));
        }
        // `dfdlx:trace(arg, label)` evaluates `arg`, returning complex element names without failing.
        (FnNamespace::Dfdlx, "trace") => {
            // Unwrap nested `dfdlx:trace` / `if` wrappers on the first argument to inspect node paths.
            let target_arg = args
                .first()
                .map(|a| unwrap_node_target(a, ctx))
                .transpose()?;
            if let Some(ExprAst::Path(path)) = target_arg {
                match resolve_path(path, ctx) {
                    Ok(val) => return Ok(val),
                    // Complex nodes lack a simple value; trace substitutes the element's local name.
                    Err(e) if e.code == Some(dfdl_types::error::DFDLErrorCode::NotSimpleValue) => {
                        let elem_name = path
                            .last_step()
                            .map(|s| s.local_name())
                            .unwrap_or("complex");
                        return Ok(DfdlValue::String(alloc::string::ToString::to_string(
                            elem_name,
                        )));
                    }
                    Err(e) => return Err(e),
                }
            }
            // Non-path arguments (e.g., scalar expressions) fall through to standard `dfdlx:trace` handling.
        }
        // `fn:exists(path)` / `fn:empty(path)`: inspect infoset node existence without extracting value.
        (FnNamespace::Fn, "exists" | "empty") => {
            // Enforce strict 1-argument arity before inspecting the AST node.
            if args.len() != 1 {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: The fn:{} function requires 1 argument(s).",
                        name.local_name
                    ),
                ));
            }
            if let Some(first) = args.first() {
                // Unwrap transparent wrappers to expose any underlying `ExprAst::Path`.
                let target = unwrap_node_target(first, ctx)?;
                // Check whether the path matches any non-absent infoset element or pending OVC value.
                // Note: non-path arguments fall through to standard `fn:exists`/`fn:empty` below.
                if let ExprAst::Path(path) = target {
                    // Check node presence in infoset, builder, or OVC map without reading its value.
                    let exists = path_node_exists(path, ctx)?;
                    return Ok(DfdlValue::Boolean(if name.local_name == "exists" {
                        exists
                    } else {
                        !exists
                    }));
                }
            }
            // Scalar arguments fall through to standard XPath `exists`/`empty` sequence handling.
        }
        // `fn:count(path)`: count non-absent matching elements, falling back to OVC map matches.
        (FnNamespace::Fn, "count") => {
            if let Some(val) = try_eval_fn_count(args, ctx)? {
                return Ok(val);
            }
        }
        // `fn:not(arg)`: negate XPath 2.0 Effective Boolean Value (supports node sequences).
        // Wrong-arity calls fall through to standard arity diagnostics.
        (FnNamespace::Fn, "not") if args.len() == 1 => {
            if let Some(first) = args.first() {
                // Delegate directly to `eval_expr_ebv` allowing node sequences per DFDL-23-093R2.
                return Ok(DfdlValue::Boolean(!eval_expr_ebv(first, ctx, true)?));
            }
        }
        // `fn:boolean(arg)`: compute XPath 2.0 Effective Boolean Value (supports node sequences).
        // Wrong-arity calls fall through to standard arity diagnostics.
        (FnNamespace::Fn, "boolean") if args.len() == 1 => {
            if let Some(first) = args.first() {
                // Delegate directly to `eval_expr_ebv` for XPath 2.0 §2.4.3 node-sequence semantics.
                return Ok(DfdlValue::Boolean(eval_expr_ebv(first, ctx, true)?));
            }
        }
        // `fn:exactly-one(path)`: assert cardinality == 1 and extract the node's simple value.
        (FnNamespace::Fn, "exactly-one") => {
            if let Some(val) = try_eval_fn_exactly_one(args, ctx)? {
                return Ok(val);
            }
        }
        // Zero-arg `fn:string()` and `fn:string-length()` implicitly operate on context item `.`.
        (FnNamespace::Fn, "string" | "string-length") if args.is_empty() => {
            // Resolve `.` through `eval_expr` so empty/complex/OVC rules apply uniformly.
            let self_val = eval_expr(&ExprAst::Path(InfosetPath::parse(".")), ctx)?;
            return eval_fn_call_with_resolved(
                name,
                ns,
                resolved_uri,
                active_registry,
                &[self_val],
                ctx,
            );
        }
        // `fn:local-name([node])`: returns local name of the target or current element.
        (FnNamespace::Fn, "local-name") => {
            if let Some(val) = try_eval_fn_local_name(args, ctx)? {
                return Ok(val);
            }
        }
        // `fn:nilled(node)`: reports whether the target node is nilled (XPath 2.0 F&O §2.5 requires 1 arg).
        (FnNamespace::Fn, "nilled") => {
            if let Some(val) = try_eval_fn_nilled(args, ctx)? {
                return Ok(val);
            }
        }
        // `fn:namespace-uri([node])`: returns the namespace URI of the target or current node.
        (FnNamespace::Fn, "namespace-uri") => {
            if let Some(val) = try_eval_fn_namespace_uri(args, ctx)? {
                return Ok(val);
            }
        }
        // `dfdl:valueLength` / `dfdl:contentLength`: delegate to dedicated length calculator.
        // Returns `Ok(None)` when the target is not a path so standard dispatch can report errors.
        (FnNamespace::Dfdl, "valueLength" | "contentLength") => {
            // Measure bits/bytes/chars using `value_length` helper; `None` delegates non-path errors.
            if let Some(val) =
                value_length::eval_value_or_content_length(name.local_name.as_str(), args, ctx)?
            {
                return Ok(val);
            }
        }
        // `dfdl:checkConstraints([path])`: validate schema facets/fixed value on target or `.`.
        (FnNamespace::Dfdl, "checkConstraints") => {
            if let Some(val) = try_eval_fn_check_constraints(args, ctx)? {
                return Ok(val);
            }
        }
        // Reject complex-element path arguments to `dfdl:checkRangeInclusive`/`Exclusive` with SDE.
        (FnNamespace::Dfdl, "checkRangeInclusive" | "checkRangeExclusive") => {
            if let Some(sch) = ctx.schema {
                for arg in args {
                    let target = unwrap_node_target(arg, ctx)?;
                    if let ExprAst::Path(path) = target {
                        if let Ok(norm) = normalize_fn_path(path, ctx) {
                            if sch.find_term_by_path(&norm).is_some_and(|t| {
                                matches!(
                                    t.kind,
                                    dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. }
                                )
                            }) {
                                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                                        &alloc::format!(
                                            "Schema Definition Error: dfdl:{} cannot be applied to complex element",
                                            name.local_name
                                        ),
                                    ));
                            }
                        }
                    }
                }
            }
        }
        // All other functions fall through to standard eager argument evaluation below.
        _ => {}
    }
    // Standard eager call path: evaluate all arguments at `ctx.depth + 1` and restore on exit.
    // Note: recursion limit (`MAX_EVAL_DEPTH`) is enforced on entry to each `eval_expr(arg, ctx)`.
    ctx.depth = ctx.depth.saturating_add(1);
    let mut evaled_args = Vec::new();
    for arg in args {
        // Evaluate each argument sequentially left-to-right at `ctx.depth + 1`.
        let v = match eval_expr(arg, ctx) {
            Ok(val) => val,
            Err(e) => {
                // Ensure `ctx.depth` is decremented before propagating an argument error.
                ctx.depth = ctx.depth.saturating_sub(1);
                return Err(e);
            }
        };
        evaled_args.push(v);
    }
    // Restore `ctx.depth` before entering built-in/UDF dispatch (which tracks its own work).
    ctx.depth = ctx.depth.saturating_sub(1);
    // Dispatch pre-evaluated arguments to built-in namespace evaluators or active UDFs.
    eval_fn_call_with_resolved(name, ns, resolved_uri, active_registry, &evaled_args, ctx)
}

