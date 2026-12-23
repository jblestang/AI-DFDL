//! Multi-context static DFS ordering, path resolution, and bit-offset sensitivity.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dfdl_core::expr::ast::{BinaryOp, ExprAst};
use dfdl_core::expr::path::InfosetPath;
use dfdl_core::expr::variables::VariableMap;
use dfdl_sir::semantic::{BoundExprOp, DependencyDirection, Requirement, StaticExprType, VarSlot};
use dfdl_sir::types::{AlignmentKind, NodeId, Representation, SequenceKind};
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::limits::{MAX_COMPILE_GRAPH_DEPTH, MAX_COMPILE_NODE_CONTEXTS};
use dfdl_types::UnqualifiedPathStepPolicy;

use crate::ir::path_match::{collect_direct_child_element_ids, find_term};
use crate::ir::{CompiledTerm, CompiledType, TermKind};

use super::push_unique;

/// Compact multi-context static structural index built once during Semantic IR lowering.
///
/// Indexes every `NodeId` slot (`0..slot_len`) with all distinct enclosing element/term stacks
/// observed during DFS, pre/post-order visit ticks (`0`-based), unordered sequence flags,
/// and repeating-scope flags.
///
/// # Invariants
///
/// - Every visited `slot` satisfies `min_enter_order[slot] <= max_enter_order[slot] < max_exit_order[slot]`.
/// - Unvisited `slot`s retain `min_enter_order[slot] == usize::MAX` and `max_exit_order[slot] == 0`.
/// - `context_overflow` is downward-closed across all child edges (`Element`, `Sequence`, `Choice`, `GroupRef`).
pub(super) struct StaticDfsInfo {
    /// Distinct enclosing element `NodeId` stacks reaching each term (each capped at `MAX_COMPILE_NODE_CONTEXTS`).
    ///
    /// Every stack is ordered root-to-leaf and includes the term itself when it is an element.
    pub(super) elem_contexts: Vec<Vec<Vec<NodeId>>>,
    /// First root-reachable enclosing element `NodeId` stack per term (empty if detached from root).
    ///
    /// Captured immediately after Pass A (`root_element_id`) before any detached-term fallback runs.
    pub(super) primary_elem_contexts: Vec<Vec<NodeId>>,
    /// Distinct enclosing term `NodeId` stacks (including sequences, choices, and group refs) per term.
    ///
    /// Used in `classify_direction` to compute the lowest common ancestor (LCA) term between nodes.
    pub(super) term_contexts: Vec<Vec<Vec<NodeId>>>,
    /// `true` when context enumeration hit `MAX_COMPILE_NODE_CONTEXTS` on this node or an ancestor.
    ///
    /// Closed downward by `propagate_context_overflow`.
    pub(super) context_overflow: Vec<bool>,
    /// Minimum DFS pre-order enter tick across all visits (`usize::MAX` if never visited).
    ///
    /// Represents the earliest document-order entry point of the term across all reuse contexts.
    pub(super) min_enter_order: Vec<usize>,
    /// Maximum DFS pre-order enter tick across all visits (`0` if never visited).
    ///
    /// Represents the latest document-order entry point of the term across all reuse contexts.
    pub(super) max_enter_order: Vec<usize>,
    /// Maximum DFS post-order exit tick across all visits (`0` if never visited).
    ///
    /// Used in `var_read_suspension_req` to verify whether a variable writer exits strictly before a reader.
    pub(super) max_exit_order: Vec<usize>,
    /// `true` when the node is a `Sequence` with `SequenceKind::Unordered`.
    ///
    /// Checked at the LCA term in `classify_direction` to mark unordered siblings as `Unknown`.
    pub(super) is_unordered: Vec<bool>,
    /// `true` when any enclosing ancestor element has `max_occurs > 1` or `unbounded`.
    ///
    /// Indicates that a variable write inside this term can execute multiple times across array iterations.
    pub(super) is_repeating: Vec<bool>,
}

