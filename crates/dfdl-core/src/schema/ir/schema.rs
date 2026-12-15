//! Compiled executable schema graph structures (`CompiledSchema`, `CompiledTerm`, etc.).
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131).

extern crate alloc;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::enums::{LengthKind, NodeId};
use super::properties::ResolvedProperties;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::types::QName;

/// Compiled schema type definition (Simple or Complex).
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledType {
    /// Simple type with primitive DFDL scalar type.
    Simple(DfdlSimpleType),
    /// Complex container type referencing a child sequence or choice `NodeId`.
    Complex(NodeId),
}

/// Compiled Element Information Item declaration in IR graph.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledElement {
    /// Qualified name of the element.
    pub name: QName,
    /// Compiled type definition.
    pub type_ir: CompiledType,
    /// Minimum allowed occurrences (minOccurs).
    pub min_occurs: usize,
    /// Maximum allowed occurrences (maxOccurs, None = unbounded).
    pub max_occurs: Option<usize>,
    /// Whether element supports nillable state.
    pub is_nillable: bool,
    /// Optional element default value.
    pub default_value: Option<DfdlValue>,
}

/// Compiled sequence group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSequence {
    /// Ordered list of member term `NodeId` references.
    pub members: Vec<NodeId>,
}

/// Compiled choice group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledChoice {
    /// List of alternative branch term `NodeId` references.
    pub branches: Vec<NodeId>,
}

/// Executable schema term kind.
#[derive(Debug, Clone, PartialEq)]
pub enum TermKind {
    /// Element term.
    Element(CompiledElement),
    /// Sequence group term.
    Sequence(CompiledSequence),
    /// Choice group term.
    Choice(CompiledChoice),
    /// Group reference term.
    GroupRef(NodeId),
}

/// Executable schema term combining identifier, QName, term kind, and interned resolved properties.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTerm {
    /// Unique internal node identifier.
    pub id: NodeId,
    /// Qualified name of the term.
    pub name: QName,
    /// Specific term kind (Element, Sequence, Choice, GroupRef).
    pub kind: TermKind,
    /// Interned DFDL property set shared across identical property configurations.
    pub properties: Arc<ResolvedProperties>,
}

/// Immutable, fully validated compiled DFDL schema intermediate representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSchema {
    /// Root entry element `NodeId`.
    pub root_element_id: NodeId,
    /// Immutable graph arena storing compiled terms by `NodeId`.
    pub terms: Vec<CompiledTerm>,
    /// Table of DFDL variables defined in schema (§7).
    pub variable_map: crate::expr::variables::VariableMap,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable. Defaults to `false`, i.e. 1-bit
    /// signed binary integers are allowed (they behave as unsigned); when `true` they are an error.
    pub disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable: upper bound on array occurrences parsed; `None` means unlimited.
    pub max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§18.4).
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for xs:hexBinary values.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable: maximum allowed byte length for leadingSkip and trailingSkip.
    pub max_skip_length_in_bytes: usize,
    /// Inverse of the `allowExpressionResultCoercion` tunable. Defaults to `false`, i.e.
    /// expression result automatic coercion is allowed.
    pub disallow_expression_result_coercion: bool,
    /// Precomputed cache of whether each term has physical representation in the data stream.
    /// Indexed by NodeId.0 as usize for O(1) zero-allocation lookup.
    pub term_representation: Vec<bool>,
    /// Precomputed cache of whether each term (or any descendant) can suspend during unparsing.
    /// Indexed by NodeId.0 as usize for O(1) lookup without runtime recursion.
    pub term_can_suspend: Vec<bool>,
    /// True when the schema contains dynamic expressions or prefixed lengths that may query
    /// unparsed bit positions (`dfdl:contentLength` / `dfdl:valueLength` / forward suspensions).
    pub needs_unparsed_start_bits: bool,
    /// Schema Definition Warnings emitted during schema compilation (not escalated to errors).
    pub warnings: Vec<alloc::string::String>,
    /// Optional source file or model identifier associated with this compiled schema.
    pub source_name: Option<alloc::string::String>,
}

impl CompiledSchema {
    /// Precomputes the representation table for all registered terms.
    pub fn precompute_term_representations(&mut self) {
        let max_id = self.terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
        let mut rep = alloc::vec![false; max_id.saturating_add(1)];
        let mut visited = alloc::vec::Vec::new();
        for term in &self.terms {
            visited.clear();
            let has_rep = self.term_has_representation_impl(term.id, &mut visited);
            if let Some(slot) = rep.get_mut(term.id.0 as usize) {
                *slot = has_rep;
            }
        }
        self.term_representation = rep;
    }

