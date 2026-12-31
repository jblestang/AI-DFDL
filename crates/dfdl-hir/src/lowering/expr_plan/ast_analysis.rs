//! Expression AST dependency walking, static type inference, and subtree OVC/write collection.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dfdl_core::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use dfdl_core::expr::variables::VariableMap;
use dfdl_infoset::DfdlValue;
use dfdl_sir::semantic::expr_plan::unwrap_trace_ast;
use dfdl_sir::semantic::{
    DeferredExprError, DependencyDirection, ExprDependencies, ExprOrigin, PathDependencyKind,
    Requirement, ResolvedPathRef, StaticExprType, TermExprPlan, VarSlot,
};
use dfdl_sir::types::{DfdlProp, NodeId, TestKind};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH;
use dfdl_types::UnqualifiedPathStepPolicy;

use crate::ir::path_match::find_term;
use crate::ir::{CompiledTerm, CompiledType, TermKind};

use super::dfs::*;
use super::util::push_unique;

/// Computes bottom-up sets of descendant OVC nodes and written [`VarSlot`]s for every term.
///
/// Populates `ovc_sets[slot]` with all `NodeId`s in `term_id`'s subtree (including `term_id`
/// itself) that declare `dfdl:outputValueCalc`, and `write_sets[slot]` with all `VarSlot`s
/// written via `dfdl:setVariable` or `dfdl:newVariableInstance` in the subtree.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Current term `NodeId`.
/// - `depth`: Current recursion depth (`0`-based), checked against `MAX_COMPILE_GRAPH_DEPTH`.
/// - `expr_plans`: Pass-1 `TermExprPlan` slice supplying resolved `set_var_slots`/`nvi_var_slots`.
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `computed`: Memoization mask marking finalized slots.
/// - `ovc_sets`: Output slice of OVC node lists indexed by `NodeId.0`.
/// - `write_sets`: Output slice of written `VarSlot` lists indexed by `NodeId.0`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` when `depth > MAX_COMPILE_GRAPH_DEPTH`.
/// Mutable memoization state for [`collect_subtree_ovc_and_writes`].
pub(super) struct SubtreeSetsState<'a> {
    pub(super) terms: &'a [CompiledTerm],
    pub(super) expr_plans: &'a [TermExprPlan],
    pub(super) visiting: Vec<bool>,
    pub(super) computed: Vec<bool>,
    pub(super) ovc_sets: &'a mut [Vec<NodeId>],
    pub(super) write_sets: &'a mut [Vec<VarSlot>],
}

pub(super) fn collect_subtree_ovc_and_writes(
    state: &mut SubtreeSetsState<'_>,
    term_id: NodeId,
    depth: usize,
) -> DFDLResult<()> {
    // Enforce schema graph depth cap to avoid stack overflow on cyclic/deep schemas.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::limit_static(dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during subtree OVC collection",
        ));
    }
    let slot = term_id.0 as usize;
    // Skip nodes already memoized or currently active on the recursion stack.
    if state.computed.get(slot).copied().unwrap_or(false)
        || state.visiting.get(slot).copied().unwrap_or(true)
    {
        return Ok(());
    }
    // Missing terms have empty OVC and write sets.
    let Some(term) = find_term(state.terms, term_id) else {
        return Ok(());
    };
    if let Some(v) = state.visiting.get_mut(slot) {
        *v = true;
    }

    // Seed local sets with this term's own OVC property and local variable writes.
    let mut local_ovc = Vec::new();
    if term.properties.output_value_calc_prop.is_some() {
        local_ovc.push(term_id);
    }
    let mut local_writes = Vec::new();
    if let Some(ep) = state.expr_plans.get(slot) {
        // Combine `setVariable` and `newVariableInstance` slots into the local write set.
        for s in ep
            .set_var_slots
            .iter()
            .chain(ep.nvi_var_slots.iter())
            .flatten()
        {
            push_unique(&mut local_writes, *s);
        }
    }

    // Collect direct structural children depending on term kind.
    let children: Vec<NodeId> = match &term.kind {
        // Complex elements recurse into their complex type group; simple elements have no child terms.
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => alloc::vec![cid],
            CompiledType::Simple(_) => Vec::new(),
        },
        // Sequences recurse into all member terms.
        TermKind::Sequence(seq) => seq.members.clone(),
        // Choices recurse into all branch alternatives.
        TermKind::Choice(ch) => ch.branches.clone(),
        // Group references recurse into the target model group.
        TermKind::GroupRef(gid) => alloc::vec![*gid],
    };
    let next_depth = depth.saturating_add(1);
    for child_id in children {
        collect_subtree_ovc_and_writes(state, child_id, next_depth)?;
        // Merge each child's deduplicated OVC and variable-write sets into the parent.
        let cslot = child_id.0 as usize;
        if let Some(c_ovc) = state.ovc_sets.get(cslot) {
            for &id in c_ovc {
                push_unique(&mut local_ovc, id);
            }
        }
        if let Some(c_writes) = state.write_sets.get(cslot) {
            for &s in c_writes {
                push_unique(&mut local_writes, s);
            }
        }
    }

    // Clear active cycle guard, mark memoized, and commit accumulated subtree sets.
    if let Some(v) = state.visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = state.computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = state.ovc_sets.get_mut(slot) {
        *dst = local_ovc;
    }
    if let Some(dst) = state.write_sets.get_mut(slot) {
        *dst = local_writes;
    }
    Ok(())
}

