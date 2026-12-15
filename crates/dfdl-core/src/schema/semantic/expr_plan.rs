//! Resolved expression plans (`TermExprPlan`) and dependency-guided suspension metadata
//! (`SuspensionPlan`) lowered once into [`SemanticSchema`](super::lowering::SemanticSchema).
//!
//! Captures pre-resolved [`VarSlot`] variable handles, statically resolved path targets and
//! types, forward vs. backward dependency classification using DFS pre/post-order intervals,
//! static bit-offset sensitivity for `dfdl:contentLength`/`dfdl:valueLength`, and refined
//! suspension reachability so backward/constant OVC expressions execute without suspension
//! overhead and forward suspension batches can be ordered by readiness.

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use crate::expr::variables::VariableMap;
pub use crate::expr::variables::VarSlot;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::schema::ir::{
    AlignmentKind, CompiledTerm, CompiledType, DfdlProp, NodeId, Representation, SequenceKind,
    TermKind, TestKind,
};
use crate::types::InfosetPath;

const MAX_WALK_DEPTH: usize = 32;

/// Semantic role of a resolved XPath target within a DFDL expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDependencyKind {
    /// Direct logical or typed value read (`../a`, `../a + 1`).
    ValueRead,
    /// Wire bit/byte/character length via `dfdl:contentLength(target, units)`.
    ContentLength,
    /// Value bit/byte/character length via `dfdl:valueLength(target, units)`.
    ValueLength,
    /// Structural presence or multiplicity query (`fn:count`, `fn:exists`, `fn:empty`).
    CountOrExists,
}

/// Relative evaluation-order classification between a referencing term and a resolved target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyDirection {
    /// Expression references the current term itself (`.`).
    SelfRef,
    /// Target precedes the referencing term in deterministic document unparse/parse order.
    Backward,
    /// Target follows the referencing term in deterministic document order.
    Forward,
    /// Target is an enclosing ancestor complex element (`..` / ancestor path).
    Enclosing,
    /// Relative order cannot be statically guaranteed (e.g. `sequenceKind="unordered"`, dynamic
    /// choice alternatives, predicated paths, or unresolved relative paths).
    Unknown,
}

/// Static XPath / DFDL type summary inferred during Semantic IR lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticExprType {
    /// `xs:boolean`
    Boolean,
    /// Integral numeric family (`xs:int`, `xs:long`, `xs:byte`, `xs:unsigned*`, etc.).
    Integer,
    /// `xs:decimal`
    Decimal,
    /// `xs:float`
    Float,
    /// `xs:double`
    Double,
    /// `xs:string`
    String,
    /// `xs:hexBinary`
    HexBinary,
    /// `xs:date`
    Date,
    /// `xs:time`
    Time,
    /// `xs:dateTime`
    DateTime,
    /// Complex element / node sequence.
    Node,
    /// Type could not be narrowed statically.
    Unknown,
}

impl StaticExprType {
    /// Maps a [`DfdlSimpleType`] to its coarse static expression type.
    #[inline]
    #[must_use]
    pub const fn from_simple_type(st: DfdlSimpleType) -> Self {
        match st {
            DfdlSimpleType::String => Self::String,
            DfdlSimpleType::Boolean => Self::Boolean,
            DfdlSimpleType::Decimal | DfdlSimpleType::Integer => Self::Decimal,
            DfdlSimpleType::Float => Self::Float,
            DfdlSimpleType::Double => Self::Double,
            DfdlSimpleType::HexBinary => Self::HexBinary,
            DfdlSimpleType::Date => Self::Date,
            DfdlSimpleType::Time => Self::Time,
            DfdlSimpleType::DateTime => Self::DateTime,
            DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::NonNegativeInteger => Self::Integer,
        }
    }
}

/// One statically resolved infoset path reference inside an expression AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPathRef {
    /// Matching candidate target element [`NodeId`]s (may hold multiple choice/sibling matches).
    pub target_nodes: Vec<NodeId>,
    /// Inferred static type across candidate target terms.
    pub target_type: StaticExprType,
    /// Whether this path reads a value, measures length, or counts nodes.
    pub kind: PathDependencyKind,
    /// Static evaluation direction relative to the owning term.
    pub direction: DependencyDirection,
    /// `true` when any path step contains an index or expression predicate.
    pub has_predicate: bool,
}

/// Aggregated dependency and type metadata extracted from one compiled expression AST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprDependencies {
    /// Statically resolved path references contained in the expression.
    pub path_refs: Vec<ResolvedPathRef>,
    /// Deduplicated pre-resolved variable slots read by `$var` references.
    pub var_reads: Vec<VarSlot>,
    /// `true` when the expression invokes `dfdl:contentLength` or `dfdl:valueLength`.
    pub uses_length_fn: bool,
    /// `true` when any resolved path has direction `Forward`, `Enclosing`, or `Unknown`.
    pub has_forward_path_dep: bool,
    /// `true` when a `ValueRead` targets a downstream/enclosing/unknown OVC-bearing node.
    pub has_forward_ovc_dep: bool,
    /// `true` when a `ContentLength`/`ValueLength` targets a potentially offset-sensitive or
    /// downstream OVC node.
    pub has_forward_length_dep: bool,
    /// `true` when any path could not be statically resolved or carried dynamic predicates.
    pub has_unknown_path_dep: bool,
    /// `true` when any `$var` reference could not be resolved against the schema `VariableMap`.
    pub has_unresolved_var_read: bool,
    /// Statically inferred result type of the expression.
    pub static_type: StaticExprType,
}

impl Default for ExprDependencies {
    fn default() -> Self {
        Self {
            path_refs: Vec::new(),
            var_reads: Vec::new(),
            uses_length_fn: false,
            has_forward_path_dep: false,
            has_forward_ovc_dep: false,
            has_forward_length_dep: false,
            has_unknown_path_dep: false,
            has_unresolved_var_read: false,
            static_type: StaticExprType::Unknown,
        }
    }
}

/// Precomputed expression slots and dependency summaries for a single schema term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermExprPlan {
    /// Pre-resolved [`VarSlot`] when `length_prop` is a direct `{$var}` expression.
    pub direct_length_var: Option<VarSlot>,
    /// Pre-resolved variable slots aligned 1:1 with `set_variables_compiled`.
    pub set_var_slots: Vec<Option<VarSlot>>,
    /// Pre-resolved variable slots aligned 1:1 with `new_variable_instances_compiled`.
    pub nvi_var_slots: Vec<Option<VarSlot>>,
    /// Dependency summary for `dfdl:outputValueCalc`, when present and compiled/parsed.
    pub ovc_deps: Option<ExprDependencies>,
    /// Dependency summaries aligned with `set_variables_compiled` value expressions.
    pub set_var_deps: Vec<ExprDependencies>,
    /// Deduplicated variable slots read by dynamic framing/representation/check properties.
    pub dynamic_prop_var_reads: Vec<VarSlot>,
    /// `true` when any dynamic property/statement expression calls `contentLength`/`valueLength`.
    pub dynamic_prop_has_length_fn: bool,
    /// `true` when any dynamic property/statement expression has a potential forward or unknown dep.
    pub dynamic_prop_has_forward_dep: bool,
}

