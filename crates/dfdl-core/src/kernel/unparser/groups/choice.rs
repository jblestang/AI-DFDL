//! DFDL choice group unparsing helpers backed by precomputed Gate 2 SIR analyses.
//!
//! Normative reference: [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197).

use crate::schema::ir::{NodeId, TermKind};

use crate::kernel::unparser::UnparserEngine;

impl<'a> UnparserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn branch_matches_element(
        &self,
        branch_term_id: NodeId,
        target_name: &crate::types::QName,
    ) -> bool {
        self.schema
            .semantic()
            .branch_matches_qname_for_test(self.schema.terms(), branch_term_id, target_name)
    }

    /// Returns in O(1) whether `branch_term_id` can legally produce zero unparsed infoset events.
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        self.schema
            .term_analysis(branch_term_id)
            .is_some_and(|a| a.can_be_empty_on_unparse)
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