/// Builds a map from each [`VarSlot`] to the terms declaring `setVariable`/`newVariableInstance` on it.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `expr_plans`: Pass-1 `TermExprPlan` slice containing `set_var_slots` and `nvi_var_slots`.
/// - `vmap`: Schema `VariableMap` defining the number of allocated variable slots.
///
/// # Returns
///
/// Vector indexed by `VarSlot.0` containing deduplicated writer `NodeId`s for each variable.
pub(super) fn collect_var_writers(
    terms: &[CompiledTerm],
    expr_plans: &[TermExprPlan],
    vmap: &VariableMap,
) -> Vec<Vec<NodeId>> {
    // Allocate one writer list per defined variable slot in `VariableMap`.
    let mut writers = vec![Vec::new(); vmap.variables.len()];
    for term in terms {
        if let Some(ep) = expr_plans.get(term.id.0 as usize) {
            // Register both `dfdl:setVariable` and `dfdl:newVariableInstance` as variable writers.
            for s in ep
                .set_var_slots
                .iter()
                .chain(ep.nvi_var_slots.iter())
                .flatten()
            {
                if let Some(dst) = writers.get_mut(s.0 as usize) {
                    push_unique(dst, term.id);
                }
            }
        }
    }
    writers
}

/// Evaluates whether reading `slot` from `reader_id` may observe an uninitialized/downstream write,
/// a suspending writer, or multi-context ordering ambiguity.
///
/// Checks every writer term targeting that `VarSlot`:
/// - Context overflow on reader or writer degrades to `Requirement::Unknown`.
/// - If the writer itself may suspend (`suspension_reqs[w_slot].is_needed()`), the read inherits it.
/// - If the writer resides inside a repeating scope (`is_repeating[w_slot]`) or its
///   `max_exit_order >= reader_min_enter`, a later/concurrent write can occur, forcing `Required`.
/// - If `classify_direction(dfs, reader_id, writer_id)` is `Unknown`, degrades to `Unknown`.
///
/// # Arguments
///
/// - `dfs`: Precomputed multi-context DFS info.
/// - `reader_id`: Term whose expression reads the variable.
/// - `writers`: Slice of `NodeId`s that write to that `VarSlot`.
/// - `suspension_reqs`: Current Pass-4 3-state suspension requirements indexed by `NodeId.0`.
///
/// # Returns
///
/// Conservative `Requirement` for suspending on this variable read.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
pub(super) fn var_read_suspension_req(
    dfs: &StaticDfsInfo,
    reader_id: NodeId,
    writers: &[NodeId],
    suspension_reqs: &[Requirement],
) -> Requirement {
    let r_slot = reader_id.0 as usize;
    // Context overflow on the reader prevents proving ordering relative to any writer.
    if dfs.context_overflow.get(r_slot).copied().unwrap_or(false) {
        return Requirement::Unknown;
    }
    // Earliest DFS entry tick of the reader across all contexts (`usize::MAX` if unvisited).
    let reader_min_enter = dfs
        .min_enter_order
        .get(r_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let mut req = Requirement::NotRequired;
    for &writer_id in writers {
        let w_slot = writer_id.0 as usize;
        // Context overflow on a writer degrades conservatively to `Unknown`.
        if dfs.context_overflow.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Unknown);
            continue;
        }
        // Inherit suspension uncertainty/requirement from any writer expression itself.
        let w_susp = suspension_reqs
            .get(w_slot)
            .copied()
            .unwrap_or(Requirement::Unknown);
        if w_susp.is_needed() {
            req = req.join(w_susp);
        }
        // A writer inside an array/repeating scope may overwrite the variable across iterations.
        if dfs.is_repeating.get(w_slot).copied().unwrap_or(false) {
            req = req.join(Requirement::Required);
            continue;
        }
        // Writer completes at or after reader's earliest entry tick -> not strictly preceding.
        let w_max_exit = dfs
            .max_exit_order
            .get(w_slot)
            .copied()
            .unwrap_or(usize::MAX);
        if w_max_exit >= reader_min_enter {
            req = req.join(Requirement::Required);
            continue;
        }
        // Unordered sequence or overlapping multi-context intervals cannot prove writer precedes reader.
        if matches!(
            classify_direction(dfs, reader_id, writer_id),
            DependencyDirection::Unknown
        ) {
            req = req.join(Requirement::Unknown);
        }
    }
    req
}

/// Inspects an AST, resolving path references, variable slots, predicates, and static types.
///
/// Walks the entire `ExprAst` recursively via `walk_expr_ast` (starting in `ValueRead`
/// context) and infers the overall expression's coarse [`StaticExprType`] via
/// `infer_ast_static_type`.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST to analyze.
/// - `root_element_id`: Schema root element `NodeId` for absolute paths and `tns` fallback.
/// - `terms`: Compiled HIR term arena.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Schema term declaring the expression.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings at the binding site.
/// - `vmap`: Schema `VariableMap` for `$var` slot resolution.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets (`Pass 2`).
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
///
/// # Returns
///
/// Populated [`ExprDependencies`] summary for the expression.
/// Shared immutable context for expression dependency walking and static type inference.
pub(super) struct ExprAnalysisCtx<'a> {
    pub(super) root_element_id: NodeId,
    pub(super) terms: &'a [CompiledTerm],
    pub(super) dfs: &'a StaticDfsInfo,
    pub(super) term: &'a CompiledTerm,
    pub(super) ns_env: &'a [(String, String)],
    pub(super) vmap: &'a VariableMap,
    pub(super) ovc_sets: &'a [Vec<NodeId>],
    pub(super) policy: UnqualifiedPathStepPolicy,
}