/// Precomputed suspension readiness, variable dataflow, and bit-offset metadata for a schema term.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuspensionPlan {
    /// `true` when this term or any nested descendant contains automatic alignment (`> 1` bit)
    /// or byte-aligned text (`>= 8`-bit chars), making content length sensitive to start bit offset.
    pub content_depends_on_bit_offset: bool,
    /// Refined OVC/suspension necessity flag: `false` for constant OVCs, strictly backward
    /// non-OVC value reads, read-only backward variables, and offset-invariant fixed-size lengths.
    pub can_suspend_refined: bool,
    /// Variable slots read by any local expression on this term or nested descendants.
    pub reads_vars: Vec<VarSlot>,
    /// Variable slots written (`setVariable` / `newVariableInstance`) by this term or descendants.
    pub writes_vars: Vec<VarSlot>,
    /// Resolved downstream/enclosing candidate target node IDs referenced by this term or subtree.
    pub forward_target_nodes: Vec<NodeId>,
    /// Descendant node IDs (including self) that declare `dfdl:outputValueCalc`.
    pub subtree_ovc_nodes: Vec<NodeId>,
    /// `true` when this term or subtree invokes `dfdl:contentLength` or `dfdl:valueLength`.
    pub uses_length_fn: bool,
    /// `true` when this term or subtree contains unresolved dynamic paths, predicates, or
    /// unresolved variable reads that disallow static readiness elimination.
    pub has_unknown_dep: bool,
}

/// Compact static structural index built once during Semantic IR lowering for path and DFS analysis.
struct StaticDfsInfo {
    elem_ancestors: Vec<Vec<NodeId>>,
    term_ancestors: Vec<Vec<NodeId>>,
    enter_order: Vec<usize>,
    exit_order: Vec<usize>,
    is_unordered: Vec<bool>,
    is_repeating: Vec<bool>,
}

/// Resolves a term by [`NodeId`] using its slot hint with linear fallback.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(term) = terms.get(id.0 as usize) {
        if term.id == id {
            return Some(term);
        }
    }
    terms.iter().find(|t| t.id == id)
}

/// Pushes `item` into `vec` only if not already present (preserving deterministic insertion order).
#[inline]
fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Merges unique elements from `src` into `dst`.
fn extend_unique<T: Copy + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for &item in src {
        push_unique(dst, item);
    }
}

/// Unwraps transparent `dfdlx:trace(expr, ...)` wrappers around an expression AST.
fn unwrap_trace_ast(mut ast: &ExprAst) -> &ExprAst {
    while let ExprAst::FnCall { name, args } = ast {
        if name.local_name == "trace" && name.prefix.as_deref() != Some("fn") {
            if let Some(first) = args.first() {
                ast = first;
                continue;
            }
        }
        break;
    }
    ast
}

/// Builds per-node ancestor stacks, DFS pre/post-order intervals, unordered flags, and repeating flags.
fn build_static_dfs_info(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    slot_len: usize,
) -> StaticDfsInfo {
    let mut info = StaticDfsInfo {
        elem_ancestors: vec![Vec::new(); slot_len],
        term_ancestors: vec![Vec::new(); slot_len],
        enter_order: vec![usize::MAX; slot_len],
        exit_order: vec![0; slot_len],
        is_unordered: vec![false; slot_len],
        is_repeating: vec![false; slot_len],
    };
    let mut visiting = vec![false; slot_len];
    let mut elem_stack = Vec::new();
    let mut term_stack = Vec::new();
    let mut clock = 0usize;

    collect_dfs_recursive(
        terms,
        root_element_id,
        false,
        &mut elem_stack,
        &mut term_stack,
        &mut visiting,
        &mut clock,
        &mut info,
    );

    // Also cover detached terms added directly in unit tests that are not reachable from root.
    for term in terms {
        let slot = term.id.0 as usize;
        if info.enter_order.get(slot).copied().unwrap_or(usize::MAX) == usize::MAX {
            collect_dfs_recursive(
                terms,
                term.id,
                false,
                &mut elem_stack,
                &mut term_stack,
                &mut visiting,
                &mut clock,
                &mut info,
            );
        }
    }

    info
}

#[allow(clippy::too_many_arguments)]
fn collect_dfs_recursive(
    terms: &[CompiledTerm],
    term_id: NodeId,
    in_repeating_scope: bool,
    elem_stack: &mut Vec<NodeId>,
    term_stack: &mut Vec<NodeId>,
    visiting: &mut [bool],
    clock: &mut usize,
    info: &mut StaticDfsInfo,
) {
    let slot = term_id.0 as usize;
    if visiting.get(slot).copied().unwrap_or(true) {
        return;
    }
    let Some(term) = find_term(terms, term_id) else {
        return;
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    let this_repeating = match &term.kind {
        TermKind::Element(el) => el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1),
        _ => false,
    };
    let next_repeating = in_repeating_scope || this_repeating;

    let enter_tick = *clock;
    *clock = clock.saturating_add(1);
    if let Some(e) = info.enter_order.get_mut(slot) {
        if *e == usize::MAX {
            *e = enter_tick;
        }
    }
    if let Some(r) = info.is_repeating.get_mut(slot) {
        *r = *r || in_repeating_scope;
    }
    if let Some(u) = info.is_unordered.get_mut(slot) {
        if matches!(term.kind, TermKind::Sequence(_))
            && term.properties.sequence_kind == SequenceKind::Unordered
        {
            *u = true;
        }
    }

    term_stack.push(term_id);
    if let Some(ts) = info.term_ancestors.get_mut(slot) {
        if ts.is_empty() {
            *ts = term_stack.clone();
        }
    }

    match &term.kind {
        TermKind::Element(el) => {
            elem_stack.push(term_id);
            if let Some(es) = info.elem_ancestors.get_mut(slot) {
                if es.is_empty() {
                    *es = elem_stack.clone();
                }
            }
            if let CompiledType::Complex(cid) = el.type_ir {
                collect_dfs_recursive(
                    terms,
                    cid,
                    next_repeating,
                    elem_stack,
                    term_stack,
                    visiting,
                    clock,
                    info,
                );
            }
            let _ = elem_stack.pop();
        }
        TermKind::Sequence(seq) => {
            if let Some(es) = info.elem_ancestors.get_mut(slot) {
                if es.is_empty() {
                    *es = elem_stack.clone();
                }
            }
            for &member_id in &seq.members {
                collect_dfs_recursive(
                    terms,
                    member_id,
                    next_repeating,
                    elem_stack,
                    term_stack,
                    visiting,
                    clock,
                    info,
                );
            }
        }
        TermKind::Choice(ch) => {
            if let Some(es) = info.elem_ancestors.get_mut(slot) {
                if es.is_empty() {
                    *es = elem_stack.clone();
                }
            }
            for &branch_id in &ch.branches {
                collect_dfs_recursive(
                    terms,
                    branch_id,
                    next_repeating,
                    elem_stack,
                    term_stack,
                    visiting,
                    clock,
                    info,
                );
            }
        }
        TermKind::GroupRef(target_id) => {
            if let Some(es) = info.elem_ancestors.get_mut(slot) {
                if es.is_empty() {
                    *es = elem_stack.clone();
                }
            }
            collect_dfs_recursive(
                terms,
                *target_id,
                next_repeating,
                elem_stack,
                term_stack,
                visiting,
                clock,
                info,
            );
        }
    }

    let exit_tick = *clock;
    *clock = clock.saturating_add(1);
    if let Some(x) = info.exit_order.get_mut(slot) {
        *x = (*x).max(exit_tick);
    }
    let _ = term_stack.pop();
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
}

