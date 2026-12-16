//! Expression Evaluation Engine for DFDL expressions.
//!
//! Evaluates compiled [`ExprAst`] against an [`crate::infoset::InfosetDocument`] context.
//! Enforces bounded stack depth. Panic-free.
//!
//! Normative reference: [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215), [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216), [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [XPath 2.0](https://www.w3.org/TR/xpath20/).

pub mod context;
pub mod functions;
pub mod helpers;
pub mod navigation;
pub mod operators;
mod value_length;
#[cfg(test)]
mod tests;

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::{BinaryOp, ExprAst};
use crate::infoset::state::ElementState;
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};

pub use context::{ExprContext, MAX_EVAL_DEPTH};
pub use functions::{
    get_global_function_registry, FnNamespace, FunctionNamespaceProvider, FunctionRegistry,
    UserDefinedFunction,
};
#[cfg(any(feature = "std", test))]
pub use functions::{set_default_function_init, set_global_function_registry};
pub use navigation::resolve_path;

use functions::namespace::{resolve_fn_target, resolve_fn_uri};
use functions::eval_fn_call_with_resolved;
use navigation::path_node_exists;
use operators::{eval_binary_with_kind, eval_unary};

/// Unwraps nested `dfdlx:trace(expr)` and `if (cond) then A else B` wrappers when evaluating node-taking functions.
fn unwrap_node_target<'a>(mut target: &'a ExprAst, ctx: &mut ExprContext) -> DFDLResult<&'a ExprAst> {
    loop {
        match target {
            ExprAst::FnCall {
                name: inner_name,
                args: inner_args,
            } if inner_name.local_name == "trace" && is_dfdlx_ns(inner_name, ctx) => {
                if let Some(inner) = inner_args.first() {
                    target = inner;
                    continue;
                }
            }
            ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                let cond_val = eval_expr(cond, ctx)?;
                let is_true = eval_xpath_ebv(&cond_val)?;
                target = if is_true {
                    then_expr.as_ref()
                } else {
                    else_expr.as_ref()
                };
                continue;
            }
            _ => {}
        }
        break;
    }
    Ok(target)
}

/// Normalizes a path argument for XPath/DFDL metadata functions, propagating schema and expression errors.
#[inline]
fn normalize_fn_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<InfosetPath> {
    navigation::normalize_infoset_path(path, ctx, ctx.doc)
}

/// Converts a measured bit length into requested DFDL `dfdl:lengthUnits` for `dfdl:contentLength`/`dfdl:valueLength`.
#[inline]
fn bits_to_requested_units(
    bit_len: usize,
    req_units: crate::schema::ir::LengthUnits,
    unit_bits: usize,
    round_up_bytes: bool,
) -> i64 {
    match req_units {
        crate::schema::ir::LengthUnits::Bits => bit_len as i64,
        crate::schema::ir::LengthUnits::Characters => {
            (bit_len.checked_div(unit_bits.max(1)).unwrap_or(0)) as i64
        }
        crate::schema::ir::LengthUnits::Bytes => {
            if round_up_bytes {
                bit_len.div_ceil(8) as i64
            } else {
                (bit_len.checked_div(8).unwrap_or(0)) as i64
            }
        }
    }
}

pub(crate) use functions::DFDL_NS;

#[inline]
pub(crate) fn is_dfdlx_ns(name: &QName, ctx: &ExprContext) -> bool {
    resolve_fn_uri(name, ctx.in_scope_namespaces)
        .map(FnNamespace::from_uri)
        == Some(FnNamespace::Dfdlx)
}

