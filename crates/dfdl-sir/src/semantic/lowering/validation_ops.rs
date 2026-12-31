//! Runtime validation helpers and choice test-matching helpers attached to [`SemanticSchema`].
//!
//! Kept in a dedicated module under `semantic::lowering` so:
//! - `semantic::lowering::pools` stays focused purely on pool accessors;
//! - `semantic::choice` has zero reverse dependency on `semantic::lowering` (breaks Cycle 3);
//! - `semantic::validation` stays a leaf dependency of `semantic::lowering` (no reverse cycle).

extern crate alloc;
#[cfg(any(test, feature = "test-helpers"))]
use alloc::collections::BTreeSet;
#[cfg(any(test, feature = "test-helpers"))]
use alloc::string::String;
use alloc::vec::Vec;

use super::{SemanticSchema, SemanticTerm};
#[cfg(any(test, feature = "test-helpers"))]
use super::SemanticTermKind;
#[cfg(any(test, feature = "test-helpers"))]
use crate::types::{NodeId, SequenceKind};
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::error::DFDLError;
#[cfg(any(test, feature = "test-helpers"))]
use dfdl_types::types::QName;

impl SemanticSchema {
    /// Validates `val` against lowered XSD facets on `term` and appends any `Validation` errors
    /// into `out`.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to validate.
    /// - `elem_name`: Element `QName` used in diagnostic formatting.
    /// - `byte_pos`: Optional 0-based byte offset in the data stream.
    /// - `out`: Destination diagnostic buffer.
    ///
    /// # Returns
    ///
    /// Count of validation errors dropped if `out` reached capacity.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Facets)
    pub fn push_facet_validation_errors(
        &self,
        term: &SemanticTerm,
        val: &dfdl_infoset::DfdlValue,
        elem_name: &dfdl_types::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> dfdl_types::error::DFDLResult<usize> {
        let qname = self.format_element_qname(term, elem_name);
        let string_as_xml = term.validation().is_some_and(|v| v.string_as_xml);
        crate::semantic::validation::push_facet_validation_errors_with(
            &qname,
            string_as_xml,
            term.facets(),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against lowered `xs:element/@fixed` and pushes a `Validation` error
    /// into `out` on mismatch. Returns `false` if the diagnostic could not be appended.
    ///
    /// # Arguments
    ///
    /// - `term`: Lowered element `SemanticTerm`.
    /// - `val`: Logical `DfdlValue` to compare against `@fixed`.
    /// - `st`: Element `DfdlSimpleType` governing equality semantics.
    /// - `elem_name`: Element `QName` used in diagnostic formatting.
    /// - `byte_pos`: Optional 0-based byte offset in the data stream.
    /// - `out`: Destination diagnostic buffer.
    ///
    /// # Returns
    ///
    /// `true` if validation succeeded or the error was appended; `false` if `out` could not grow.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD Simple Type Constraints)
    pub fn push_fixed_value_validation_error(
        &self,
        term: &SemanticTerm,
        val: &dfdl_infoset::DfdlValue,
        st: DfdlSimpleType,
        elem_name: &dfdl_types::types::QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        let qname = self.format_element_qname(term, elem_name);
        crate::semantic::validation::push_fixed_value_validation_error_with(
            &qname,
            term.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }
}

/// Test-only helper collecting leading visible element QNames for a semantic choice branch.
#[cfg(any(test, feature = "test-helpers"))]
fn collect_branch_first_qnames_semantic(
    semantic_terms: &[Option<SemanticTerm>],
    term_id: NodeId,
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    if visited.contains(&term_id) {
        return;
    }
    let Some(Some(term)) = semantic_terms.get(term_id.0 as usize) else {
        return;
    };
    if term.framing.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
            out.insert((
                term.name
                    .namespace
                    .as_ref()
                    .map(|ns| String::from(ns.as_str())),
                term.name.local_name.clone(),
            ));
        }
        SemanticTermKind::Sequence(seq) => {
            if seq.kind == SequenceKind::Unordered {
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                }
            } else {
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                    let m_slot = m.member_id.0 as usize;
                    let m_skip = skippable.get(m_slot).copied().unwrap_or(false);
                    let m_empty = semantic_terms
                        .get(m_slot)
                        .and_then(Option::as_ref)
                        .is_some_and(|st| st.analysis.can_be_empty_on_unparse);
                    if !m_skip && !m_empty {
                        break;
                    }
                }
            }
        }
        SemanticTermKind::Choice(ch) => {
            for b in &ch.branches {
                collect_branch_first_qnames_semantic(
                    semantic_terms,
                    b.branch_id,
                    skippable,
                    visited,
                    out,
                );
            }
        }
        SemanticTermKind::GroupRef(gref) => {
            collect_branch_first_qnames_semantic(
                semantic_terms,
                gref.immediate_target,
                skippable,
                visited,
                out,
            );
        }
    }
    let _ = visited.pop();
}

/// Test-only helper checking whether `branch_id` can start with `target` in the lowered Semantic IR.
#[cfg(any(test, feature = "test-helpers"))]
pub(super) fn branch_matches_qname_for_test(
    semantic_terms: &[Option<SemanticTerm>],
    branch_id: NodeId,
    target: &QName,
) -> bool {
    let slot_len = semantic_terms.len();
    let mut skippable = alloc::vec![false; slot_len];
    let mut visited = Vec::new();
    for term_opt in semantic_terms {
        let Some(term) = term_opt else {
            continue;
        };
        let mut stack = Vec::new();
        fn is_skip(
            semantic_terms: &[Option<SemanticTerm>],
            id: NodeId,
            stack: &mut Vec<NodeId>,
        ) -> bool {
            if stack.contains(&id) {
                return false;
            }
            let Some(Some(t)) = semantic_terms.get(id.0 as usize) else {
                return false;
            };
            if t.framing.is_hidden {
                return true;
            }
            stack.push(id);
            let res = match &t.kind {
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => false,
                SemanticTermKind::Sequence(s) => s
                    .members
                    .iter()
                    .all(|m| is_skip(semantic_terms, m.member_id, stack)),
                SemanticTermKind::Choice(c) => c
                    .branches
                    .iter()
                    .any(|b| is_skip(semantic_terms, b.branch_id, stack)),
                SemanticTermKind::GroupRef(g) => is_skip(semantic_terms, g.immediate_target, stack),
            };
            let _ = stack.pop();
            res
        }
        if let Some(s) = skippable.get_mut(term.id.0 as usize) {
            *s = is_skip(semantic_terms, term.id, &mut stack);
        }
    }
    let mut qnames = BTreeSet::new();
    collect_branch_first_qnames_semantic(
        semantic_terms,
        branch_id,
        &skippable,
        &mut visited,
        &mut qnames,
    );
    let key = (
        target
            .namespace
            .as_ref()
            .map(|ns| String::from(ns.as_str())),
        target.local_name.clone(),
    );
    qnames.contains(&key)
}