pub(super) fn analyze_expr_ast(ast: &ExprAst, ctx: &ExprAnalysisCtx<'_>) -> ExprDependencies {
    let mut deps = ExprDependencies::default();
    // Root expression starts in `ValueRead` context; specialized calls override arg 0.
    walk_expr_ast(ast, PathDependencyKind::ValueRead, ctx, &mut deps);
    // Compute coarse static return type independently after dependency collection.
    deps.static_type = infer_ast_static_type(ast, ctx);
    deps
}

/// Recursively walks `ast` to populate path references, `$var` reads, function-call flags, and
/// conservative dependency markers on `deps`.
///
/// Propagates `path_kind` through transparent wrappers (`dfdlx:trace`, unary operators, and
/// `if-then-else` branches) while classifying first arguments of `dfdl:contentLength`,
/// `dfdl:valueLength`, `fn:count`, `fn:exists`, and `fn:empty` with their specialized
/// [`PathDependencyKind`].
///
/// # Arguments
///
/// - `ast`: Current sub-expression AST node.
/// - `path_kind`: Expected semantic role for any direct `ExprAst::Path` encountered here.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Owning schema term.
/// - `ns_env`: Active lexical namespace bindings.
/// - `vmap`: Schema `VariableMap`.
/// - `ovc_sets`: Precomputed per-term descendant OVC node sets.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
/// - `deps`: Mutable `ExprDependencies` accumulator.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Functions)
fn walk_expr_ast(
    ast: &ExprAst,
    path_kind: PathDependencyKind,
    ctx: &ExprAnalysisCtx<'_>,
    deps: &mut ExprDependencies,
) {
    let ExprAnalysisCtx {
        root_element_id,
        terms,
        dfs,
        term,
        ns_env,
        vmap,
        ovc_sets,
        policy,
    } = *ctx;
    match ast {
        // Constants introduce no path, variable, or length dependencies.
        ExprAst::Literal(_) => {}
        // Variable reads resolve to O(1) `VarSlot` handles or mark `has_unresolved_var_read`.
        ExprAst::Variable(qname) => {
            if let Some(slot) = resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname) {
                push_unique(&mut deps.var_reads, slot);
            } else if !(qname.prefix.as_deref() == Some("dfdl")
                && matches!(
                    qname.local_name.as_str(),
                    "encoding" | "byteOrder" | "binaryFloatRep" | "outputNewLine"
                ))
            {
                // Built-in `$dfdl:*` runtime format variables are valid without a `VariableMap` slot;
                // any other unresolved variable degrades suspension analysis conservatively.
                deps.has_unresolved_var_read = true;
            }
        }
        // Path expressions inspect nested predicates, resolve target nodes, and classify direction.
        ExprAst::Path(path) => {
            // Exhaustively inspect every step predicate AST (or parse fallback) so nested
            // `dfdl:contentLength`/`dfdl:valueLength` calls and `$var` reads are never missed.
            for step in path.steps() {
                if let Some(ref pred_ast) = step.predicate_ast {
                    // Predicates execute in `ValueRead` context relative to the step node.
                    walk_expr_ast(pred_ast, PathDependencyKind::ValueRead, ctx, deps);
                } else if let Some(ref pred_str) = step.predicate_expr {
                    // Lazily parse raw predicate strings when no pre-parsed AST was attached.
                    if let Ok(parsed) = dfdl_core::expr::parse_expr(pred_str) {
                        walk_expr_ast(&parsed, PathDependencyKind::ValueRead, ctx, deps);
                    } else {
                        // Unparseable predicate string prevents complete static dependency extraction.
                        deps.has_unparsed_subexpr = true;
                        deps.has_unknown_path_dep = true;
                    }
                }
            }

            // Resolve candidate schema element `NodeId`s for the full path.
            let (target_nodes, has_predicate, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if !ok || has_predicate {
                deps.has_unknown_path_dep = true;
            }
            // Classify each candidate target and aggregate into a single path direction.
            let mut combined_dir: Option<DependencyDirection> = None;
            for &tid in &target_nodes {
                let d = classify_direction(dfs, term.id, tid);
                // Any forward, enclosing, or unknown target prevents proving backward-only execution.
                let is_fwd_or_unk = matches!(
                    d,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                );
                if is_fwd_or_unk {
                    deps.has_forward_path_dep = true;
                }
                // Check Pass-2 precomputed OVC closure to see if `tid` or any descendant computes OVC.
                let tgt_has_ovc = ovc_sets.get(tid.0 as usize).is_some_and(|s| !s.is_empty());
                // Reading the value of a forward/enclosing/unknown node that contains OVC requires suspension.
                if is_fwd_or_unk
                    && tgt_has_ovc
                    && matches!(path_kind, PathDependencyKind::ValueRead)
                {
                    deps.has_forward_ovc_dep = true;
                }
                // Collapse multiple candidate directions only when every target agrees; otherwise `Unknown`.
                combined_dir = Some(match combined_dir {
                    None => d,
                    Some(prev) if prev == d => prev,
                    Some(_) => DependencyDirection::Unknown,
                });
            }
            // Empty `target_nodes` falls back to `DependencyDirection::Unknown`.
            let direction = combined_dir.unwrap_or(DependencyDirection::Unknown);
            if !ok || matches!(direction, DependencyDirection::Unknown) {
                deps.has_unknown_path_dep = true;
            }
            if !ok {
                // Failed static resolution cannot rule out a downstream dependency.
                deps.has_forward_path_dep = true;
            }
            // Record the resolved path entry with its unified static target type.
            let target_type = infer_targets_static_type(terms, &target_nodes);
            deps.path_refs.push(ResolvedPathRef {
                target_nodes,
                target_type,
                kind: path_kind,
                direction,
                has_predicate,
            });
        }
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            // Condition always evaluates a value; branches inherit the caller's `path_kind`.
            walk_expr_ast(cond, PathDependencyKind::ValueRead, ctx, deps);
            // Walk `then` branch preserving outer `path_kind`.
            walk_expr_ast(then_expr, path_kind, ctx, deps);
            // Walk `else` branch preserving outer `path_kind`.
            walk_expr_ast(else_expr, path_kind, ctx, deps);
        }
        // Unary operators preserve the caller's `path_kind` across their inner operand.
        ExprAst::Unary { expr, .. } => {
            walk_expr_ast(expr, path_kind, ctx, deps);
        }
        // Binary arithmetic/comparison/logical operators always read operand logical values.
        ExprAst::Binary { left, right, .. } => {
            // Walk left-hand operand in `ValueRead` context.
            walk_expr_ast(left, PathDependencyKind::ValueRead, ctx, deps);
            // Walk right-hand operand in `ValueRead` context.
            walk_expr_ast(right, PathDependencyKind::ValueRead, ctx, deps);
        }
        // Function calls classify specialized DFDL/XPath first-argument path roles.
        ExprAst::FnCall { name, args } => {
            let local = name.local_name.as_str();
            // Transparent `dfdlx:trace(expr, msg)` forwards the outer `path_kind` to argument 0.
            if local == "trace" && name.prefix.as_deref() != Some("fn") {
                if let Some(first) = args.first() {
                    walk_expr_ast(first, path_kind, ctx, deps);
                }
                // Diagnostic label/extra arguments are ordinary value reads.
                for rest in args.iter().skip(1) {
                    walk_expr_ast(rest, PathDependencyKind::ValueRead, ctx, deps);
                }
                return;
            }
            // `dfdl:property(name)` reads dynamic property bindings at runtime, preventing static proof.
            if local == "property" {
                deps.uses_dynamic_property_fn = true;
                deps.has_unknown_path_dep = true;
            }
            // Assign specialized dependency kinds to argument 0 of length/multiplicity functions.
            let first_kind = match local {
                // `dfdl:contentLength(node, units)` measures full content region length.
                "contentLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ContentLength
                }
                // `dfdl:valueLength(node, units)` measures value region length excluding framing.
                "valueLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ValueLength
                }
                // Structural presence/multiplicity functions do not trigger OVC value suspensions.
                "count" | "exists" | "empty" => PathDependencyKind::CountOrExists,
                // All other functions treat their arguments as ordinary logical value reads.
                _ => PathDependencyKind::ValueRead,
            };
            // Malformed 0-arg `contentLength()`/`valueLength()` cannot identify a target statically.
            if matches!(local, "contentLength" | "valueLength") && args.is_empty() {
                deps.has_unknown_path_dep = true;
            }
            for (idx, arg) in args.iter().enumerate() {
                // Only argument 0 carries the special length/count role; unit/extra args are value reads.
                let k = if idx == 0 {
                    first_kind
                } else {
                    PathDependencyKind::ValueRead
                };
                walk_expr_ast(arg, k, ctx, deps);
            }
        }
    }
}