/// Builds per-node multi-context ancestor stacks, DFS pre/post-order intervals, unordered flags,
/// and repeating flags, bounded by [`MAX_COMPILE_GRAPH_DEPTH`] and [`MAX_COMPILE_NODE_CONTEXTS`].
///
/// Runs a primary DFS from `root_element_id` first, records `primary_elem_contexts` from that
/// root-reachable pass, then performs a fallback pass over any detached terms (such as standalone
/// unit-test fixtures) while shielding root-reachable nodes from detached context pollution, and
/// finally propagates `context_overflow` flags downward.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId`.
/// - `terms`: Compiled HIR term arena slice indexed by `NodeId.0`.
/// - `slot_len`: Number of `NodeId` slots (`max_id + 1`).
///
/// # Returns
///
/// Populated `StaticDfsInfo` across all `slot_len` slots.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` if recursion depth exceeds
/// `MAX_COMPILE_GRAPH_DEPTH`.
pub(super) fn build_static_dfs_info(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    slot_len: usize,
) -> DFDLResult<StaticDfsInfo> {
    // Initialize `min_enter_order` with `usize::MAX` as the unvisited sentinel.
    let mut info = StaticDfsInfo {
        elem_contexts: vec![Vec::new(); slot_len],
        primary_elem_contexts: vec![Vec::new(); slot_len],
        term_contexts: vec![Vec::new(); slot_len],
        context_overflow: vec![false; slot_len],
        min_enter_order: vec![usize::MAX; slot_len],
        max_enter_order: vec![0; slot_len],
        max_exit_order: vec![0; slot_len],
        is_unordered: vec![false; slot_len],
        is_repeating: vec![false; slot_len],
    };
    // Scratch cycle-guard bitset and ancestor stacks shared across both DFS passes.
    let mut dfs_state = DfsCollectState {
        terms,
        elem_stack: Vec::new(),
        term_stack: Vec::new(),
        visiting: vec![false; slot_len],
        skip_root_reachable: None,
        clock: 0usize,
        info: &mut info,
    };

    // Pass A: walk the live schema graph starting at `root_element_id`.
    collect_dfs_recursive(&mut dfs_state, root_element_id, false, 0)?;

    // Snapshot nodes reachable from root so detached schema fragments cannot
    // pollute live nodes with spurious multi-context intervals, and capture
    // primary element ancestor stacks from the root-reachable pass.
    let root_reachable: Vec<bool> = dfs_state
        .info
        .min_enter_order
        .iter()
        .map(|&ord| ord != usize::MAX)
        .collect();
    for (slot, reachable) in root_reachable.iter().copied().enumerate() {
        if reachable {
            // Pick the first root-reachable context stack as the canonical primary element context.
            if let (Some(dst), Some(first_ctx)) = (
                dfs_state.info.primary_elem_contexts.get_mut(slot),
                dfs_state
                    .info
                    .elem_contexts
                    .get(slot)
                    .and_then(|v| v.first()),
            ) {
                *dst = first_ctx.clone();
            }
        }
    }

    // Also cover detached terms added directly in unit tests that are not reachable from root.
    dfs_state.skip_root_reachable = Some(&root_reachable);
    for term in terms {
        let slot = term.id.0 as usize;
        if dfs_state
            .info
            .min_enter_order
            .get(slot)
            .copied()
            .unwrap_or(usize::MAX)
            == usize::MAX
        {
            // Pass `Some(&root_reachable)` so detached roots stop before re-entering live subtrees.
            collect_dfs_recursive(&mut dfs_state, term.id, false, 0)?;
        }
    }

    // Propagate overflow markers downward so truncated descendants conservatively report `Unknown`.
    propagate_context_overflow(terms, &mut info);
    Ok(info)
}

/// Propagates `context_overflow` from any overflowed ancestor term down to all reachable
/// descendants whose 17th+ parent context was truncated prior to recursion.
///
/// When `collect_dfs_recursive` encounters a `(MAX_COMPILE_NODE_CONTEXTS + 1)`-th distinct
/// stack on a reused group or element, it marks `context_overflow[slot] = true` and stops
/// recursing along that path. Propagating the flag downward ensures every descendant whose
/// relative ordering could depend on that truncated context also classifies conservatively as
/// `DependencyDirection::Unknown`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `info`: Mutable `StaticDfsInfo` whose `context_overflow` bitset is closed under child edges.
fn propagate_context_overflow(terms: &[CompiledTerm], info: &mut StaticDfsInfo) {
    // Seed worklist with all nodes directly marked overflowed during DFS.
    let mut worklist = Vec::new();
    for term in terms {
        if info
            .context_overflow
            .get(term.id.0 as usize)
            .copied()
            .unwrap_or(false)
        {
            worklist.push(term.id);
        }
    }
    // Pop elements up the overflow worklist until all reachable descendants are marked.
    while let Some(nid) = worklist.pop() {
        // Missing nodes in fragmented arenas are skipped cleanly.
        let Some(term) = find_term(terms, nid) else {
            continue;
        };
        // Enqueue each child only once upon transitioning from `false` to `true`.
        let mut enqueue_child = |cid: NodeId| {
            let cslot = cid.0 as usize;
            if let Some(ov) = info.context_overflow.get_mut(cslot) {
                if !*ov {
                    *ov = true;
                    worklist.push(cid);
                }
            }
        };
        match &term.kind {
            // Complex elements propagate overflow to their underlying complex-type group/sequence.
            TermKind::Element(el) => {
                if let CompiledType::Complex(cid) = el.type_ir {
                    enqueue_child(cid);
                }
            }
            // Sequences propagate overflow to every member term in order.
            TermKind::Sequence(seq) => {
                for &mid in &seq.members {
                    enqueue_child(mid);
                }
            }
            // Choices propagate overflow to every alternative branch.
            TermKind::Choice(ch) => {
                for &bid in &ch.branches {
                    enqueue_child(bid);
                }
            }
            // Group references forward overflow directly to the referenced group definition.
            TermKind::GroupRef(tid) => enqueue_child(*tid),
        }
    }
}

/// Recursively traverses `term_id` in document order to record ancestor stacks, DFS enter/exit
/// ticks, repeating-scope membership, and `sequenceKind="unordered"` markers.
///
/// Unlike a single-visit DFS, this traversal revisits shared nodes (`xs:group` or global types)
/// once per distinct `(elem_stack, term_stack)` context up to `MAX_COMPILE_NODE_CONTEXTS`,
/// widening `min_enter_order`, `max_enter_order`, and `max_exit_order` across all call sites.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Current schema term `NodeId` being entered.
/// - `in_repeating_scope`: `true` if any strict ancestor element has `maxOccurs > 1` or `unbounded`.
/// - `depth`: Current recursion depth (`0`-based), checked against `MAX_COMPILE_GRAPH_DEPTH`.
/// - `elem_stack`: Active stack of enclosing `TermKind::Element` `NodeId`s (including `term_id` if element).
/// - `term_stack`: Active stack of all enclosing `NodeId`s (elements, sequences, choices, group refs).
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `skip_root_reachable`: Optional mask used in detached-fragment fallback to skip live nodes.
/// - `clock`: Monotonic DFS pre/post-order tick counter.
/// - `info`: Output `StaticDfsInfo` accumulator.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ImplementationLimit` when `depth > MAX_COMPILE_GRAPH_DEPTH`.
/// Mutable traversal state for [`collect_dfs_recursive`].
struct DfsCollectState<'a> {
    terms: &'a [CompiledTerm],
    elem_stack: Vec<NodeId>,
    term_stack: Vec<NodeId>,
    visiting: Vec<bool>,
    skip_root_reachable: Option<&'a [bool]>,
    clock: usize,
    info: &'a mut StaticDfsInfo,
}

