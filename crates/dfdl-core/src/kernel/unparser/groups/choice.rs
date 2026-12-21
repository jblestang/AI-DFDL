//! DFDL choice group unparsing helpers backed by precomputed Gate 2 SIR analyses.
//!
//! During unparsing, selecting a branch of a `<xs:choice>` or determining whether a missing
//! complex element can still be serialized via defaulting requires inspecting branch leading
//! QNames and branch emptiness without re-traversing the schema graph on every event.
//! This module exposes O(1) lookup helpers on `UnparserEngine<'a>` that read the precomputed
//! `TermAnalysis` metadata attached to lowered `SemanticTerm` nodes:
//!
//! - `branch_can_be_empty`: reads `can_be_empty_on_unparse` to decide if a branch (or a
//!   complex element's model group) can legally consume zero infoset events.
//! - `element_can_default_complex`: gates complex-element defaulting on the absence of
//!   `dfdl:inputValueCalc` and emptiness of the complex type's model group.
//! - `branch_matches_element` (`#[cfg(test)]`): delegates to `branch_matches_qname_for_test`
//!   to verify leading visible element QName matching across hidden/skippable prefixes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)

use crate::schema::types::NodeId;

use crate::kernel::unparser::UnparserEngine;

impl<'a> UnparserEngine<'a> {
    /// Test-only helper that checks whether `branch_term_id` can start with `target_name`.
    ///
    /// Delegates to `SemanticSchema::branch_matches_qname_for_test` on the lowered Semantic IR, which
    /// recomputes per-term skippability (such as hidden groups and zero-event terms) and walks
    /// leading visible elements of `branch_term_id` to see if `target_name` can appear first.
    ///
    /// # Arguments
    ///
    /// * `branch_term_id` - `NodeId` of the candidate choice branch in `self.schema`.
    /// * `target_name` - Infoset element `QName` being matched against leading visible elements.
    ///
    /// # Returns
    ///
    /// `true` if `target_name` can legally appear as the first visible infoset element of
    /// `branch_term_id`; `false` otherwise (or if `branch_term_id` is absent).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    #[cfg(test)]
    pub(crate) fn branch_matches_element(
        &self,
        branch_term_id: NodeId,
        target_name: &crate::types::QName,
    ) -> bool {
        // Delegate directly to the Semantic IR test helper using `self.schema`'s lowered terms.
        self.schema
            .branch_matches_qname_for_test(branch_term_id, target_name)
    }

    /// Returns in O(1) whether `branch_term_id` can legally produce zero unparsed infoset events.
    ///
    /// Queries the precomputed `TermAnalysis::can_be_empty_on_unparse` flag on `branch_term_id`
    /// in `self.schema`. This is used both when selecting an empty/defaultable choice branch and
    /// when checking whether a complex element's child model group can be defaulted on unparse.
    ///
    /// # Arguments
    ///
    /// * `branch_term_id` - `NodeId` of the choice branch or model-group term to inspect.
    ///
    /// # Returns
    ///
    /// `true` if `branch_term_id` resolves to a valid `TermAnalysis` with
    /// `can_be_empty_on_unparse == true`; `false` if the flag is `false` or the `NodeId` is
    /// missing from the schema's lowered term table.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        // Look up precomputed Gate 2 SIR analysis; missing terms conservatively return `false`.
        self.schema
            .term_analysis(branch_term_id)
            .is_some_and(|a| a.can_be_empty_on_unparse)
    }

    /// Returns `true` if `term` is a complex element whose entire model group can default on unparse.
    ///
    /// A missing complex element in an infoset can only be synthesized during unparsing when:
    /// 1. `term` is a complex element with an inner model group (`complex_child_id()` is `Some`),
    /// 2. `term` does not declare `dfdl:inputValueCalc` (`EffectFlags::HAS_INPUT_VALUE_CALC`),
    ///    since input-value-calculated elements have no unparse representation/defaulting path, and
    /// 3. the inner model group itself can legally produce zero infoset events (`branch_can_be_empty`).
    ///
    /// # Arguments
    ///
    /// * `term` - Lowered `SemanticTerm` representing the candidate element in `self.schema`.
    ///
    /// # Returns
    ///
    /// `true` when `term` is a complex element eligible for complex-type defaulting on unparse;
    /// `false` for simple elements, groups, `dfdl:inputValueCalc` elements, or complex elements
    /// with at least one required non-defaultable child.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    pub(crate) fn element_can_default_complex(
        &self,
        term: &crate::schema::semantic::SemanticTerm,
    ) -> bool {
        // Only `ComplexElement` terms carry an inner sequence/choice `NodeId`.
        if let Some(cid) = term.complex_child_id() {
            // Elements with `dfdl:inputValueCalc` are parse-only and must not default on unparse.
            let has_ivc = term
                .analysis
                .local_effects
                .contains(crate::schema::semantic::EffectFlags::HAS_INPUT_VALUE_CALC);
            // Defaulting succeeds iff IVC is absent and the inner model group can be empty.
            return !has_ivc && self.branch_can_be_empty(cid);
        }
        // Simple elements and non-element group terms are never complex-defaulted here.
        false
    }
}
