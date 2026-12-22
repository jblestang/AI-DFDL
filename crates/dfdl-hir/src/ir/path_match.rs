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
pub use dfdl_core::schema::semantic::path_match::step_matches_qname;
use alloc::string::String;
use alloc::vec::Vec;

// Dense schema node identifier shared across HIR and SIR graphs.
use dfdl_core::schema::common::NodeId;
// HIR term graph types traversed by `find_term` and `collect_direct_child_element_ids`.
use super::schema::{CompiledTerm, CompiledType, TermKind};
// Parsed XPath step AST (`PathStep`, `StepTarget`) and Daffodil unqualified-step policy.
use dfdl_core::types::PathStep;
use dfdl_types::UnqualifiedPathStepPolicy;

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


