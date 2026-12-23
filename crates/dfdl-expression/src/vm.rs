//! Stack-based bytecode VM executing compiled [`ExprProgram`] instructions.
//!
//! Operates on a fixed 64-slot stack array (zero heap allocation for the VM stack) and
//! resolves simple relative infoset paths directly against `InfosetDocument` / `InfosetBuilder`
//! without allocating intermediate `InfosetPath` buffers on the common hit path.
//!
//! Whenever a rare case requires full diagnostic formatting, OVC on-demand synthesis,
//! length-span measurement, complex-node handling, or namespace ambiguity errors, the VM
//! returns `Ok(None)` so `eval_compiled_expr` transparently falls back to `eval_expr(ast, ctx)`,
//! guaranteeing bit-for-bit parity with the general AST interpreter.

extern crate alloc;
use alloc::format;

use dfdl_core::expr::ast::{BinaryOp, UnaryOp};
use dfdl_infoset::state::ElementState;
use dfdl_infoset::tree::{InfosetElement, InfosetNode};
use dfdl_infoset::value::DfdlValue;
use dfdl_sir::semantic::{ExprOp, ExprProgram};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::UnqualifiedPathStepPolicy;

use crate::context::ExprContext;
use crate::operators::{eval_binary_with_kind, eval_unary};
use crate::{eval_xpath_ebv, try_eval_lazy_var_default_slot};

/// Fixed operand stack capacity matching the compiler's `MAX_VM_STACK`.
const VM_STACK_CAP: usize = 64;

/// Matches a child element against an unprefixed step name using exact policy semantics.
#[inline]
fn step_matches_elem(
    elem: &InfosetElement,
    step_name: &str,
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    let elem_local = elem
        .name
        .local_name
        .split(':')
        .next_back()
        .unwrap_or(&elem.name.local_name);
    if elem_local != step_name {
        return false;
    }
    match elem.name.namespace.as_deref() {
        None | Some("") => true,
        Some(_) => matches!(policy, UnqualifiedPathStepPolicy::DefaultNamespace),
    }
}

/// Resolves a relative path `(up, names[name_start..+step_count])` against `ctx.doc` without
/// allocating an `InfosetPath`. Returns `None` if no doc is attached, any ancestor is ambiguous
/// or missing, or any step matches `!= 1` element.
fn resolve_doc_rel_unique<'a>(
    ctx: &ExprContext<'a>,
    up: u8,
    names: &[alloc::boxed::Box<str>],
) -> Option<&'a InfosetElement> {
    let doc = ctx.doc?;
    let root = doc.root.as_ref()?;
    let cur_steps = ctx.current_path.steps();
    let keep = cur_steps.len().checked_sub(usize::from(up))?;
    // `keep == 0` walks past root (fall back to general path normalization error).
    if keep == 0 {
        return None;
    }
    let prefix = cur_steps.get(..keep)?;
    // Confirm the first kept step matches the document root.
    let first = prefix.first()?;
    if !step_matches_elem(root, first.local_name(), ctx.unqualified_path_step_policy) {
        return None;
    }
    let mut cur = root;
    // Walk down `prefix[1..]` to reach the anchor parent node.
    for step in prefix.get(1..)? {
        if step.index_predicate.is_some() || step.predicate_expr.is_some() {
            return None;
        }
        let target_name = step.local_name();
        let mut found: Option<&InfosetElement> = None;
        for child in &cur.children {
            let InfosetNode::Element(el) = child;
            if step_matches_elem(el, target_name, ctx.unqualified_path_step_policy) {
                if found.is_some() {
                    return None;
                }
                found = Some(el);
            }
        }
        cur = found?;
    }
    // Walk down the relative child names from `ExprProgram::names`.
    for step_name in names {
        let mut found: Option<&InfosetElement> = None;
        for child in &cur.children {
            let InfosetNode::Element(el) = child;
            if step_matches_elem(el, step_name.as_ref(), ctx.unqualified_path_step_policy) {
                if found.is_some() {
                    return None;
                }
                found = Some(el);
            }
        }
        cur = found?;
    }
    Some(cur)
}