/// Computes XPath 2.0 Effective Boolean Value (FORG0006 on unsupported types).
pub(crate) fn eval_xpath_ebv(val: &DfdlValue) -> DFDLResult<bool> {
    match val {
        DfdlValue::Boolean(b) => Ok(*b),
        DfdlValue::String(s) => Ok(!s.is_empty()),
        DfdlValue::Int(n) => Ok(*n != 0),
        DfdlValue::Long(n) => Ok(*n != 0),
        DfdlValue::Short(n) => Ok(*n != 0),
        DfdlValue::Byte(n) => Ok(*n != 0),
        DfdlValue::UnsignedLong(n) => Ok(*n != 0),
        DfdlValue::UnsignedInt(n) => Ok(*n != 0),
        DfdlValue::UnsignedShort(n) => Ok(*n != 0),
        DfdlValue::UnsignedByte(n) => Ok(*n != 0),
        DfdlValue::Float(f) => Ok(*f != 0.0 && !f.is_nan()),
        DfdlValue::Double(f) => Ok(*f != 0.0 && !f.is_nan()),
        DfdlValue::Decimal(_) => Ok(val.effective_boolean_value()),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: cannot compute effective boolean value (FORG0006)",
        )),
    }
}

/// Evaluates a precompiled [`CompiledExprEntry`](crate::schema::semantic::CompiledExprEntry),
/// taking its bound fast-path opcode unless `force_general` is set or no opcode applies.
pub fn eval_compiled_expr(
    entry: &crate::schema::semantic::CompiledExprEntry,
    ctx: &mut ExprContext<'_>,
    force_general: bool,
) -> DFDLResult<DfdlValue> {
    if ctx.depth >= MAX_EVAL_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Expression evaluation depth limit exceeded",
        ));
    }

    if !force_general {
        if let Some(ref bound) = entry.bound_op {
            match bound {
                crate::schema::semantic::BoundExprOp::Literal(val) => return Ok(val.clone()),
                crate::schema::semantic::BoundExprOp::VarSlotLoad(slot) => {
                    if ctx.variables.is_empty() {
                        if let Some(vmap) = ctx.variable_map {
                            match vmap.get_variable_validated_slot(*slot, ctx.is_parsing) {
                                Ok(val) => return Ok(val),
                                Err(e)
                                    if e.code
                                        != Some(crate::error::DFDLErrorCode::UndefinedVariable) =>
                                {
                                    return Err(e);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                crate::schema::semantic::BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string,
                } => {
                    let raw = if let Some(la_fn) = ctx.lookahead_fn {
                        let val = la_fn(*offset, *bits)?;
                        if val <= (u64::MAX as u128) {
                            DfdlValue::UnsignedLong(val as u64)
                        } else {
                            DfdlValue::Decimal(alloc::format!("{val}"))
                        }
                    } else {
                        DfdlValue::Long(0)
                    };
                    return Ok(if *cast_to_string {
                        DfdlValue::String(alloc::format!("{raw}"))
                    } else {
                        raw
                    });
                }
                crate::schema::semantic::BoundExprOp::SelfEqLiteral(lit) => {
                    if ctx.ovc_values.is_none() {
                        if let Some(builder) = ctx.builder {
                            if let Some(last) = builder.last_child_element() {
                                let clean_last = last
                                    .name
                                    .local_name
                                    .split(':')
                                    .next_back()
                                    .unwrap_or(&last.name.local_name);
                                let curr_name = ctx
                                    .current_path
                                    .last_step()
                                    .map(|s| s.local_name())
                                    .unwrap_or("");
                                if curr_name.is_empty() || clean_last == curr_name {
                                    if let ElementState::Value(ref val) = last.state {
                                        return eval_binary_with_kind(
                                            BinaryOp::Eq,
                                            val.clone(),
                                            lit.clone(),
                                            ctx.processing_error_kind(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    match entry.ast {
        Some(ref ast) => eval_expr(ast, ctx),
        None => Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Unparsed DFDL expression cannot be evaluated",
        )),
    }
}

/// Evaluates a compiled [`ExprAst`] within an [`ExprContext`].
pub fn eval_expr(ast: &ExprAst, ctx: &mut ExprContext) -> DFDLResult<DfdlValue> {
    if ctx.depth >= MAX_EVAL_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Expression evaluation depth limit exceeded",
        ));
    }

    match ast {
        ExprAst::Literal(val) => Ok(val.clone()),
        ExprAst::Variable(qname) => lookup_variable(qname, ctx),
        ExprAst::Path(path) => {
            if ctx.doc.is_none()
                && ctx.builder.is_none()
                && ctx.schema.is_none()
                && ctx.ovc_values.is_none()
                && !path.is_absolute()
                && path.steps().len() == 1
            {
                if let Some(step) = path.steps().first() {
                    if step.axis == crate::types::PathAxis::Child
                        && step.index_predicate.is_none()
                        && step.predicate_expr.is_none()
                    {
                        if let crate::types::StepTarget::Unprefixed(ref s) = step.target {
                            if s == "true" || s == "false" {
                                return Ok(DfdlValue::Boolean(s == "true"));
                            }
                        }
                    }
                }
            }
            resolve_path(path, ctx)
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            let is_true = eval_expr_ebv(cond, ctx)?;
            if is_true {
                eval_nested(then_expr, ctx)
            } else {
                eval_nested(else_expr, ctx)
            }
        }
        ExprAst::Unary { op, expr } => {
            let val = eval_nested(expr, ctx)?;
            eval_unary(*op, val)
        }
        ExprAst::Binary { op, left, right } => match op {
            BinaryOp::And => {
                if !eval_expr_ebv(left, ctx)? {
                    return Ok(DfdlValue::Boolean(false));
                }
                Ok(DfdlValue::Boolean(eval_expr_ebv(right, ctx)?))
            }
            BinaryOp::Or => {
                if eval_expr_ebv(left, ctx)? {
                    return Ok(DfdlValue::Boolean(true));
                }
                Ok(DfdlValue::Boolean(eval_expr_ebv(right, ctx)?))
            }
            _ => {
                let left_val = eval_nested(left, ctx)?;
                let right_val = eval_nested(right, ctx)?;
                eval_binary_with_kind(*op, left_val, right_val, ctx.processing_error_kind())
            }
        },
        ExprAst::FnCall { name, args } => eval_expr_fn_call(name, args, ctx),
    }
}

/// Evaluates the XPath 2.0 Effective Boolean Value of `ast`, supporting node-sequence paths
/// consistently across `fn:boolean`, `fn:not`, `if/then/else`, and `and`/`or`.
fn eval_expr_ebv(ast: &ExprAst, ctx: &mut ExprContext) -> DFDLResult<bool> {
    let target = unwrap_node_target(ast, ctx)?;
    if let ExprAst::Path(path) = target {
        if ctx.doc.is_some() || ctx.builder.is_some() || ctx.ovc_values.is_some() {
            if ctx.depth >= MAX_EVAL_DEPTH {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ExpressionError,
                    "Expression evaluation depth limit exceeded",
                ));
            }
            let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)?;
            let matches = ctx.find_elements_sequence(&norm)?;
            return match matches.as_slice() {
                [] => {
                    if let Some(ovc_val) = ctx
                        .ovc_values
                        .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                    {
                        eval_xpath_ebv(ovc_val)
                    } else if !ctx.is_parsing
                        && ctx
                            .schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .is_some_and(|t| {
                                t.analysis
                                    .local_effects
                                    .contains(crate::schema::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                            })
                    {
                        Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Forward reference to unresolved outputValueCalc element",
                        )
                        .into_suspension_retryable())
                    } else {
                        Ok(false)
                    }
                }
                [elem] => match &elem.state {
                    ElementState::Nil => Ok(false),
                    ElementState::Absent | ElementState::NoValue => {
                        if let Some(ovc_val) = ctx
                            .ovc_values
                            .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                        {
                            eval_xpath_ebv(ovc_val)
                        } else if !ctx.is_parsing
                            && matches!(elem.state, ElementState::NoValue)
                            && ctx
                                .schema
                                .and_then(|s| s.find_term_by_path(&norm))
                                .is_some_and(|t| {
                                    t.analysis
                                        .local_effects
                                        .contains(crate::schema::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                                })
                        {
                            Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: Forward reference to unresolved outputValueCalc element",
                            )
                            .into_suspension_retryable())
                        } else {
                            Ok(matches!(elem.state, ElementState::NoValue))
                        }
                    }
                    ElementState::Empty if elem.children.is_empty() => {
                        if let Some(ovc_val) = ctx
                            .ovc_values
                            .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                        {
                            eval_xpath_ebv(ovc_val)
                        } else if !ctx.is_parsing
                            && ctx
                                .schema
                                .and_then(|s| s.find_term_by_path(&norm))
                                .is_some_and(|t| {
                                    t.analysis
                                        .local_effects
                                        .contains(crate::schema::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                                })
                        {
                            Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: Forward reference to unresolved outputValueCalc element",
                            )
                            .into_suspension_retryable())
                        } else {
                            match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                                Some(t)
                                    if matches!(
                                        &t.kind,
                                        crate::schema::semantic::SemanticTermKind::ComplexElement { .. }
                                    ) =>
                                {
                                    Ok(true)
                                }
                                Some(t)
                                    if matches!(
                                        &t.kind,
                                        crate::schema::semantic::SemanticTermKind::SimpleElement {
                                            simple_type: crate::infoset::DfdlSimpleType::HexBinary,
                                            ..
                                        }
                                    ) =>
                                {
                                    Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: cannot compute effective boolean value (FORG0006)",
                                    ))
                                }
                                _ => Ok(false),
                            }
                        }
                    }
                    ElementState::Empty => Ok(true),
                    ElementState::Value(v) => eval_xpath_ebv(v),
                },
                _ => Ok(true),
            };
        }
    }
    let val = eval_nested(ast, ctx)?;
    eval_xpath_ebv(&val)
}

