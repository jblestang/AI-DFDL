//! Pure Semantic IR (SIR) path-step matching and direct-child traversal.
//!
//! Shared by `SemanticSchema` path resolution in `dfdl-core` and HIR path matching in
//! `dfdl-hir` so compile-time and runtime step semantics stay identical.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::semantic::{SemanticSchema, SemanticTermKind};
use crate::schema::types::NodeId;
use crate::types::{PathStep, QName, StepTarget, UnqualifiedPathStepPolicy};

/// Evaluates whether `name` matches an XPath `PathStep` under `in_scope_namespaces` and `policy`.
#[doc(hidden)]
#[must_use]
pub fn step_matches_qname(
    step: &PathStep,
    name: &QName,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    let elem_local = name
        .local_name
        .split(':')
        .next_back()
        .unwrap_or(&name.local_name);
    match &step.target {
        StepTarget::Wildcard => true,
        StepTarget::SelfNode | StepTarget::ParentNode => false,
        StepTarget::Clark { uri, local, .. } => {
            local == elem_local && name.namespace.as_deref() == Some(uri.as_str())
        }
        StepTarget::QName(q) => match q.namespace.as_deref() {
            Some(uri) => {
                let q_local = q.local_name.split(':').next_back().unwrap_or(&q.local_name);
                q_local == elem_local && name.namespace.as_deref() == Some(uri)
            }
            None => unprefixed_local_matches(
                q.local_name.as_str(),
                elem_local,
                name.namespace.as_deref(),
                in_scope_namespaces,
                policy,
            ),
        },
        StepTarget::Prefixed { prefix, local, .. } => {
            if local != elem_local {
                return false;
            }
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str())
                .filter(|u| !u.is_empty());
            if let Some(uri) = exp_ns {
                name.namespace.as_deref() == Some(uri)
            } else if in_scope_namespaces.is_empty() && name.prefix.is_some() {
                name.prefix.as_deref() == Some(prefix.as_str())
            } else {
                true
            }
        }
        StepTarget::Unprefixed(local) => unprefixed_local_matches(
            local,
            elem_local,
            name.namespace.as_deref(),
            in_scope_namespaces,
            policy,
        ),
    }
}

/// Evaluates an unprefixed step `local` name against an element's local name and namespace URI.
fn unprefixed_local_matches(
    local: &str,
    elem_local: &str,
    elem_ns: Option<&str>,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    if local != elem_local {
        return false;
    }
    if in_scope_namespaces.is_empty() {
        return true;
    }
    let def_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str())
        .filter(|u| !u.is_empty());
    match (policy, elem_ns) {
        (UnqualifiedPathStepPolicy::NoNamespace, Some(_)) => false,
        (UnqualifiedPathStepPolicy::NoNamespace, None) => true,
        (UnqualifiedPathStepPolicy::DefaultNamespace, Some(cu)) => def_ns == Some(cu),
        (UnqualifiedPathStepPolicy::DefaultNamespace, None) => def_ns.is_none(),
        (UnqualifiedPathStepPolicy::PreferDefaultNamespace, Some(cu)) => {
            def_ns.is_none_or(|du| du == cu)
        }
        (UnqualifiedPathStepPolicy::PreferDefaultNamespace, None) => true,
    }
}

/// Collects direct child element `NodeId`s matching `step` through model groups in `SemanticSchema`.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn collect_direct_child_element_ids_semantic(
    schema: &SemanticSchema,
    node_id: NodeId,
    step: &PathStep,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
    descend_into_element: bool,
    visited: &mut Vec<NodeId>,
    out: &mut Vec<NodeId>,
) {
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    let Some(term) = schema.semantic_term(node_id) else {
        return;
    };
    match &term.kind {
        SemanticTermKind::SimpleElement { .. } => {}
        SemanticTermKind::ComplexElement { child_id, .. } => {
            if descend_into_element {
                collect_direct_child_element_ids_semantic(
                    schema,
                    *child_id,
                    step,
                    in_scope_namespaces,
                    policy,
                    false,
                    visited,
                    out,
                );
            }
        }
        SemanticTermKind::Sequence(seq) => {
            for member in &seq.members {
                let m_id = member.member_id;
                if let Some(mt) = schema.semantic_term(m_id) {
                    if mt.is_element() {
                        if step_matches_qname(step, &mt.name, in_scope_namespaces, policy)
                            && !out.contains(&m_id)
                        {
                            out.push(m_id);
                        }
                    } else {
                        collect_direct_child_element_ids_semantic(
                            schema,
                            m_id,
                            step,
                            in_scope_namespaces,
                            policy,
                            false,
                            visited,
                            out,
                        );
                    }
                }
            }
        }
        SemanticTermKind::Choice(ch) => {
            for branch in &ch.branches {
                let b_id = branch.branch_id;
                if let Some(bt) = schema.semantic_term(b_id) {
                    if bt.is_element() {
                        if step_matches_qname(step, &bt.name, in_scope_namespaces, policy)
                            && !out.contains(&b_id)
                        {
                            out.push(b_id);
                        }
                    } else {
                        collect_direct_child_element_ids_semantic(
                            schema,
                            b_id,
                            step,
                            in_scope_namespaces,
                            policy,
                            false,
                            visited,
                            out,
                        );
                    }
                }
            }
        }
        SemanticTermKind::GroupRef(gref) => {
            collect_direct_child_element_ids_semantic(
                schema,
                gref.immediate_target,
                step,
                in_scope_namespaces,
                policy,
                false,
                visited,
                out,
            );
        }
    }
}