/// Counts non-`Absent` elements matching a relative path against `ctx.doc` without allocating.
/// Returns `None` if `ctx.doc` is absent, `ctx.ovc_values` is active, or an intermediate step
/// cannot be walked unambiguously.
fn count_doc_rel_fast(
    ctx: &ExprContext<'_>,
    up: u8,
    names: &[alloc::boxed::Box<str>],
) -> Option<usize> {
    if ctx.ovc_values.is_some() || names.is_empty() {
        return None;
    }
    let doc = ctx.doc?;
    let root = doc.root.as_ref()?;
    let cur_steps = ctx.current_path.steps();
    let keep = cur_steps.len().checked_sub(usize::from(up))?;
    if keep == 0 {
        return None;
    }
    let prefix = cur_steps.get(..keep)?;
    let first = prefix.first()?;
    if !step_matches_elem(root, first.local_name(), ctx.unqualified_path_step_policy) {
        return None;
    }
    let mut cur = root;
    for step in prefix.get(1..)? {
        if step.index_predicate.is_some() || step.predicate_expr.is_some() {
            return None;
        }
        let target_name = step.local_name();
        let mut found: Option<&InfosetElement> = None;
        for child in &cur.children {
            let InfosetNode::Element(el) = child;
            if step_matches_elem(el, target_name, ctx.unqualified_path_step_policy) {
                if found.is_some() {
                    return None;
                }
                found = Some(el);
            }
        }
        cur = found?;
    }
    // Walk all intermediate child steps unambiguously.
    let split = names.len().checked_sub(1)?;
    for step_name in names.get(..split)? {
        let mut found: Option<&InfosetElement> = None;
        for child in &cur.children {
            let InfosetNode::Element(el) = child;
            if step_matches_elem(el, step_name.as_ref(), ctx.unqualified_path_step_policy) {
                if found.is_some() {
                    return None;
                }
                found = Some(el);
            }
        }
        cur = found?;
    }
    let last_name = names.last()?.as_ref();
    let mut count = 0usize;
    for child in &cur.children {
        let InfosetNode::Element(el) = child;
        if step_matches_elem(el, last_name, ctx.unqualified_path_step_policy)
            && !matches!(el.state, ElementState::Absent)
        {
            count = count.saturating_add(1);
        }
    }
    Some(count)
}

/// Pops the top value from the fixed VM stack array.
#[inline]
fn pop_stack(stack: &mut [Option<DfdlValue>; VM_STACK_CAP], sp: &mut usize) -> Option<DfdlValue> {
    let next = sp.checked_sub(1)?;
    *sp = next;
    stack.get_mut(next).and_then(Option::take)
}

/// Pushes a value onto the fixed VM stack array.
#[inline]
fn push_stack(
    stack: &mut [Option<DfdlValue>; VM_STACK_CAP],
    sp: &mut usize,
    val: DfdlValue,
) -> Option<()> {
    let slot = stack.get_mut(*sp)?;
    *slot = Some(val);
    *sp = sp.checked_add(1)?;
    Some(())
}