    /// Precomputes `term_can_suspend` per term and `needs_unparsed_start_bits` for the schema.
    pub fn precompute_term_can_suspend(&mut self) {
        let max_id = self.terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
        let mut table = alloc::vec![false; max_id.saturating_add(1)];
        for term in &self.terms {
            let can = self.term_has_dynamic_suspension_impl(term.id, 0);
            if let Some(slot) = table.get_mut(term.id.0 as usize) {
                *slot = can;
            }
        }
        self.term_can_suspend = table;
        self.needs_unparsed_start_bits = self.term_can_suspend.iter().any(|&b| b)
            || self.terms.iter().any(|t| {
                t.properties.length_kind == super::enums::LengthKind::Prefixed
                    || t.properties.input_value_calc_prop.is_some()
            });
    }

    /// Returns whether `term_id` (or any nested descendant) may suspend during unparsing (§9.7, §17, §18.6).
    #[inline]
    #[must_use]
    pub fn term_can_suspend(&self, term_id: NodeId) -> bool {
        if let Some(&can) = self.term_can_suspend.get(term_id.0 as usize) {
            can
        } else {
            self.term_has_dynamic_suspension_impl(term_id, 0)
        }
    }

    fn term_has_dynamic_suspension_impl(&self, term_id: NodeId, depth: usize) -> bool {
        if depth >= 16 {
            return false;
        }
        let Some(term) = self.get_term(term_id) else {
            return false;
        };
        let props = &term.properties;
        let is_expr_str = |raw_opt: Option<&str>| -> bool {
            raw_opt.is_some_and(|s| {
                matches!(
                    crate::expr::PropertySyntax::parse(s),
                    crate::expr::PropertySyntax::Expression(_)
                )
            })
        };
        let has_dynamic_prop = props.output_value_calc_prop.is_some()
            || !props.set_variables_compiled.is_empty()
            || !props.new_variable_instances_compiled.is_empty()
            || props.encoding_prop.is_expression()
            || props.byte_order_prop.is_expression()
            || props.length_prop.as_ref().is_some_and(super::properties::DfdlProp::is_expression)
            || props.occurs_count_prop.as_ref().is_some_and(super::properties::DfdlProp::is_expression)
            || props.initiator_prop.as_ref().is_some_and(super::properties::DfdlProp::is_expression)
            || props.terminator_prop.as_ref().is_some_and(super::properties::DfdlProp::is_expression)
            || props.separator_prop.as_ref().is_some_and(super::properties::DfdlProp::is_expression)
            || props.output_new_line_prop().is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .text_standard_decimal_separator_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .text_standard_grouping_separator_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .text_standard_exponent_rep_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .text_boolean_true_rep_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .text_boolean_false_rep_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .calendar_pattern_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .calendar_language_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .calendar_time_zone_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props
                .binary_float_rep_prop()
                .is_some_and(super::properties::DfdlProp::is_expression)
            || props.escape_scheme.as_ref().is_some_and(|es| {
                is_expr_str(es.escape_character.as_deref())
                    || is_expr_str(es.escape_escape_character.as_deref())
            });
        if has_dynamic_prop {
            return true;
        }
        let next = depth.saturating_add(1);
        match &term.kind {
            TermKind::Element(el) => match el.type_ir {
                super::CompiledType::Complex(cid) => {
                    self.term_has_dynamic_suspension_impl(cid, next)
                }
                super::CompiledType::Simple(_) => false,
            },
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|&m| self.term_has_dynamic_suspension_impl(m, next)),
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b| self.term_has_dynamic_suspension_impl(b, next)),
            TermKind::GroupRef(target_id) => {
                self.term_has_dynamic_suspension_impl(*target_id, next)
            }
        }
    }

    /// Resolves a term by `NodeId` from the schema graph arena.
    #[inline]
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        let idx = id.0 as usize;
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the root `CompiledTerm` of the schema graph.
    #[must_use]
    pub fn root_term(&self) -> Option<&CompiledTerm> {
        self.get_term(self.root_element_id)
    }

    /// Finds a compiled element term NodeId by local name.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms
            .iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Determines whether a term has physical representation in the data stream (§9.2, §11.3).
    ///
    /// An element has representation if:
    /// - It does NOT have `dfdl:inputValueCalc` specified, AND
    /// - Either it has framing (`dfdl:initiator` / `dfdl:terminator`), OR
    /// - It is a simple element, OR
    /// - It is a complex element containing at least one child term that has representation.
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        if let Some(&has_rep) = self.term_representation.get(term_id.0 as usize) {
            has_rep
        } else {
            let mut visited = alloc::vec::Vec::new();
            self.term_has_representation_impl(term_id, &mut visited)
        }
    }

    fn term_has_representation_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let res = 'eval: {
            let term = match self.get_term(term_id) {
                Some(t) => t,
                None => break 'eval false,
            };

            // If the element has inputValueCalc, it NEVER has representation in the data stream (§11.3)
            if term.properties.input_value_calc_prop.is_some() {
                break 'eval false;
            }

            // Alignment skips and non-empty initiator/terminator imply representation (§9.2, §12.1).
            // A separator alone on a sequence with zero represented children has no wire representation.
            if term.properties.leading_skip > 0
                || term.properties.trailing_skip > 0
                || (term.properties.alignment > 1
                    && term.properties.alignment_kind == super::enums::AlignmentKind::Automatic)
                || term
                    .properties
                    .initiator_str()
                    .is_some_and(|s| !s.is_empty())
                || term
                    .properties
                    .terminator_str()
                    .is_some_and(|s| !s.is_empty())
            {
                break 'eval true;
            }

            match &term.kind {
                TermKind::Element(elem) => match &elem.type_ir {
                    CompiledType::Simple(_) => true,
                    CompiledType::Complex(child_id) => {
                        if matches!(
                            term.properties.length_kind,
                            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
                        ) {
                            true
                        } else {
                            self.term_has_representation_impl(*child_id, visited)
                        }
                    }
                },
                TermKind::Sequence(seq) => seq
                    .members
                    .iter()
                    .any(|&member_id| self.term_has_representation_impl(member_id, visited)),
                TermKind::Choice(choice) => choice
                    .branches
                    .iter()
                    .any(|&branch_id| self.term_has_representation_impl(branch_id, visited)),
                TermKind::GroupRef(ref_id) => self.term_has_representation_impl(*ref_id, visited),
            }
        };

        visited.pop();
        res
    }

    /// Returns `true` if `term_id` strictly requires reading or consuming non-empty
    /// physical representation from the bitstream (mandatory element, delimiter, or all choice branches).
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_requires_representation_impl(term_id, &mut visited)
    }

    fn term_requires_representation_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let res = 'eval: {
            let term = match self.get_term(term_id) {
                Some(t) => t,
                None => break 'eval false,
            };

            // An inputValueCalc element never consumes data from the bitstream (§11.3).
            if term.properties.input_value_calc_prop.is_some() {
                break 'eval false;
            }

            if term.properties.leading_skip > 0
                || term.properties.trailing_skip > 0
                || term
                    .properties
                    .initiator_str()
                    .is_some_and(|s| !s.is_empty())
                || term
                    .properties
                    .terminator_str()
                    .is_some_and(|s| !s.is_empty())
            {
                break 'eval true;
            }

            match &term.kind {
                TermKind::Element(elem) => match &elem.type_ir {
                    CompiledType::Simple(_) => true,
                    CompiledType::Complex(child_id) => {
                        if matches!(
                            term.properties.length_kind,
                            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
                        ) {
                            true
                        } else {
                            self.term_requires_representation_impl(*child_id, visited)
                        }
                    }
                },
                TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                    // Skip optional element members; only mandatory children require representation.
                    if let Some(m_term) = self.get_term(member_id) {
                        if let TermKind::Element(ref m_el) = m_term.kind {
                            if m_el.min_occurs == 0 {
                                return false;
                            }
                        }
                    }
                    self.term_requires_representation_impl(member_id, visited)
                }),
                TermKind::Choice(choice) => {
                    !choice.branches.is_empty()
                        && choice.branches.iter().all(|&branch_id| {
                            if let Some(b_term) = self.get_term(branch_id) {
                                if let TermKind::Element(ref b_el) = b_term.kind {
                                    if b_el.min_occurs == 0 {
                                        return false;
                                    }
                                }
                            }
                            self.term_requires_representation_impl(branch_id, visited)
                        })
                }
                TermKind::GroupRef(ref_id) => {
                    self.term_requires_representation_impl(*ref_id, visited)
                }
            }
        };

        visited.pop();
        res
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work
    /// (such as a required `dfdl:inputValueCalc` element) that can still fail or succeed at EOF.
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_has_required_zero_repr_work_impl(term_id, &mut visited)
    }

    fn term_has_required_zero_repr_work_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let res = 'eval: {
            let term = match self.get_term(term_id) {
                Some(t) => t,
                None => break 'eval false,
            };

            if term.properties.input_value_calc_prop.is_some() {
                break 'eval true;
            }

            match &term.kind {
                TermKind::Element(elem) => match &elem.type_ir {
                    CompiledType::Simple(_) => false,
                    CompiledType::Complex(child_id) => {
                        self.term_has_required_zero_repr_work_impl(*child_id, visited)
                    }
                },
                TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                    if let Some(m_term) = self.get_term(member_id) {
                        if let TermKind::Element(ref m_el) = m_term.kind {
                            if m_el.min_occurs == 0 {
                                return false;
                            }
                        }
                    }
                    self.term_has_required_zero_repr_work_impl(member_id, visited)
                }),
                TermKind::Choice(choice) => {
                    !choice.branches.is_empty()
                        && choice.branches.iter().all(|&branch_id| {
                            if let Some(b_term) = self.get_term(branch_id) {
                                if let TermKind::Element(ref b_el) = b_term.kind {
                                    if b_el.min_occurs == 0 {
                                        return false;
                                    }
                                }
                            }
                            self.term_has_required_zero_repr_work_impl(branch_id, visited)
                        })
                }
                TermKind::GroupRef(ref_id) => {
                    self.term_has_required_zero_repr_work_impl(*ref_id, visited)
                }
            }
        };

        visited.pop();
        res
    }

    /// Finds a compiled element term by traversing an `InfosetPath` from schema root.
    #[must_use]
    pub fn find_term_by_path(&self, path: &crate::types::InfosetPath) -> Option<&CompiledTerm> {
        let steps = path.steps();
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        let mut stack: Vec<&CompiledTerm> = alloc::vec![root];
        while idx < steps.len() {
            let step = steps.get(idx)?;
            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }
            if step.is_parent() {
                if stack.len() <= 1 {
                    return None;
                }
                stack.pop();
                idx = idx.saturating_add(1);
                continue;
            }

            let curr_term = *stack.last()?;
            let target_name = step.local_name();
            let mut matches: Vec<&CompiledTerm> = Vec::new();
            self.find_direct_child_element_terms(curr_term.id, target_name, &mut matches);
            let found = matches.first().copied()?;
            stack.push(found);
            idx = idx.saturating_add(1);
        }

        stack.last().copied()
    }

    /// Finds direct child element terms of `parent_id` whose local name matches `child_name`,
    /// recursing only through sequence, choice, and group-ref model groups (not into child complex elements).
    pub(super) fn find_direct_child_element_terms<'a>(
        &'a self,
        parent_id: NodeId,
        child_name: &str,
        results: &mut Vec<&'a CompiledTerm>,
    ) {
        let mut visited = Vec::new();
        self.find_direct_child_element_terms_impl(parent_id, child_name, true, &mut visited, results);
    }

    fn find_direct_child_element_terms_impl<'a>(
        &'a self,
        node_id: NodeId,
        child_name: &str,
        descend_into_element: bool,
        visited: &mut Vec<NodeId>,
        results: &mut Vec<&'a CompiledTerm>,
    ) {
        if visited.contains(&node_id) {
            return;
        }
        visited.push(node_id);

        let Some(node) = self.get_term(node_id) else {
            return;
        };
        match &node.kind {
            TermKind::Element(el) => {
                if descend_into_element {
                    if let CompiledType::Complex(seq_id) = el.type_ir {
                        self.find_direct_child_element_terms_impl(
                            seq_id,
                            child_name,
                            false,
                            visited,
                            results,
                        );
                    }
                }
            }
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    if let Some(term) = self.get_term(member_id) {
                        if matches!(term.kind, TermKind::Element(_)) {
                            let local = term
                                .name
                                .local_name
                                .split(':')
                                .next_back()
                                .unwrap_or(&term.name.local_name);
                            if local == child_name {
                                results.push(term);
                            }
                        } else {
                            self.find_direct_child_element_terms_impl(
                                member_id,
                                child_name,
                                false,
                                visited,
                                results,
                            );
                        }
                    }
                }
            }
            TermKind::Choice(ch) => {
                for &branch_id in &ch.branches {
                    if let Some(term) = self.get_term(branch_id) {
                        if matches!(term.kind, TermKind::Element(_)) {
                            let local = term
                                .name
                                .local_name
                                .split(':')
                                .next_back()
                                .unwrap_or(&term.name.local_name);
                            if local == child_name {
                                results.push(term);
                            }
                        } else {
                            self.find_direct_child_element_terms_impl(
                                branch_id,
                                child_name,
                                false,
                                visited,
                                results,
                            );
                        }
                    }
                }
            }
            TermKind::GroupRef(target_id) => {
                self.find_direct_child_element_terms_impl(
                    *target_id,
                    child_name,
                    false,
                    visited,
                    results,
                );
            }
        }
    }
}