/// Computes direct child element matches under `node_id` matching `local_name`, descending
/// transparently through nested sequences, choices, and group references.
fn collect_direct_child_elements(
    terms: &[CompiledTerm],
    node_id: NodeId,
    target_local_name: &str,
    descend_into_element: bool,
    visited: &mut Vec<NodeId>,
    out: &mut Vec<NodeId>,
) {
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    let Some(term) = find_term(terms, node_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(el) => {
            if descend_into_element {
                if let CompiledType::Complex(cid) = el.type_ir {
                    collect_direct_child_elements(
                        terms,
                        cid,
                        target_local_name,
                        false,
                        visited,
                        out,
                    );
                }
            }
        }
        TermKind::Sequence(seq) => {
            for &m_id in &seq.members {
                if let Some(mt) = find_term(terms, m_id) {
                    if matches!(mt.kind, TermKind::Element(_)) {
                        let local = mt
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&mt.name.local_name);
                        if local == target_local_name {
                            push_unique(out, m_id);
                        }
                    } else {
                        collect_direct_child_elements(
                            terms,
                            m_id,
                            target_local_name,
                            false,
                            visited,
                            out,
                        );
                    }
                }
            }
        }
        TermKind::Choice(ch) => {
            for &b_id in &ch.branches {
                if let Some(bt) = find_term(terms, b_id) {
                    if matches!(bt.kind, TermKind::Element(_)) {
                        let local = bt
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&bt.name.local_name);
                        if local == target_local_name {
                            push_unique(out, b_id);
                        }
                    } else {
                        collect_direct_child_elements(
                            terms,
                            b_id,
                            target_local_name,
                            false,
                            visited,
                            out,
                        );
                    }
                }
            }
        }
        TermKind::GroupRef(target_id) => {
            collect_direct_child_elements(
                terms,
                *target_id,
                target_local_name,
                false,
                visited,
                out,
            );
        }
    }
}

/// Statically resolves `path` starting from `source_id`'s enclosing element ancestor stack.
fn resolve_static_path(
    terms: &[CompiledTerm],
    root_element_id: NodeId,
    dfs: &StaticDfsInfo,
    source_id: NodeId,
    path: &InfosetPath,
) -> (Vec<NodeId>, bool, bool) {
    let steps = path.steps();
    let has_predicate = steps
        .iter()
        .any(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
    if steps.is_empty() {
        return (Vec::new(), has_predicate, false);
    }
    let Some(root) = find_term(terms, root_element_id) else {
        return (Vec::new(), has_predicate, false);
    };

    let mut stack: Vec<NodeId> = Vec::new();
    let mut idx = 0usize;
    if !path.is_absolute() {
        if let Some(ctx_ids) = dfs.elem_ancestors.get(source_id.0 as usize) {
            stack.extend_from_slice(ctx_ids);
        }
    }
    if stack.is_empty() {
        stack.push(root.id);
        if path.is_absolute() {
            if let Some(first) = steps.first() {
                let clean_root = root
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&root.name.local_name);
                if first.local_name() == clean_root {
                    idx = 1;
                } else if !first.is_self() && !first.is_parent() {
                    return (Vec::new(), has_predicate, false);
                }
            }
        }
    }
    if idx == steps.len() {
        let targets = stack.last().copied().into_iter().collect();
        return (targets, has_predicate, true);
    }

    let mut active_set: Vec<NodeId> = stack.last().copied().into_iter().collect();
    let mut visited = Vec::new();
    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };
        if step.is_self() {
            idx = idx.saturating_add(1);
            continue;
        }
        if step.is_parent() {
            if stack.len() > 1 {
                let _ = stack.pop();
            }
            active_set = stack.last().copied().into_iter().collect();
            idx = idx.saturating_add(1);
            continue;
        }
        let target_name = step.local_name();
        let mut next_set = Vec::new();
        for &cur_id in &active_set {
            visited.clear();
            collect_direct_child_elements(terms, cur_id, target_name, true, &mut visited, &mut next_set);
        }
        if next_set.is_empty() {
            return (Vec::new(), has_predicate, false);
        }
        if let Some(&first_next) = next_set.first() {
            stack.push(first_next);
        }
        active_set = next_set;
        idx = idx.saturating_add(1);
    }

    if active_set.is_empty() {
        (Vec::new(), has_predicate, false)
    } else {
        (active_set, has_predicate, true)
    }
}

/// Classifies relative evaluation direction from `source_id` to `target_id`.
fn classify_direction(dfs: &StaticDfsInfo, source_id: NodeId, target_id: NodeId) -> DependencyDirection {
    if source_id == target_id {
        return DependencyDirection::SelfRef;
    }
    let src_slot = source_id.0 as usize;
    let tgt_slot = target_id.0 as usize;
    if dfs
        .elem_ancestors
        .get(src_slot)
        .is_some_and(|anc| anc.contains(&target_id))
    {
        return DependencyDirection::Enclosing;
    }

    // Check if lowest common ancestor chain passes through an unordered sequence.
    if let (Some(src_terms), Some(tgt_terms)) = (
        dfs.term_ancestors.get(src_slot),
        dfs.term_ancestors.get(tgt_slot),
    ) {
        let mut lca_len = 0usize;
        for (a, b) in src_terms.iter().zip(tgt_terms.iter()) {
            if a == b {
                lca_len = lca_len.saturating_add(1);
            } else {
                break;
            }
        }
        if let Some(&lca_id) = lca_len.checked_sub(1).and_then(|i| src_terms.get(i)) {
            if dfs.is_unordered.get(lca_id.0 as usize).copied().unwrap_or(false) {
                return DependencyDirection::Unknown;
            }
        }
    }

    let src_enter = dfs.enter_order.get(src_slot).copied().unwrap_or(usize::MAX);
    let tgt_enter = dfs.enter_order.get(tgt_slot).copied().unwrap_or(usize::MAX);
    if src_enter == usize::MAX || tgt_enter == usize::MAX {
        return DependencyDirection::Unknown;
    }
    if tgt_enter < src_enter {
        DependencyDirection::Backward
    } else {
        DependencyDirection::Forward
    }
}