fn collect_dfs_recursive(
    state: &mut DfsCollectState<'_>,
    term_id: NodeId,
    in_repeating_scope: bool,
    depth: usize,
) -> DFDLResult<()> {
    // Guard against cyclic or pathologically deep schema graphs exceeding `MAX_COMPILE_GRAPH_DEPTH`.
    if depth > MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH during expression DFS",
        ));
    }
    let slot = term_id.0 as usize;
    // During detached-fragment traversal, do not re-enter nodes already visited from root.
    if state
        .skip_root_reachable
        .and_then(|rr| rr.get(slot).copied())
        .unwrap_or(false)
    {
        return Ok(());
    }
    // Break active cycles cleanly without infinite recursion.
    if state.visiting.get(slot).copied().unwrap_or(true) {
        return Ok(());
    }
    // Missing `NodeId` (detached or pruned term) is ignored cleanly.
    let Some(term) = find_term(state.terms, term_id) else {
        return Ok(());
    };

    // Record the term on `term_stack` unconditionally and on `elem_stack` only when it is an element,
    // because XPath `..` / `.` steps navigate across element ancestors rather than anonymous groups.
    state.term_stack.push(term_id);
    let is_elem = matches!(term.kind, TermKind::Element(_));
    if is_elem {
        state.elem_stack.push(term_id);
    }

    // `min_enter_order != usize::MAX` indicates the node has been entered at least once before.
    let already_visited = state
        .info
        .min_enter_order
        .get(slot)
        .copied()
        .unwrap_or(usize::MAX)
        != usize::MAX;
    // Check if the exact `(term_stack, elem_stack)` pair was already recorded at this term.
    let term_ctx_known = state
        .info
        .term_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(&state.term_stack));
    let elem_ctx_known = state
        .info
        .elem_contexts
        .get(slot)
        .is_some_and(|ctxs| ctxs.contains(&state.elem_stack));

    // Skip redundant traversal if this exact context path was already explored.
    if already_visited && term_ctx_known && elem_ctx_known {
        // Pop stacks in reverse push order before returning early.
        if is_elem {
            let _ = state.elem_stack.pop();
        }
        let _ = state.term_stack.pop();
        return Ok(());
    }

    // Record both stacks up to `MAX_COMPILE_NODE_CONTEXTS`; overflow stops recursion at this node.
    let mut overflowed = false;
    if let Some(t_ctxs) = state.info.term_contexts.get_mut(slot) {
        // Append unseen term ancestor stack while capacity remains under `MAX_COMPILE_NODE_CONTEXTS`.
        if !t_ctxs.contains(&state.term_stack) {
            if t_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                t_ctxs.push(state.term_stack.clone());
            } else {
                // Exceeded max distinct term stacks; trigger conservative degradation below.
                overflowed = true;
            }
        }
    }
    if let Some(e_ctxs) = state.info.elem_contexts.get_mut(slot) {
        // Append unseen element ancestor stack while capacity remains under `MAX_COMPILE_NODE_CONTEXTS`.
        if !e_ctxs.contains(&state.elem_stack) {
            if e_ctxs.len() < MAX_COMPILE_NODE_CONTEXTS {
                e_ctxs.push(state.elem_stack.clone());
            } else {
                // Exceeded max distinct enclosing element stacks; mark overflow.
                overflowed = true;
            }
        }
    }
    if overflowed {
        // Flag overflow on this node; `propagate_context_overflow` later closes it over descendants.
        if let Some(ov) = state.info.context_overflow.get_mut(slot) {
            *ov = true;
        }
        // Unwind stacks pushed on entry before aborting this branch.
        if is_elem {
            let _ = state.elem_stack.pop();
        }
        let _ = state.term_stack.pop();
        return Ok(());
    }

    // Mark active on the current DFS path so cyclic schema references terminate cleanly.
    if let Some(v) = state.visiting.get_mut(slot) {
        *v = true;
    }

    // Determine whether this element itself repeats (`maxOccurs > 1` or `unbounded`) so its
    // descendants are marked `in_repeating_scope`.
    let this_repeating = match &term.kind {
        // `max_occurs == None` denotes XSD `maxOccurs="unbounded"`.
        TermKind::Element(el) => el.max_occurs.is_none() || el.max_occurs.is_some_and(|m| m > 1),
        _ => false,
    };
    let next_repeating = in_repeating_scope || this_repeating;

    // Assign pre-order enter tick and update interval bounds, repeating, and unordered flags.
    let enter_tick = state.clock;
    // Saturating increment prevents wraparound on pathological multi-context reuse graphs.
    state.clock = state.clock.saturating_add(1);
    if let Some(e) = state.info.min_enter_order.get_mut(slot) {
        // Take minimum across all contexts so `tgt_max < src_min` checks the earliest source site.
        *e = (*e).min(enter_tick);
    }
    if let Some(e) = state.info.max_enter_order.get_mut(slot) {
        // Take maximum across all contexts so `tgt_min > src_max` checks the latest source site.
        *e = (*e).max(enter_tick);
    }
    if let Some(r) = state.info.is_repeating.get_mut(slot) {
        // Track whether a strict ancestor repeats (used to detect variable overwrite hazards).
        *r = *r || in_repeating_scope;
    }
    if let Some(u) = state.info.is_unordered.get_mut(slot) {
        // Record `sequenceKind="unordered"` so LCA checks degrade relative sibling order to `Unknown`.
        if matches!(term.kind, TermKind::Sequence(_))
            && term.properties.sequence_kind == SequenceKind::Unordered
        {
            *u = true;
        }
    }

    // Recurse into child terms in document order.
    // Increment depth using saturating arithmetic before descending into child terms.
    let next_depth = depth.saturating_add(1);
    match &term.kind {
        // Recurse into complex element body; simple elements are leaves in the term graph.
        TermKind::Element(el) => {
            if let CompiledType::Complex(cid) = el.type_ir {
                collect_dfs_recursive(state, cid, next_repeating, next_depth)?;
            }
        }
        // Visit sequence members left-to-right to preserve document evaluation order ticks.
        TermKind::Sequence(seq) => {
            for &member_id in &seq.members {
                collect_dfs_recursive(state, member_id, next_repeating, next_depth)?;
            }
        }
        // Visit all choice branches; overlapping/non-disjoint ticks are resolved via interval bounds.
        TermKind::Choice(ch) => {
            for &branch_id in &ch.branches {
                collect_dfs_recursive(state, branch_id, next_repeating, next_depth)?;
            }
        }
        // Follow group reference target in the caller's repeating/element scope.
        TermKind::GroupRef(target_id) => {
            collect_dfs_recursive(state, *target_id, next_repeating, next_depth)?;
        }
    }

    // Assign post-order exit tick and unwind active stacks/visiting state.
    let exit_tick = state.clock;
    state.clock = state.clock.saturating_add(1);
    if let Some(x) = state.info.max_exit_order.get_mut(slot) {
        // Track the latest exit tick across contexts to check whether a variable writer precedes a reader.
        *x = (*x).max(exit_tick);
    }
    // Pop element stack first (mirroring push order), then term stack, then clear active cycle guard.
    if is_elem {
        let _ = state.elem_stack.pop();
    }
    let _ = state.term_stack.pop();
    if let Some(v) = state.visiting.get_mut(slot) {
        *v = false;
    }
    Ok(())
}

