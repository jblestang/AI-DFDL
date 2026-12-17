//! Sequence member emptiness, skip-cursor advance, and separator-suppression lookahead for DFDL unparsing.
//!
//! Normative reference: [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110), [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184), [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::schema::semantic::{
    EffectFlags, SemanticSchema, SemanticTermKind, SequenceMemberPlan,
};
use crate::schema::types::{
    EmptyValueDelimiterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, NilKind,
    NilValueDelimiterPolicy, NodeId, OccursCountKind, Representation, SeparatorSuppressionPolicy,
    SequenceKind,
};

use crate::kernel::unparser::UnparserEngine;

/// Stack-inline bitmask (for `<= 64` members) or heap fallback storing whether any subsequent
/// sibling after index `i` produces output during separator suppression lookahead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SubsequentOutputFlags {
    Inline(u64),
    Heap(Vec<bool>),
}

impl SubsequentOutputFlags {
    #[inline]
    pub(super) const fn empty() -> Self {
        Self::Inline(0)
    }

    #[inline]
    pub(super) fn get(&self, idx: usize) -> bool {
        match self {
            Self::Inline(mask) => {
                u32::try_from(idx).ok().filter(|&s| s < 64).is_some_and(|s| ((mask >> s) & 1) != 0)
            }
            Self::Heap(v) => v.get(idx).copied().unwrap_or(false),
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Computes the cursor position after consuming infoset children belonging to `term_id`
    /// starting at `cursor` (used to advance past suspended nested model groups, §9.7, §18.6).
    pub(super) fn skip_term_children(
        &self,
        term_id: NodeId,
        parent: &InfosetElement,
        cursor: usize,
    ) -> usize {
        let mut visited = Vec::new();
        self.skip_term_children_visited(term_id, parent, cursor, &mut visited)
    }

    pub(super) fn skip_term_children_visited(
        &self,
        term_id: NodeId,
        parent: &InfosetElement,
        cursor: usize,
        visited: &mut Vec<NodeId>,
    ) -> usize {
        if visited.contains(&term_id) {
            return cursor;
        }
        let Some(term) = self.schema.semantic_term(term_id) else {
            return cursor;
        };
        visited.push(term_id);
        let next_cursor = match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                if term.framing.is_hidden {
                    cursor
                } else {
                    let mut c = cursor;
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        if occurrence
                            .max_occurs
                            .is_some_and(|cap| c.saturating_sub(cursor) >= cap)
                        {
                            break;
                        }
                        let same_name = elem.name.local_name == term.name.local_name
                            && match (&elem.name.namespace, &term.name.namespace) {
                                (Some(ns1), Some(ns2)) => ns1 == ns2,
                                (None, None) => true,
                                _ => false,
                            };
                        if same_name {
                            c = c.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    c
                }
            }
            SemanticTermKind::Sequence(seq) => {
                let mut c = cursor;
                if seq.kind == SequenceKind::Unordered {
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        let matched_any = seq.members.iter().any(|m| {
                            self.schema.semantic_term(m.member_id).is_some_and(|m_term| {
                                !m_term.framing.is_hidden
                                    && m_term.is_element()
                                    && m_term.name.local_name == elem.name.local_name
                                    && match (&m_term.name.namespace, &elem.name.namespace) {
                                        (Some(m_ns), Some(c_ns)) => m_ns == c_ns,
                                        (None, None) => true,
                                        _ => false,
                                    }
                            })
                        });
                        if matched_any {
                            c = c.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                } else {
                    for m in &seq.members {
                        c = self.skip_term_children_visited(m.member_id, parent, c, visited);
                    }
                }
                c
            }
            SemanticTermKind::Choice(_) => {
                if let Some(InfosetNode::Element(ref elem)) = parent.children.get(cursor) {
                    if let Some(m) = self
                        .schema
                        .choice_plan(term_id)
                        .and_then(|cp| cp.select_unparse_branch(&elem.name))
                    {
                        self.skip_term_children_visited(m.first_branch(), parent, cursor, visited)
                    } else {
                        cursor
                    }
                } else {
                    cursor
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                self.skip_term_children_visited(gref.immediate_target, parent, cursor, visited)
            }
        };
        let _ = visited.pop();
        next_cursor
    }

    /// Executes `dfdl:newVariableInstance`, value/facet validation, and `dfdl:setVariable`
    /// side effects for an optional empty element whose separator/representation is suppressed (§14.2.3).
    pub(super) fn run_suppressed_element_side_effects(
        &mut self,
        member_id: NodeId,
        elem: &InfosetElement,
        occurs_index: Option<usize>,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(member_id) else {
            return Ok(());
        };
        let prev_ns = self.current_namespaces;
        let prev_term_id = self.current_term_id;
        let term_ns = self.schema.term_namespaces(member_id);
        if !term_ns.is_empty() {
            self.current_namespaces = term_ns;
        }
        self.current_term_id = Some(member_id);
        let has_nvi = !self.suppress_stop_value_side_effects
            && term.statements.has_new_variable_instances;
        if has_nvi {
            if let Err(e) = self.execute_new_variable_instances(term) {
                self.current_namespaces = prev_ns;
                self.current_term_id = prev_term_id;
                return Err(e);
            }
        }
        self.path_stack.push((
            term.name.local_name.as_str(),
            crate::kernel::unparser::stack_ns_for(term, elem),
            occurs_index,
        ));
        let res = (|| -> DFDLResult<()> {
            if term.is_element() {
                let eff_val: Option<alloc::borrow::Cow<'_, DfdlValue>> = match &elem.state {
                    ElementState::Value(val) => Some(alloc::borrow::Cow::Borrowed(val)),
                    ElementState::Empty => match term.simple_type() {
                        Some(crate::infoset::DfdlSimpleType::String) => {
                            Some(alloc::borrow::Cow::Owned(DfdlValue::String(
                                alloc::string::String::new(),
                            )))
                        }
                        Some(crate::infoset::DfdlSimpleType::HexBinary) => {
                            Some(alloc::borrow::Cow::Owned(DfdlValue::HexBinary(alloc::vec![])))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(val_ref) = eff_val {
                    if let Some(ref st) = term.simple_type() {
                        crate::kernel::unparser::element::validate_unparse_value_sir(
                            val_ref.as_ref(),
                            st,
                            self.schema,
                            term,
                            self.schema.max_hex_binary_length_in_bytes(),
                        )?;
                    }
                    let is_nil = elem.nil_attribute == Some(true) || elem.state.is_nil();
                    self.validate_unparse_facets_and_fixed(
                        term,
                        val_ref.as_ref(),
                        &elem.name,
                        is_nil,
                    )?;
                }
            }
            if !term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                && !self.suppress_stop_value_side_effects
            {
                self.execute_set_variables(term)?;
            }
            Ok(())
        })();
        self.path_stack.pop();
        if has_nvi {
            self.pop_new_variable_instances(term);
        }
        self.current_namespaces = prev_ns;
        self.current_term_id = prev_term_id;
        res
    }

    /// Finds the range of contiguous child elements matching `term_id`, optionally capped at `max_count`.
    #[inline]
    pub(crate) fn find_child_elements_range_capped(
        &mut self,
        parent: &InfosetElement,
        term_id: NodeId,
        max_count: Option<usize>,
    ) -> (usize, usize) {
        let term = match self.schema.semantic_term(term_id) {
            Some(t) => t,
            None => return (self.child_cursor, self.child_cursor),
        };
        // Hidden elements are not in the infoset per DFDL §14.4
        if term.framing.is_hidden {
            return (self.child_cursor, self.child_cursor);
        }
        let matches_term = |name: &crate::types::QName| -> bool {
            if name.local_name != term.name.local_name {
                return false;
            }
            match (&name.namespace, &term.name.namespace) {
                (Some(ns1), Some(ns2)) => ns1 == ns2,
                (None, None) => true,
                _ => false,
            }
        };
        let start = self.child_cursor;
        let mut c = start;
        while let Some(child_node) = parent.children.get(c) {
            if max_count.is_some_and(|cap| c.saturating_sub(start) >= cap) {
                break;
            }
            match child_node {
                InfosetNode::Element(ref elem) => {
                    if matches_term(&elem.name) {
                        c = c.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
        }
        self.child_cursor = c;
        (start, c)
    }

    /// Returns `true` if `term_id` (or any nested group/choice member) can consume `target_name`.
    pub(super) fn term_can_match_element_name(
        &self,
        term_id: NodeId,
        target_name: &crate::types::QName,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);
        let Some(term) = self.schema.semantic_term(term_id) else {
            return false;
        };
        match &term.kind {
            SemanticTermKind::SimpleElement { .. }
            | SemanticTermKind::ComplexElement { .. } => {
                !term.framing.is_hidden
                    && term.name.local_name == target_name.local_name
                    && match (&term.name.namespace, &target_name.namespace) {
                        (Some(ns1), Some(ns2)) => ns1 == ns2,
                        (None, None) => true,
                        _ => false,
                    }
            }
            SemanticTermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|m| self.term_can_match_element_name(m.member_id, target_name, visited)),
            SemanticTermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|b| self.term_can_match_element_name(b.branch_id, target_name, visited)),
            SemanticTermKind::GroupRef(gref) => {
                self.term_can_match_element_name(gref.immediate_target, target_name, visited)
            }
        }
    }

    /// Determines whether a sequence member produces any unparsed output from the infoset,
    /// starting from `start_cursor`, used for trailing empty separator suppression per DFDL §14.2.
    pub(crate) fn sequence_member_has_output_from(
        &self,
        parent: &InfosetElement,
        term_id: NodeId,
        start_cursor: usize,
    ) -> bool {
        let term = match self.schema.semantic_term(term_id) {
            Some(t) => t,
            None => return false,
        };
        if term
            .analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
            || !self.schema.term_has_representation(term_id)
        {
            return false;
        }
        match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                let has_ovc = term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                if term.framing.is_hidden {
                    if let Some(child_id) = term.complex_child_id() {
                        return (occurrence.min_occurs > 0 || has_ovc)
                            && self.sequence_member_has_output_from(parent, child_id, start_cursor);
                    }
                    return occurrence.min_occurs > 0 || has_ovc;
                }
                let matches_term = |name: &crate::types::QName| -> bool {
                    name.local_name == term.name.local_name
                        && match (&name.namespace, &term.name.namespace) {
                            (Some(ns1), Some(ns2)) => ns1 == ns2,
                            (None, None) => true,
                            _ => false,
                        }
                };
                let has_child = parent
                    .children
                    .get(start_cursor..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|c| match c {
                        InfosetNode::Element(e) => matches_term(&e.name),
                    });
                let eff_def = term.effective_default_value();
                let can_def_complex = term
                    .complex_child_id()
                    .is_some_and(|cid| self.branch_can_be_empty(cid));
                let use_nil_default = occurrence.use_nil_for_default;
                let synthesizes = occurrence.min_occurs > 0
                    && occurrence.occurs_count_kind != OccursCountKind::Parsed
                    && occurrence.occurs_count_kind != OccursCountKind::Expression
                    && (eff_def.is_some()
                        || has_ovc
                        || (term.is_nillable() && use_nil_default)
                        || can_def_complex);
                let is_stop = occurrence.occurs_count_kind == OccursCountKind::StopValue;
                has_child || synthesizes || is_stop
            }
            SemanticTermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|m| self.sequence_member_has_output_from(parent, m.member_id, start_cursor)),
            SemanticTermKind::Choice(choice) => choice
                .branches
                .iter()
                .any(|b| self.sequence_member_has_output_from(parent, b.branch_id, start_cursor)),
            SemanticTermKind::GroupRef(gref) => {
                self.sequence_member_has_output_from(parent, gref.immediate_target, start_cursor)
            }
        }
    }

    /// Evaluates whether `member_id` produces non-empty output while advancing `sim_cursor`
    /// past all infoset children belonging to `member_id` (including nested groups/choices, `P1-57`).
    pub(super) fn member_has_output_and_advance(
        &self,
        parent: &InfosetElement,
        member_id: NodeId,
        following: &[SequenceMemberPlan],
        sim_cursor: &mut usize,
        sep_supp_policy: SeparatorSuppressionPolicy,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&member_id) {
            return false;
        }
        let Some(m_term) = self.schema.semantic_term(member_id) else {
            return false;
        };
        let suppressible = sep_supp_policy != SeparatorSuppressionPolicy::Never;
        let tracks_cycle = matches!(
            m_term.kind,
            SemanticTermKind::Sequence(_)
                | SemanticTermKind::Choice(_)
                | SemanticTermKind::GroupRef(_)
        );
        if tracks_cycle {
            visited.push(member_id);
        }
        let produces = match &m_term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. }
                if !m_term.framing.is_hidden =>
            {
                let cap = occurrence.max_occurs.filter(|_| {
                    let mut v = Vec::new();
                    following.iter().any(|next| {
                        v.clear();
                        self.term_can_match_element_name(next.member_id, &m_term.name, &mut v)
                    })
                });
                let start = *sim_cursor;
                while let Some(InfosetNode::Element(ref elem)) = parent.children.get(*sim_cursor) {
                    if cap.is_some_and(|max| sim_cursor.saturating_sub(start) >= max) {
                        break;
                    }
                    let same_name = elem.name.local_name == m_term.name.local_name
                        && match (&elem.name.namespace, &m_term.name.namespace) {
                            (Some(ns1), Some(ns2)) => ns1 == ns2,
                            (None, None) => true,
                            _ => false,
                        };
                    if same_name {
                        *sim_cursor = sim_cursor.saturating_add(1);
                    } else {
                        break;
                    }
                }
                if m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(member_id)
                {
                    false
                } else if occurrence.occurs_count_kind == OccursCountKind::StopValue {
                    true
                } else if *sim_cursor > start {
                    if suppressible {
                        parent
                            .children
                            .get(start..*sim_cursor)
                            .is_some_and(|slice| {
                                slice.iter().enumerate().any(|(idx, node)| match node {
                                    InfosetNode::Element(ref e) => {
                                        idx < occurrence.min_occurs
                                            || matches!(
                                                occurrence.occurs_count_kind,
                                                OccursCountKind::Expression
                                                    | OccursCountKind::Fixed
                                            )
                                            || !self.is_empty_infoset_element(e, member_id)
                                    }
                                })
                            })
                    } else {
                        true
                    }
                } else {
                    let eff_def = m_term.effective_default_value();
                    let can_def_complex = m_term
                        .complex_child_id()
                        .is_some_and(|cid| self.branch_can_be_empty(cid));
                    let has_ovc = m_term
                        .analysis
                        .local_effects
                        .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                    let use_nil_default = occurrence.use_nil_for_default;
                    occurrence.min_occurs > 0
                        && occurrence.occurs_count_kind != OccursCountKind::Parsed
                        && occurrence.occurs_count_kind != OccursCountKind::Expression
                        && (eff_def.is_some()
                            || has_ovc
                            || (m_term.is_nillable() && use_nil_default)
                            || can_def_complex)
                }
            }
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                // Hidden element consumes 0 infoset children.
                let has_ovc = m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC);
                if m_term
                    .analysis
                    .local_effects
                    .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(member_id)
                {
                    false
                } else if let Some(child_id) = m_term.complex_child_id() {
                    (occurrence.min_occurs > 0 || has_ovc)
                        && self.sequence_member_has_output_from(parent, child_id, *sim_cursor)
                } else {
                    occurrence.min_occurs > 0 || has_ovc
                }
            }
            SemanticTermKind::Sequence(seq) => {
                let start_c = *sim_cursor;
                if seq.kind == SequenceKind::Unordered {
                    *sim_cursor =
                        self.skip_term_children_visited(member_id, parent, start_c, visited);
                    self.sequence_member_has_output_from(parent, member_id, start_c)
                } else {
                    let mut any = false;
                    for (j, nested) in seq.members.iter().enumerate() {
                        let rem = seq.members.get(j.saturating_add(1)..).unwrap_or(&[]);
                        if self.member_has_output_and_advance(
                            parent,
                            nested.member_id,
                            rem,
                            sim_cursor,
                            sep_supp_policy,
                            visited,
                        ) {
                            any = true;
                        }
                    }
                    any
                }
            }
            SemanticTermKind::Choice(_) => {
                if let Some(InfosetNode::Element(ref elem)) = parent.children.get(*sim_cursor) {
                    if let Some(b_id) = self
                        .schema
                        .choice_plan(member_id)
                        .and_then(|cp| cp.select_unparse_branch(&elem.name))
                        .map(|m| m.first_branch())
                    {
                        self.member_has_output_and_advance(
                            parent,
                            b_id,
                            &[],
                            sim_cursor,
                            sep_supp_policy,
                            visited,
                        )
                    } else {
                        false
                    }
                } else if let Some(b_id) = self
                    .schema
                    .choice_plan(member_id)
                    .and_then(|cp| cp.default_empty_branch)
                {
                    self.member_has_output_and_advance(
                        parent,
                        b_id,
                        &[],
                        sim_cursor,
                        sep_supp_policy,
                        visited,
                    )
                } else {
                    false
                }
            }
            SemanticTermKind::GroupRef(gref) => self.member_has_output_and_advance(
                parent,
                gref.immediate_target,
                following,
                sim_cursor,
                sep_supp_policy,
                visited,
            ),
        };
        if tracks_cycle {
            let _ = visited.pop();
        }
        produces
    }

    /// Precomputes in O(M + N) whether any subsequent member after index `i` produces output,
    /// advancing a simulated child cursor so earlier siblings never cause false positives.
    pub(super) fn compute_subsequent_output_flags(
        &self,
        parent: &InfosetElement,
        members: &[SequenceMemberPlan],
        initial_cursor: usize,
        sep_supp_policy: SeparatorSuppressionPolicy,
    ) -> SubsequentOutputFlags {
        if members.len() <= 64 {
            let mut has_mask: u64 = 0;
            let mut sim_cursor = initial_cursor;
            let mut visited = Vec::new();
            for (i, member) in members.iter().enumerate() {
                visited.clear();
                let following = members.get(i.saturating_add(1)..).unwrap_or(&[]);
                if self.member_has_output_and_advance(
                    parent,
                    member.member_id,
                    following,
                    &mut sim_cursor,
                    sep_supp_policy,
                    &mut visited,
                ) {
                    if let Ok(shift) = u32::try_from(i) {
                        has_mask |= 1u64.wrapping_shl(shift);
                    }
                }
            }

            let mut subsequent_mask: u64 = 0;
            let mut any_after = false;
            let mut i = members.len();
            while i > 0 {
                i = i.saturating_sub(1);
                if let Ok(shift) = u32::try_from(i) {
                    if any_after {
                        subsequent_mask |= 1u64.wrapping_shl(shift);
                    }
                    if (has_mask.wrapping_shr(shift) & 1) != 0 {
                        any_after = true;
                    }
                }
            }
            return SubsequentOutputFlags::Inline(subsequent_mask);
        }

        let mut has_output = alloc::vec![false; members.len()];
        let mut sim_cursor = initial_cursor;
        let mut visited = Vec::new();

        for (i, member) in members.iter().enumerate() {
            visited.clear();
            let following = members.get(i.saturating_add(1)..).unwrap_or(&[]);
            let produces = self.member_has_output_and_advance(
                parent,
                member.member_id,
                following,
                &mut sim_cursor,
                sep_supp_policy,
                &mut visited,
            );
            if let Some(slot) = has_output.get_mut(i) {
                *slot = produces;
            }
        }

        let mut subsequent = alloc::vec![false; members.len()];
        let mut any_after = false;
        let mut i = members.len();
        while i > 0 {
            i = i.saturating_sub(1);
            if let Some(slot) = subsequent.get_mut(i) {
                *slot = any_after;
            }
            if has_output.get(i).copied().unwrap_or(false) {
                any_after = true;
            }
        }
        SubsequentOutputFlags::Heap(subsequent)
    }

    /// Returns exact fixed wire bit width for constant-size binary scalar OVC elements, if known.
    pub(super) fn fixed_term_bit_width(schema: &SemanticSchema, term_id: NodeId) -> Option<usize> {
        let term = schema.semantic_term(term_id)?;
        if let Some(st) = term.simple_type() {
            if term.framing.representation == Representation::Binary
                && term.framing.initiator.is_none()
                && term.framing.terminator.is_none()
            {
                if term.framing.length_kind == LengthKind::Explicit {
                    if let Some(len) = term.framing.explicit_length {
                        let unit_bits = usize::from(
                            term.framing
                                .encoding_char_bits
                                .unwrap_or(term.framing.encoding_unit_bits),
                        );
                        return Some(match term.framing.length_units {
                            LengthUnits::Bits => len,
                            LengthUnits::Bytes => len.saturating_mul(8),
                            LengthUnits::Characters => len.saturating_mul(unit_bits),
                        });
                    }
                } else if term.framing.length_kind == LengthKind::Implicit {
                    return match st {
                        crate::infoset::DfdlSimpleType::Boolean
                        | crate::infoset::DfdlSimpleType::Byte
                        | crate::infoset::DfdlSimpleType::UnsignedByte => Some(8),
                        crate::infoset::DfdlSimpleType::Short
                        | crate::infoset::DfdlSimpleType::UnsignedShort => Some(16),
                        crate::infoset::DfdlSimpleType::Int
                        | crate::infoset::DfdlSimpleType::UnsignedInt
                        | crate::infoset::DfdlSimpleType::Float => Some(32),
                        crate::infoset::DfdlSimpleType::Long
                        | crate::infoset::DfdlSimpleType::UnsignedLong
                        | crate::infoset::DfdlSimpleType::Double => Some(64),
                        _ => None,
                    };
                }
            }
        }
        None
    }

    /// Returns `true` when complex infoset element `parent` with model group `group_id`
    /// produces zero wire bits under its current infoset children and schema defaults (`P1-57`).
    pub(super) fn complex_element_is_empty(&self, parent: &InfosetElement, group_id: NodeId) -> bool {
        let mut cursor = 0;
        let mut visited = Vec::new();
        self.group_children_are_empty(parent, group_id, &mut cursor, &mut visited)
            && cursor >= parent.children.len()
    }

    pub(super) fn group_children_are_empty(
        &self,
        parent: &InfosetElement,
        group_id: NodeId,
        cursor: &mut usize,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&group_id) {
            return false;
        }
        let Some(term) = self.schema.semantic_term(group_id) else {
            return false;
        };
        if !term.framing.initiator.is_none() || !term.framing.terminator.is_none() {
            return false;
        }
        visited.push(group_id);
        let ok = match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. } => {
                let is_stop = occurrence.occurs_count_kind == OccursCountKind::StopValue;
                let can_def = occurrence.min_occurs == 0
                    || term
                        .analysis
                        .local_effects
                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                    || !self.schema.term_has_representation(group_id);
                if !term.framing.is_hidden {
                    let start = *cursor;
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        if occurrence
                            .max_occurs
                            .is_some_and(|m| cursor.saturating_sub(start) >= m)
                        {
                            break;
                        }
                        let same_name = c.name.local_name == term.name.local_name
                            && match (&c.name.namespace, &term.name.namespace) {
                                (Some(ns1), Some(ns2)) => ns1 == ns2,
                                (None, None) => true,
                                _ => false,
                            };
                        if same_name {
                            *cursor = cursor.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    if is_stop {
                        false
                    } else {
                        let slice = parent.children.get(start..*cursor).unwrap_or(&[]);
                        if slice.is_empty() {
                            can_def
                        } else {
                            slice.iter().all(|node| match node {
                                InfosetNode::Element(ref c) => {
                                    self.is_empty_infoset_element(c, group_id)
                                }
                            })
                        }
                    }
                } else {
                    !is_stop && can_def
                }
            }
            SemanticTermKind::Sequence(seq) => {
                if !term.framing.separator.is_none()
                    && seq.separator_policy == SeparatorSuppressionPolicy::Never
                {
                    false
                } else if seq.kind == SequenceKind::Unordered {
                    let mut counts = alloc::vec![0usize; seq.members.len()];
                    let mut ok_u = true;
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        let matched = seq.members.iter().enumerate().find(|&(_, m)| {
                            self.schema.semantic_term(m.member_id).is_some_and(|mt| {
                                !mt.framing.is_hidden
                                    && mt.is_element()
                                    && mt.name.local_name == c.name.local_name
                                    && match (&mt.name.namespace, &c.name.namespace) {
                                        (Some(m_ns), Some(c_ns)) => m_ns == c_ns,
                                        (None, None) => true,
                                        _ => false,
                                    }
                            })
                        });
                        let Some((idx, matched_member)) = matched else {
                            break;
                        };
                        let mid = matched_member.member_id;
                        if let Some(slot) = counts.get_mut(idx) {
                            *slot = slot.saturating_add(1);
                        }
                        *cursor = cursor.saturating_add(1);
                        if !self.is_empty_infoset_element(c, mid) {
                            ok_u = false;
                            break;
                        }
                    }
                    ok_u && seq.members.iter().enumerate().all(|(idx, m)| {
                        let mid = m.member_id;
                        let cnt = counts.get(idx).copied().unwrap_or(0);
                        self.schema.semantic_term(mid).is_some_and(|mt| {
                            if mt.is_element() {
                                cnt >= mt.min_occurs()
                                    || mt
                                        .analysis
                                        .local_effects
                                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
                                    || !self.schema.term_has_representation(mid)
                            } else {
                                true
                            }
                        })
                    })
                } else {
                    seq.members.iter().all(|m| {
                        self.group_children_are_empty(parent, m.member_id, cursor, visited)
                    })
                }
            }
            SemanticTermKind::Choice(_) => {
                if let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                    if let Some(b_id) = self
                        .schema
                        .choice_plan(group_id)
                        .and_then(|cp| cp.select_unparse_branch(&c.name))
                        .map(|m| m.first_branch())
                    {
                        self.group_children_are_empty(parent, b_id, cursor, visited)
                    } else {
                        false
                    }
                } else {
                    self.schema
                        .choice_plan(group_id)
                        .is_some_and(|cp| cp.default_empty_branch.is_some())
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                self.group_children_are_empty(parent, gref.immediate_target, cursor, visited)
            }
        };
        let _ = visited.pop();
        ok
    }

    /// Determines whether an infoset element is considered empty for separator suppression per DFDL §14.2.3.
    pub(crate) fn is_empty_infoset_element(&self, elem: &InfosetElement, term_id: NodeId) -> bool {
        let Some(term) = self.schema.semantic_term(term_id) else {
            return false;
        };
        if term.framing.length_kind == LengthKind::Prefixed
            || term.framing.leading_skip_bits > 0
            || term.framing.trailing_skip_bits > 0
            || term
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
            || (term.framing.length_kind == LengthKind::Explicit && term.framing.has_dynamic_length)
        {
            return false;
        }
        let has_initiator = !term.framing.initiator.is_none();
        let has_terminator = !term.framing.terminator.is_none();

        if elem.nil_attribute == Some(true) || elem.state.is_nil() {
            let nil_plan = self.schema.term_nil_plan(term_id);
            let nil_delim_policy = nil_plan
                .map_or(NilValueDelimiterPolicy::None, |np| np.nil_value_delimiter_policy);
            let has_delims = match nil_delim_policy {
                NilValueDelimiterPolicy::Initiator => has_initiator,
                NilValueDelimiterPolicy::Terminator => has_terminator,
                NilValueDelimiterPolicy::Both => has_initiator || has_terminator,
                NilValueDelimiterPolicy::None => false,
            };
            if has_delims {
                return false;
            }
            if Self::element_will_pad_unparse_sir(term, term.framing.explicit_length) {
                return false;
            }
            if term.framing.length_kind == LengthKind::Explicit
                && term.framing.explicit_length.is_some_and(|l| l > 0)
            {
                return false;
            }
            if term.framing.length_kind == LengthKind::Implicit
                && nil_plan
                    .and_then(|np| np.implicit_binary_nil_bytes)
                    .is_some_and(|b| b > 0)
            {
                return false;
            }
            let first_nv_es = nil_plan.is_none_or(|np| np.first_nil_alt_matches_empty);
            let nil_kind = nil_plan.map_or(NilKind::LiteralValue, |np| np.nil_kind);
            return match nil_kind {
                NilKind::LiteralValue => first_nv_es,
                NilKind::LiteralCharacter => term.framing.explicit_length == Some(0),
                NilKind::LogicalValue => {
                    matches!(
                        term.simple_type(),
                        Some(
                            crate::infoset::DfdlSimpleType::String
                                | crate::infoset::DfdlSimpleType::HexBinary
                        )
                    ) && first_nv_es
                }
            };
        }

        // DFDL §13.2.1 & §14.2.3: An xs:string element with escapeBlock + generateEscapeBlock="always"
        // always writes escapeBlockStart + escapeBlockEnd (even for empty content), so it is never empty.
        if !matches!(elem.state, ElementState::Absent)
            && term.simple_type() == Some(crate::infoset::DfdlSimpleType::String)
            && self.schema.term_escape_scheme(term_id).is_some_and(|s| {
                s.escape_kind == EscapeKind::EscapeBlock
                    && s.generate_escape_block == GenerateEscapeBlock::Always
                    && s.escape_block_start.as_deref().is_some_and(|st| !st.is_empty())
                    && s.escape_block_end.as_deref().is_some_and(|en| !en.is_empty())
            })
        {
            return false;
        }
        // Per DFDL §14.2.3 & §12.3.1: "if padding or filling is output, the element does not have
        // empty representation." Delimiters count as empty representation only if emitted under
        // `dfdl:emptyValueDelimiterPolicy`.
        if Self::element_will_pad_unparse_sir(term, term.framing.explicit_length) {
            return false;
        }
        let has_empty_delims = match term.framing.empty_value_delimiter_policy {
            EmptyValueDelimiterPolicy::Initiator => has_initiator,
            EmptyValueDelimiterPolicy::Terminator => has_terminator,
            EmptyValueDelimiterPolicy::Both => has_initiator || has_terminator,
            EmptyValueDelimiterPolicy::None => false,
        };

        match &elem.state {
            ElementState::Empty => {
                if let Some(cid) = term.complex_child_id() {
                    return !(has_initiator || has_terminator)
                        && self.complex_element_is_empty(elem, cid);
                }
                if term.is_element() {
                    if has_empty_delims {
                        return false;
                    }
                    matches!(
                        term.simple_type(),
                        Some(
                            crate::infoset::DfdlSimpleType::String
                                | crate::infoset::DfdlSimpleType::HexBinary
                        )
                    )
                } else {
                    !has_empty_delims
                }
            }
            ElementState::NoValue => {
                if let Some(cid) = term.complex_child_id() {
                    return !(has_initiator || has_terminator)
                        && self.complex_element_is_empty(elem, cid);
                }
                if term.is_element() {
                    if let Some(def_val) = term.effective_default_value() {
                        let def_is_empty = match def_val {
                            DfdlValue::String(s) => s.is_empty(),
                            DfdlValue::HexBinary(b) => b.is_empty(),
                            _ => false,
                        };
                        if !def_is_empty {
                            return false;
                        }
                    }
                }
                elem.children.is_empty() && !has_empty_delims
            }
            ElementState::Value(v) => match v {
                DfdlValue::String(s) => s.is_empty() && !has_empty_delims,
                DfdlValue::HexBinary(b) => b.is_empty() && !has_empty_delims,
                _ => false,
            },
            ElementState::Nil | ElementState::Absent => true,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::SubsequentOutputFlags;
    use crate::encoding::EncodingKind;
    use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetDocument, InfosetElement, InfosetNode};
    use crate::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, LengthKind, Representation,
        ResolvedProperties, SeparatorSuppressionPolicy, TermKind,
    };
    use crate::types::QName;

    #[test]
    fn test_subsequent_output_flags_inline_and_heap_modes() {
        let inline = SubsequentOutputFlags::Inline(0b1011);
        assert!(inline.get(0));
        assert!(inline.get(1));
        assert!(!inline.get(2));
        assert!(inline.get(3));
        assert!(!inline.get(64));

        let empty = SubsequentOutputFlags::empty();
        assert!(!empty.get(0));

        // Exercise > 64 member heap fallback vs <= 64 inline bitmask.
        let mut b = SchemaBuilder::new();
        let mut child_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        child_props.terminator_prop = Some(crate::schema::ir::DfdlProp::constant(alloc::string::String::new()));
        let mut ids = alloc::vec::Vec::new();
        let mut children = alloc::vec::Vec::new();
        for idx in 0..66usize {
            let name = alloc::format!("f{idx}");
            let is_present = idx == 0 || idx == 64;
            let id = b
                .add_term_with_props(
                    QName::local(&name),
                    TermKind::Element(CompiledElement {
                        name: QName::local(&name),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    child_props.clone(),
                )
                .unwrap();
            ids.push(id);
            if is_present {
                children.push(InfosetNode::Element(InfosetElement::simple(
                    QName::local(&name),
                    crate::infoset::ElementState::Value(DfdlValue::String(alloc::string::String::from("x"))),
                )));
            }
        }
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: ids }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();
        let sem = schema.semantic();
        let seq_plan = sem.sequence_plan(seq_id).unwrap();
        let mut parent = InfosetElement::complex(QName::local("root"));
        parent.children = children;

        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let unparser = UnparserEngine::new(sem, &mut writer);

        let heap_flags = unparser.compute_subsequent_output_flags(
            &parent,
            &seq_plan.members,
            0,
            SeparatorSuppressionPolicy::TrailingEmpty,
        );
        assert!(matches!(heap_flags, SubsequentOutputFlags::Heap(_)));
        assert!(heap_flags.get(0));
        assert!(heap_flags.get(63));
        assert!(!heap_flags.get(64));
        assert!(!heap_flags.get(65));

        let inline_flags = unparser.compute_subsequent_output_flags(
            &parent,
            seq_plan.members.get(..10).unwrap_or(&[]),
            0,
            SeparatorSuppressionPolicy::TrailingEmpty,
        );
        assert!(matches!(inline_flags, SubsequentOutputFlags::Inline(_)));
        assert!(!inline_flags.get(0));
    }

    #[test]
    fn test_write_delimiter_with_mta_es_no_align_nl_and_literal() {
        let mut b = SchemaBuilder::new();
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(leaf);
        let schema = b.build().unwrap();

        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Leave writer unaligned by 3 bits.
        writer.write_bits(0b101, 3).unwrap();
        let mut unparser = UnparserEngine::new(schema.semantic(), &mut writer);

        let leaf_lf = schema.semantic().semantic_term(leaf).unwrap();
        // %ES; must not align or write bytes.
        unparser.write_delimiter_with_mta("%ES;", leaf_lf, true).unwrap();
        assert_eq!(unparser.writer.position().0, 3);

        // Plain literal `,` aligns to byte boundary and writes `,`.
        unparser.write_delimiter_with_mta(",", leaf_lf, true).unwrap();
        assert_eq!(unparser.writer.position().0, 16);

        // %NL; with CRLF outputNewLine writes `\r\n`.
        let mut b_crlf = SchemaBuilder::new();
        let mut props_crlf = ResolvedProperties {
            encoding: EncodingKind::Utf8,
            ..Default::default()
        };
        props_crlf.ext_mut().output_new_line_prop = Some(crate::schema::ir::DfdlProp::constant(
            alloc::string::String::from("%CR;%LF;"),
        ));
        let leaf_crlf_id = b_crlf
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_crlf,
            )
            .unwrap();
        b_crlf.set_root(leaf_crlf_id);
        let schema_crlf = b_crlf.build().unwrap();
        let mut w_crlf = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut u_crlf = UnparserEngine::new(schema_crlf.semantic(), &mut w_crlf);
        u_crlf
            .write_delimiter_with_mta("%NL;", schema_crlf.semantic().semantic_term(leaf_crlf_id).unwrap(), true)
            .unwrap();
        let _ = InfosetDocument::new();
        drop(unparser);
        drop(u_crlf);
        assert_eq!(writer.sink().as_slice(), &[0xA0, b',']);
        assert_eq!(w_crlf.sink().as_slice(), b"\r\n");
    }
}
