//! Shared zero-overhead path navigation engine parameterized over [`InfosetNavBackend`].
//!
//! Unifies XPath / DFDL §18.4 tree traversal and fast-path relative sibling counting across
//! finalized/in-flight `InfosetElement` trees (`TreeNavBackend`) and flat `InfosetArena` pools
//! (`ArenaNavBackend`) via static monomorphization (zero heap overhead, single source of truth).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::ControlFlow;

use super::matcher::{
    bare_local_name, non_prefixed_qname_matches, parse_simple_relative_target, resolve_step_index,
    step_matches_qname, TreeLookupMode,
};
use crate::error::{DFDLError, DFDLResult};
use crate::types::{InfosetPath, PathAxis, QName, StepTarget, UnqualifiedPathStepPolicy};
use dfdl_types::util::try_push;

/// Minimal navigation adapter implemented by `TreeNavBackend` and `ArenaNavBackend`.
pub(super) trait InfosetNavBackend<'a> {
    /// Lightweight copyable node handle (`&'a InfosetElement` or `ArenaNodeId`).
    type Node: Copy;

    /// Returns the root element of the tree/arena, if present.
    fn root(&self) -> Option<Self::Node>;

    /// Returns the qualified name of `node`, or `None` if unavailable.
    fn node_qname(&self, node: Self::Node) -> Option<&'a QName>;

    /// Returns `true` when `node` represents an `Absent` element.
    fn is_absent(&self, node: Self::Node) -> bool;

    /// Visits every direct child of `node` in document order, stopping early when `f` returns
    /// `ControlFlow::Break(())`.
    fn for_each_child<F>(&self, node: Self::Node, f: F)
    where
        F: FnMut(Self::Node) -> ControlFlow<()>;
}