/// Resolves a variable reference AST node into a [`VarSlot`] following DFDL §18 namespace rules.
fn resolve_var_expr_slot(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    term: &CompiledTerm,
    vmap: &VariableMap,
    var_qname: &crate::types::QName,
) -> Option<VarSlot> {
    let Ok((resolved_qn, has_explicit)) =
        crate::expr::eval::resolve_var_qname_in_scope(var_qname, &term.properties.in_scope_namespaces)
    else {
        return None;
    };
    if let Some(slot) = vmap.resolve_slot(&resolved_qn) {
        return Some(slot);
    }
    if has_explicit || var_qname.prefix.is_some() {
        return None;
    }
    let tns = term
        .properties
        .in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p == "tns")
        .map(|(_, uri)| uri.as_str())
        .filter(|uri| !uri.is_empty())
        .or_else(|| {
            find_term(terms, root_element_id)
                .and_then(|r| r.name.namespace.as_deref())
                .filter(|uri| !uri.is_empty())
        });
    if let Some(uri) = tns {
        let tns_qn = crate::types::QName::with_namespace(uri, var_qname.local_name.as_str(), None);
        return vmap.resolve_slot(&tns_qn);
    }
    None
}

/// Computes `StaticExprType` across candidate resolved element [`NodeId`]s.
fn infer_targets_static_type(terms: &[CompiledTerm], targets: &[NodeId]) -> StaticExprType {
    let mut agg: Option<StaticExprType> = None;
    for &tid in targets {
        let ty = match find_term(terms, tid).map(|t| &t.kind) {
            Some(TermKind::Element(el)) => match el.type_ir {
                CompiledType::Simple(st) => StaticExprType::from_simple_type(st),
                CompiledType::Complex(_) => StaticExprType::Node,
            },
            _ => StaticExprType::Unknown,
        };
        match agg {
            None => agg = Some(ty),
            Some(prev) if prev == ty => {}
            Some(_) => return StaticExprType::Unknown,
        }
    }
    agg.unwrap_or(StaticExprType::Unknown)
}

/// Computes static content bit-offset dependency matching `value_length::term_content_depends_on_bit_offset`.
fn compute_bit_offset_sensitivity(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visiting: &mut [bool],
    computed: &mut [bool],
    out: &mut [bool],
) -> bool {
    let slot = term_id.0 as usize;
    if depth == 0 && computed.get(slot).copied().unwrap_or(false) {
        return out.get(slot).copied().unwrap_or(false);
    }
    if depth >= MAX_WALK_DEPTH || visiting.get(slot).copied().unwrap_or(true) {
        return depth > 0;
    }
    let Some(term) = find_term(terms, term_id) else {
        return false;
    };
    let local_sensitive = (term.properties.alignment_kind == AlignmentKind::Automatic
        && term.properties.alignment_in_bits() > 1)
        || (term.properties.representation == Representation::Text
            && crate::encoding::encoding_char_width_bits(&term.properties.encoding) >= 8);
    if depth > 0 && local_sensitive {
        return true;
    }
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }
    let child_sensitive = match &term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => compute_bit_offset_sensitivity(
                terms,
                cid,
                depth.saturating_add(1),
                visiting,
                computed,
                out,
            ),
            CompiledType::Simple(_) => false,
        },
        TermKind::Sequence(seq) => seq.members.iter().any(|&m| {
            compute_bit_offset_sensitivity(terms, m, depth.saturating_add(1), visiting, computed, out)
        }),
        TermKind::Choice(ch) => ch.branches.iter().any(|&b| {
            compute_bit_offset_sensitivity(terms, b, depth.saturating_add(1), visiting, computed, out)
        }),
        TermKind::GroupRef(gid) => compute_bit_offset_sensitivity(
            terms,
            *gid,
            depth.saturating_add(1),
            visiting,
            computed,
            out,
        ),
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if depth == 0 {
        if let Some(c) = computed.get_mut(slot) {
            *c = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = child_sensitive;
        }
    }
    child_sensitive
}

/// Computes bottom-up sets of descendant OVC nodes and written [`VarSlot`]s for every term.
fn collect_subtree_ovc_and_writes(
    terms: &[CompiledTerm],
    term_id: NodeId,
    expr_plans: &[TermExprPlan],
    visiting: &mut [bool],
    computed: &mut [bool],
    ovc_sets: &mut [Vec<NodeId>],
    write_sets: &mut [Vec<VarSlot>],
) {
    let slot = term_id.0 as usize;
    if computed.get(slot).copied().unwrap_or(false)
        || visiting.get(slot).copied().unwrap_or(true)
    {
        return;
    }
    let Some(term) = find_term(terms, term_id) else {
        return;
    };
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }

    let mut local_ovc = Vec::new();
    if term.properties.output_value_calc_prop.is_some() {
        local_ovc.push(term_id);
    }
    let mut local_writes = Vec::new();
    if let Some(ep) = expr_plans.get(slot) {
        for s in ep.set_var_slots.iter().chain(ep.nvi_var_slots.iter()).flatten() {
            push_unique(&mut local_writes, *s);
        }
    }

    let children: Vec<NodeId> = match &term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => alloc::vec![cid],
            CompiledType::Simple(_) => Vec::new(),
        },
        TermKind::Sequence(seq) => seq.members.clone(),
        TermKind::Choice(ch) => ch.branches.clone(),
        TermKind::GroupRef(gid) => alloc::vec![*gid],
    };
    for child_id in children {
        collect_subtree_ovc_and_writes(
            terms,
            child_id,
            expr_plans,
            visiting,
            computed,
            ovc_sets,
            write_sets,
        );
        let cslot = child_id.0 as usize;
        if let Some(c_ovc) = ovc_sets.get(cslot) {
            for &id in c_ovc {
                push_unique(&mut local_ovc, id);
            }
        }
        if let Some(c_writes) = write_sets.get(cslot) {
            for &s in c_writes {
                push_unique(&mut local_writes, s);
            }
        }
    }

    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    if let Some(c) = computed.get_mut(slot) {
        *c = true;
    }
    if let Some(dst) = ovc_sets.get_mut(slot) {
        *dst = local_ovc;
    }
    if let Some(dst) = write_sets.get_mut(slot) {
        *dst = local_writes;
    }
}