/// Infers a coarse [`StaticExprType`] for `ast`.
///
/// Unwraps transparent `dfdlx:trace` wrappers, maps literals and typed variables/paths, applies
/// XPath numeric promotion rules across binary operators (`div` promotes to `Double`/`Float`/
/// `Decimal`; `+`/`-`/`*` promote `Double` and `(Decimal, Integer)` pairs), classifies known
/// XPath/DFDL built-in function return types, and requires both `if-then-else` branches to agree.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST node.
/// - `terms`: Compiled HIR term arena.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `term`: Owning schema term.
/// - `ns_env`: Active lexical namespace bindings.
/// - `vmap`: Schema `VariableMap`.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy`.
///
/// # Returns
///
/// Statically inferred `StaticExprType`, or `StaticExprType::Unknown` when ambiguous.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Expression Type System)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Operator and Function Signatures)
fn infer_ast_static_type(ast: &ExprAst, ctx: &ExprAnalysisCtx<'_>) -> StaticExprType {
    let ExprAnalysisCtx {
        root_element_id,
        terms,
        dfs,
        term,
        ns_env,
        vmap,
        policy,
        ..
    } = *ctx;
    match unwrap_trace_ast(ast) {
        // Direct literal values map 1:1 to their XSD / DFDL static expression type.
        ExprAst::Literal(val) => match val {
            // Scalar boolean and character string literals.
            DfdlValue::Boolean(_) => StaticExprType::Boolean,
            DfdlValue::String(_) => StaticExprType::String,
            // Arbitrary-precision decimal and IEEE-754 floating-point literals.
            DfdlValue::Decimal(_) => StaticExprType::Decimal,
            DfdlValue::Float(_) => StaticExprType::Float,
            DfdlValue::Double(_) => StaticExprType::Double,
            // Raw binary hex literal.
            DfdlValue::HexBinary(_) => StaticExprType::HexBinary,
            // Calendar literal types.
            DfdlValue::Date(_) => StaticExprType::Date,
            DfdlValue::Time(_) => StaticExprType::Time,
            DfdlValue::DateTime(_) => StaticExprType::DateTime,
            // All signed and unsigned fixed-width integral literals share `StaticExprType::Integer`.
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_) => StaticExprType::Integer,
        },
        // Variable references inherit their declared `VariableMap` simple type.
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, vmap, qname)
                .and_then(|s| vmap.get_var_by_slot(s))
                .map_or(StaticExprType::Unknown, |v| {
                    StaticExprType::from_simple_type(v.var_type)
                })
        }
        // Path expressions narrow only when all candidate target elements agree on one type.
        ExprAst::Path(path) => {
            let (targets, _, ok) =
                resolve_static_path(terms, root_element_id, dfs, term, ns_env, policy, path);
            if ok {
                infer_targets_static_type(terms, &targets)
            } else {
                // Unresolved or overflowed path widens conservatively to `Unknown`.
                StaticExprType::Unknown
            }
        }
        // `xs:boolean`, `fn:not`, `fn:exists`, `fn:empty`, string predicates, and DFDL checks.
        ExprAst::Unary { op, expr } => match op {
            UnaryOp::Not => StaticExprType::Boolean,
            UnaryOp::Plus | UnaryOp::Negate => {
                // Numeric unary `+`/`-` preserves the inner operand's static numeric type.
                infer_ast_static_type(expr, ctx)
            }
        },
        ExprAst::Binary { op, left, right } => match op {
            // Relational and logical operators always yield `xs:boolean`.
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::And
            | BinaryOp::Or => StaticExprType::Boolean,
            // XPath integer division (`idiv`) and modulo (`mod`) always produce an integer.
            BinaryOp::IDiv | BinaryOp::Mod => StaticExprType::Integer,
            // Floating/decimal division (`div`).
            BinaryOp::Div => {
                // Infer both operands to check for IEEE `Double` or `Float` contagion.
                let lt = infer_ast_static_type(left, ctx);
                let rt = infer_ast_static_type(right, ctx);
                // XPath `div` promotes integer/decimal operands to `xs:decimal` unless float/double.
                match (lt, rt) {
                    // `xs:double` dominates `xs:float`, `xs:decimal`, and `xs:integer`.
                    (StaticExprType::Double, _) | (_, StaticExprType::Double) => {
                        StaticExprType::Double
                    }
                    // `xs:float` dominates `xs:decimal` and `xs:integer` when no `Double` is present.
                    (StaticExprType::Float, _) | (_, StaticExprType::Float) => {
                        StaticExprType::Float
                    }
                    // Exact `xs:decimal` division for decimal/integer/unknown operands.
                    _ => StaticExprType::Decimal,
                }
            }
            // Binary `+`, `-`, `*` follow XPath numeric type promotion (`Integer < Decimal`, `Double` top).
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                // Infer left and right operand static types before applying XPath numeric promotion.
                let lt = infer_ast_static_type(left, ctx);
                let rt = infer_ast_static_type(right, ctx);
                // Identical operand types preserve their exact numeric/duration type.
                if lt == rt {
                    lt
                // `xs:double` dominates mixed numeric pairs.
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Double, _) | (_, StaticExprType::Double)
                ) {
                    StaticExprType::Double
                // `xs:decimal` + `xs:integer` promotes to `xs:decimal`.
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Decimal, StaticExprType::Integer)
                        | (StaticExprType::Integer, StaticExprType::Decimal)
                ) {
                    StaticExprType::Decimal
                } else {
                    StaticExprType::Unknown
                }
            }
        },
        // Built-in XPath 2.0, XSD constructor, and DFDL/DFDLX function return types.
        ExprAst::FnCall { name, args } => match name.local_name.as_str() {
            // Boolean-returning predicates, checks, and bit tests.
            "boolean" | "not" | "true" | "false" | "exists" | "empty" | "contains"
            | "starts-with" | "ends-with" | "nilled" | "checkConstraints" | "testBit" => {
                StaticExprType::Boolean
            }
            // Integral counts, lengths, positions, constructors, and date components.
            "count" | "string-length" | "contentLength" | "valueLength" | "occursIndex" | "int"
            | "integer" | "long" | "short" | "byte" | "unsignedInt" | "unsignedLong"
            | "unsignedShort" | "unsignedByte" | "nonNegativeInteger" | "year-from-date"
            | "month-from-date" | "day-from-date" => StaticExprType::Integer,
            // Exact decimal constructor (`xs:decimal(...)`).
            "decimal" => StaticExprType::Decimal,
            // Single-precision IEEE float constructor (`xs:float(...)`).
            "float" => StaticExprType::Float,
            // Double-precision IEEE float constructor (`xs:double(...)`).
            "double" => StaticExprType::Double,
            // Raw byte-sequence constructor (`xs:hexBinary(...)`).
            "hexBinary" => StaticExprType::HexBinary,
            // Calendar value constructors (`xs:date`, `xs:time`, `xs:dateTime`).
            "date" => StaticExprType::Date,
            "time" => StaticExprType::Time,
            "dateTime" => StaticExprType::DateTime,
            // String manipulation, QName inspection, and `dfdl:property`.
            "concat" | "string" | "substring" | "substring-before" | "substring-after"
            | "upper-case" | "lower-case" | "local-name" | "namespace-uri" | "property" => {
                StaticExprType::String
            }
            _ => {
                // `fn:exactly-one(arg)` preserves the static type of its singleton argument.
                if name.local_name == "exactly-one" {
                    args.first()
                        .map_or(StaticExprType::Unknown, |a| infer_ast_static_type(a, ctx))
                } else {
                    // User-unrecognized or polymorphic function calls widen to `Unknown`.
                    StaticExprType::Unknown
                }
            }
        },
        // Conditional expression narrows only when both branches infer identical static types.
        ExprAst::IfThenElse {
            then_expr,
            else_expr,
            ..
        } => {
            // Infer static type of the `then` branch.
            let tt = infer_ast_static_type(then_expr, ctx);
            // Infer static type of the `else` branch.
            let et = infer_ast_static_type(else_expr, ctx);
            // Only narrow when both conditional branches agree on the exact same static type.
            if tt == et {
                tt
            } else {
                StaticExprType::Unknown
            }
        }
    }
}