/// Statically resolves `path` starting from all recorded enclosing element stacks of `source_term`,
/// applying namespace and `unqualified_path_step_policy` rules.
///
/// Walks each step of `path` across active element-context stacks: relative paths seed from
/// every `dfs.elem_contexts[source_term.id]`, whereas absolute paths seed from `[root_element_id]`
/// and verify the leading root element name step. Multi-branch choices or reused groups can fan
/// out into multiple candidate stacks, bounded by `MAX_COMPILE_NODE_CONTEXTS`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `root_element_id`: Schema root element `NodeId`.
/// - `dfs`: Precomputed multi-context DFS info.
/// - `source_term`: Schema term owning the expression containing `path`.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings for step QName matching.
/// - `policy`: Schema `dfdl:unqualifiedPathStepPolicy` setting.
/// - `path`: Parsed `InfosetPath` to resolve.
///
/// # Returns
///
/// A tuple `(targets, has_predicate, ok)` where:
/// - `targets`: Deduplicated matching element `NodeId`s (empty on failure).
/// - `has_predicate`: `true` if any step has an index or expression predicate.
/// - `ok`: `true` iff at least one target resolved without hitting `context_overflow` or stack cap.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions and Unqualified Path Step Policy)
pub(super) fn resolve_static_path(
    terms: &[CompiledTerm],
    root_element_id: NodeId,
    dfs: &StaticDfsInfo,
    source_term: &CompiledTerm,
    ns_env: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
    path: &InfosetPath,
) -> (Vec<NodeId>, bool, bool) {
    let steps = path.steps();
    // Any index (`[1]`) or filter predicate (`[x = 1]`) introduces dynamic selection.
    let has_predicate = steps
        .iter()
        .any(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
    // Empty path has no target nodes and cannot be statically resolved.
    if steps.is_empty() {
        return (Vec::new(), has_predicate, false);
    }
    // Missing root element prevents absolute or fallback path navigation.
    let Some(root) = find_term(terms, root_element_id) else {
        return (Vec::new(), has_predicate, false);
    };

    // Carry forward any context overflow already recorded on the referencing term.
    let mut source_overflow = dfs
        .context_overflow
        .get(source_term.id.0 as usize)
        .copied()
        .unwrap_or(false);
    let mut active_stacks: Vec<Vec<NodeId>> = Vec::new();
    let mut idx = 0usize;

    // Seed relative paths with every non-empty enclosing element context reaching `source_term`.
    if !path.is_absolute() {
        if let Some(ctxs) = dfs.elem_contexts.get(source_term.id.0 as usize) {
            // Deduplicate identical ancestor stacks across multiple term-level visits.
            for ctx in ctxs {
                if !ctx.is_empty() && !active_stacks.contains(ctx) {
                    active_stacks.push(ctx.clone());
                }
            }
        }
    }
    // Absolute paths (or detached relative paths without enclosing element contexts) start at root.
    if active_stacks.is_empty() {
        // Initialize stack with `[root.id]` representing the document root element.
        active_stacks.push(vec![root.id]);
        if path.is_absolute() {
            if let Some(first) = steps.first() {
                // Strip any lexical prefix stored on `root.name.local_name` before matching.
                let clean_root = root
                    .name
                    .local_name
                    .split(':')
                    .next_back()
                    .unwrap_or(&root.name.local_name);
                // Verify both local name and namespace/policy match the document root element.
                if first.local_name() == clean_root
                    && crate::ir::path_match::step_matches_element_term(first, root, ns_env, policy)
                {
                    // Leading `/root` step matched; advance to step index 1.
                    idx = 1;
                } else if !first.is_self() && !first.is_parent() {
                    // Absolute path's leading step does not match the root element.
                    return (Vec::new(), has_predicate, false);
                }
            }
        }
    }

    // Fast exit when `/root` alone exhausted all steps.
    if idx == steps.len() {
        let mut targets = Vec::new();
        // Extract the final element `NodeId` from each surviving stack.
        for s in &active_stacks {
            if let Some(&top) = s.last() {
                push_unique(&mut targets, top);
            }
        }
        let is_empty = targets.is_empty();
        return (targets, has_predicate, !is_empty && !source_overflow);
    }

    // Advance step-by-step across all active element ancestor stacks.
    // Reused scratch buffer guarding against cyclic group-ref penetration in child lookup.
    let mut visited = Vec::new();
    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };
        // `.` keeps the current element stack unchanged.
        if step.is_self() {
            // Advance past `.` without modifying `active_stacks`.
            idx = idx.saturating_add(1);
            continue;
        }
        // `..` pops one element from each stack while clamping at the root element (`len == 1`).
        if step.is_parent() {
            let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
            for s in active_stacks {
                let mut popped = s;
                // Keep `[root_id]` intact if `..` is evaluated at or above the document root.
                if popped.len() > 1 {
                    let _ = popped.pop();
                }
                if !next_stacks.contains(&popped) {
                    next_stacks.push(popped);
                }
            }
            active_stacks = next_stacks;
            idx = idx.saturating_add(1);
            continue;
        }
        // Named child step: expand direct child elements (penetrating sequences, choices, and group refs).
        let mut next_stacks: Vec<Vec<NodeId>> = Vec::new();
        let mut child_ids = Vec::new();
        for stack in &active_stacks {
            let Some(&cur_id) = stack.last() else {
                continue;
            };
            // Reuse scratch buffers per parent element when searching direct element children.
            visited.clear();
            child_ids.clear();
            collect_direct_child_element_ids(
                &crate::ir::path_match::ChildElementQuery {
                    terms,
                    step,
                    in_scope_namespaces: ns_env,
                    policy,
                },
                cur_id,
                true,
                &mut visited,
                &mut child_ids,
            );
            // Extend every matching child onto its parent stack, preserving multi-branch ambiguity.
            for &cid in &child_ids {
                let mut next = stack.clone();
                next.push(cid);
                if !next_stacks.contains(&next) {
                    // Cap expanded stacks to prevent combinatorial explosion across choices.
                    if next_stacks.len() < MAX_COMPILE_NODE_CONTEXTS {
                        next_stacks.push(next);
                    } else {
                        source_overflow = true;
                    }
                }
            }
        }
        // Dead path step: no active context matched any child element.
        if next_stacks.is_empty() {
            return (Vec::new(), has_predicate, false);
        }
        active_stacks = next_stacks;
        idx = idx.saturating_add(1);
    }

    // Collect deduplicated leaf element NodeIds from all surviving stacks.
    let mut targets = Vec::new();
    for s in &active_stacks {
        if let Some(&top) = s.last() {
            push_unique(&mut targets, top);
        }
    }
    // Resolution succeeds only if at least one target matched without context truncation.
    if targets.is_empty() {
        (Vec::new(), has_predicate, false)
    } else {
        (targets, has_predicate, !source_overflow)
    }
}