/// Builds a map from each [`VarSlot`] to the terms declaring `setVariable`/`newVariableInstance` on it.
fn collect_var_writers(
    terms: &[CompiledTerm],
    expr_plans: &[TermExprPlan],
    vmap: &VariableMap,
) -> Vec<Vec<NodeId>> {
    let mut writers = vec![Vec::new(); vmap.variables.len()];
    for term in terms {
        if let Some(ep) = expr_plans.get(term.id.0 as usize) {
            for s in ep.set_var_slots.iter().chain(ep.nvi_var_slots.iter()).flatten() {
                if let Some(dst) = writers.get_mut(s.0 as usize) {
                    push_unique(dst, term.id);
                }
            }
        }
    }
    writers
}

/// Checks whether reading `slot` from `reader_id` can observe an uninitialized or downstream write,
/// or a backward writer whose own term may suspend before executing its `setVariable`.
fn var_read_may_suspend(
    dfs: &StaticDfsInfo,
    reader_id: NodeId,
    writers: &[NodeId],
    can_suspend_refined: &[bool],
) -> bool {
    let reader_enter = dfs.enter_order.get(reader_id.0 as usize).copied().unwrap_or(usize::MAX);
    for &writer_id in writers {
        let w_slot = writer_id.0 as usize;
        if dfs.is_repeating.get(w_slot).copied().unwrap_or(false)
            || can_suspend_refined.get(w_slot).copied().unwrap_or(false)
        {
            return true;
        }
        let w_exit = dfs.exit_order.get(w_slot).copied().unwrap_or(usize::MAX);
        if w_exit >= reader_enter {
            return true;
        }
        if matches!(classify_direction(dfs, reader_id, writer_id), DependencyDirection::Unknown) {
            return true;
        }
    }
    false
}

/// Inspects an AST, resolving path references, variable slots, and inferring its static type.
fn analyze_expr_ast(
    ast: &ExprAst,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    vmap: &VariableMap,
    ovc_sets: &[Vec<NodeId>],
) -> ExprDependencies {
    let mut deps = ExprDependencies::default();
    walk_expr_ast(
        ast,
        PathDependencyKind::ValueRead,
        root_element_id,
        terms,
        dfs,
        term,
        vmap,
        ovc_sets,
        &mut deps,
    );
    deps.static_type = infer_ast_static_type(ast, terms, root_element_id, dfs, term, vmap);
    deps
}