/// Lowered expression entry specification pairing an origin with either a parsed AST or a
/// deferred lowering-time [`DeferredExprError`] (`SIR-01`).
pub(super) struct LoweredExprSpec {
    pub(super) origin: ExprOrigin,
    pub(super) ast: Option<ExprAst>,
    pub(super) parsed: bool,
    pub(super) deferred_error: Option<DeferredExprError>,
}

/// Compiles a braced `{ expr }` property string into `(ast, parsed, deferred_error)`.
///
/// Returns `None` when `raw` is a plain literal (no `{ ... }` expression syntax).
pub(super) fn compile_braced_expr_spec(
    raw: &str,
    err_prefix: Option<&str>,
) -> Option<(Option<ExprAst>, bool, Option<DeferredExprError>)> {
    match dfdl_core::expr::PropertySyntax::parse(raw) {
        dfdl_core::expr::PropertySyntax::Expression(body) => {
            match dfdl_core::expr::parse_expr(body) {
                Ok(ast) => Some((Some(ast), true, None)),
                Err(e) => {
                    let deferred = if e.kind == dfdl_types::error::DFDLErrorKind::SchemaDefinition
                        || err_prefix.is_none()
                    {
                        DeferredExprError::from_dfdl_error(
                            &e,
                            dfdl_types::SdeKind::ExpressionSyntax,
                        )
                    } else {
                        DeferredExprError::new(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            alloc::format!(
                                "Schema Definition Error: {} '{}': {}",
                                err_prefix.unwrap_or("Invalid expression"),
                                raw,
                                e
                            ),
                        )
                    };
                    Some((None, false, Some(deferred)))
                }
            }
        }
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
            let err = dfdl_core::expr::PropertySyntax::unterminated_error(u);
            Some((
                None,
                false,
                Some(DeferredExprError::from_dfdl_error(
                    &err,
                    dfdl_types::SdeKind::ExpressionSyntax,
                )),
            ))
        }
        dfdl_core::expr::PropertySyntax::Literal(_) => None,
    }
}

