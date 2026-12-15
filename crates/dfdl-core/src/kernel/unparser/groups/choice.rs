//! DFDL choice group unparsing helpers (branch QName matching, UPA ambiguity checks, and dispatch key stripping).
//!
//! Normative reference: [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197).

extern crate alloc;
use alloc::vec::Vec;

use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::schema::ir::{NodeId, TermKind};

use crate::kernel::unparser::UnparserEngine;

impl<'a> UnparserEngine<'a> {
    pub(crate) fn branch_matches_current_element(
        &self,
        branch_term_id: NodeId,
        parent_elem: &InfosetElement,
    ) -> bool {
        let current_child = match parent_elem.children.get(self.child_cursor) {
            Some(InfosetNode::Element(e)) => e,
            _ => return false,
        };
        self.branch_matches_element(branch_term_id, &current_child.name)
    }

    pub(crate) fn branch_matches_element(
        &self,
        branch_term_id: NodeId,
        target_name: &crate::types::QName,
    ) -> bool {
        let mut visited = Vec::new();
        self.branch_matches_element_visited(branch_term_id, target_name, &mut visited)
    }

    pub(super) fn term_skippable_for_choice_match(&self, term_id: NodeId, visited: &mut Vec<NodeId>) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        let Some(term) = self.schema.get_term(term_id) else {
            return false;
        };
        // Only hidden terms are absent from the unparse infoset; visible non-hidden IVC elements
        // (e.g. `TestLayersBomb.tdml` `inVars`) emit infoset events and must not be skipped across
        // choice branches or they create UPA collisions.
        if term.properties.is_hidden {
            return true;
        }
        visited.push(term_id);
        let skip = match &term.kind {
            TermKind::Element(_) => false,
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .all(|&m_id| self.term_skippable_for_choice_match(m_id, visited)),
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b_id| self.term_skippable_for_choice_match(b_id, visited)),
            TermKind::GroupRef(g_id) => self.term_skippable_for_choice_match(*g_id, visited),
        };
        let _ = visited.pop();
        skip
    }

    pub(super) fn branch_matches_element_visited(
        &self,
        branch_term_id: NodeId,
        target_name: &crate::types::QName,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&branch_term_id) {
            return false;
        }
        let Some(term) = self.schema.get_term(branch_term_id) else {
            return false;
        };
        if term.properties.is_hidden {
            return false;
        }
        visited.push(branch_term_id);
        let matched = match &term.kind {
            TermKind::Element(el) => {
                el.name.local_name == target_name.local_name
                    && match (&el.name.namespace, &target_name.namespace) {
                        (Some(ns1), Some(ns2)) => ns1 == ns2,
                        (None, None) => true,
                        _ => false,
                    }
            }
            TermKind::Sequence(seq) => {
                if term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered {
                    seq.members
                        .iter()
                        .any(|&m_id| self.branch_matches_element_visited(m_id, target_name, visited))
                } else {
                    let mut found = false;
                    for &m_id in &seq.members {
                        if self.branch_matches_element_visited(m_id, target_name, visited) {
                            found = true;
                            break;
                        }
                        if self.term_skippable_for_choice_match(m_id, visited)
                            || self.branch_can_be_empty_visited(m_id, visited)
                        {
                            continue;
                        }
                        break;
                    }
                    found
                }
            }
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b_id| self.branch_matches_element_visited(b_id, target_name, visited)),
            TermKind::GroupRef(target_id) => {
                self.branch_matches_element_visited(*target_id, target_name, visited)
            }
        };
        let _ = visited.pop();
        matched
    }

    /// Recursively checks if a branch term can legally produce zero unparsed infoset events.
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        let mut visited = Vec::new();
        self.branch_can_be_empty_visited(branch_term_id, &mut visited)
    }

    pub(super) fn branch_can_be_empty_visited(
        &self,
        branch_term_id: NodeId,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&branch_term_id) {
            return false;
        }
        let Some(term) = self.schema.get_term(branch_term_id) else {
            return false;
        };
        visited.push(branch_term_id);
        let empty_ok = match &term.kind {
            TermKind::Element(el) => {
                if el.min_occurs == 0 {
                    true
                } else if term.properties.input_value_calc_prop.is_some() {
                    false
                } else if term.properties.output_value_calc_prop.is_some() {
                    true
                } else if term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::Expression
                {
                    false
                } else {
                    let eff_def = crate::kernel::unparser::effective_default_value(el, &term.properties);
                    if (el.is_nillable && term.properties.use_nil_for_default())
                        || eff_def.is_some()
                    {
                        true
                    } else {
                        match el.type_ir {
                            crate::schema::ir::CompiledType::Complex(complex_id) => {
                                self.branch_can_be_empty_visited(complex_id, visited)
                            }
                            crate::schema::ir::CompiledType::Simple(_) => false,
                        }
                    }
                }
            }
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .all(|&m_id| self.branch_can_be_empty_visited(m_id, visited)),
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b_id| self.branch_can_be_empty_visited(b_id, visited)),
            TermKind::GroupRef(target_id) => {
                self.branch_can_be_empty_visited(*target_id, visited)
            }
        };
        let _ = visited.pop();
        empty_ok
    }

    /// Returns `true` if `term` is a complex element whose entire model group can default on unparse (§9.4.2).
    pub(crate) fn element_can_default_complex(&self, term: &crate::schema::CompiledTerm) -> bool {
        if let TermKind::Element(ref el) = term.kind {
            if let crate::schema::ir::CompiledType::Complex(cid) = el.type_ir {
                return term.properties.input_value_calc_prop.is_none()
                    && self.branch_can_be_empty(cid);
            }
        }
        false
    }

}