/// Classifies relative evaluation direction from `source_id` to `target_id` across all recorded contexts.
///
/// Enforces sound multi-context ordering:
/// 1. Same `NodeId` returns `DependencyDirection::SelfRef`.
/// 2. Context overflow on either endpoint degrades to `Unknown`.
/// 3. Any pair of `(source_ctx, target_ctx)` whose lowest common ancestor (LCA) is an unordered
///    sequence (`sequenceKind="unordered"`) degrades to `Unknown`.
/// 4. Ancestor element containment across all source contexts returns `Enclosing` (partial
///    containment returns `Unknown`).
/// 5. Disjoint DFS enter-order intervals classify `Backward` (`tgt_max < src_min`) or
///    `Forward` (`tgt_min > src_max`); overlapping intervals return `Unknown`.
///
/// # Arguments
///
/// - `dfs`: Precomputed multi-context DFS info.
/// - `source_id`: Term owning the referencing expression.
/// - `target_id`: Resolved target element `NodeId`.
///
/// # Returns
///
/// Conservative `DependencyDirection` valid across every static schema context.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparsing and Suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Forward References)
pub(super) fn classify_direction(
    dfs: &StaticDfsInfo,
    source_id: NodeId,
    target_id: NodeId,
) -> DependencyDirection {
    // Referencing the term itself (`.` / self step).
    if source_id == target_id {
        return DependencyDirection::SelfRef;
    }
    let src_slot = source_id.0 as usize;
    let tgt_slot = target_id.0 as usize;
    // Context overflow means at least one occurrence path was truncated, so ordering is unknown.
    if dfs.context_overflow.get(src_slot).copied().unwrap_or(false)
        || dfs.context_overflow.get(tgt_slot).copied().unwrap_or(false)
    {
        return DependencyDirection::Unknown;
    }

    // Check whether `target_id` appears on `source_id`'s enclosing element ancestor stacks.
    let src_elem_ctxs = dfs
        .elem_contexts
        .get(src_slot)
        .map_or(&[][..], Vec::as_slice);
    // `any_enclosing`: target wraps `source_id` in at least one context; `all_enclosing`: in all contexts.
    let any_enclosing = src_elem_ctxs.iter().any(|anc| anc.contains(&target_id));
    let all_enclosing =
        !src_elem_ctxs.is_empty() && src_elem_ctxs.iter().all(|anc| anc.contains(&target_id));

    // Check if any (source_ctx, target_ctx) LCA passes through an unordered sequence.
    if let (Some(src_ctxs), Some(tgt_ctxs)) = (
        dfs.term_contexts.get(src_slot),
        dfs.term_contexts.get(tgt_slot),
    ) {
        for src_terms in src_ctxs {
            for tgt_terms in tgt_ctxs {
                // Find length of the longest common prefix of term NodeIds (`LCA` index = `lca_len - 1`).
                let mut lca_len = 0usize;
                for (a, b) in src_terms.iter().zip(tgt_terms.iter()) {
                    if a == b {
                        lca_len = lca_len.saturating_add(1);
                    } else {
                        break;
                    }
                }
                // Any unordered sequence LCA can serialize/parse branches in arbitrary order.
                if let Some(&lca_id) = lca_len.checked_sub(1).and_then(|i| src_terms.get(i)) {
                    if dfs
                        .is_unordered
                        .get(lca_id.0 as usize)
                        .copied()
                        .unwrap_or(false)
                    {
                        return DependencyDirection::Unknown;
                    }
                }
            }
        }
    }

    // Uniform enclosing ancestor across all contexts classifies as `Enclosing`; mixed is `Unknown`.
    if all_enclosing {
        return DependencyDirection::Enclosing;
    }
    if any_enclosing {
        return DependencyDirection::Unknown;
    }

    // Compare multi-context DFS enter-order intervals `[min_enter, max_enter]`.
    // Earliest and latest enter ticks for the referencing term across all contexts.
    let src_min = dfs
        .min_enter_order
        .get(src_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let src_max = dfs.max_enter_order.get(src_slot).copied().unwrap_or(0);
    // Earliest and latest enter ticks for the target element across all contexts.
    let tgt_min = dfs
        .min_enter_order
        .get(tgt_slot)
        .copied()
        .unwrap_or(usize::MAX);
    let tgt_max = dfs.max_enter_order.get(tgt_slot).copied().unwrap_or(0);
    // Unvisited nodes (sentinel `usize::MAX`) cannot be ordered against reachable terms.
    if src_min == usize::MAX || tgt_min == usize::MAX {
        return DependencyDirection::Unknown;
    }
    // Strict interval separation across all contexts establishes global document order.
    if tgt_max < src_min {
        DependencyDirection::Backward
    } else if tgt_min > src_max {
        DependencyDirection::Forward
    } else {
        // Overlapping intervals from multi-site reuse cannot establish a single global order.
        DependencyDirection::Unknown
    }
}

/// Resolves a variable reference AST node into a [`VarSlot`] following DFDL §18 namespace rules.
///
/// First resolves `var_qname` against `ns_env` via `resolve_var_qname_in_scope`. If that direct
/// lookup misses and `var_qname` is unprefixed without an explicit namespace, falls back to the
/// in-scope `tns` prefix URI or the root element's target namespace so unqualified variable
/// references inside `targetNamespace` schemas resolve to their `VarSlot`.
///
/// # Arguments
///
/// - `root_element_id`: Schema root element `NodeId` for target-namespace fallback.
/// - `terms`: Compiled HIR term arena.
/// - `ns_env`: Active lexical `(prefix, uri)` namespace bindings for the expression's binding site.
/// - `vmap`: Schema `VariableMap` holding defined variables and their `VarSlot` indices.
/// - `var_qname`: Parsed variable `QName` from `ExprAst::Variable`.
///
/// # Returns
///
/// `Some(VarSlot)` if resolved in `vmap`, or `None` for undefined or built-in `$dfdl:*` variables.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Variables in Expressions)
pub(super) fn resolve_var_expr_slot(
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    vmap: &VariableMap,
    var_qname: &dfdl_types::QName,
) -> Option<VarSlot> {
    // Resolve lexical prefix/default-namespace QName against `ns_env`.
    let Ok((resolved_qn, has_explicit)) =
        dfdl_core::expr::fn_signatures::resolve_var_qname_in_scope(var_qname, ns_env)
    else {
        return None;
    };
    if let Some(slot) = vmap.resolve_slot(&resolved_qn) {
        return Some(slot);
    }
    // Prefixed or explicitly namespaced QNames must match their exact resolved namespace.
    if has_explicit || var_qname.prefix.is_some() {
        return None;
    }
    // Unprefixed variable fallback: reverse-scan `ns_env` so inner `tns` bindings shadow outer ones,
    // then fall back to the root element's target namespace.
    let tns = ns_env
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
        // Re-query `VariableMap` under the inferred target namespace URI without a lexical prefix.
        let tns_qn = dfdl_types::QName::with_namespace(uri, var_qname.local_name.as_str(), None);
        return vmap.resolve_slot(&tns_qn);
    }
    // Variable could not be resolved in `VariableMap`.
    None
}

