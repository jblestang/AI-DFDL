//! Shared namespace-aware XPath step matching and direct-child element traversal
//! for HIR (`CompiledTerm`) and SIR (`SemanticSchema`) schema graphs.
//!
//! # Architecture Role
//!
//! Centralizes static element-step matching and transparent model-group descent so schema path
//! validation (`path_validation.rs`), HIR path queries (`schema.rs`), SIR expression binding
//! (`semantic/expr_plan.rs`), and SIR lowering (`semantic/lowering.rs`) all agree on which
//! child elements a DFDL path step selects.
//!
//! # Key Invariants
//!
//! - **Runtime Navigation Parity**: `step_matches_qname` mirrors the namespace and
//!   `UnqualifiedPathStepPolicy` rules enforced at runtime in
//!   `expr::eval::navigation::axis_step_ns_mismatch_with_ns` and `infoset::tree::query`.
//! - **Transparent Model-Group Descent**: In XPath navigation over a DFDL infoset, sequences,
//!   choices, and group references do not appear as infoset nodes; traversal descends through
//!   nested model groups without entering nested complex element boundaries unless explicitly
//!   requested on the starting node.
//! - **Cycle & Duplicate Safety**: Traversal tracks visited `NodeId`s to stay bounded on
//!   cyclic schema graphs and deduplicates emitted element `NodeId`s in declaration order.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Expression & Path Validation)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (DFDL Expression Language & Unqualified Path Steps)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path Steps & Node Tests)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

// Required for `String` and `Vec` in `#![no_std]` builds.
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

// Dense schema node identifier shared across HIR and SIR graphs.
use crate::schema::common::NodeId;
// HIR term graph types traversed by `find_term` and `collect_direct_child_element_ids`.
use super::schema::{CompiledTerm, CompiledType, TermKind};
// Parsed XPath step AST (`PathStep`, `StepTarget`) and Daffodil unqualified-step policy.
use crate::types::{PathStep, StepTarget, UnqualifiedPathStepPolicy};

/// Resolves a compiled HIR term by `NodeId` using its index as an `O(1)` slot hint,
/// falling back to a linear scan when the slice is non-dense or reordered.
///
/// # Arguments
///
/// - `terms`: Slice of compiled schema terms to search.
/// - `id`: Target `NodeId` whose numeric `0`-based value also acts as the direct-index hint.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a term with `term.id == id` exists in `terms`, or `None` otherwise.
#[inline]
pub(crate) fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // Fast path: most HIR term arenas assign `NodeId(i)` at index `i`.
    if let Some(term) = terms.get(id.0 as usize) {
        if term.id == id {
            return Some(term);
        }
    }
    // Fallback for subsets, reordered slices, or synthetic test term lists.
    terms.iter().find(|t| t.id == id)
}