/// Parses an OVC or IVC `DfdlProp<String>` into `(ast, deferred_error)` (`SIR-01`).
///
/// Preserves exact DFDL syntax error diagnostics so runtime engines never call `parse_expr()`.
pub(super) fn parse_calc_expr_spec(
    prop: &DfdlProp<String>,
    err_prefix: &str,
) -> (Option<ExprAst>, Option<DeferredExprError>) {
    match prop {
        DfdlProp::Expression(expr) => (Some(expr.ast.clone()), None),
        DfdlProp::Constant(raw) => {
            let trimmed = raw.trim();
            match dfdl_core::expr::PropertySyntax::parse(trimmed) {
                dfdl_core::expr::PropertySyntax::Expression(inner) => {
                    match dfdl_core::expr::parse_expr(inner) {
                        Ok(ast) => (Some(ast), None),
                        Err(e) => {
                            let deferred =
                                if e.kind == dfdl_types::error::DFDLErrorKind::SchemaDefinition {
                                    DeferredExprError::from_dfdl_error(
                                        &e,
                                        dfdl_types::SdeKind::ExpressionSyntax,
                                    )
                                } else {
                                    DeferredExprError::new(
                                        dfdl_types::SdeKind::ExpressionSyntax,
                                        alloc::format!(
                                            "Schema Definition Error: {} '{}': {}",
                                            err_prefix,
                                            trimmed,
                                            e
                                        ),
                                    )
                                };
                            (None, Some(deferred))
                        }
                    }
                }
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    let err = dfdl_core::expr::PropertySyntax::unterminated_error(u);
                    (
                        None,
                        Some(DeferredExprError::from_dfdl_error(
                            &err,
                            dfdl_types::SdeKind::ExpressionSyntax,
                        )),
                    )
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => {
                    match dfdl_core::expr::parse_expr(lit.trim()) {
                        Ok(ast) => (Some(ast), None),
                        Err(e) => {
                            let deferred = if e.kind
                                == dfdl_types::error::DFDLErrorKind::SchemaDefinition
                            {
                                DeferredExprError::from_dfdl_error(
                                    &e,
                                    dfdl_types::SdeKind::ExpressionSyntax,
                                )
                            } else {
                                DeferredExprError::new(
                                        dfdl_types::SdeKind::ExpressionSyntax,
                                        alloc::format!(
                                            "Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}",
                                            trimmed,
                                            e
                                        ),
                                    )
                            };
                            (None, Some(deferred))
                        }
                    }
                }
            }
        }
    }
}