/// Recognizes bounded constant-argument `dfdlx:lookAhead(offset, bits)` function calls.
///
/// # Arguments
///
/// - `ast`: Expression AST node to test.
/// - `ns_env`: Active lexical namespace bindings used to confirm `FnNamespace::Dfdlx`.
///
/// # Returns
///
/// `Some((offset, bits))` (both in bits, `0`-based `offset`) when `ast` is a 2-argument call to
/// `dfdlx:lookAhead` with non-negative integer literals satisfying `bits <= 64` and
/// `offset + bits <= 512`; otherwise `None`.
pub(super) fn match_const_lookahead(
    ast: &ExprAst,
    ns_env: &[(String, String)],
) -> Option<(usize, usize)> {
    // Only match 2-argument calls whose local function name is `lookAhead`.
    let ExprAst::FnCall { name, args } = ast else {
        return None;
    };
    if args.len() != 2 || name.local_name != "lookAhead" {
        return None;
    }
    // Verify the prefix/namespace resolves specifically to Daffodil's `dfdlx` extension namespace.
    let (ns, _) = dfdl_core::expr::fn_signatures::resolve_fn_target_static(name, ns_env);
    if ns != dfdl_core::expr::fn_signatures::FnNamespace::Dfdlx {
        return None;
    }
    // Both arguments must be constant integer literals; dynamic expressions fall back to AST eval.
    let [ExprAst::Literal(off_val), ExprAst::Literal(bits_val)] = args.as_slice() else {
        return None;
    };
    let off_i = off_val.as_i128()?;
    let bits_i = bits_val.as_i128()?;
    // Reject negative bit offsets or bit widths.
    if off_i < 0 || bits_i < 0 {
        return None;
    }
    let offset = usize::try_from(off_i).ok()?;
    let bits = usize::try_from(bits_i).ok()?;
    // Enforce single-u64 width (`<= 64` bits) and bounded lookahead window (`<= 512` bits).
    if bits > 64 || offset.saturating_add(bits) > 512 {
        return None;
    }
    Some((offset, bits))
}