/// Executes a compiled [`ExprProgram`] against `ctx`.
///
/// # Returns
///
/// - `Ok(Some(value))` when the bytecode completed with exact general-evaluator semantics.
/// - `Ok(None)` when the VM encountered a case best handled by the general AST interpreter
///   (OVC lookup, length-span measurement, missing node diagnostic, complex node, or cast edge).
/// - `Err(err)` when a verified runtime evaluation error occurred (e.g., division by zero or
///   lookahead failure).
pub(crate) fn eval_expr_program(
    prog: &ExprProgram,
    ctx: &mut ExprContext<'_>,
) -> DFDLResult<Option<DfdlValue>> {
    const EMPTY: Option<DfdlValue> = None;
    let mut stack = [EMPTY; VM_STACK_CAP];
    let mut sp = 0usize;
    let mut pc = 0usize;
    let err_kind = ctx.processing_error_kind();
    let ops = prog.ops.as_ref();

    while let Some(op) = ops.get(pc) {
        pc = pc.saturating_add(1);
        match *op {
            ExprOp::PushConst(idx) => {
                let Some(val) = prog.consts.get(usize::from(idx)) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, val.clone()).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::LoadVar(slot) => {
                if !ctx.variables.is_empty() {
                    return Ok(None);
                }
                let Some(vmap) = ctx.variable_map else {
                    return Ok(None);
                };
                if let Some(val) = try_eval_lazy_var_default_slot(vmap, slot.0 as usize, ctx)? {
                    if push_stack(&mut stack, &mut sp, val).is_none() {
                        return Ok(None);
                    }
                    continue;
                }
                match vmap.get_variable_validated_slot(slot, ctx.is_parsing) {
                    Ok(val) => {
                        if push_stack(&mut stack, &mut sp, val).is_none() {
                            return Ok(None);
                        }
                    }
                    Err(e)
                        if e.code != Some(dfdl_types::error::DFDLErrorCode::UndefinedVariable) =>
                    {
                        return Err(e);
                    }
                    Err(_) => return Ok(None),
                }
            }
            ExprOp::LoadSelf => {
                if ctx.ovc_values.is_some() {
                    return Ok(None);
                }
                let val_opt = ctx
                    .builder
                    .and_then(|b| b.last_child_element())
                    .and_then(|last| {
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
                            if let ElementState::Value(ref v) = last.state {
                                return Some(v.clone());
                            }
                        }
                        None
                    });
                let Some(val) = val_opt else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, val).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::LoadRelPath {
                up,
                name_start,
                step_count,
            } => {
                if ctx.ovc_values.is_some() {
                    return Ok(None);
                }
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                // Self-ref guard: `up == 0` or `../selfName` delegates to `resolve_path` so
                // circular-reference checks and self-value semantics stay 100% identical.
                if up == 0
                    || (up == 1
                        && steps.len() == 1
                        && ctx.current_path.last_step().is_some_and(|s| {
                            s.local_name() == steps.first().map(|n| n.as_ref()).unwrap_or("")
                        }))
                {
                    return Ok(None);
                }
                let elem_opt = if ctx.doc.is_some() {
                    resolve_doc_rel_unique(ctx, up, steps)
                } else if up == 1 && steps.len() == 1 {
                    // Common parse-time sibling lookup (`../field`) directly on the open builder parent,
                    // guarded on strict uniqueness and namespace policy parity.
                    let name = steps.first().map(|s| s.as_ref()).unwrap_or("");
                    ctx.builder.and_then(|b| {
                        if b.count_child_occurrences(name) != 1 {
                            return None;
                        }
                        let elem = b.find_sibling_in_parent(name)?;
                        step_matches_elem(elem, name, ctx.unqualified_path_step_policy)
                            .then_some(elem)
                    })
                } else {
                    None
                };
                let Some(elem) = elem_opt else {
                    return Ok(None);
                };
                // Only take the fast path for plain materialized scalar values; nil/empty/complex
                // or unparse calendar re-tagging delegate back to `resolve_path`.
                let ElementState::Value(ref val) = elem.state else {
                    return Ok(None);
                };
                if !ctx.is_parsing && matches!(val, DfdlValue::String(_)) {
                    return Ok(None);
                }
                if push_stack(&mut stack, &mut sp, val.clone()).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CountRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(count) = count_doc_rel_fast(ctx, up, steps) else {
                    return Ok(None);
                };
                let Ok(cnt_i64) = i64::try_from(count) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Long(cnt_i64)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::ExistsRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(count) = count_doc_rel_fast(ctx, up, steps) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(count > 0)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::EmptyRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(count) = count_doc_rel_fast(ctx, up, steps) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(count == 0)).is_none() {
                    return Ok(None);
                }
            }
            // Length-query ops fall back cleanly to the authoritative `value_length` module
            // so padding, escape schemes, OVC, and suspension rules stay 100% identical.
            ExprOp::ValueLengthRelPath { .. } | ExprOp::ContentLengthRelPath { .. } => {
                return Ok(None);
            }
            ExprOp::LookAhead { offset, bits } => {
                let la_fn = ctx.lookahead_fn.ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdlx:lookAhead requires an active parse bitstream",
                    )
                })?;
                let val = la_fn(usize::from(offset), usize::from(bits))?;
                let dv = if val <= u128::from(u64::MAX) {
                    DfdlValue::UnsignedLong(val as u64)
                } else {
                    DfdlValue::Decimal(format!("{val}"))
                };
                if push_stack(&mut stack, &mut sp, dv).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::OccursIndex => {
                if !ctx.in_array_context && ctx.occurs_index == 0 {
                    return Ok(None);
                }
                let Ok(idx) = i64::try_from(ctx.occurs_index.max(1)) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Long(idx)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::UnaryNeg => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let res = eval_unary(UnaryOp::Negate, val)?;
                if push_stack(&mut stack, &mut sp, res).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::UnaryNot => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let b = eval_xpath_ebv(&val)?;
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(!b)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::Add
            | ExprOp::Sub
            | ExprOp::Mul
            | ExprOp::Div
            | ExprOp::Idiv
            | ExprOp::Mod
            | ExprOp::Eq
            | ExprOp::Ne
            | ExprOp::Lt
            | ExprOp::Le
            | ExprOp::Gt
            | ExprOp::Ge => {
                let (Some(rhs), Some(lhs)) = (
                    pop_stack(&mut stack, &mut sp),
                    pop_stack(&mut stack, &mut sp),
                ) else {
                    return Ok(None);
                };
                let bin_op = match *op {
                    ExprOp::Add => BinaryOp::Add,
                    ExprOp::Sub => BinaryOp::Sub,
                    ExprOp::Mul => BinaryOp::Mul,
                    ExprOp::Div => BinaryOp::Div,
                    ExprOp::Idiv => BinaryOp::IDiv,
                    ExprOp::Mod => BinaryOp::Mod,
                    ExprOp::Eq => BinaryOp::Eq,
                    ExprOp::Ne => BinaryOp::Ne,
                    ExprOp::Lt => BinaryOp::Lt,
                    ExprOp::Le => BinaryOp::Le,
                    ExprOp::Gt => BinaryOp::Gt,
                    ExprOp::Ge => BinaryOp::Ge,
                    _ => return Ok(None),
                };
                let res = eval_binary_with_kind(bin_op, lhs, rhs, err_kind)?;
                if push_stack(&mut stack, &mut sp, res).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToString => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                // Only format string and integer variants inline; float/double/decimal/hex/calendar
                // delegate to the general evaluator for exact XPath lexical formatting.
                let s = match val {
                    DfdlValue::String(s) => s,
                    DfdlValue::Int(v) => format!("{v}"),
                    DfdlValue::Long(v) => format!("{v}"),
                    DfdlValue::Short(v) => format!("{v}"),
                    DfdlValue::Byte(v) => format!("{v}"),
                    DfdlValue::UnsignedInt(v) => format!("{v}"),
                    DfdlValue::UnsignedLong(v) => format!("{v}"),
                    DfdlValue::UnsignedShort(v) => format!("{v}"),
                    DfdlValue::UnsignedByte(v) => format!("{v}"),
                    _ => return Ok(None),
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::String(s)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToInt | ExprOp::CastToLong | ExprOp::CastToUnsignedInt => {
                // Delegate numeric cast edge cases to general evaluator for exact XSD error codes.
                return Ok(None);
            }
            ExprOp::CastToBoolean => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let b = eval_xpath_ebv(&val)?;
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(b)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::JumpIfFalse(target) => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                if !eval_xpath_ebv(&val)? {
                    pc = usize::from(target);
                }
            }
            ExprOp::Jump(target) => {
                pc = usize::from(target);
            }
        }
    }

    if sp == 1 {
        Ok(pop_stack(&mut stack, &mut sp))
    } else {
        Ok(None)
    }
}

