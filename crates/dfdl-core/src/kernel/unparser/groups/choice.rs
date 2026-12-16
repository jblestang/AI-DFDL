//! DFDL choice group unparsing helpers backed by precomputed Gate 2 SIR analyses.
//!
//! Normative reference: [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197).

use crate::schema::types::NodeId;

use crate::kernel::unparser::UnparserEngine;

impl<'a> UnparserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn branch_matches_element(
        &self,
        branch_term_id: NodeId,
        target_name: &crate::types::QName,
    ) -> bool {
        self.schema
            .branch_matches_qname_for_test(branch_term_id, target_name)
    }

    /// Returns in O(1) whether `branch_term_id` can legally produce zero unparsed infoset events.
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        self.schema
            .term_analysis(branch_term_id)
            .is_some_and(|a| a.can_be_empty_on_unparse)
    }

    /// Returns `true` if `term` is a complex element whose entire model group can default on unparse (§9.4.2).
    pub(crate) fn element_can_default_complex(
        &self,
        term: &crate::schema::semantic::SemanticTerm,
    ) -> bool {
        if let Some(cid) = term.complex_child_id() {
            let has_ivc = term
                .analysis
                .local_effects
                .contains(crate::schema::semantic::EffectFlags::HAS_INPUT_VALUE_CALC);
            return !has_ivc && self.branch_can_be_empty(cid);
        }
        false
    }
}
