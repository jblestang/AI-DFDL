//! Expression Evaluation Engine for DFDL expressions.
//!
//! Evaluates compiled [`ExprAst`] against an [`InfosetDocument`] context.
//! Enforces bounded stack depth. Panic-free.

pub mod context;
pub mod functions;
pub mod helpers;
pub mod navigation;
pub mod operators;
#[cfg(test)]
mod tests;

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::{BinaryOp, ExprAst};
use crate::infoset::state::ElementState;
use crate::infoset::tree::InfosetElement;
use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};

pub use context::{ExprContext, MAX_EVAL_DEPTH};
pub use navigation::resolve_path;

use functions::eval_fn_call;
use navigation::{calc_elem_value_length, eval_ovc_for_path, path_node_exists};
use operators::{eval_binary, eval_unary};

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
        ExprAst::Path(path) => resolve_path(path, ctx),
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ctx.depth = ctx.depth.saturating_add(1);
            let cond_val = eval_expr(cond, ctx)?;
            ctx.depth = ctx.depth.saturating_sub(1);
            let is_true = match cond_val {
                DfdlValue::Boolean(b) => b,
                DfdlValue::Int(n) => n != 0,
                DfdlValue::Long(n) => n != 0,
                DfdlValue::Short(n) => n != 0,
                DfdlValue::Byte(n) => n != 0,
                DfdlValue::UnsignedLong(n) => n != 0,
                DfdlValue::UnsignedInt(n) => n != 0,
                DfdlValue::UnsignedShort(n) => n != 0,
                DfdlValue::UnsignedByte(n) => n != 0,
                DfdlValue::Float(f) => f != 0.0 && !f.is_nan(),
                DfdlValue::Double(f) => f != 0.0 && !f.is_nan(),
                DfdlValue::String(ref s) => match s.as_str() {
                    "true" | "1" => true,
                    "false" | "0" | "" => false,
                    _ => !s.is_empty(),
                },
                _ => {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::TypeError,
                        "Condition in if-then-else must evaluate to boolean",
                    ));
                }
            };
            if is_true {
                ctx.depth = ctx.depth.saturating_add(1);
                let res = eval_expr(then_expr, ctx)?;
                ctx.depth = ctx.depth.saturating_sub(1);
                Ok(res)
            } else {
                ctx.depth = ctx.depth.saturating_add(1);
                let res = eval_expr(else_expr, ctx)?;
                ctx.depth = ctx.depth.saturating_sub(1);
                Ok(res)
            }
        }
        ExprAst::Unary { op, expr } => {
            ctx.depth = ctx.depth.saturating_add(1);
            let val = eval_expr(expr, ctx)?;
            ctx.depth = ctx.depth.saturating_sub(1);
            eval_unary(*op, val)
        }
        ExprAst::Binary { op, left, right } => {
            ctx.depth = ctx.depth.saturating_add(1);
            match op {
                BinaryOp::And => {
                    let left_val = eval_expr(left, ctx)?;
                    match left_val {
                        DfdlValue::Boolean(false) => {
                            ctx.depth = ctx.depth.saturating_sub(1);
                            Ok(DfdlValue::Boolean(false))
                        }
                        DfdlValue::Boolean(true) => {
                            let right_val = eval_expr(right, ctx)?;
                            ctx.depth = ctx.depth.saturating_sub(1);
                            match right_val {
                                DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(b)),
                                _ => Err(DFDLError::new_static(
                                    DFDLErrorKind::TypeError,
                                    "Logical AND requires boolean operands",
                                )),
                            }
                        }
                        _ => {
                            ctx.depth = ctx.depth.saturating_sub(1);
                            Err(DFDLError::new_static(
                                DFDLErrorKind::TypeError,
                                "Logical AND requires boolean operands",
                            ))
                        }
                    }
                }
                BinaryOp::Or => {
                    let left_val = eval_expr(left, ctx)?;
                    match left_val {
                        DfdlValue::Boolean(true) => {
                            ctx.depth = ctx.depth.saturating_sub(1);
                            Ok(DfdlValue::Boolean(true))
                        }
                        DfdlValue::Boolean(false) => {
                            let right_val = eval_expr(right, ctx)?;
                            ctx.depth = ctx.depth.saturating_sub(1);
                            match right_val {
                                DfdlValue::Boolean(b) => Ok(DfdlValue::Boolean(b)),
                                _ => Err(DFDLError::new_static(
                                    DFDLErrorKind::TypeError,
                                    "Logical OR requires boolean operands",
                                )),
                            }
                        }
                        _ => {
                            ctx.depth = ctx.depth.saturating_sub(1);
                            Err(DFDLError::new_static(
                                DFDLErrorKind::TypeError,
                                "Logical OR requires boolean operands",
                            ))
                        }
                    }
                }
                _ => {
                    let left_val = eval_expr(left, ctx)?;
                    let right_val = eval_expr(right, ctx)?;
                    ctx.depth = ctx.depth.saturating_sub(1);
                    eval_binary(*op, left_val, right_val)
                }
            }
        }
        ExprAst::FnCall { name, args } => {
            if name.local_name == "trace" {
                if name.prefix.as_deref() == Some("fn") {
                    let msg = "Schema Definition Error: Unsupported function: fn:trace";
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
                }
                if let Some(ExprAst::Path(path)) = args.first() {
                    match resolve_path(path, ctx) {
                        Ok(val) => return Ok(val),
                        Err(e) if e.to_string().contains("does not have a simple value") => {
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
            if name.local_name == "exists" || name.local_name == "empty" {
                let mut target = args.first();
                while let Some(ExprAst::FnCall { name: inner_name, args: inner_args }) = target {
                    if inner_name.local_name == "trace" && inner_name.prefix.as_deref() != Some("fn")
                    {
                        target = inner_args.first();
                    } else {
                        break;
                    }
                }
                if let Some(ExprAst::Path(path)) = target {
                    let exists = path_node_exists(path, ctx)?;
                    return Ok(DfdlValue::Boolean(if name.local_name == "exists" {
                        exists
                    } else {
                        !exists
                    }));
                }
            }
            if name.local_name == "count" && args.len() == 1 {
                let mut target = args.first();
                let evaled_branch;
                if let Some(ExprAst::IfThenElse {
                    cond,
                    then_expr,
                    else_expr,
                }) = target
                {
                    let cond_val = eval_expr(cond, ctx)?;
                    target = Some(if cond_val.effective_boolean_value() {
                        then_expr.as_ref()
                    } else {
                        else_expr.as_ref()
                    });
                }
                while let Some(ExprAst::FnCall { name: inner_name, args: inner_args }) = target {
                    if inner_name.local_name == "trace" && inner_name.prefix.as_deref() != Some("fn")
                    {
                        target = inner_args.first();
                    } else {
                        break;
                    }
                }
                if let Some(ExprAst::Path(path)) = target {
                    if ctx.doc.is_some() || ctx.builder.is_some() {
                        let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)
                            .unwrap_or_else(|_| path.normalized_against(ctx.current_path));
                        evaled_branch = ctx.find_elements_sequence(&norm)?;
                        return Ok(DfdlValue::Long(evaled_branch.len() as i64));
                    }
                }
            }
            if name.local_name == "not" && args.len() == 1 {
                let mut target = args.first();
                while let Some(ExprAst::FnCall { name: inner_name, args: inner_args }) = target {
                    if inner_name.local_name == "trace" && inner_name.prefix.as_deref() != Some("fn")
                    {
                        target = inner_args.first();
                    } else {
                        break;
                    }
                }
                if let Some(ExprAst::Path(path)) = target {
                    if ctx.doc.is_some() || ctx.builder.is_some() {
                        let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)
                            .unwrap_or_else(|_| path.normalized_against(ctx.current_path));
                        let matches = ctx.find_elements_sequence(&norm)?;
                        let ebv = match matches.as_slice() {
                            [] => false,
                            [elem] => match &elem.state {
                                ElementState::Nil | ElementState::Absent => false,
                                ElementState::Empty => !elem.children.is_empty(),
                                ElementState::Value(v) => {
                                    if matches!(v, DfdlValue::HexBinary(_)) {
                                        return Err(DFDLError::new_static(
                                            DFDLErrorKind::SchemaDefinition,
                                            "Schema Definition Error: fn:not cannot convert xs:hexBinary to xs:boolean",
                                        ));
                                    }
                                    match v {
                                        DfdlValue::String(s) => !s.is_empty(),
                                        _ => v.effective_boolean_value(),
                                    }
                                }
                                ElementState::NoValue => true,
                            },
                            _ => true,
                        };
                        return Ok(DfdlValue::Boolean(!ebv));
                    }
                }
            }
            if name.local_name == "exactly-one" {
                if args.len() != 1 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: The function fn:exactly-one requires 1 argument",
                    ));
                }
                let mut target = args.first();
                while let Some(ExprAst::FnCall { name: inner_name, args: inner_args }) = target {
                    if inner_name.local_name == "trace" && inner_name.prefix.as_deref() != Some("fn")
                    {
                        target = inner_args.first();
                    } else {
                        break;
                    }
                }
                if let Some(ExprAst::Path(path)) = target {
                    if ctx.doc.is_some() || ctx.builder.is_some() {
                        let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)
                            .unwrap_or_else(|_| path.normalized_against(ctx.current_path));
                        let matches = ctx.find_elements_sequence(&norm)?;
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
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                                elem_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg));
                        }
                    }
                }
            }
            if name.local_name == "local-name" {
                let target_path = match args.first() {
                    Some(first) => {
                        let mut target = first;
                        while let ExprAst::FnCall {
                            name: inner_name,
                            args: inner_args,
                        } = target
                        {
                            if inner_name.local_name == "trace"
                                && inner_name.prefix.as_deref() != Some("fn")
                            {
                                if let Some(inner) = inner_args.first() {
                                    target = inner;
                                    continue;
                                }
                            }
                            break;
                        }
                        if let ExprAst::Path(path) = target {
                            Some(path.normalized_against(ctx.current_path))
                        } else {
                            None
                        }
                    }
                    None => Some(ctx.current_path.clone()),
                };
                if let Some(norm) = target_path {
                    let local = ctx
                        .find_element_with_context(&norm, ctx.occurs_index)
                        .map(|elem| elem.name.local_name.clone())
                        .or_else(|| {
                            ctx.schema
                                .and_then(|s| s.find_term_by_path(&norm))
                                .map(|t| t.name.local_name.clone())
                        })
                        .or_else(|| {
                            norm.last_step()
                                .map(|s| alloc::string::ToString::to_string(s.local_name()))
                        })
                        .unwrap_or_default();
                    return Ok(DfdlValue::String(local));
                }
            }
            if name.local_name == "nilled" {
                let target_path = match args.first() {
                    Some(ExprAst::Path(path)) => Some(path.normalized_against(ctx.current_path)),
                    None => Some(ctx.current_path.clone()),
                    _ => None,
                };
                if let Some(norm) = target_path {
                    let elem = ctx
                        .find_element_with_context(&norm, ctx.occurs_index)
                        .ok_or_else(|| {
                            let step_name = norm
                                .last_step()
                                .map(|s| s.local_name())
                                .unwrap_or("element");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Element '{}' does not exist",
                                step_name
                            );
                            DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                        })?;
                    let is_nilled =
                        elem.state == ElementState::Nil || elem.nil_attribute == Some(true);
                    return Ok(DfdlValue::Boolean(is_nilled));
                }
            }
            if name.local_name == "namespace-uri" {
                let target_path = match args.first() {
                    Some(ExprAst::Path(path)) => Some(path.normalized_against(ctx.current_path)),
                    None => Some(ctx.current_path.clone()),
                    Some(_) => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: fn:namespace-uri argument is not an element",
                        ));
                    }
                };
                if let Some(norm) = target_path {
                    let ns_uri = if args.is_empty() || norm == *ctx.current_path {
                        ctx.schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .and_then(|t| t.name.namespace.as_ref())
                            .or_else(|| {
                                ctx.find_element_with_context(&norm, ctx.occurs_index)
                                    .and_then(|elem| elem.name.namespace.as_ref())
                            })
                    } else {
                        ctx.find_element_with_context(&norm, ctx.occurs_index)
                            .and_then(|elem| elem.name.namespace.as_ref())
                            .or_else(|| {
                                ctx.schema
                                    .and_then(|s| s.find_term_by_path(&norm))
                                    .and_then(|t| t.name.namespace.as_ref())
                            })
                    }
                    .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                    .unwrap_or_default();
                    return Ok(DfdlValue::String(ns_uri));
                }
            }
            if name.local_name == "valueLength" || name.local_name == "contentLength" {
                if let Some(ExprAst::Path(path)) = args.first() {
                    let units_val = if let Some(arg1) = args.get(1) {
                        eval_expr(arg1, ctx).ok()
                    } else {
                        None
                    };
                    let units = units_val
                        .map(|u| alloc::format!("{}", u))
                        .unwrap_or_else(|| String::from("bytes"));

                    let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)
                        .unwrap_or_else(|_| path.normalized_against(ctx.current_path));
                    let norm_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                    if let Some((_, len, len_units, enc)) =
                        ctx.enclosing_lengths.iter().rev().find(|(name, _, _, _)| {
                            name == norm_name || norm_name.ends_with(name.as_str())
                        })
                    {
                        let bit_len = match len_units {
                            crate::schema::ir::LengthUnits::Bits => *len,
                            crate::schema::ir::LengthUnits::Bytes => len.saturating_mul(8),
                            crate::schema::ir::LengthUnits::Characters => {
                                len.saturating_mul(crate::encoding::encoding_unit_bits(enc))
                            }
                        };
                        let res_len = match units.to_lowercase().as_str() {
                            "bits" => bit_len as i64,
                            "characters" => {
                                (bit_len
                                    .checked_div(crate::encoding::encoding_unit_bits(enc))
                                    .unwrap_or(0)) as i64
                            }
                            _ => (bit_len.checked_div(8).unwrap_or(0)) as i64,
                        };
                        return Ok(DfdlValue::Long(res_len));
                    }

                    let is_enclosing = if norm.steps().len() < ctx.current_path.steps().len()
                        && ctx.current_path.steps().starts_with(norm.steps())
                    {
                        true
                    } else if norm == *ctx.current_path {
                        let is_self_length_calc = if let Some(sch) = ctx.schema {
                            let clean_name = norm.last_step().map(|s| s.local_name()).unwrap_or("");
                            if let Some(term) = sch
                                .find_term_by_name(clean_name)
                                .and_then(|id| sch.get_term(id))
                            {
                                term.properties.length_prop.as_ref().is_some_and(|p| p.is_expression())
                                    || term.properties.truncate_specified_length_string
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if is_self_length_calc {
                            let current_name = ctx
                                .current_path
                                .last_step()
                                .map(|s| s.local_name())
                                .unwrap_or("");
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Value length unknown: cannot evaluate dfdl:valueLength for element '{}' while evaluating its length expression",
                                current_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        let is_completed = ctx
                            .find_element_with_context(&norm, ctx.occurs_index)
                            .or_else(|| {
                                if path.is_self_only() || matches!(norm.steps(), [s] if s.is_self()) {
                                    ctx.builder.and_then(|b| b.last_child_element())
                                } else {
                                    None
                                }
                            })
                            .is_some_and(|elem| {
                                elem.location.is_some()
                                    || matches!(
                                        &elem.state,
                                        ElementState::Value(_) | ElementState::Nil
                                    )
                                    || !elem.children.is_empty()
                            });
                        !is_completed
                    } else {
                        false
                    };

                    if is_enclosing {
                        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                        let qname = if elem_name.contains(':') {
                            alloc::string::ToString::to_string(elem_name)
                        } else {
                            alloc::format!("ex:{}", elem_name)
                        };
                        let current_name = ctx
                            .current_path
                            .last_step()
                            .map(|s| s.local_name())
                            .unwrap_or("");
                        let kind_label = if name.local_name == "contentLength" {
                            "Content length unknown - Content Length"
                        } else {
                            "Value length unknown - Value Length"
                        };
                        let msg = alloc::format!(
                            "Runtime Schema Definition Error: Expression Evaluation Error in '{}': {} cannot be computed for enclosing element '{}'",
                            current_name, kind_label, qname
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }

                    if let Some(sch) = ctx.schema {
                        let clean_target = norm.last_step().map(|s| s.local_name()).unwrap_or("");
                        let clean_curr = ctx
                            .current_path
                            .last_step()
                            .map(|s| s.local_name())
                            .unwrap_or("");
                        if !clean_curr.is_empty() && clean_target != clean_curr {
                            if let Some(target_term) = sch
                                .find_term_by_name(clean_target)
                                .and_then(|id| sch.get_term(id))
                            {
                                if target_term.properties.truncate_specified_length_string {
                                    if let Some(len_expr) = target_term.properties.length_expr_str() {
                                        if len_expr.contains(clean_curr) {
                                            let msg = alloc::format!(
                                                "Expression Evaluation Error: Circular reference / circular dependency: element '{}' does not have a value because its length depends on '{}'",
                                                clean_target, clean_curr
                                            );
                                            return Err(DFDLError::new(
                                                DFDLErrorKind::ExpressionError,
                                                &msg,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let val_opt = ctx
                        .find_element_with_policy_checked(&norm, ctx.occurs_index, is_enclosing)
                        .ok()
                        .flatten()
                        .or_else(|| ctx.find_element_with_context(&norm, ctx.occurs_index))
                        .or_else(|| {
                            if path.is_self_only() || matches!(norm.steps(), [s] if s.is_self()) {
                                ctx.builder.and_then(|b| b.last_child_element())
                            } else {
                                None
                            }
                        })
                        .filter(|elem| {
                            matches!(&elem.state, ElementState::Value(_) | ElementState::Nil)
                                || !elem.children.is_empty()
                        });

                    if let Some(elem) = val_opt {
                        let skip_location_shortcut = name.local_name == "valueLength"
                            && matches!(&elem.state, ElementState::Value(_))
                            && ctx
                                .schema
                                .and_then(|sch| {
                                    sch.find_term_by_path(&norm).or_else(|| {
                                        sch.find_term_by_name(&elem.name.local_name)
                                            .and_then(|id| sch.get_term(id))
                                    })
                                })
                                .is_some_and(|t| {
                                    t.properties.text_trim_kind
                                        != crate::schema::ir::TextTrimKind::None
                                        || t.properties.text_pad_kind
                                            != crate::schema::ir::TextPadKind::None
                                });
                        if !skip_location_shortcut {
                            if let Some((elem_start, bit_len)) = elem.location {
                                let is_explicit_complex = ctx
                                    .schema
                                    .and_then(|sch| {
                                        sch.find_term_by_path(&norm).or_else(|| {
                                            sch.find_term_by_name(&elem.name.local_name)
                                                .and_then(|id| sch.get_term(id))
                                        })
                                    })
                                    .is_some_and(|t| {
                                        t.properties.length_kind
                                            == crate::schema::ir::LengthKind::Explicit
                                    });
                                let eff_bits = if name.local_name == "valueLength"
                                    && !elem.children.is_empty()
                                    && is_explicit_complex
                                {
                                    fn max_child_end_bit(
                                        children: &[crate::infoset::InfosetNode],
                                    ) -> Option<usize> {
                                        let mut max_end: Option<usize> = None;
                                        for crate::infoset::InfosetNode::Element(c) in children {
                                            if let Some((s, l)) = c.location {
                                                let end = s.saturating_add(l);
                                                max_end = Some(max_end.map_or(end, |m| m.max(end)));
                                            }
                                            if let Some(sub) = max_child_end_bit(&c.children) {
                                                max_end = Some(max_end.map_or(sub, |m| m.max(sub)));
                                            }
                                        }
                                        max_end
                                    }
                                    if let Some(max_end) = max_child_end_bit(&elem.children) {
                                        if max_end >= elem_start
                                            && max_end <= elem_start.saturating_add(bit_len)
                                        {
                                            max_end.saturating_sub(elem_start)
                                        } else {
                                            bit_len
                                        }
                                    } else {
                                        bit_len
                                    }
                                } else {
                                    bit_len
                                };
                                let res_len = match units.to_lowercase().as_str() {
                                    "bits" => eff_bits as i64,
                                    _ if is_explicit_complex && !elem.children.is_empty() => {
                                        eff_bits.div_ceil(8) as i64
                                    }
                                    _ => (eff_bits.checked_div(8).unwrap_or(0)) as i64,
                                };
                                return Ok(DfdlValue::Long(res_len));
                            }
                        }
                        if !elem.children.is_empty() {
                            if let Some(sch) = ctx.schema {
                                if let Ok(bits) =
                                    crate::kernel::unparser::element::measure_element_content_bits_with_cache(
                                        sch,
                                        ctx.doc,
                                        elem,
                                        &norm,
                                        ctx.variable_map,
                                        ctx.content_length_cache,
                                    )
                                {
                                    let res_len = match units.to_lowercase().as_str() {
                                        "bits" => bits as i64,
                                        _ => (bits.checked_div(8).unwrap_or(0)) as i64,
                                    };
                                    return Ok(DfdlValue::Long(res_len));
                                }
                            }
                        }
                    }

                    let computed_len: Option<usize> = if let Some(elem) = val_opt {
                        Some(calc_elem_value_length(elem, ctx.schema, &norm, Some(ctx)))
                    } else if let Some(ovc_val) = eval_ovc_for_path(ctx, &norm) {
                        let clean_name = norm.last_step().map(|s| s.local_name()).unwrap_or("");
                        let synth_elem = InfosetElement::simple(
                            QName::local(clean_name),
                            ElementState::Value(ovc_val),
                        );
                        Some(calc_elem_value_length(
                            &synth_elem,
                            ctx.schema,
                            &norm,
                            Some(ctx),
                        ))
                    } else {
                        None
                    };

                    if let Some(byte_len) = computed_len {
                        let res_len = match units.to_lowercase().as_str() {
                            "bits" => (byte_len.saturating_mul(8)) as i64,
                            _ => byte_len as i64,
                        };
                        return Ok(DfdlValue::Long(res_len));
                    }
                }
            }
            if name.local_name == "checkConstraints" {
                let norm = if let Some(ExprAst::Path(path)) = args.first() {
                    path.normalized_against(ctx.current_path)
                } else {
                    ctx.current_path.clone()
                };
                if let Some(elem) = ctx.find_element_with_context(&norm, ctx.occurs_index) {
                    if matches!(elem.state, ElementState::Nil) {
                        return Ok(DfdlValue::Boolean(true));
                    }
                }
                if let Some(ExprAst::Path(path)) = args.first() {
                    if path.is_self_only() && ctx.doc.is_none() && ctx.builder.is_none() {
                        return Ok(DfdlValue::Boolean(true));
                    }
                }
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
            eval_fn_call(name, &evaled_args, ctx)
        }
    }
}

fn eval_prop_str_with_ctx(
    raw: &str,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
        let expr_content = &trimmed[1..trimmed.len().saturating_sub(1)];
        if let Some(c) = ctx {
            if let Ok(ast) = crate::expr::parse_expr(expr_content) {
                let mut sub_ctx = crate::expr::ExprContext::with_variable_map(
                    c.doc,
                    current_path,
                    &[],
                    c.variable_map,
                );
                if let Some(sch) = c.schema {
                    sub_ctx = sub_ctx.with_schema(sch);
                }
                if let Ok(val) = crate::expr::eval_expr(&ast, &mut sub_ctx) {
                    return Some(alloc::format!("{}", val));
                }
            }
        }
        None
    } else if let Some(stripped) = trimmed.strip_prefix("{{") {
        Some(alloc::format!("{{{stripped}"))
    } else {
        Some(String::from(raw))
    }
}

fn lookup_variable(name: &QName, ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    for (var_name, val) in ctx.variables {
        if *var_name == name.local_name {
            return Ok(val.clone());
        }
    }
    if let Some(vmap) = ctx.variable_map {
        let resolved_qname = if name.namespace.is_some() {
            name.clone()
        } else if let Some(ref pfx) = name.prefix {
            if let Some((_, uri)) = ctx
                .in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == pfx)
            {
                QName::with_namespace(uri.as_str(), name.local_name.as_str(), Some(pfx.as_str()))
            } else {
                name.clone()
            }
        } else {
            name.clone()
        };
        match vmap.get_variable_validated_qname(&resolved_qname, ctx.is_parsing) {
            Ok(val) => return Ok(val),
            Err(e) if !e.message.to_string().contains("Undefined DFDL variable") => {
                return Err(e);
            }
            _ => {}
        }
    }
    // DFDL 1.0 §7.4 Pre-defined standard variables
    match name.local_name.as_str() {
        "encoding" => return Ok(DfdlValue::String(String::from("UTF-8"))),
        "byteOrder" => return Ok(DfdlValue::String(String::from("bigEndian"))),
        "binaryFloatRep" => return Ok(DfdlValue::String(String::from("ieee"))),
        "outputNewLine" => return Ok(DfdlValue::String(String::from("\n"))),
        _ => {}
    }
    let msg = format!("Undefined expression variable: '${}'", name.local_name);
    Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg))
}