/// Evaluates `ast` at `ctx.depth + 1`, guaranteeing `ctx.depth` is restored on both `Ok` and `Err`.
#[inline]
fn eval_nested(ast: &ExprAst, ctx: &mut ExprContext) -> DFDLResult<DfdlValue> {
    ctx.depth = ctx.depth.saturating_add(1);
    let res = eval_expr(ast, ctx);
    ctx.depth = ctx.depth.saturating_sub(1);
    res
}

/// Evaluates a DFDL/XPath function call AST node without bloating [`eval_expr`]'s stack frame.
#[inline(never)]
fn eval_expr_fn_call<'a>(
    name: &QName,
    args: &[ExprAst],
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<DfdlValue> {
    let global_reg = if ctx.function_registry.is_none() {
        get_global_function_registry()
    } else {
        None
    };
    let active_registry = ctx.function_registry.or(global_reg.as_deref());
    let (ns, resolved_uri) = resolve_fn_target(name, ctx.in_scope_namespaces, active_registry);

    match (ns, name.local_name.as_str()) {
        (FnNamespace::Fn, "trace") => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Unsupported function: fn:trace",
            ));
        }
        (FnNamespace::Dfdlx, "trace") => {
            let target_arg = args.first().map(|a| unwrap_node_target(a, ctx)).transpose()?;
            if let Some(ExprAst::Path(path)) = target_arg {
                match resolve_path(path, ctx) {
                    Ok(val) => return Ok(val),
                    Err(e) if e.code == Some(crate::error::DFDLErrorCode::NotSimpleValue) => {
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
        }
        (FnNamespace::Fn, "exists" | "empty") => {
            if args.len() != 1 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: The fn:{} function requires 1 argument(s).",
                        name.local_name
                    ),
                ));
            }
            if let Some(first) = args.first() {
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    let exists = path_node_exists(path, ctx)?;
                    return Ok(DfdlValue::Boolean(if name.local_name == "exists" {
                        exists
                    } else {
                        !exists
                    }));
                }
            }
        }
        (FnNamespace::Fn, "count") => {
            if args.len() != 1 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The fn:count function requires 1 argument(s).",
                ));
            }
            let evaled_branch;
            if let Some(first) = args.first() {
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    if ctx.doc.is_some() || ctx.builder.is_some() || ctx.ovc_values.is_some() {
                        let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                            Ok(n) => n,
                            Err(e)
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable() =>
                            {
                                return Err(e);
                            }
                            Err(_) => path.normalized_against(ctx.current_path),
                        };
                        evaled_branch = ctx.find_elements_sequence(&norm)?;
                        let mut present_count = evaled_branch
                            .iter()
                            .filter(|e| !matches!(e.state, ElementState::Absent))
                            .count();
                        if present_count == 0 {
                            if let Some(m) = ctx.ovc_values {
                                present_count = navigation::count_ovc_matches(m, &norm, ctx);
                            }
                        }
                        return Ok(DfdlValue::Long(present_count as i64));
                    }
                }
            }
        }
        (FnNamespace::Fn, "not") if args.len() == 1 => {
            if let Some(first) = args.first() {
                return Ok(DfdlValue::Boolean(!eval_expr_ebv(first, ctx)?));
            }
        }
        (FnNamespace::Fn, "boolean") if args.len() == 1 => {
            if let Some(first) = args.first() {
                return Ok(DfdlValue::Boolean(eval_expr_ebv(first, ctx)?));
            }
        }
        (FnNamespace::Fn, "exactly-one") => {
            if args.len() != 1 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The function fn:exactly-one requires 1 argument",
                ));
            }
            if let Some(first) = args.first() {
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    if ctx.doc.is_some() || ctx.builder.is_some() {
                        let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                            Ok(n) => n,
                            Err(e)
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable() =>
                            {
                                return Err(e);
                            }
                            Err(_) => path.normalized_against(ctx.current_path),
                        };
                        let matches: Vec<&InfosetElement> = ctx
                            .find_elements_sequence(&norm)?
                            .into_iter()
                            .filter(|e| !matches!(e.state, ElementState::Absent))
                            .collect();
                        if matches.len() != 1 {
                            let msg = alloc::format!(
                                "Schema Definition Error: fn:exactly-one sequence does not contain exactly one item (found {})",
                                matches.len()
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if let Some(&elem) = matches.first() {
                            if let ElementState::Value(ref v) = elem.state {
                                return Ok(v.clone());
                            }
                            if matches!(elem.state, ElementState::Empty) && elem.children.is_empty()
                            {
                                match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                                    Some(t) => match t.kind {
                                        crate::schema::semantic::SemanticTermKind::SimpleElement {
                                            simple_type,
                                            ..
                                        } => match simple_type {
                                            crate::infoset::DfdlSimpleType::HexBinary => {
                                                return Ok(DfdlValue::HexBinary(alloc::vec![]));
                                            }
                                            crate::infoset::DfdlSimpleType::String => {
                                                return Ok(DfdlValue::String(String::new()));
                                            }
                                            _ => {
                                                let elem_name =
                                                    norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                                                let msg = alloc::format!(
                                                    "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                                    elem_name
                                                );
                                                return Err(DFDLError::new(
                                                    DFDLErrorKind::ExpressionError,
                                                    &msg,
                                                ));
                                            }
                                        },
                                        crate::schema::semantic::SemanticTermKind::ComplexElement {
                                            ..
                                        } => {}
                                        _ => return Ok(DfdlValue::String(String::new())),
                                    },
                                    None => return Ok(DfdlValue::String(String::new())),
                                }
                            }
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                                elem_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                                .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
                        }
                    }
                }
            }
        }
        (FnNamespace::Fn, "string" | "string-length") if args.is_empty() => {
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
        (FnNamespace::Fn, "local-name") => {
            if args.len() > 1 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: fn:local-name accepts at most 1 argument",
                ));
            }
            let target_path = match args.first() {
                Some(first) => {
                    let target = unwrap_node_target(first, ctx)?;
                    if let ExprAst::Path(path) = target {
                        Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                    } else {
                        None
                    }
                }
                None => Some((true, ctx.current_path.clone())),
            };
            if let Some((is_self_only, norm)) = target_path {
                let is_self_ref = args.is_empty()
                    || is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                let local = if let Some(elem) = elem_opt {
                    elem.name.local_name.clone()
                } else {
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
                        String::new()
                    }
                };
                return Ok(DfdlValue::String(local));
            }
        }
        (FnNamespace::Fn, "nilled") => {
            if args.len() > 1 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: fn:nilled accepts at most 1 argument",
                ));
            }
            let target_path = match args.first() {
                Some(first) => {
                    let target = unwrap_node_target(first, ctx)?;
                    if let ExprAst::Path(path) = target {
                        Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                    } else {
                        None
                    }
                }
                None => Some((true, ctx.current_path.clone())),
            };
            if let Some((is_self_only, norm)) = target_path {
                let is_self_ref = args.is_empty()
                    || is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                if let Some(elem) = elem_opt {
                    let is_nilled =
                        elem.state == ElementState::Nil || elem.nil_attribute == Some(true);
                    return Ok(DfdlValue::Boolean(is_nilled));
                }
                let in_ovc = ctx
                    .ovc_values
                    .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
                if in_ovc {
                    return Ok(DfdlValue::Boolean(false));
                }
                let step_name = norm
                    .last_step()
                    .map(|s| s.local_name())
                    .unwrap_or("element");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Element '{}' does not exist",
                    step_name
                );
                return Err(
                    DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                        .with_code(crate::error::DFDLErrorCode::MissingNode)
                        .into_suspension_retryable(),
                );
            }
        }
        (FnNamespace::Fn, "namespace-uri") => {
            if args.len() > 1 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: fn:namespace-uri accepts at most 1 argument",
                ));
            }
            let target_path = match args.first() {
                Some(first) => {
                    let target = unwrap_node_target(first, ctx)?;
                    if let ExprAst::Path(path) = target {
                        Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                    } else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: fn:namespace-uri argument is not an element",
                        ));
                    }
                }
                None => Some((true, ctx.current_path.clone())),
            };
            if let Some((is_self_only, norm)) = target_path {
                let is_self_ref = args.is_empty()
                    || is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                let ns_uri = if let Some(elem) = elem_opt {
                    elem.name
                        .namespace
                        .as_ref()
                        .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                        .unwrap_or_default()
                } else {
                    let in_ovc = ctx
                        .ovc_values
                        .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
                    if is_self_ref || in_ovc {
                        ctx.schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .and_then(|t| t.name.namespace.as_ref())
                            .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                            .or_else(|| {
                                norm.last_step().and_then(|step| match &step.target {
                                    crate::types::StepTarget::Clark { uri, .. } => {
                                        Some(uri.clone())
                                    }
                                    crate::types::StepTarget::Prefixed { prefix, .. } => ctx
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
                        String::new()
                    }
                };
                return Ok(DfdlValue::String(ns_uri));
            }
        }
        (FnNamespace::Dfdl, "valueLength" | "contentLength") => {
            if let Some(val) =
                value_length::eval_value_or_content_length(name.local_name.as_str(), args, ctx)?
            {
                return Ok(val);
            }
        }
        (FnNamespace::Dfdl, "checkConstraints") => {
            if args.len() > 1 {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:checkConstraints requires at most 1 argument",
                ));
            }
            let (path_arg, selected_ast): (Option<&InfosetPath>, Option<&ExprAst>) =
                match args.first() {
                    None => (None, None),
                    Some(first) => {
                        let target = unwrap_node_target(first, ctx)?;
                        match target {
                            ExprAst::Path(path) => (Some(path), Some(target)),
                            _ => {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: dfdl:checkConstraints argument must be a path expression",
                                ));
                            }
                        }
                    }
                };
                let norm = if let Some(path) = path_arg {
                    match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                        Ok(n) => n,
                        Err(e)
                            if e.kind == DFDLErrorKind::SchemaDefinition
                                || e.is_suspension_retryable() =>
                        {
                            return Err(e);
                        }
                        Err(_) => path.normalized_against(ctx.current_path),
                    }
                } else {
                    ctx.current_path.clone()
                };
                if let Some(elem) = ctx.find_element_with_context(&norm, ctx.occurs_index) {
                    if matches!(elem.state, ElementState::Nil) {
                        return Ok(DfdlValue::Boolean(true));
                    }
                }
                if let Some(path) = path_arg {
                    if path.is_self_only() && ctx.doc.is_none() && ctx.builder.is_none() {
                        return Ok(DfdlValue::Boolean(true));
                    }
                }
                let target_val = if let Some(arg_ast) = selected_ast {
                    eval_expr(arg_ast, ctx)?
                } else if let Some(val) = ctx
                    .find_element_with_context(&norm, ctx.occurs_index)
                    .and_then(|elem| match &elem.state {
                        ElementState::Value(v) => Some(v.clone()),
                        _ => None,
                    })
                    .or_else(|| {
                        ctx.ovc_values
                            .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                            .cloned()
                    })
                {
                    val
                } else {
                    let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                    let msg = alloc::format!(
                        "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                        elem_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                        .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                        .into_suspension_retryable());
                };
                if let Some(sch) = ctx.schema {
                    if let Some(term) = sch.find_term_by_path(&norm) {
                        return Ok(DfdlValue::Boolean(functions::check_term_constraints(
                            sch,
                            term,
                            &target_val,
                        )));
                    }
                }
                return Ok(DfdlValue::Boolean(true));
            }
            _ => {}
    }
    ctx.depth = ctx.depth.saturating_add(1);
    let mut evaled_args = Vec::new();
    for arg in args {
        let v = match eval_expr(arg, ctx) {
            Ok(val) => val,
            Err(e) => {
                ctx.depth = ctx.depth.saturating_sub(1);
                return Err(e);
            }
        };
        evaled_args.push(v);
    }
    ctx.depth = ctx.depth.saturating_sub(1);
    eval_fn_call_with_resolved(name, ns, resolved_uri, active_registry, &evaled_args, ctx)
}