/// Evaluates whether an element `QName` matches a parsed XPath `PathStep` name test under
/// the active `in_scope_namespaces` bindings and `UnqualifiedPathStepPolicy`.
///
/// Mirrors runtime `navigation::axis_step_ns_mismatch_with_ns` semantics so compile-time path
/// resolution rejects or accepts the exact same namespace/local-name combinations as execution.
///
/// # Arguments
///
/// - `step`: Parsed XPath step whose `target` (`StepTarget`) specifies the node test.
/// - `name`: Qualified name of the candidate element (`QName`).
/// - `in_scope_namespaces`: Stack-ordered `(prefix, uri)` namespace bindings active at the
///   expression origin; later entries shadow earlier ones, and prefix `""` denotes the default
///   namespace (`xmlns="..."`).
/// - `policy`: Daffodil `UnqualifiedPathStepPolicy` governing how `StepTarget::Unprefixed`
///   matches namespaced vs. no-namespace elements.
///
/// # Returns
///
/// `true` if `step.target` matches `name` (note: `SelfNode` and `ParentNode` always return
/// `false` because they are axis steps rather than child-element name tests).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[must_use]
pub(crate) fn step_matches_qname(
    step: &PathStep,
    name: &crate::types::QName,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    // Strip any residual `"prefix:"` from `local_name` so un-normalized QNames compare cleanly.
    let elem_local = name
        .local_name
        .split(':')
        .next_back()
        .unwrap_or(&name.local_name);
    match &step.target {
        // Wildcard `*` matches every child element regardless of namespace or local name.
        StepTarget::Wildcard => true,
        // `.` and `..` navigate axis context rather than selecting named child elements.
        StepTarget::SelfNode | StepTarget::ParentNode => false,
        // Clark notation `{uri}local` requires an exact local-name match and an explicit URI match.
        StepTarget::Clark { uri, local, .. } => {
            local == elem_local && name.namespace.as_deref() == Some(uri.as_str())
        }
        // Compiled/infoset `QName`: match strictly when namespaced, or via unqualified policy when unnamespaced.
        StepTarget::QName(q) => match q.namespace.as_deref() {
            // Explicit namespace URI on the step: strip any `"prefix:"` from `q.local_name` and require exact URI equality.
            Some(uri) => {
                let q_local = q.local_name.split(':').next_back().unwrap_or(&q.local_name);
                q_local == elem_local && name.namespace.as_deref() == Some(uri)
            }
            // No explicit namespace URI on the step: delegate to the active `UnqualifiedPathStepPolicy`.
            None => unprefixed_local_matches(
                q.local_name.as_str(),
                elem_local,
                name.namespace.as_deref(),
                in_scope_namespaces,
                policy,
            ),
        },
        // Prefixed QName `pfx:local`: match local name first, then resolve `pfx` in scope.
        StepTarget::Prefixed { prefix, local, .. } => {
            if local != elem_local {
                return false;
            }
            // Scan bindings from innermost to outermost so shadowed prefixes resolve to nearest.
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str())
                .filter(|u| !u.is_empty());
            if let Some(uri) = exp_ns {
                // Bound prefix: element namespace URI must equal the resolved binding URI.
                name.namespace.as_deref() == Some(uri)
            } else if in_scope_namespaces.is_empty() && name.prefix.is_some() {
                // No namespace table provided (e.g. unit fixtures): fall back to literal prefix check.
                name.prefix.as_deref() == Some(prefix.as_str())
            } else {
                // Unbound prefix with a populated namespace env stays permissive for compatibility.
                true
            }
        }
        // Unprefixed name `local`: apply `UnqualifiedPathStepPolicy` against default namespace.
        StepTarget::Unprefixed(local) => unprefixed_local_matches(
            local,
            elem_local,
            name.namespace.as_deref(),
            in_scope_namespaces,
            policy,
        ),
    }
}

/// Evaluates an unprefixed step `local` name against an element's local name and namespace URI
/// according to the active `in_scope_namespaces` default binding and `UnqualifiedPathStepPolicy`.
///
/// # Arguments
///
/// - `local`: Expected local name from the unprefixed path step (must already be stripped of any
///   prefix).
/// - `elem_local`: Candidate element's normalized local name.
/// - `elem_ns`: Candidate element's target namespace URI, or `None` if the element is in no
///   namespace.
/// - `in_scope_namespaces`: Stack-ordered `(prefix, uri)` bindings active at the expression
///   origin; an empty slice bypasses namespace validation and falls back to local-name equality,
///   while `""` identifies the default `xmlns="..."` binding.
/// - `policy`: Daffodil `UnqualifiedPathStepPolicy` (`NoNamespace`, `DefaultNamespace`, or
///   `PreferDefaultNamespace`) controlling whether unprefixed steps match namespaced elements.
///
/// # Returns
///
/// `true` if `local == elem_local` and `elem_ns` satisfies `policy` relative to the innermost
/// non-empty default namespace in `in_scope_namespaces`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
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
    // When no namespace context is supplied, local-name equality alone suffices.
    if in_scope_namespaces.is_empty() {
        return true;
    }
    // Locate innermost non-empty default namespace (`xmlns="..."`, stored with empty prefix).
    let def_ns = in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str())
        .filter(|u| !u.is_empty());
    match (policy, elem_ns) {
        // `NoNamespace`: reject elements that belong to any target namespace.
        (UnqualifiedPathStepPolicy::NoNamespace, Some(_)) => false,
        // `NoNamespace`: accept elements in no namespace.
        (UnqualifiedPathStepPolicy::NoNamespace, None) => true,
        // `DefaultNamespace`: element namespace must match the active default namespace.
        (UnqualifiedPathStepPolicy::DefaultNamespace, Some(cu)) => def_ns == Some(cu),
        // `DefaultNamespace`: no-namespace element matches only when no default NS is active.
        (UnqualifiedPathStepPolicy::DefaultNamespace, None) => def_ns.is_none(),
        // `PreferDefaultNamespace`: accept matching default NS, or any NS if no default NS is bound.
        (UnqualifiedPathStepPolicy::PreferDefaultNamespace, Some(cu)) => {
            def_ns.is_none_or(|du| du == cu)
        }
        // `PreferDefaultNamespace`: no-namespace elements are always accepted as fallback.
        (UnqualifiedPathStepPolicy::PreferDefaultNamespace, None) => true,
    }
}

