//! Shared namespace-aware path step matching and direct-child element traversal
//! for [`CompiledTerm`](super::schema::CompiledTerm) graphs.
//!
//! Used by both schema path validation (`path_validation.rs`) and Semantic IR expression
//! binding (`semantic/expr_plan.rs`) so static resolution matches runtime navigation rules.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::common::NodeId;
use super::schema::{CompiledTerm, CompiledType, TermKind};
use crate::types::{PathStep, StepTarget, UnqualifiedPathStepPolicy};

/// Resolves a term by [`NodeId`] using its slot hint with linear fallback.
#[inline]
pub(crate) fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    if let Some(term) = terms.get(id.0 as usize) {
        if term.id == id {
            return Some(term);
        }
    }
    terms.iter().find(|t| t.id == id)
}

/// Returns `true` when an element [`QName`](crate::types::QName) matches `step` under
/// `in_scope_namespaces` and `policy` (mirroring runtime `navigation::axis_step_ns_mismatch` semantics).
#[must_use]
pub(crate) fn step_matches_qname(
    step: &PathStep,
    name: &crate::types::QName,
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
        StepTarget::Unprefixed(local) => {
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
            match (policy, name.namespace.as_deref()) {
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
    }
}

/// Returns `true` when `term` (an element term) matches `step` under `in_scope_namespaces`
/// and `policy` (mirroring runtime `navigation::axis_step_ns_mismatch` semantics).
#[must_use]
pub(crate) fn step_matches_element_term(
    step: &PathStep,
    term: &CompiledTerm,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    step_matches_qname(step, &term.name, in_scope_namespaces, policy)
}

/// Collects direct child element [`NodeId`]s under `node_id` matching `step`, descending
/// transparently through nested sequences, choices, and group references.
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_direct_child_element_ids(
    terms: &[CompiledTerm],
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
    let Some(term) = find_term(terms, node_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(el) => {
            if descend_into_element {
                if let CompiledType::Complex(cid) = el.type_ir {
                    collect_direct_child_element_ids(
                        terms,
                        cid,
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
        TermKind::Sequence(seq) => {
            for &m_id in &seq.members {
                if let Some(mt) = find_term(terms, m_id) {
                    if matches!(mt.kind, TermKind::Element(_)) {
                        if step_matches_element_term(step, mt, in_scope_namespaces, policy)
                            && !out.contains(&m_id)
                        {
                            out.push(m_id);
                        }
                    } else {
                        collect_direct_child_element_ids(
                            terms,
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
        TermKind::Choice(ch) => {
            for &b_id in &ch.branches {
                if let Some(bt) = find_term(terms, b_id) {
                    if matches!(bt.kind, TermKind::Element(_)) {
                        if step_matches_element_term(step, bt, in_scope_namespaces, policy)
                            && !out.contains(&b_id)
                        {
                            out.push(b_id);
                        }
                    } else {
                        collect_direct_child_element_ids(
                            terms,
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
        TermKind::GroupRef(target_id) => {
            collect_direct_child_element_ids(
                terms,
                *target_id,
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

/// SIR equivalent of [`collect_direct_child_element_ids`], operating on [`SemanticSchema`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_direct_child_element_ids_semantic(
    schema: &crate::schema::semantic::SemanticSchema,
    node_id: NodeId,
    step: &PathStep,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
    descend_into_element: bool,
    visited: &mut Vec<NodeId>,
    out: &mut Vec<NodeId>,
) {
    use crate::schema::semantic::SemanticTermKind;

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