/// Evaluates a pre-parsed `DfdlProp<String>` without double-parsing escaped `{{` constants.
pub(crate) fn eval_dfdl_prop_str(
    prop: &crate::schema::ir::DfdlProp<String>,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    match prop {
        crate::schema::ir::DfdlProp::Constant(s) => Some(s.clone()),
        crate::schema::ir::DfdlProp::Expression(expr) => {
            let c = ctx?;
            if c.depth >= MAX_EVAL_DEPTH {
                return None;
            }
            let mut sub_ctx = c.derive_for_path(current_path);
            let val = crate::expr::eval_expr(&expr.ast, &mut sub_ctx).ok()?;
            Some(alloc::format!("{}", val))
        }
    }
}

pub(crate) fn eval_prop_str_with_ctx(
    raw: &str,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    match crate::expr::PropertySyntax::parse(raw) {
        crate::expr::PropertySyntax::Expression(expr_content) => {
            if let Some(c) = ctx {
                if c.depth >= MAX_EVAL_DEPTH {
                    return None;
                }
                // Standalone raw property strings (e.g. dynamic nilValue or unit tests) lack DfdlProp ASTs.
                if let Ok(ast) = crate::expr::parse_expr(expr_content) {
                    let mut sub_ctx = c.derive_for_path(current_path);
                    if let Ok(val) = crate::expr::eval_expr(&ast, &mut sub_ctx) {
                        return Some(alloc::format!("{}", val));
                    }
                }
            }
            None
        }
        crate::expr::PropertySyntax::Literal(lit) => Some(String::from(lit)),
        crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
    }
}