#[allow(clippy::too_many_arguments)]
fn walk_expr_ast(
    ast: &ExprAst,
    path_kind: PathDependencyKind,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    vmap: &VariableMap,
    ovc_sets: &[Vec<NodeId>],
    deps: &mut ExprDependencies,
) {
    match ast {
        ExprAst::Literal(_) => {}
        ExprAst::Variable(qname) => {
            if let Some(slot) = resolve_var_expr_slot(root_element_id, terms, term, vmap, qname) {
                push_unique(&mut deps.var_reads, slot);
            } else if !(qname.prefix.as_deref() == Some("dfdl")
                && matches!(
                    qname.local_name.as_str(),
                    "encoding" | "byteOrder" | "binaryFloatRep" | "outputNewLine"
                ))
            {
                deps.has_unresolved_var_read = true;
            }
        }
        ExprAst::Path(path) => {
            let (target_nodes, has_predicate, ok) =
                resolve_static_path(terms, root_element_id, dfs, term.id, path);
            if !ok || has_predicate {
                deps.has_unknown_path_dep = true;
            }
            let mut combined_dir: Option<DependencyDirection> = None;
            for &tid in &target_nodes {
                let d = classify_direction(dfs, term.id, tid);
                let is_fwd_or_unk = matches!(
                    d,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                );
                if is_fwd_or_unk {
                    deps.has_forward_path_dep = true;
                }
                let tgt_has_ovc = ovc_sets
                    .get(tid.0 as usize)
                    .is_some_and(|s| !s.is_empty());
                if is_fwd_or_unk && tgt_has_ovc && matches!(path_kind, PathDependencyKind::ValueRead) {
                    deps.has_forward_ovc_dep = true;
                }
                combined_dir = Some(match combined_dir {
                    None => d,
                    Some(prev) if prev == d => prev,
                    Some(_) => DependencyDirection::Unknown,
                });
            }
            let direction = combined_dir.unwrap_or(DependencyDirection::Unknown);
            if !ok {
                deps.has_forward_path_dep = true;
            }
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
            walk_expr_ast(
                cond,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
            walk_expr_ast(
                then_expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
            walk_expr_ast(
                else_expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
        }
        ExprAst::Unary { expr, .. } => {
            walk_expr_ast(
                expr,
                path_kind,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
        }
        ExprAst::Binary { left, right, .. } => {
            walk_expr_ast(
                left,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
            walk_expr_ast(
                right,
                PathDependencyKind::ValueRead,
                root_element_id,
                terms,
                dfs,
                term,
                vmap,
                ovc_sets,
                deps,
            );
        }
        ExprAst::FnCall { name, args } => {
            let local = name.local_name.as_str();
            if local == "trace" && name.prefix.as_deref() != Some("fn") {
                if let Some(first) = args.first() {
                    walk_expr_ast(
                        first,
                        path_kind,
                        root_element_id,
                        terms,
                        dfs,
                        term,
                        vmap,
                        ovc_sets,
                        deps,
                    );
                }
                for rest in args.iter().skip(1) {
                    walk_expr_ast(
                        rest,
                        PathDependencyKind::ValueRead,
                        root_element_id,
                        terms,
                        dfs,
                        term,
                        vmap,
                        ovc_sets,
                        deps,
                    );
                }
                return;
            }
            let first_kind = match local {
                "contentLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ContentLength
                }
                "valueLength" => {
                    deps.uses_length_fn = true;
                    PathDependencyKind::ValueLength
                }
                "count" | "exists" | "empty" => PathDependencyKind::CountOrExists,
                _ => PathDependencyKind::ValueRead,
            };
            if matches!(local, "contentLength" | "valueLength") && args.is_empty() {
                deps.has_unknown_path_dep = true;
            }
            for (idx, arg) in args.iter().enumerate() {
                let k = if idx == 0 {
                    first_kind
                } else {
                    PathDependencyKind::ValueRead
                };
                walk_expr_ast(arg, k, root_element_id, terms, dfs, term, vmap, ovc_sets, deps);
            }
        }
    }
}

/// Infers a coarse [`StaticExprType`] for `ast`.
fn infer_ast_static_type(
    ast: &ExprAst,
    terms: &[CompiledTerm],
    root_element_id: NodeId,
    dfs: &StaticDfsInfo,
    term: &CompiledTerm,
    vmap: &VariableMap,
) -> StaticExprType {
    match unwrap_trace_ast(ast) {
        ExprAst::Literal(val) => match val {
            DfdlValue::Boolean(_) => StaticExprType::Boolean,
            DfdlValue::String(_) => StaticExprType::String,
            DfdlValue::Decimal(_) => StaticExprType::Decimal,
            DfdlValue::Float(_) => StaticExprType::Float,
            DfdlValue::Double(_) => StaticExprType::Double,
            DfdlValue::HexBinary(_) => StaticExprType::HexBinary,
            DfdlValue::Date(_) => StaticExprType::Date,
            DfdlValue::Time(_) => StaticExprType::Time,
            DfdlValue::DateTime(_) => StaticExprType::DateTime,
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_) => StaticExprType::Integer,
        },
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, term, vmap, qname)
                .and_then(|s| vmap.get_var_by_slot(s))
                .map_or(StaticExprType::Unknown, |v| StaticExprType::from_simple_type(v.var_type))
        }
        ExprAst::Path(path) => {
            let (targets, _, ok) = resolve_static_path(terms, root_element_id, dfs, term.id, path);
            if ok {
                infer_targets_static_type(terms, &targets)
            } else {
                StaticExprType::Unknown
            }
        }
        ExprAst::Unary { op, expr } => match op {
            UnaryOp::Not => StaticExprType::Boolean,
            UnaryOp::Plus | UnaryOp::Negate => {
                infer_ast_static_type(expr, terms, root_element_id, dfs, term, vmap)
            }
        },
        ExprAst::Binary { op, left, right } => match op {
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge
            | BinaryOp::And
            | BinaryOp::Or => StaticExprType::Boolean,
            BinaryOp::IDiv | BinaryOp::Mod => StaticExprType::Integer,
            BinaryOp::Div => {
                let lt = infer_ast_static_type(left, terms, root_element_id, dfs, term, vmap);
                let rt = infer_ast_static_type(right, terms, root_element_id, dfs, term, vmap);
                match (lt, rt) {
                    (StaticExprType::Double, _) | (_, StaticExprType::Double) => StaticExprType::Double,
                    (StaticExprType::Float, _) | (_, StaticExprType::Float) => StaticExprType::Float,
                    _ => StaticExprType::Decimal,
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let lt = infer_ast_static_type(left, terms, root_element_id, dfs, term, vmap);
                let rt = infer_ast_static_type(right, terms, root_element_id, dfs, term, vmap);
                if lt == rt {
                    lt
                } else if matches!(
                    (lt, rt),
                    (StaticExprType::Double, _) | (_, StaticExprType::Double)
                ) {
                    StaticExprType::Double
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
        ExprAst::FnCall { name, args } => match name.local_name.as_str() {
            "boolean" | "not" | "true" | "false" | "exists" | "empty" | "contains"
            | "starts-with" | "ends-with" | "nilled" | "checkConstraints" | "testBit" => {
                StaticExprType::Boolean
            }
            "count" | "string-length" | "contentLength" | "valueLength" | "occursIndex"
            | "int" | "integer" | "long" | "short" | "byte" | "unsignedInt"
            | "unsignedLong" | "unsignedShort" | "unsignedByte" | "nonNegativeInteger"
            | "year-from-date" | "month-from-date" | "day-from-date" => StaticExprType::Integer,
            "decimal" => StaticExprType::Decimal,
            "float" => StaticExprType::Float,
            "double" => StaticExprType::Double,
            "hexBinary" => StaticExprType::HexBinary,
            "date" => StaticExprType::Date,
            "time" => StaticExprType::Time,
            "dateTime" => StaticExprType::DateTime,
            "concat" | "string" | "substring" | "substring-before" | "substring-after"
            | "upper-case" | "lower-case" | "local-name" | "namespace-uri" | "property" => {
                StaticExprType::String
            }
            _ => {
                if name.local_name == "exactly-one" {
                    args.first().map_or(StaticExprType::Unknown, |a| {
                        infer_ast_static_type(a, terms, root_element_id, dfs, term, vmap)
                    })
                } else {
                    StaticExprType::Unknown
                }
            }
        },
        ExprAst::IfThenElse {
            then_expr,
            else_expr,
            ..
        } => {
            let tt = infer_ast_static_type(then_expr, terms, root_element_id, dfs, term, vmap);
            let et = infer_ast_static_type(else_expr, terms, root_element_id, dfs, term, vmap);
            if tt == et { tt } else { StaticExprType::Unknown }
        }
    }
}

/// Parses an OVC `DfdlProp<String>` AST cleanly without failing schema compilation.
fn parse_ovc_ast(prop: &DfdlProp<String>) -> Option<ExprAst> {
    match prop {
        DfdlProp::Expression(expr) => Some(expr.ast.clone()),
        DfdlProp::Constant(raw) => match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(inner) => crate::expr::parse_expr(inner).ok(),
            crate::expr::PropertySyntax::Literal(lit) => crate::expr::parse_expr(lit.trim()).ok(),
            crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
        },
    }
}

/// Collects all expression ASTs attached to dynamic properties / statements on `term`.
fn collect_dynamic_prop_asts(term: &CompiledTerm) -> (Vec<ExprAst>, bool) {
    let props = &term.properties;
    let mut asts = Vec::new();
    let mut has_unparsed_dynamic_expr = false;

    if let Some(a) = props.encoding_prop.expr_ast() {
        asts.push(a.clone());
    }
    if let Some(a) = props.byte_order_prop.expr_ast() {
        asts.push(a.clone());
    }
    if let Some(a) = props.length_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(a) = props.occurs_count_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(a) = props.initiator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(a) = props.terminator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(a) = props.separator_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(a) = props.nil_value_prop.as_ref().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    for dyn_str_prop in [
        props.output_new_line_prop(),
        props.text_standard_decimal_separator_prop(),
        props.text_standard_grouping_separator_prop(),
        props.text_standard_exponent_rep_prop(),
        props.text_boolean_true_rep_prop(),
        props.text_boolean_false_rep_prop(),
        props.calendar_pattern_prop(),
        props.calendar_language_prop(),
        props.calendar_time_zone_prop(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(a) = dyn_str_prop.expr_ast() {
            asts.push(a.clone());
        }
    }
    if let Some(a) = props.binary_float_rep_prop().and_then(DfdlProp::expr_ast) {
        asts.push(a.clone());
    }
    if let Some(ref ivc) = props.input_value_calc_prop {
        if let Some(a) = ivc.expr_ast() {
            asts.push(a.clone());
        } else if crate::expr::PropertySyntax::parse_expression_body(ivc.as_str())
            .ok()
            .flatten()
            .is_some()
        {
            has_unparsed_dynamic_expr = true;
        }
    }
    if let Some(ref es) = props.escape_scheme {
        for raw in [
            es.escape_character.as_deref(),
            es.escape_escape_character.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Ok(Some(body)) = crate::expr::PropertySyntax::parse_expression_body(raw) {
                if let Ok(parsed) = crate::expr::parse_expr(body) {
                    asts.push(parsed);
                } else {
                    has_unparsed_dynamic_expr = true;
                }
            }
        }
    }
    if props.discriminator_test_kind == TestKind::Expression {
        if let Some(ref a) = props.discriminator_ast {
            asts.push((**a).clone());
        }
    }
    for (_, ast_opt, _) in &props.new_variable_instances_compiled {
        if let Some(ref a) = ast_opt {
            asts.push(a.clone());
        }
    }

    (asts, has_unparsed_dynamic_expr)
}

/// Evaluates whether `deps` alone requires suspension support on `term_id`.
fn deps_require_suspension(
    reader_id: NodeId,
    deps: &mut ExprDependencies,
    dfs: &StaticDfsInfo,
    var_writers: &[Vec<NodeId>],
    bit_offset_sensitive: &[bool],
    ovc_sets: &[Vec<NodeId>],
    can_suspend_refined: &[bool],
) -> bool {
    let mut needs = deps.has_forward_ovc_dep || deps.has_unknown_path_dep || deps.has_unresolved_var_read;

    for pref in &deps.path_refs {
        let is_length_fn = matches!(
            pref.kind,
            PathDependencyKind::ContentLength | PathDependencyKind::ValueLength
        );
        let is_fwd_like = matches!(
            pref.direction,
            DependencyDirection::Forward
                | DependencyDirection::Enclosing
                | DependencyDirection::Unknown
        );
        for &tid in &pref.target_nodes {
            let tslot = tid.0 as usize;
            let tgt_susp = can_suspend_refined.get(tslot).copied().unwrap_or(false);
            if tgt_susp {
                needs = true;
            }
            if is_length_fn {
                let tgt_offset_dep = bit_offset_sensitive.get(tslot).copied().unwrap_or(true);
                let tgt_has_ovc = ovc_sets.get(tslot).is_some_and(|s| !s.is_empty());
                if (is_fwd_like && (tgt_offset_dep || tgt_has_ovc || tgt_susp))
                    || (!is_fwd_like && tgt_susp)
                {
                    deps.has_forward_length_dep = true;
                    needs = true;
                }
            }
        }
        if is_length_fn && pref.target_nodes.is_empty() {
            deps.has_forward_length_dep = true;
            needs = true;
        }
    }

    for &slot in &deps.var_reads {
        let writers = var_writers
            .get(slot.0 as usize)
            .map_or(&[][..], Vec::as_slice);
        if var_read_may_suspend(dfs, reader_id, writers, can_suspend_refined) {
            needs = true;
        }
    }

    needs
}

/// Lowers per-term expression plans ([`TermExprPlan`]) and dependency-guided suspension metadata
/// ([`SuspensionPlan`]) once during schema compilation.
#[must_use]
pub(crate) fn lower_expr_and_suspension_plans(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    variable_map: &VariableMap,
    slot_len: usize,
) -> (Vec<TermExprPlan>, Vec<SuspensionPlan>, bool) {
    if slot_len == 0 {
        return (Vec::new(), Vec::new(), false);
    }

    let dfs = build_static_dfs_info(root_element_id, terms, slot_len);

    let mut bit_visiting = vec![false; slot_len];
    let mut bit_computed = vec![false; slot_len];
    let mut bit_offset_sensitive = vec![false; slot_len];
    for term in terms {
        let _ = compute_bit_offset_sensitivity(
            terms,
            term.id,
            0,
            &mut bit_visiting,
            &mut bit_computed,
            &mut bit_offset_sensitive,
        );
    }

    // Pass 1: resolve direct VarSlots on every term so var_writers is known before path walking.
    let mut expr_plans = vec![TermExprPlan::default(); slot_len];
    for term in terms {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        if let Some(DfdlProp::Expression(ref len_expr)) = term.properties.length_prop {
            if let ExprAst::Variable(ref qn) = len_expr.ast {
                ep.direct_length_var =
                    resolve_var_expr_slot(root_element_id, terms, term, variable_map, qn);
            }
        }
        ep.set_var_slots = term
            .properties
            .set_variables_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
        ep.nvi_var_slots = term
            .properties
            .new_variable_instances_compiled
            .iter()
            .map(|(qn, _, _)| variable_map.resolve_slot(qn))
            .collect();
    }

    // Pass 2: subtree OVC nodes & variable write sets.
    let mut st_visiting = vec![false; slot_len];
    let mut st_computed = vec![false; slot_len];
    let mut ovc_sets = vec![Vec::new(); slot_len];
    let mut write_sets = vec![Vec::new(); slot_len];
    for term in terms {
        collect_subtree_ovc_and_writes(
            terms,
            term.id,
            &expr_plans,
            &mut st_visiting,
            &mut st_computed,
            &mut ovc_sets,
            &mut write_sets,
        );
    }
    let var_writers = collect_var_writers(terms, &expr_plans, variable_map);

    // Pass 3: analyze OVC, setVariable, and dynamic property ASTs per term.
    let mut local_susp_candidates = vec![false; slot_len];
    let mut unparsed_dyn_flags = vec![false; slot_len];
    let mut has_any_unparsed_expr = false;
    let mut dyn_deps_per_term: Vec<Vec<ExprDependencies>> = vec![Vec::new(); slot_len];
    let mut suspensions = vec![SuspensionPlan::default(); slot_len];
    for term in terms {
        let slot = term.id.0 as usize;
        let Some(ep) = expr_plans.get_mut(slot) else {
            continue;
        };
        let Some(sp) = suspensions.get_mut(slot) else {
            continue;
        };
        sp.content_depends_on_bit_offset = bit_offset_sensitive.get(slot).copied().unwrap_or(false);
        sp.subtree_ovc_nodes = ovc_sets.get(slot).cloned().unwrap_or_default();
        sp.writes_vars = write_sets.get(slot).cloned().unwrap_or_default();

        if let Some(ref ovc_prop) = term.properties.output_value_calc_prop {
            if let Some(ast) = parse_ovc_ast(ovc_prop) {
                let deps = analyze_expr_ast(
                    &ast,
                    root_element_id,
                    terms,
                    &dfs,
                    term,
                    variable_map,
                    &ovc_sets,
                );
                extend_unique(&mut sp.reads_vars, &deps.var_reads);
                sp.uses_length_fn |= deps.uses_length_fn;
                sp.has_unknown_dep |= deps.has_unknown_path_dep || deps.has_unresolved_var_read;
                for pref in &deps.path_refs {
                    if matches!(
                        pref.direction,
                        DependencyDirection::Forward
                            | DependencyDirection::Enclosing
                            | DependencyDirection::Unknown
                    ) {
                        extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                    }
                }
                ep.ovc_deps = Some(deps);
            } else if let Some(u) = unparsed_dyn_flags.get_mut(slot) {
                *u = true;
                has_any_unparsed_expr = true;
                sp.has_unknown_dep = true;
            }
        }

        for (_, ast_opt, raw) in &term.properties.set_variables_compiled {
            let deps = if let Some(ast) = ast_opt {
                analyze_expr_ast(
                    ast,
                    root_element_id,
                    terms,
                    &dfs,
                    term,
                    variable_map,
                    &ovc_sets,
                )
            } else {
                if crate::expr::PropertySyntax::parse_expression_body(raw)
                    .ok()
                    .flatten()
                    .is_some()
                {
                    has_any_unparsed_expr = true;
                }
                ExprDependencies::default()
            };
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            sp.uses_length_fn |= deps.uses_length_fn;
            sp.has_unknown_dep |= deps.has_unknown_path_dep || deps.has_unresolved_var_read;
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            ep.set_var_deps.push(deps);
        }

        let (dyn_asts, has_unparsed) = collect_dynamic_prop_asts(term);
        if has_unparsed {
            if let Some(u) = unparsed_dyn_flags.get_mut(slot) {
                *u = true;
            }
            has_any_unparsed_expr = true;
            sp.has_unknown_dep = true;
        }
        for ast in &dyn_asts {
            let deps = analyze_expr_ast(
                ast,
                root_element_id,
                terms,
                &dfs,
                term,
                variable_map,
                &ovc_sets,
            );
            extend_unique(&mut ep.dynamic_prop_var_reads, &deps.var_reads);
            extend_unique(&mut sp.reads_vars, &deps.var_reads);
            ep.dynamic_prop_has_length_fn |= deps.uses_length_fn;
            sp.uses_length_fn |= deps.uses_length_fn;
            ep.dynamic_prop_has_forward_dep |= deps.has_forward_path_dep
                || deps.has_unknown_path_dep
                || deps.has_unresolved_var_read;
            sp.has_unknown_dep |= deps.has_unknown_path_dep || deps.has_unresolved_var_read;
            for pref in &deps.path_refs {
                if matches!(
                    pref.direction,
                    DependencyDirection::Forward
                        | DependencyDirection::Enclosing
                        | DependencyDirection::Unknown
                ) {
                    extend_unique(&mut sp.forward_target_nodes, &pref.target_nodes);
                }
            }
            if let Some(dyn_list) = dyn_deps_per_term.get_mut(slot) {
                dyn_list.push(deps);
            }
        }
    }

    // Pass 4: fixed-point propagation for refined suspension reachability & subtree reads/targets.
    let mut can_suspend_refined = vec![false; slot_len];
    let mut changed = true;
    while changed {
        changed = false;
        for term in terms {
            let slot = term.id.0 as usize;
            let mut term_susp = unparsed_dyn_flags.get(slot).copied().unwrap_or(false);
            if let Some(ep) = expr_plans.get_mut(slot) {
                if let Some(ref mut ovc) = ep.ovc_deps {
                    term_susp |= deps_require_suspension(
                        term.id,
                        ovc,
                        &dfs,
                        &var_writers,
                        &bit_offset_sensitive,
                        &ovc_sets,
                        &can_suspend_refined,
                    );
                }
                for sv_dep in &mut ep.set_var_deps {
                    term_susp |= deps_require_suspension(
                        term.id,
                        sv_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_sensitive,
                        &ovc_sets,
                        &can_suspend_refined,
                    );
                }
                for &vs in &ep.dynamic_prop_var_reads {
                    let writers = var_writers.get(vs.0 as usize).map_or(&[][..], Vec::as_slice);
                    if var_read_may_suspend(&dfs, term.id, writers, &can_suspend_refined) {
                        term_susp = true;
                    }
                }
                term_susp |= ep.dynamic_prop_has_forward_dep;
            }
            if let Some(dyn_deps) = dyn_deps_per_term.get_mut(slot) {
                for dyn_dep in dyn_deps {
                    term_susp |= deps_require_suspension(
                        term.id,
                        dyn_dep,
                        &dfs,
                        &var_writers,
                        &bit_offset_sensitive,
                        &ovc_sets,
                        &can_suspend_refined,
                    );
                }
            }
            if let Some(lsc) = local_susp_candidates.get_mut(slot) {
                *lsc = term_susp;
            }

            let children: Vec<NodeId> = match &term.kind {
                TermKind::Element(el) => match el.type_ir {
                    CompiledType::Complex(cid) => alloc::vec![cid],
                    CompiledType::Simple(_) => Vec::new(),
                },
                TermKind::Sequence(seq) => seq.members.clone(),
                TermKind::Choice(ch) => ch.branches.clone(),
                TermKind::GroupRef(gid) => alloc::vec![*gid],
            };
            for child_id in children {
                let cslot = child_id.0 as usize;
                if can_suspend_refined.get(cslot).copied().unwrap_or(false) {
                    term_susp = true;
                }
                let child_reads = suspensions
                    .get(cslot)
                    .map(|cs| cs.reads_vars.clone())
                    .unwrap_or_default();
                let child_targets = suspensions
                    .get(cslot)
                    .map(|cs| cs.forward_target_nodes.clone())
                    .unwrap_or_default();
                let child_uses_len = suspensions.get(cslot).is_some_and(|cs| cs.uses_length_fn);
                let child_unk = suspensions.get(cslot).is_some_and(|cs| cs.has_unknown_dep);
                if let Some(sp) = suspensions.get_mut(slot) {
                    let prev_r = sp.reads_vars.len();
                    let prev_t = sp.forward_target_nodes.len();
                    let prev_u = sp.uses_length_fn;
                    let prev_k = sp.has_unknown_dep;
                    extend_unique(&mut sp.reads_vars, &child_reads);
                    extend_unique(&mut sp.forward_target_nodes, &child_targets);
                    sp.uses_length_fn |= child_uses_len;
                    sp.has_unknown_dep |= child_unk;
                    if sp.reads_vars.len() != prev_r
                        || sp.forward_target_nodes.len() != prev_t
                        || sp.uses_length_fn != prev_u
                        || sp.has_unknown_dep != prev_k
                    {
                        changed = true;
                    }
                }
            }

            if let Some(cur) = can_suspend_refined.get_mut(slot) {
                if term_susp && !*cur {
                    *cur = true;
                    changed = true;
                }
            }
            if let Some(sp) = suspensions.get_mut(slot) {
                sp.can_suspend_refined = can_suspend_refined.get(slot).copied().unwrap_or(false);
            }
        }
    }

    (expr_plans, suspensions, has_any_unparsed_expr)
}