/// Attempts to lower an expression AST into a zero-AST-walk [`BoundExprOp`] fast-path opcode.
///
/// Matches four hot expression patterns:
/// 1. Constant literals (`BoundExprOp::Literal`).
/// 2. Direct `$var` references resolved to a `VarSlot` (`BoundExprOp::VarSlotLoad`).
/// 3. Bounded `dfdlx:lookAhead(offset, bits)` and `xs:string`/`fn:string(dfdlx:lookAhead(...))`
///    (`BoundExprOp::LookAheadU64`).
/// 4. Self-value literal comparisons `. = literal` or `literal = .` (`BoundExprOp::SelfEqLiteral`).
///
/// # Arguments
///
/// - `ast`: Optional parsed `ExprAst`.
/// - `root_element_id`: Schema root element `NodeId` for variable namespace fallback.
/// - `terms`: Compiled HIR term arena.
/// - `ns_env`: Active lexical namespace bindings for the expression's binding site.
/// - `variable_map`: Schema `VariableMap` for O(1) slot resolution.
///
/// # Returns
///
/// `Some(BoundExprOp)` if eligible, or `None` to evaluate via the general AST interpreter.
pub(super) fn lower_bound_expr_op(
    ast: Option<&ExprAst>,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
) -> Option<BoundExprOp> {
    let ast = ast?;
    let fast_single = match ast {
        // Constant literal: zero-cost clone at evaluation time.
        ExprAst::Literal(val) => Some(BoundExprOp::Literal(val.clone())),
        // Direct `$var` lookup resolved statically to its O(1) `VarSlot`.
        ExprAst::Variable(qname) => {
            resolve_var_expr_slot(root_element_id, terms, ns_env, variable_map, qname)
                .map(BoundExprOp::VarSlotLoad)
        }
        ExprAst::FnCall { name, args } => {
            // Direct `dfdlx:lookAhead(offset, bits)` without string conversion.
            if let Some((offset, bits)) = match_const_lookahead(ast, ns_env) {
                return Some(BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string: false,
                });
            }
            // Common choice-dispatch idiom: `xs:string(dfdlx:lookAhead(offset, bits))` or `fn:string(...)`.
            if args.len() == 1 && name.local_name == "string" {
                // Confirm the `string(...)` wrapper resolves to `xs:` or `fn:` rather than a custom function.
                let (ns, _) =
                    dfdl_core::expr::fn_signatures::resolve_fn_target_static(name, ns_env);
                if matches!(
                    ns,
                    dfdl_core::expr::fn_signatures::FnNamespace::Xsd
                        | dfdl_core::expr::fn_signatures::FnNamespace::Fn
                ) {
                    if let Some(inner) = args.first() {
                        // Lower inner `dfdlx:lookAhead` with `cast_to_string: true`.
                        if let Some((offset, bits)) = match_const_lookahead(inner, ns_env) {
                            return Some(BoundExprOp::LookAheadU64 {
                                offset,
                                bits,
                                cast_to_string: true,
                            });
                        }
                    }
                }
            }
            // Non-lookAhead function calls may still compile to `BoundExprOp::Bytecode`.
            None
        }
        ExprAst::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        } => match (left.as_ref(), right.as_ref()) {
            // Commutative match for `. = literal` or `literal = .` in assert/discriminator predicates.
            (ExprAst::Path(p), ExprAst::Literal(lit))
            | (ExprAst::Literal(lit), ExprAst::Path(p))
                if p.is_self_only() =>
            {
                // Clone literal value into fast-path opcode; non-self paths fall back to bytecode/AST.
                Some(BoundExprOp::SelfEqLiteral(lit.clone()))
            }
            _ => None,
        },
        // Any general expression falls through to bytecode compilation below.
        _ => None,
    };
    fast_single.or_else(|| {
        super::bytecode::compile_expr_program(ast, root_element_id, terms, ns_env, variable_map)
            .map(|prog| BoundExprOp::Bytecode(alloc::boxed::Box::new(prog)))
    })
}