/// Resolves the enclosing schema targetNamespace URI from `tns` or the root term (`P1-48`).
pub(crate) fn schema_target_namespace<'a>(
    in_scope_namespaces: &'a [(String, String)],
    schema: Option<&'a crate::schema::semantic::SemanticSchema>,
) -> Option<&'a str> {
    in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p == "tns")
        .map(|(_, uri)| uri.as_str())
        .filter(|uri| !uri.is_empty())
        .or_else(|| {
            schema
                .and_then(|s| s.root_term())
                .and_then(|r| r.name.namespace.as_deref())
                .filter(|uri| !uri.is_empty())
        })
}

/// Resolves a variable reference [`QName`] against `in_scope_namespaces`, returning `(resolved, has_explicit_ns)`.
pub(crate) fn resolve_var_qname_in_scope(
    name: &QName,
    in_scope_namespaces: &[(String, String)],
) -> DFDLResult<(QName, bool)> {
    if name.namespace.is_some() {
        return Ok((name.clone(), true));
    }
    if let Some(ref pfx) = name.prefix {
        if let Some((_, uri)) = in_scope_namespaces.iter().rev().find(|(p, _)| p == pfx) {
            return Ok((
                QName::with_namespace(uri.as_str(), name.local_name.as_str(), Some(pfx.as_str())),
                true,
            ));
        }
        if !in_scope_namespaces.is_empty() {
            let msg = format!(
                "Schema Definition Error: Unbound namespace prefix '{}' in variable '${}:{}'",
                pfx, pfx, name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if pfx == "dfdl" {
            return Ok((
                QName::with_namespace(DFDL_NS, name.local_name.as_str(), Some("dfdl")),
                true,
            ));
        }
        return Ok((name.clone(), false));
    }
    if let Some((_, uri)) = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .filter(|(_, u)| !u.is_empty() && u.as_str() != "http://www.w3.org/2001/XMLSchema")
    {
        return Ok((
            QName::with_namespace(uri.as_str(), name.local_name.as_str(), None),
            true,
        ));
    }
    Ok((name.clone(), false))
}

fn lookup_variable(name: &QName, ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    let (resolved_qname, has_explicit_ns_or_default) =
        resolve_var_qname_in_scope(name, ctx.in_scope_namespaces)?;

    if name.prefix.is_none() && name.namespace.is_none() {
        for (var_name, val) in ctx.variables {
            if *var_name == name.local_name {
                return Ok(val.clone());
            }
        }
    }
    if let Some(vmap) = ctx.variable_map {
        match vmap.get_variable_validated_qname(&resolved_qname, ctx.is_parsing) {
            Ok(val) => return Ok(val),
            Err(e) if e.code != Some(crate::error::DFDLErrorCode::UndefinedVariable) => {
                return Err(e);
            }
            _ => {}
        }
        if !has_explicit_ns_or_default {
            let fallback_res = if name.prefix.is_some() {
                Some(vmap.get_variable_validated_non_dfdl_local(&name.local_name, ctx.is_parsing))
            } else if let Some(tns) = schema_target_namespace(ctx.in_scope_namespaces, ctx.schema) {
                let tns_qn = QName::with_namespace(tns, name.local_name.as_str(), None);
                Some(vmap.get_variable_validated_qname(&tns_qn, ctx.is_parsing))
            } else if ctx.in_scope_namespaces.is_empty()
                && ctx.schema.is_none()
                && ctx.current_path.steps().is_empty()
            {
                Some(vmap.get_variable_validated_non_dfdl_local(&name.local_name, ctx.is_parsing))
            } else {
                None
            };
            if let Some(res) = fallback_res {
                match res {
                    Ok(val) => return Ok(val),
                    Err(e) if e.code != Some(crate::error::DFDLErrorCode::UndefinedVariable) => {
                        return Err(e);
                    }
                    _ => {}
                }
            }
        }
    }
    let is_dfdl_var = resolved_qname.namespace.as_deref() == Some(DFDL_NS)
        || (ctx.in_scope_namespaces.is_empty() && name.prefix.as_deref() == Some("dfdl"));
    if is_dfdl_var {
        // DFDL 1.0 §7.4 Pre-defined standard variables
        match name.local_name.as_str() {
            "encoding" => return Ok(DfdlValue::String(String::from("UTF-8"))),
            "byteOrder" => return Ok(DfdlValue::String(String::from("bigEndian"))),
            "binaryFloatRep" => return Ok(DfdlValue::String(String::from("ieee"))),
            "outputNewLine" => return Ok(DfdlValue::String(String::from("%LF;"))),
            _ => {}
        }
    }
    let msg = format!("Undefined expression variable: '${}'", name.local_name);
    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
}