/// Unified, complete collector for every expression-bearing property and statement on `term`
/// (excluding OVC and `setVariable` which have dedicated structured fields on [`TermExprPlan`]).
///
/// Guarantees that every expression-capable property/statement produces either a compiled AST
/// or an explicit [`DeferredExprError`] so engines never call `parse_expr()` at runtime (`SIR-01`).
pub(super) fn collect_term_dynamic_and_statement_exprs(
    term: &CompiledTerm,
) -> Vec<LoweredExprSpec> {
    let props = &term.properties;
    let mut out: Vec<LoweredExprSpec> = Vec::new();
    let push_prop = |out: &mut Vec<LoweredExprSpec>,
                     origin: ExprOrigin,
                     prop_opt: Option<&DfdlProp<String>>| {
        // `DfdlProp::Constant` is already unescaped literal text (e.g. `{{TAG}` -> `"{TAG}"`);
        // never re-parse constants through `PropertySyntax::parse` (`DFDL 1.0 §6.3.2`).
        if let Some(DfdlProp::Expression(expr)) = prop_opt {
            out.push(LoweredExprSpec {
                origin,
                ast: Some(expr.ast.clone()),
                parsed: true,
                deferred_error: None,
            });
        }
    };

    use dfdl_sir::semantic::DynamicPropertyKey;
    // Core representation, length, occurrence, and delimiter properties.
    if let Some(a) = props.encoding_prop.expr_ast() {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding),
            ast: Some(a.clone()),
            parsed: true,
            deferred_error: None,
        });
    }
    if let Some(a) = props.byte_order_prop.expr_ast() {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder),
            ast: Some(a.clone()),
            parsed: true,
            deferred_error: None,
        });
    }
    if let Some(a) = props.length_prop.as_ref().and_then(DfdlProp::expr_ast) {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::Length,
            ast: Some(a.clone()),
            parsed: true,
            deferred_error: None,
        });
    }
    if let Some(a) = props
        .occurs_count_prop
        .as_ref()
        .and_then(DfdlProp::expr_ast)
    {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::OccursCount,
            ast: Some(a.clone()),
            parsed: true,
            deferred_error: None,
        });
    }
    push_prop(
        &mut out,
        ExprOrigin::DynamicProperty(DynamicPropertyKey::Initiator),
        props.initiator_prop.as_ref(),
    );
    push_prop(
        &mut out,
        ExprOrigin::DynamicProperty(DynamicPropertyKey::Terminator),
        props.terminator_prop.as_ref(),
    );
    push_prop(
        &mut out,
        ExprOrigin::DynamicProperty(DynamicPropertyKey::Separator),
        props.separator_prop.as_ref(),
    );
    // Extended dynamic text-number, boolean, newline, and calendar language properties.
    // Per GFD.240 §13.11 & §13.15, `calendarPattern`, `calendarTimeZone`, and `nilValue`
    // are literal-only and never lowered as dynamic expression ASTs.
    for (prop_key, prop_opt) in [
        (
            DynamicPropertyKey::OutputNewLine,
            props.output_new_line_prop(),
        ),
        (
            DynamicPropertyKey::TextStandardDecimalSeparator,
            props.text_standard_decimal_separator_prop(),
        ),
        (
            DynamicPropertyKey::TextStandardGroupingSeparator,
            props.text_standard_grouping_separator_prop(),
        ),
        (
            DynamicPropertyKey::TextStandardExponentRep,
            props.text_standard_exponent_rep_prop(),
        ),
        (
            DynamicPropertyKey::TextBooleanTrueRep,
            props.text_boolean_true_rep_prop(),
        ),
        (
            DynamicPropertyKey::TextBooleanFalseRep,
            props.text_boolean_false_rep_prop(),
        ),
        (
            DynamicPropertyKey::CalendarLanguage,
            props.calendar_language_prop(),
        ),
    ] {
        push_prop(&mut out, ExprOrigin::DynamicProperty(prop_key), prop_opt);
    }
    if let Some(a) = props.binary_float_rep_prop().and_then(DfdlProp::expr_ast) {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::DynamicProperty(DynamicPropertyKey::BinaryFloatRep),
            ast: Some(a.clone()),
            parsed: true,
            deferred_error: None,
        });
    }
    // `dfdl:inputValueCalc`: always produce either a compiled AST or a deferred SDE (`SIR-01`).
    if let Some(ref ivc) = props.input_value_calc_prop {
        let (ast, deferred_error) = parse_calc_expr_spec(ivc, "Invalid expression");
        let parsed = ast.is_some();
        out.push(LoweredExprSpec {
            origin: ExprOrigin::InputValueCalc,
            ast,
            parsed,
            deferred_error,
        });
    }
    // Dynamic escape-scheme character expressions (`escapeCharacter` / `escapeEscapeCharacter`).
    if let Some(ref es) = props.escape_scheme {
        for (esc_key, ast_opt, raw_opt) in [
            (
                DynamicPropertyKey::EscapeCharacter,
                es.escape_character_ast.as_deref(),
                es.escape_character.as_deref(),
            ),
            (
                DynamicPropertyKey::EscapeEscapeCharacter,
                es.escape_escape_character_ast.as_deref(),
                es.escape_escape_character.as_deref(),
            ),
        ] {
            if let Some(ast) = ast_opt {
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::DynamicProperty(esc_key),
                    ast: Some(ast.clone()),
                    parsed: true,
                    deferred_error: None,
                });
            } else if let Some(raw) = raw_opt {
                if let Some((ast, parsed, deferred_error)) =
                    compile_braced_expr_spec(raw, Some("Invalid expression in property"))
                {
                    out.push(LoweredExprSpec {
                        origin: ExprOrigin::DynamicProperty(esc_key),
                        ast,
                        parsed,
                        deferred_error,
                    });
                }
            }
        }
    }
    // Choice dispatch key (`dfdl:choiceDispatchKey`): must be `{ expr }`; bare literals become deferred SDE.
    if let Some(ref cdk_ast) = props.choice_dispatch_key_ast {
        out.push(LoweredExprSpec {
            origin: ExprOrigin::ChoiceDispatchKey,
            ast: Some((**cdk_ast).clone()),
            parsed: true,
            deferred_error: None,
        });
    } else if let Some(ref raw_cdk) = props.choice_dispatch_key {
        let trimmed = raw_cdk.trim();
        let (ast, parsed, deferred_error) = match compile_braced_expr_spec(trimmed, None) {
            Some(spec) => spec,
            None => (
                None,
                false,
                Some(DeferredExprError::new(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    alloc::format!(
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                        raw_cdk
                    ),
                )),
            ),
        };
        out.push(LoweredExprSpec {
            origin: ExprOrigin::ChoiceDispatchKey,
            ast,
            parsed,
            deferred_error,
        });
    }
    // Discriminator test expression (`testKind="expression"`) and optional dynamic `@message`.
    if props.discriminator_test_kind == TestKind::Expression {
        if let Some(ref a) = props.discriminator_ast {
            out.push(LoweredExprSpec {
                origin: ExprOrigin::Discriminator,
                ast: Some((**a).clone()),
                parsed: true,
                deferred_error: None,
            });
        } else if let Some(ref raw_disc) = props.discriminator {
            let trimmed = raw_disc.trim();
            if !trimmed.is_empty() {
                let (ast, parsed, deferred_error) = match compile_braced_expr_spec(trimmed, None) {
                    Some(spec) => spec,
                    None => match dfdl_core::expr::parse_expr(trimmed) {
                        Ok(a) => (Some(a), true, None),
                        Err(e) => (
                            None,
                            false,
                            Some(DeferredExprError::from_dfdl_error(
                                &e,
                                dfdl_types::SdeKind::ExpressionSyntax,
                            )),
                        ),
                    },
                };
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::Discriminator,
                    ast,
                    parsed,
                    deferred_error,
                });
            }
        }
    }
    if let Some(ref raw_msg) = props.discriminator_message {
        if let Some((ast, parsed, deferred_error)) = compile_braced_expr_spec(raw_msg, None) {
            out.push(LoweredExprSpec {
                origin: ExprOrigin::DiscriminatorMessage,
                ast,
                parsed,
                deferred_error,
            });
        }
    }
    // Assert test expressions (`testKind="expression"`) and optional dynamic failure `@message`s.
    for (idx, assert) in props.asserts.iter().enumerate() {
        if assert.test_kind == TestKind::Expression {
            if let Some(ref a) = assert.test_ast {
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::Assert(idx),
                    ast: Some(a.clone()),
                    parsed: true,
                    deferred_error: None,
                });
            } else if !assert.test_expr.trim().is_empty() {
                let trimmed = assert.test_expr.trim();
                let (ast, parsed, deferred_error) = match compile_braced_expr_spec(trimmed, None) {
                    Some(spec) => spec,
                    None => match dfdl_core::expr::parse_expr(trimmed) {
                        Ok(a) => (Some(a), true, None),
                        Err(e) => (
                            None,
                            false,
                            Some(DeferredExprError::from_dfdl_error(
                                &e,
                                dfdl_types::SdeKind::ExpressionSyntax,
                            )),
                        ),
                    },
                };
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::Assert(idx),
                    ast,
                    parsed,
                    deferred_error,
                });
            }
        }
        if let Some(ref msg) = assert.message {
            if let Some((ast, parsed, deferred_error)) = compile_braced_expr_spec(msg, None) {
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::AssertMessage(idx),
                    ast,
                    parsed,
                    deferred_error,
                });
            }
        }
    }
    // Scoped `dfdl:newVariableInstance/@defaultValue` expressions indexed by statement order.
    for (idx, (_, ast_opt, raw_opt)) in props.new_variable_instances_compiled.iter().enumerate() {
        if let Some(ref a) = ast_opt {
            out.push(LoweredExprSpec {
                origin: ExprOrigin::NewVariableInstance(idx),
                ast: Some(a.clone()),
                parsed: true,
                deferred_error: None,
            });
        } else if let Some(ref raw) = raw_opt {
            if let Some((ast, parsed, deferred_error)) = compile_braced_expr_spec(raw, None) {
                out.push(LoweredExprSpec {
                    origin: ExprOrigin::NewVariableInstance(idx),
                    ast,
                    parsed,
                    deferred_error,
                });
            }
        }
    }

    out
}