/// Resolves an `InfosetPath` against any [`InfosetNavBackend`], enforcing DFDL §18.4 axis,
/// predicate, namespace, and single-match ambiguity rules identically across Tree and Arena.
pub(super) fn find_nodes_impl<'a, B: InfosetNavBackend<'a>>(
    backend: &B,
    path: &InfosetPath,
    mode: TreeLookupMode,
    policy: UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(String, String)],
) -> DFDLResult<Vec<B::Node>> {
    let (occurs_index, is_self_ref, allow_multi_final) = match mode {
        TreeLookupMode::Single {
            occurs_index,
            is_self_ref,
        } => (occurs_index, is_self_ref, false),
        TreeLookupMode::Sequence => (0, false, true),
    };
    let Some(root_node) = backend.root() else {
        return Ok(Vec::new());
    };
    let steps = path.steps();
    if steps.is_empty() {
        return Ok(alloc::vec![root_node]);
    }

    // Maintain ancestor trail for `..` (`parent::`) navigation using fallible pushes.
    let mut stack: Vec<B::Node> = Vec::new();
    try_push(&mut stack, root_node)?;

    // Resolve innermost default namespace (`prefix == ""`) if declared in scope.
    let default_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());

    let mut idx: usize = 0;
    // Absolute paths (`/root/...`) must match `root_node` against step 0 before descending.
    if path.is_absolute() {
        if let Some(first_step) = steps.first() {
            let Some(root_name) = backend.node_qname(root_node) else {
                return Ok(Vec::new());
            };
            if !step_matches_qname(
                root_name,
                first_step,
                policy,
                default_ns,
                in_scope_namespaces,
            ) {
                return Ok(Vec::new());
            }
            // Validate root step predicates identically to child steps (`AUD-014`).
            if resolve_step_index(first_step, 1, allow_multi_final, &root_name.local_name)?
                .is_none()
            {
                return Ok(Vec::new());
            }
            idx = 1;
        }
    }

    while idx < steps.len() {
        let Some(step) = steps.get(idx) else {
            break;
        };

        // `.` (`self::`) or `self::QName` — verify node test and index predicate when present.
        if step.is_self() {
            if step.target != StepTarget::SelfNode {
                let Some(&curr_node) = stack.last() else {
                    return Ok(Vec::new());
                };
                let Some(curr_name) = backend.node_qname(curr_node) else {
                    return Ok(Vec::new());
                };
                if !step_matches_qname(curr_name, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if step.index_predicate.is_some_and(|p| p != 1) {
                return Ok(Vec::new());
            }
            idx = idx.saturating_add(1);
            continue;
        }

        // `..` (`parent::`) or `parent::QName` — stepping above root returns empty (never clamps).
        if step.is_parent() {
            if stack.len() <= 1 {
                return Ok(Vec::new());
            }
            let _ = stack.pop();
            if step.target != StepTarget::ParentNode {
                let Some(&parent_node) = stack.last() else {
                    return Ok(Vec::new());
                };
                let Some(parent_name) = backend.node_qname(parent_node) else {
                    return Ok(Vec::new());
                };
                if !step_matches_qname(parent_name, step, policy, default_ns, in_scope_namespaces) {
                    return Ok(Vec::new());
                }
            }
            if step.index_predicate.is_some_and(|p| p != 1) {
                return Ok(Vec::new());
            }
            idx = idx.saturating_add(1);
            continue;
        }

        let Some(&curr_node) = stack.last() else {
            break;
        };
        let mut matches: Vec<(B::Node, &'a QName)> = Vec::new();
        let mut push_err: Option<DFDLError> = None;
        let clean_step = step.local_name();

        backend.for_each_child(curr_node, |child| {
            if let Some(qn) = backend.node_qname(child) {
                if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces) {
                    if let Err(err) = try_push(&mut matches, (child, qn)) {
                        push_err = Some(err);
                        return ControlFlow::Break(());
                    }
                }
            }
            ControlFlow::Continue(())
        });
        if let Some(err) = push_err {
            return Err(err);
        }

        // Single-pass `PreferDefaultNamespace` resolution: if any matched child belongs to the
        // in-scope default namespace, drop unnamespaced matches so default-ns siblings win.
        if policy == UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && (matches!(step.target, StepTarget::Unprefixed(_))
                || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()))
        {
            if let Some(def_uri) = default_ns {
                if matches
                    .iter()
                    .any(|(_, qn)| qn.namespace.as_deref() == Some(def_uri))
                {
                    matches.retain(|(_, qn)| qn.namespace.as_deref() == Some(def_uri));
                }
            }
        }

        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let is_last_step = idx == steps.len().saturating_sub(1);
        let Some(explicit_index) =
            resolve_step_index(step, matches.len(), allow_multi_final, clean_step)?
        else {
            return Ok(Vec::new());
        };

        // In `Sequence` mode on the final step, return the indexed element or full sibling sequence.
        if allow_multi_final && is_last_step {
            if let Some(exp_idx) = explicit_index {
                return Ok(matches
                    .get(exp_idx.saturating_sub(1))
                    .map(|&(node, _)| node)
                    .into_iter()
                    .collect());
            }
            return Ok(matches.into_iter().map(|(node, _)| node).collect());
        }

        let is_self_instance = is_self_ref && is_last_step && occurs_index > 0;
        if matches.len() > 1 && explicit_index.is_none() && !is_self_instance {
            let qname_desc = if let Some((_, first_qn)) = matches.first() {
                if let Some(ref ns) = first_qn.namespace {
                    if let Some(ref pfx) = first_qn.prefix {
                        alloc::format!("{}:{{{}}}{}", pfx, ns.as_str(), clean_step)
                    } else if let Some(pfx) = step.prefix() {
                        alloc::format!("{}:{{{}}}{}", pfx, ns.as_str(), clean_step)
                    } else {
                        alloc::format!("{{{}}}{}", ns.as_str(), clean_step)
                    }
                } else {
                    alloc::string::ToString::to_string(clean_step)
                }
            } else {
                alloc::string::ToString::to_string(clean_step)
            };
            let msg = alloc::format!(
                "Schema Definition Error: query-style path expression: Path step '{}' ('{}') ambiguous: matched {} elements but has no index predicate",
                qname_desc,
                clean_step,
                matches.len()
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }

        let chosen_node = if let Some(exp_idx) = explicit_index {
            if exp_idx > 0 && exp_idx <= matches.len() {
                matches
                    .get(exp_idx.saturating_sub(1))
                    .map_or(curr_node, |&(node, _)| node)
            } else {
                return Ok(Vec::new());
            }
        } else if is_last_step {
            if occurs_index > 0 && occurs_index <= matches.len() {
                matches
                    .get(occurs_index.saturating_sub(1))
                    .map_or(curr_node, |&(node, _)| node)
            } else {
                matches.first().map_or(curr_node, |&(node, _)| node)
            }
        } else {
            matches.last().map_or(curr_node, |&(node, _)| node)
        };
        try_push(&mut stack, chosen_node)?;
        idx = idx.saturating_add(1);
    }

    Ok(stack.pop().into_iter().collect())
}

/// Zero-allocation fast-path count of non-`Absent` direct children matching `rel_path`
/// (`local`, `./local`, or `../local`) across any [`InfosetNavBackend`].
pub(super) fn count_simple_relative_siblings_impl<'a, B: InfosetNavBackend<'a>>(
    backend: &B,
    current_path: &InfosetPath,
    rel_path: &InfosetPath,
    policy: UnqualifiedPathStepPolicy,
    in_scope_namespaces: &[(String, String)],
) -> Option<usize> {
    let (parent_levels, target_local) = parse_simple_relative_target(current_path, rel_path)?;
    let ctx_steps = current_path.steps();
    if ctx_steps.len() <= parent_levels {
        return None;
    }
    let target_depth = ctx_steps.len().saturating_sub(parent_levels);
    let root_node = backend.root()?;
    let root_name = backend.node_qname(root_node)?;
    let default_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());

    let first = ctx_steps.first()?;
    if first.is_self()
        || first.is_parent()
        || (first.predicate_expr.is_some() && first.index_predicate.is_none())
        || !step_matches_qname(root_name, first, policy, default_ns, in_scope_namespaces)
    {
        return None;
    }
    if first.index_predicate.is_some_and(|i| i != 1) {
        return None;
    }

    let mut curr_node = root_node;
    for step in ctx_steps.get(1..target_depth)? {
        if step.is_self()
            || step.is_parent()
            || step.axis != PathAxis::Child
            || (step.predicate_expr.is_some() && step.index_predicate.is_none())
        {
            return None;
        }
        let use_pref = policy == UnqualifiedPathStepPolicy::PreferDefaultNamespace
            && default_ns.is_some()
            && (matches!(step.target, StepTarget::Unprefixed(_))
                || matches!(&step.target, StepTarget::QName(q) if q.namespace.is_none()));
        let mut all_count: usize = 0;
        let mut pref_count: usize = 0;
        let mut missing_name = false;
        backend.for_each_child(curr_node, |child| {
            let Some(qn) = backend.node_qname(child) else {
                missing_name = true;
                return ControlFlow::Break(());
            };
            if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces) {
                all_count = all_count.saturating_add(1);
                if use_pref && qn.namespace.as_deref() == default_ns {
                    pref_count = pref_count.saturating_add(1);
                }
            }
            ControlFlow::Continue(())
        });
        if missing_name {
            return None;
        }
        let use_def = use_pref && pref_count > 0;
        let eff_count = if use_def { pref_count } else { all_count };
        let want_idx = match step.index_predicate {
            Some(i) if i >= 1 && i <= eff_count => i.saturating_sub(1),
            None if eff_count == 1 => 0,
            _ => return None,
        };
        let mut seen: usize = 0;
        let mut chosen: Option<B::Node> = None;
        let mut missing_name = false;
        backend.for_each_child(curr_node, |child| {
            let Some(qn) = backend.node_qname(child) else {
                missing_name = true;
                return ControlFlow::Break(());
            };
            if step_matches_qname(qn, step, policy, default_ns, in_scope_namespaces)
                && (!use_def || qn.namespace.as_deref() == default_ns)
            {
                if seen == want_idx {
                    chosen = Some(child);
                    return ControlFlow::Break(());
                }
                seen = seen.saturating_add(1);
            }
            ControlFlow::Continue(())
        });
        if missing_name {
            return None;
        }
        curr_node = chosen?;
    }

    let mut all_present: usize = 0;
    let mut pref_present: usize = 0;
    let mut any_pref_total = false;
    let mut missing_name = false;
    backend.for_each_child(curr_node, |child| {
        let Some(qn) = backend.node_qname(child) else {
            missing_name = true;
            return ControlFlow::Break(());
        };
        let clean_elem = bare_local_name(&qn.local_name);
        if non_prefixed_qname_matches(qn, clean_elem, target_local, policy, default_ns) {
            let is_absent = backend.is_absent(child);
            if qn.namespace.as_deref() == default_ns {
                any_pref_total = true;
                if !is_absent {
                    pref_present = pref_present.saturating_add(1);
                }
            }
            if !is_absent {
                all_present = all_present.saturating_add(1);
            }
        }
        ControlFlow::Continue(())
    });
    if missing_name {
        return None;
    }
    if policy == UnqualifiedPathStepPolicy::PreferDefaultNamespace
        && default_ns.is_some()
        && any_pref_total
    {
        Some(pref_present)
    } else {
        Some(all_present)
    }
}