/// Evaluates whether a HIR `CompiledTerm` representing an element matches `step` under
/// `in_scope_namespaces` and `policy`.
///
/// Thin wrapper around `step_matches_qname` that reads `term.name`. Callers should only pass
/// element terms (`TermKind::Element`); model-group terms carry synthetic names and are
/// descended transparently by `collect_direct_child_element_ids`.
///
/// # Arguments
///
/// - `step`: Parsed XPath step whose target test is evaluated.
/// - `term`: Candidate HIR `CompiledTerm` whose `name` (`QName`) is tested.
/// - `in_scope_namespaces`: Active `(prefix, uri)` namespace bindings at the expression origin.
/// - `policy`: `UnqualifiedPathStepPolicy` applied when `step.target` is `StepTarget::Unprefixed`.
///
/// # Returns
///
/// `true` when `term.name` satisfies `step` under `in_scope_namespaces` and `policy`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
#[must_use]
pub(crate) fn step_matches_element_term(
    step: &PathStep,
    term: &CompiledTerm,
    in_scope_namespaces: &[(String, String)],
    policy: UnqualifiedPathStepPolicy,
) -> bool {
    step_matches_qname(step, &term.name, in_scope_namespaces, policy)
}

/// Collects the `NodeId`s of direct child elements reachable from `node_id` in the HIR
/// `CompiledTerm` graph whose names match `step`, descending transparently through nested
/// sequences, choices, and group references.
///
/// # Arguments
///
/// - `terms`: Slice of compiled HIR terms backing `NodeId` lookups.
/// - `node_id`: Starting HIR `NodeId` (either a complex element when `descend_into_element` is
///   `true`, or a model-group term when `false`).
/// - `step`: XPath child step to match against candidate child element names.
/// - `in_scope_namespaces`: Active `(prefix, uri)` namespace bindings at the expression origin.
/// - `policy`: `UnqualifiedPathStepPolicy` for unprefixed steps.
/// - `descend_into_element`: When `true`, entering a `TermKind::Element` with
///   `CompiledType::Complex(cid)` descends into its child model group `cid`; recursive calls
///   pass `false` so traversal stops at direct child elements instead of walking grandchildren.
/// - `visited`: Scratch set of already-visited `NodeId`s used to prevent infinite recursion on
///   cyclic group references. Callers typically clear `visited` between distinct step queries.
/// - `out`: Output buffer receiving matching direct child element `NodeId`s in traversal order,
///   deduplicated via `!out.contains`.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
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
    // Guard against cyclic model-group or element references in malformed/recursive schemas.
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    // Tolerate dangling NodeIds gracefully so partial/invalid graphs never panic.
    let Some(term) = find_term(terms, node_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(el) => {
            // Only enter a complex element's model group from the root of this step query;
            // recursive traversal handles child elements directly inside Sequence/Choice arms,
            // and simple elements have no child model group to descend into.
            if descend_into_element {
                if let CompiledType::Complex(cid) = el.type_ir {
                    // Pass `descend_into_element = false` so nested elements are not entered.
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
            // Sequences are transparent in the infoset: test element members, recurse into groups.
            for &m_id in &seq.members {
                if let Some(mt) = find_term(terms, m_id) {
                    if matches!(mt.kind, TermKind::Element(_)) {
                        // Direct child element: record once if its QName satisfies `step`.
                        if step_matches_element_term(step, mt, in_scope_namespaces, policy)
                            && !out.contains(&m_id)
                        {
                            out.push(m_id);
                        }
                    } else {
                        // Nested Sequence, Choice, or GroupRef: descend transparently.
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
            // Choices are transparent in the infoset: inspect every branch for direct children.
            for &b_id in &ch.branches {
                if let Some(bt) = find_term(terms, b_id) {
                    if matches!(bt.kind, TermKind::Element(_)) {
                        // Direct child element branch: deduplicate in case multiple branches share a NodeId.
                        if step_matches_element_term(step, bt, in_scope_namespaces, policy)
                            && !out.contains(&b_id)
                        {
                            out.push(b_id);
                        }
                    } else {
                        // Nested Sequence, Choice, or GroupRef branch: descend transparently.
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
            // Group references forward transparently to the referenced sequence/choice group.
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

/// SIR equivalent of `collect_direct_child_element_ids`, operating on `SemanticSchema`
/// (`SemanticTerm` / `SemanticTermKind`) instead of HIR `CompiledTerm` slices.
///
/// Used during SIR lowering (e.g. resolving choice dispatch or path references directly on
/// semantic terms) while preserving identical infoset child-visibility and namespace-matching
/// semantics to the HIR pass.
///
/// # Arguments
///
/// - `schema`: Lowered `SemanticSchema` whose `semantic_term` table supplies `SemanticTerm` nodes.
/// - `node_id`: Starting `NodeId` in `schema` (complex element when `descend_into_element` is
///   `true`, or model group when `false`).
/// - `step`: XPath child step to match against candidate child element names.
/// - `in_scope_namespaces`: Active `(prefix, uri)` namespace bindings at the expression origin.
/// - `policy`: `UnqualifiedPathStepPolicy` for unprefixed steps.
/// - `descend_into_element`: When `true`, entering a `SemanticTermKind::ComplexElement` descends
///   into its `child_id` model group; recursive calls pass `false` so traversal stops at direct
///   child elements.
/// - `visited`: Scratch set of already-visited `NodeId`s preventing infinite loops on cycles.
/// - `out`: Output buffer receiving deduplicated matching direct child element `NodeId`s.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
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

    // Cycle guard for recursive or shared model-group references.
    if visited.contains(&node_id) {
        return;
    }
    visited.push(node_id);
    // Tolerate unpopulated or out-of-range NodeIds without panicking.
    let Some(term) = schema.semantic_term(node_id) else {
        return;
    };
    match &term.kind {
        // Simple elements have no child model group or child elements.
        SemanticTermKind::SimpleElement { .. } => {}
        // Complex elements expose a single child model-group NodeId (`child_id`).
        SemanticTermKind::ComplexElement { child_id, .. } => {
            // Descend only when starting from the context element (`descend_into_element = true`).
            if descend_into_element {
                // Reset `descend_into_element` to `false` so nested elements are not walked into.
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
            // Inspect each sequence member: collect matching elements, recurse into model groups.
            for member in &seq.members {
                let m_id = member.member_id;
                if let Some(mt) = schema.semantic_term(m_id) {
                    if mt.is_element() {
                        // Direct child element (simple or complex): test QName and deduplicate.
                        if step_matches_qname(step, &mt.name, in_scope_namespaces, policy)
                            && !out.contains(&m_id)
                        {
                            out.push(m_id);
                        }
                    } else {
                        // Nested Sequence, Choice, or GroupRef: descend transparently.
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
            // Inspect every choice branch: collect matching elements, recurse into model groups.
            for branch in &ch.branches {
                let b_id = branch.branch_id;
                if let Some(bt) = schema.semantic_term(b_id) {
                    if bt.is_element() {
                        // Direct child element branch: test QName and deduplicate.
                        if step_matches_qname(step, &bt.name, in_scope_namespaces, policy)
                            && !out.contains(&b_id)
                        {
                            out.push(b_id);
                        }
                    } else {
                        // Nested Sequence, Choice, or GroupRef branch: descend transparently.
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
            // Follow the group reference's immediate target group transparently.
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