/// Checks whether an interned `QName` matches an unprefixed relative step name under `policy`.
#[inline]
fn qname_matches_step(
    qname: &dfdl_types::types::QName,
    step_name: &str,
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    let elem_local = qname
        .local_name
        .split(':')
        .next_back()
        .unwrap_or(&qname.local_name);
    if elem_local != step_name {
        return false;
    }
    match qname.namespace.as_deref() {
        None | Some("") => true,
        Some(_) => matches!(policy, UnqualifiedPathStepPolicy::DefaultNamespace),
    }
}

/// Resolves the anchor `ArenaNodeId` for a relative path `(up)` starting from `(self_id, parent_id)`.
#[inline]
fn resolve_arena_anchor(
    arena: &dfdl_infoset::arena::InfosetArena,
    parent_id: Option<dfdl_infoset::arena::ArenaNodeId>,
    self_id: Option<dfdl_infoset::arena::ArenaNodeId>,
    up: u8,
) -> Option<dfdl_infoset::arena::ArenaNodeId> {
    if up == 0 {
        return self_id;
    }
    let (mut cur, mut remaining) = match self_id {
        Some(sid) => (sid, usize::from(up)),
        None => (parent_id?, usize::from(up).checked_sub(1)?),
    };
    while remaining > 0 {
        let node = arena.node(cur)?;
        if node.parent == dfdl_infoset::arena::ARENA_NONE {
            return None;
        }
        cur = dfdl_infoset::arena::ArenaNodeId(node.parent);
        remaining = remaining.saturating_sub(1);
    }
    Some(cur)
}

/// Resolves a unique non-hidden node along `steps` from `anchor` in `arena`.
fn resolve_arena_rel_unique(
    arena: &dfdl_infoset::arena::InfosetArena,
    anchor: dfdl_infoset::arena::ArenaNodeId,
    steps: &[alloc::boxed::Box<str>],
    policy: UnqualifiedPathStepPolicy,
) -> Option<dfdl_infoset::arena::ArenaNodeId> {
    let mut cur = anchor;
    for step_name in steps {
        let mut found: Option<dfdl_infoset::arena::ArenaNodeId> = None;
        for (cid, child) in arena.children(cur) {
            if child.is_hidden() {
                continue;
            }
            let qname = arena.node_name(child)?;
            if qname_matches_step(qname, step_name.as_ref(), policy) {
                if found.is_some() {
                    return None;
                }
                found = Some(cid);
            }
        }
        cur = found?;
    }
    Some(cur)
}

/// Counts visible non-`Absent` nodes matching `steps` from `anchor` in `arena`.
fn count_arena_rel_fast(
    arena: &dfdl_infoset::arena::InfosetArena,
    anchor: dfdl_infoset::arena::ArenaNodeId,
    steps: &[alloc::boxed::Box<str>],
    policy: UnqualifiedPathStepPolicy,
) -> Option<usize> {
    let (last, prefix) = steps.split_last()?;
    let target_parent = if prefix.is_empty() {
        anchor
    } else {
        resolve_arena_rel_unique(arena, anchor, prefix, policy)?
    };
    let mut count = 0usize;
    for (_, child) in arena.children(target_parent) {
        if child.is_hidden()
            || matches!(child.state, dfdl_infoset::arena::ArenaElementState::Absent)
        {
            continue;
        }
        let qname = arena.node_name(child)?;
        if qname_matches_step(qname, last.as_ref(), policy) {
            count = count.saturating_add(1);
        }
    }
    Some(count)
}