/// Computes `StaticExprType` across candidate resolved element [`NodeId`]s.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `targets`: Slice of candidate element `NodeId`s resolved for a single path reference.
///
/// # Returns
///
/// The common `StaticExprType` when `targets` is non-empty and every candidate yields the exact
/// same static type; otherwise `StaticExprType::Unknown`.
pub(super) fn infer_targets_static_type(
    terms: &[CompiledTerm],
    targets: &[NodeId],
) -> StaticExprType {
    let mut agg: Option<StaticExprType> = None;
    for &tid in targets {
        // Map each candidate element's IR type (`Simple` vs `Complex`); non-elements yield `Unknown`.
        let ty = match find_term(terms, tid).map(|t| &t.kind) {
            Some(TermKind::Element(el)) => match el.type_ir {
                CompiledType::Simple(st) => StaticExprType::from_simple_type(st),
                CompiledType::Complex(_) => StaticExprType::Node,
            },
            _ => StaticExprType::Unknown,
        };
        match agg {
            // First target initializes the candidate type.
            None => agg = Some(ty),
            // Homogeneous candidate types preserve the narrowed static type.
            Some(prev) if prev == ty => {}
            // Mixed candidate types (e.g. across choice branches) widen to `Unknown`.
            Some(_) => return StaticExprType::Unknown,
        }
    }
    // Empty target slice or missing terms resolve to `Unknown`.
    agg.unwrap_or(StaticExprType::Unknown)
}

/// Computes static content bit-offset dependency as a 3-state [`Requirement`], matching
/// `value_length::term_content_depends_on_bit_offset` while preserving `Unknown` on depth/cycle bounds.
///
/// A term's content bit length depends on its start bit offset (`mod 8`) whenever any strict
/// descendant (`depth > 0`) uses `AlignmentKind::Automatic` with alignment `> 1` bit, or uses
/// `Representation::Text` with character width `>= 8` bits (which may trigger implicit byte
/// alignment). Memoizes finalized results at `depth == 0`.
///
/// # Arguments
///
/// - `terms`: Compiled HIR term arena.
/// - `term_id`: Root term `NodeId` whose content bit-offset sensitivity is computed.
/// - `depth`: Current recursion depth (`0`-based); `depth > 0` checks local descendant sensitivity.
/// - `visiting`: Active-recursion cycle guard indexed by `NodeId.0`.
/// - `computed`: Memoization mask marking `depth == 0` slots already finalized in `out`.
/// - `out`: Output 3-state `Requirement` slice indexed by `NodeId.0`.
///
/// # Returns
///
/// `Requirement::Required` if a strict descendant is alignment/encoding-offset-sensitive,
/// `Requirement::Unknown` on depth limit, cycle, or missing term, or `Requirement::NotRequired`
/// when proven bit-offset-invariant.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Implicit Alignment)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength` / `dfdl:valueLength`)
pub(super) fn compute_bit_offset_sensitivity(
    terms: &[CompiledTerm],
    term_id: NodeId,
    depth: usize,
    visiting: &mut [bool],
    computed: &mut [bool],
    out: &mut [Requirement],
) -> Requirement {
    let slot = term_id.0 as usize;
    // Reuse memoized root-level result when already computed for `term_id`.
    if depth == 0 && computed.get(slot).copied().unwrap_or(false) {
        return out.get(slot).copied().unwrap_or(Requirement::Unknown);
    }
    // Conservative fallback on graph depth cap or cycle prevents unsound `NotRequired` claims.
    if depth >= MAX_COMPILE_GRAPH_DEPTH || visiting.get(slot).copied().unwrap_or(true) {
        return Requirement::Unknown;
    }
    let Some(term) = find_term(terms, term_id) else {
        return Requirement::Unknown;
    };
    // Only strict descendants (`depth > 0`) affect alignment inside `term_id`'s own content region;
    // the term's outer `leadingSkip`/alignment precedes its content region.
    let local_sensitive = (term.properties.alignment_kind == AlignmentKind::Automatic
        && term.properties.alignment_in_bits() > 1)
        || (term.properties.representation == Representation::Text
            && dfdl_core::encoding::encoding_char_width_bits(&term.properties.encoding) >= 8);
    if depth > 0 && local_sensitive {
        return Requirement::Required;
    }
    // Guard against cyclic group references during recursive descent.
    if let Some(v) = visiting.get_mut(slot) {
        *v = true;
    }
    let next_depth = depth.saturating_add(1);
    let child_req = match &term.kind {
        // Simple elements have no nested child terms inside their content region; complex elements delegate.
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(cid) => {
                compute_bit_offset_sensitivity(terms, cid, next_depth, visiting, computed, out)
            }
            CompiledType::Simple(_) => Requirement::NotRequired,
        },
        // Join bit-offset sensitivity across every sequence member.
        TermKind::Sequence(seq) => seq
            .members
            .iter()
            .fold(Requirement::NotRequired, |acc, &m| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, m, next_depth, visiting, computed, out,
                ))
            }),
        // Join across every choice branch; any offset-sensitive branch makes the choice sensitive.
        TermKind::Choice(ch) => ch
            .branches
            .iter()
            .fold(Requirement::NotRequired, |acc, &b| {
                acc.join(compute_bit_offset_sensitivity(
                    terms, b, next_depth, visiting, computed, out,
                ))
            }),
        // Traverse referenced group definition at `next_depth`.
        TermKind::GroupRef(gid) => {
            compute_bit_offset_sensitivity(terms, *gid, next_depth, visiting, computed, out)
        }
    };
    // Clear active cycle guard prior to returning or caching.
    if let Some(v) = visiting.get_mut(slot) {
        *v = false;
    }
    // Only cache at `depth == 0` where `local_sensitive` on `term_id` itself was excluded.
    if depth == 0 {
        if let Some(c) = computed.get_mut(slot) {
            *c = true;
        }
        if let Some(o) = out.get_mut(slot) {
            *o = child_req;
        }
    }
    child_req
}