/// Converts a scalar `DfdlValue` to `i64` for inline `xs:int`/`xs:long`/`xs:unsignedInt` casts.
#[inline]
fn val_to_i64_for_cast(val: &DfdlValue) -> Option<i64> {
    match val {
        DfdlValue::Byte(v) => Some(i64::from(*v)),
        DfdlValue::Short(v) => Some(i64::from(*v)),
        DfdlValue::Int(v) => Some(i64::from(*v)),
        DfdlValue::Long(v) => Some(*v),
        DfdlValue::UnsignedByte(v) => Some(i64::from(*v)),
        DfdlValue::UnsignedShort(v) => Some(i64::from(*v)),
        DfdlValue::UnsignedInt(v) => Some(i64::from(*v)),
        DfdlValue::UnsignedLong(v) => i64::try_from(*v).ok(),
        DfdlValue::Boolean(b) => Some(i64::from(*b)),
        _ => None,
    }
}

/// Executes a compiled [`ExprProgram`] directly against an [`InfosetArena`](dfdl_infoset::arena::InfosetArena)
/// with zero heap allocation for the VM stack or relative path navigation.
///
/// # Arguments
/// - `prog`: Compiled expression bytecode program.
/// - `arena`: Live `InfosetArena` holding already-parsed elements.
/// - `parent_id`: Enclosing parent element `ArenaNodeId` (`None` at root).
/// - `self_id`: Current element `ArenaNodeId` when evaluating self-relative expressions such as
///   discriminators (`{ . eq 1 }`), or `None` when evaluating `length`/`occursCount`/`inputValueCalc`
///   expressions prior to pushing the element.
/// - `policy`: Active `dfdl:unqualifiedPathStepPolicy`.
///
/// # Returns
/// - `Ok(Some(value))` when the bytecode completed with exact general-evaluator semantics.
/// - `Ok(None)` for variables, length queries, ambiguous/missing nodes, or cast edge cases.
/// - `Err(err)` for verified runtime arithmetic errors (e.g., division by zero).
pub fn eval_expr_program_on_arena(
    prog: &ExprProgram,
    arena: &dfdl_infoset::arena::InfosetArena,
    parent_id: Option<dfdl_infoset::arena::ArenaNodeId>,
    self_id: Option<dfdl_infoset::arena::ArenaNodeId>,
    policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<Option<DfdlValue>> {
    const EMPTY: Option<DfdlValue> = None;
    let mut stack = [EMPTY; VM_STACK_CAP];
    let mut sp = 0usize;
    let mut pc = 0usize;
    let err_kind = DFDLErrorKind::Parse;
    let ops = prog.ops.as_ref();

    while let Some(op) = ops.get(pc) {
        pc = pc.saturating_add(1);
        match *op {
            ExprOp::PushConst(idx) => {
                let Some(val) = prog.consts.get(usize::from(idx)) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, val.clone()).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::LoadVar(_)
            | ExprOp::ValueLengthRelPath { .. }
            | ExprOp::ContentLengthRelPath { .. }
            | ExprOp::LookAhead { .. }
            | ExprOp::OccursIndex => {
                return Ok(None);
            }
            ExprOp::LoadSelf => {
                let Some(sid) = self_id else {
                    return Ok(None);
                };
                let Some(node) = arena.node(sid) else {
                    return Ok(None);
                };
                let dfdl_infoset::arena::ArenaElementState::Value(ref av) = node.state else {
                    return Ok(None);
                };
                let val = arena.try_to_dfdl_value(av)?;
                if push_stack(&mut stack, &mut sp, val).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::LoadRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(anchor) = resolve_arena_anchor(arena, parent_id, self_id, up) else {
                    return Ok(None);
                };
                let Some(target) = resolve_arena_rel_unique(arena, anchor, steps, policy) else {
                    return Ok(None);
                };
                let Some(node) = arena.node(target) else {
                    return Ok(None);
                };
                let dfdl_infoset::arena::ArenaElementState::Value(ref av) = node.state else {
                    return Ok(None);
                };
                let val = arena.try_to_dfdl_value(av)?;
                if push_stack(&mut stack, &mut sp, val).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CountRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(anchor) = resolve_arena_anchor(arena, parent_id, self_id, up) else {
                    return Ok(None);
                };
                let Some(count) = count_arena_rel_fast(arena, anchor, steps, policy) else {
                    return Ok(None);
                };
                let Ok(cnt_i64) = i64::try_from(count) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Long(cnt_i64)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::ExistsRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(anchor) = resolve_arena_anchor(arena, parent_id, self_id, up) else {
                    return Ok(None);
                };
                let Some(count) = count_arena_rel_fast(arena, anchor, steps, policy) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(count > 0)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::EmptyRelPath {
                up,
                name_start,
                step_count,
            } => {
                let start = usize::from(name_start);
                let end = start.saturating_add(usize::from(step_count));
                let Some(steps) = prog.names.get(start..end) else {
                    return Ok(None);
                };
                let Some(anchor) = resolve_arena_anchor(arena, parent_id, self_id, up) else {
                    return Ok(None);
                };
                let Some(count) = count_arena_rel_fast(arena, anchor, steps, policy) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(count == 0)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::UnaryNeg => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let res = eval_unary(UnaryOp::Negate, val)?;
                if push_stack(&mut stack, &mut sp, res).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::UnaryNot => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let b = eval_xpath_ebv(&val)?;
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(!b)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::Add
            | ExprOp::Sub
            | ExprOp::Mul
            | ExprOp::Div
            | ExprOp::Idiv
            | ExprOp::Mod
            | ExprOp::Eq
            | ExprOp::Ne
            | ExprOp::Lt
            | ExprOp::Le
            | ExprOp::Gt
            | ExprOp::Ge => {
                let (Some(rhs), Some(lhs)) = (
                    pop_stack(&mut stack, &mut sp),
                    pop_stack(&mut stack, &mut sp),
                ) else {
                    return Ok(None);
                };
                let bin_op = match *op {
                    ExprOp::Add => BinaryOp::Add,
                    ExprOp::Sub => BinaryOp::Sub,
                    ExprOp::Mul => BinaryOp::Mul,
                    ExprOp::Div => BinaryOp::Div,
                    ExprOp::Idiv => BinaryOp::IDiv,
                    ExprOp::Mod => BinaryOp::Mod,
                    ExprOp::Eq => BinaryOp::Eq,
                    ExprOp::Ne => BinaryOp::Ne,
                    ExprOp::Lt => BinaryOp::Lt,
                    ExprOp::Le => BinaryOp::Le,
                    ExprOp::Gt => BinaryOp::Gt,
                    ExprOp::Ge => BinaryOp::Ge,
                    _ => return Ok(None),
                };
                let res = eval_binary_with_kind(bin_op, lhs, rhs, err_kind)?;
                if push_stack(&mut stack, &mut sp, res).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToInt => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let Some(n) = val_to_i64_for_cast(&val) else {
                    return Ok(None);
                };
                let v = i32::try_from(n).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Value out of range for xs:int cast",
                    )
                })?;
                if push_stack(&mut stack, &mut sp, DfdlValue::Int(v)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToLong => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let Some(n) = val_to_i64_for_cast(&val) else {
                    return Ok(None);
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::Long(n)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToUnsignedInt => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let Some(n) = val_to_i64_for_cast(&val) else {
                    return Ok(None);
                };
                let v = u32::try_from(n).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Parse Error: Value out of range for xs:unsignedInt cast",
                    )
                })?;
                if push_stack(&mut stack, &mut sp, DfdlValue::UnsignedInt(v)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToString => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let s = match val {
                    DfdlValue::String(s) => s,
                    DfdlValue::Int(v) => format!("{v}"),
                    DfdlValue::Long(v) => format!("{v}"),
                    DfdlValue::Short(v) => format!("{v}"),
                    DfdlValue::Byte(v) => format!("{v}"),
                    DfdlValue::UnsignedInt(v) => format!("{v}"),
                    DfdlValue::UnsignedLong(v) => format!("{v}"),
                    DfdlValue::UnsignedShort(v) => format!("{v}"),
                    DfdlValue::UnsignedByte(v) => format!("{v}"),
                    _ => return Ok(None),
                };
                if push_stack(&mut stack, &mut sp, DfdlValue::String(s)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::CastToBoolean => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                let b = eval_xpath_ebv(&val)?;
                if push_stack(&mut stack, &mut sp, DfdlValue::Boolean(b)).is_none() {
                    return Ok(None);
                }
            }
            ExprOp::JumpIfFalse(target) => {
                let Some(val) = pop_stack(&mut stack, &mut sp) else {
                    return Ok(None);
                };
                if !eval_xpath_ebv(&val)? {
                    pc = usize::from(target);
                }
            }
            ExprOp::Jump(target) => {
                pc = usize::from(target);
            }
        }
    }

    if sp == 1 {
        Ok(pop_stack(&mut stack, &mut sp))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::vec;
    use dfdl_core::expr::path::InfosetPath;
    use dfdl_infoset::tree::InfosetDocument;
    use dfdl_sir::semantic::{
        BoundExprOp, CompiledExprEntry, ExprDependencies, ExprId, ExprOrigin,
    };
    use dfdl_sir::types::NodeId;
    use dfdl_types::types::QName;

    fn sample_doc() -> InfosetDocument {
        let mut root = InfosetElement::complex(QName::local("root"));
        root.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("len"),
                ElementState::Value(DfdlValue::Int(8)),
            )));
        root.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("flag"),
                ElementState::Value(DfdlValue::Int(1)),
            )));
        root.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("item"),
                ElementState::Value(DfdlValue::Int(10)),
            )));
        root.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("item"),
                ElementState::Value(DfdlValue::Int(20)),
            )));
        root.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("cur"),
                ElementState::Value(DfdlValue::Int(0)),
            )));
        InfosetDocument {
            root: Some(root),
            total_nodes: 6,
        }
    }

    fn make_entry(expr: &str, prog: ExprProgram) -> CompiledExprEntry {
        let ast = dfdl_core::expr::parse_expr(expr).unwrap();
        CompiledExprEntry {
            id: ExprId(0),
            owner: NodeId(0),
            origin: ExprOrigin::Length,
            ast: Some(ast),
            bound_op: Some(BoundExprOp::Bytecode(Box::new(prog))),
            deps: ExprDependencies::default(),
            parsed: true,
            ns_env: None,
            source_line: None,
        }
    }

    #[test]
    fn test_vm_differential_parity_with_general_eval() {
        let doc = sample_doc();
        let cur_path = InfosetPath::parse("/root/cur");

        // 1. Arithmetic with relative path: `../len * 2 + 1` -> 17
        let e1 = make_entry(
            "../len * 2 + 1",
            ExprProgram {
                ops: vec![
                    ExprOp::LoadRelPath {
                        up: 1,
                        name_start: 0,
                        step_count: 1,
                    },
                    ExprOp::PushConst(0),
                    ExprOp::Mul,
                    ExprOp::PushConst(1),
                    ExprOp::Add,
                ]
                .into_boxed_slice(),
                consts: vec![DfdlValue::Long(2), DfdlValue::Long(1)].into_boxed_slice(),
                names: vec![Box::from("len")].into_boxed_slice(),
                max_stack: 2,
            },
        );
        let mut ctx_vm = ExprContext::new(Some(&doc), &cur_path, &[]);
        let mut ctx_gen = ExprContext::new(Some(&doc), &cur_path, &[]);
        assert_eq!(
            crate::eval_compiled_expr(&e1, &mut ctx_vm, false).unwrap(),
            crate::eval_compiled_expr(&e1, &mut ctx_gen, true).unwrap()
        );

        // 2. Conditional + `fn:count`: `if (../flag eq 1) then fn:count(../item) else 0` -> 2
        let e2 = make_entry(
            "if (../flag eq 1) then fn:count(../item) else 0",
            ExprProgram {
                ops: vec![
                    ExprOp::LoadRelPath {
                        up: 1,
                        name_start: 0,
                        step_count: 1,
                    },
                    ExprOp::PushConst(0),
                    ExprOp::Eq,
                    ExprOp::JumpIfFalse(6),
                    ExprOp::CountRelPath {
                        up: 1,
                        name_start: 1,
                        step_count: 1,
                    },
                    ExprOp::Jump(7),
                    ExprOp::PushConst(1),
                ]
                .into_boxed_slice(),
                consts: vec![DfdlValue::Long(1), DfdlValue::Long(0)].into_boxed_slice(),
                names: vec![Box::from("flag"), Box::from("item")].into_boxed_slice(),
                max_stack: 2,
            },
        );
        let mut ctx_vm = ExprContext::new(Some(&doc), &cur_path, &[]);
        let mut ctx_gen = ExprContext::new(Some(&doc), &cur_path, &[]);
        assert_eq!(
            crate::eval_compiled_expr(&e2, &mut ctx_vm, false).unwrap(),
            crate::eval_compiled_expr(&e2, &mut ctx_gen, true).unwrap()
        );

        // 3. `fn:exists` / `fn:empty` parity on present array and missing sibling.
        let e3 = make_entry(
            "fn:exists(../item) and fn:empty(../missing)",
            ExprProgram {
                ops: vec![
                    ExprOp::ExistsRelPath {
                        up: 1,
                        name_start: 0,
                        step_count: 1,
                    },
                    ExprOp::JumpIfFalse(4),
                    ExprOp::EmptyRelPath {
                        up: 1,
                        name_start: 1,
                        step_count: 1,
                    },
                    ExprOp::Jump(5),
                    ExprOp::PushConst(0),
                ]
                .into_boxed_slice(),
                consts: vec![DfdlValue::Boolean(false)].into_boxed_slice(),
                names: vec![Box::from("item"), Box::from("missing")].into_boxed_slice(),
                max_stack: 2,
            },
        );
        let mut ctx_vm = ExprContext::new(Some(&doc), &cur_path, &[]);
        let mut ctx_gen = ExprContext::new(Some(&doc), &cur_path, &[]);
        assert_eq!(
            crate::eval_compiled_expr(&e3, &mut ctx_vm, false).unwrap(),
            crate::eval_compiled_expr(&e3, &mut ctx_gen, true).unwrap()
        );

        // 4. Division by zero error kind parity.
        let e4 = make_entry(
            "../len idiv 0",
            ExprProgram {
                ops: vec![
                    ExprOp::LoadRelPath {
                        up: 1,
                        name_start: 0,
                        step_count: 1,
                    },
                    ExprOp::PushConst(0),
                    ExprOp::Idiv,
                ]
                .into_boxed_slice(),
                consts: vec![DfdlValue::Long(0)].into_boxed_slice(),
                names: vec![Box::from("len")].into_boxed_slice(),
                max_stack: 2,
            },
        );
        let mut ctx_vm = ExprContext::new(Some(&doc), &cur_path, &[]);
        let mut ctx_gen = ExprContext::new(Some(&doc), &cur_path, &[]);
        let err_vm = crate::eval_compiled_expr(&e4, &mut ctx_vm, false).unwrap_err();
        let err_gen = crate::eval_compiled_expr(&e4, &mut ctx_gen, true).unwrap_err();
        assert_eq!(err_vm.kind, err_gen.kind);
        assert_eq!(err_vm.code, err_gen.code);
    }

    #[test]
    fn test_eval_expr_program_on_arena_parity() {
        let mut arena = dfdl_infoset::arena::InfosetArena::new();
        let root_id = arena
            .start_element(QName::local("DynMsg"), false, None)
            .unwrap();
        let len_id = arena
            .push_simple_value(
                QName::local("len"),
                &DfdlValue::UnsignedByte(4),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_value(
                QName::local("cnt"),
                &DfdlValue::UnsignedByte(3),
                false,
                None,
            )
            .unwrap();
        arena
            .push_simple_value(QName::local("item"), &DfdlValue::Int(10), false, None)
            .unwrap();
        arena
            .push_simple_value(QName::local("item"), &DfdlValue::Int(20), false, None)
            .unwrap();
        arena.end_element(&QName::local("DynMsg")).unwrap();

        // `xs:int(../cnt) * 2` -> 6 (with `self_id = None`, `parent_id = Some(root_id)`).
        let p_ivc = ExprProgram {
            ops: vec![
                ExprOp::LoadRelPath {
                    up: 1,
                    name_start: 0,
                    step_count: 1,
                },
                ExprOp::CastToInt,
                ExprOp::PushConst(0),
                ExprOp::Mul,
            ]
            .into_boxed_slice(),
            consts: vec![DfdlValue::Long(2)].into_boxed_slice(),
            names: vec![Box::from("cnt")].into_boxed_slice(),
            max_stack: 2,
        };
        assert_eq!(
            eval_expr_program_on_arena(
                &p_ivc,
                &arena,
                Some(root_id),
                None,
                UnqualifiedPathStepPolicy::NoNamespace,
            )
            .unwrap(),
            Some(DfdlValue::Long(6))
        );

        // `. eq 4` on `len_id` -> true.
        let p_disc = ExprProgram {
            ops: vec![ExprOp::LoadSelf, ExprOp::PushConst(0), ExprOp::Eq].into_boxed_slice(),
            consts: vec![DfdlValue::Long(4)].into_boxed_slice(),
            names: vec![].into_boxed_slice(),
            max_stack: 2,
        };
        assert_eq!(
            eval_expr_program_on_arena(
                &p_disc,
                &arena,
                Some(root_id),
                Some(len_id),
                UnqualifiedPathStepPolicy::NoNamespace,
            )
            .unwrap(),
            Some(DfdlValue::Boolean(true))
        );

        // `if (../len eq 4) then fn:count(../item) else 0` -> 2.
        let p_cond = ExprProgram {
            ops: vec![
                ExprOp::LoadRelPath {
                    up: 1,
                    name_start: 0,
                    step_count: 1,
                },
                ExprOp::PushConst(0),
                ExprOp::Eq,
                ExprOp::JumpIfFalse(6),
                ExprOp::CountRelPath {
                    up: 1,
                    name_start: 1,
                    step_count: 1,
                },
                ExprOp::Jump(7),
                ExprOp::PushConst(1),
            ]
            .into_boxed_slice(),
            consts: vec![DfdlValue::Long(4), DfdlValue::Long(0)].into_boxed_slice(),
            names: vec![Box::from("len"), Box::from("item")].into_boxed_slice(),
            max_stack: 2,
        };
        assert_eq!(
            eval_expr_program_on_arena(
                &p_cond,
                &arena,
                Some(root_id),
                None,
                UnqualifiedPathStepPolicy::NoNamespace,
            )
            .unwrap(),
            Some(DfdlValue::Long(2))
        );
    }
}
