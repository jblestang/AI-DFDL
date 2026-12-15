//! Sequence member emptiness, skip-cursor advance, and separator-suppression lookahead for DFDL unparsing.
//!
//! Normative reference: [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110), [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184), [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186).

extern crate alloc;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::schema::ir::{NodeId, TermKind};

use crate::kernel::unparser::UnparserEngine;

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
        let Some(term) = self.schema.get_term(term_id) else {
            return cursor;
        };
        visited.push(term_id);
        let next_cursor = match &term.kind {
            TermKind::Element(el) => {
                if term.properties.is_hidden {
                    cursor
                } else {
                    let mut c = cursor;
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        if el.max_occurs.is_some_and(|cap| c.saturating_sub(cursor) >= cap) {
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
            TermKind::Sequence(seq) => {
                let mut c = cursor;
                if term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered {
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(c) {
                        let matched_any = seq.members.iter().any(|&m_id| {
                            self.schema.get_term(m_id).is_some_and(|m_term| {
                                !m_term.properties.is_hidden
                                    && matches!(m_term.kind, TermKind::Element(_))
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
                    for &m_id in &seq.members {
                        c = self.skip_term_children_visited(m_id, parent, c, visited);
                    }
                }
                c
            }
            TermKind::Choice(_) => {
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
            TermKind::GroupRef(target_id) => {
                self.skip_term_children_visited(*target_id, parent, cursor, visited)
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
        let Some(term) = self.schema.get_term(member_id) else {
            return Ok(());
        };
        let prev_ns = self.current_namespaces;
        let prev_props = self.current_props;
        if !term.properties.in_scope_namespaces.is_empty() {
            self.current_namespaces = &term.properties.in_scope_namespaces;
        }
        self.current_props = Some(&term.properties);
        let has_nvi = !self.suppress_stop_value_side_effects
            && !term.properties.new_variable_instances_compiled.is_empty();
        if has_nvi {
            if let Err(e) = self.execute_new_variable_instances(term) {
                self.current_namespaces = prev_ns;
                self.current_props = prev_props;
                return Err(e);
            }
        }
        self.path_stack.push((
            term.name.local_name.as_str(),
            crate::kernel::unparser::stack_ns_for(term, elem),
            occurs_index,
        ));
        let res = (|| -> DFDLResult<()> {
            if let TermKind::Element(ref el) = term.kind {
                let eff_val: Option<alloc::borrow::Cow<'_, DfdlValue>> = match &elem.state {
                    ElementState::Value(val) => Some(alloc::borrow::Cow::Borrowed(val)),
                    ElementState::Empty => match el.type_ir {
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::String,
                        ) => Some(alloc::borrow::Cow::Owned(DfdlValue::String(
                            alloc::string::String::new(),
                        ))),
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::HexBinary,
                        ) => Some(alloc::borrow::Cow::Owned(DfdlValue::HexBinary(alloc::vec![]))),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(val_ref) = eff_val {
                    if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
                        crate::kernel::unparser::element::validate_unparse_value(
                            val_ref.as_ref(),
                            st,
                            &term.properties,
                            self.schema.max_hex_binary_length_in_bytes(),
                        )?;
                    }
                    let is_nil = elem.nil_attribute == Some(true) || elem.state.is_nil();
                    self.validate_unparse_facets_and_fixed(
                        term,
                        &term.properties,
                        val_ref.as_ref(),
                        &elem.name,
                        is_nil,
                    )?;
                }
            }
            if term.properties.output_value_calc_prop.is_none()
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
        self.current_props = prev_props;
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
        let term = match self.schema.get_term(term_id) {
            Some(t) => t,
            None => return (self.child_cursor, self.child_cursor),
        };
        // Hidden elements are not in the infoset per DFDL §14.4
        if term.properties.is_hidden {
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
        let Some(term) = self.schema.get_term(term_id) else {
            return false;
        };
        match &term.kind {
            TermKind::Element(_) => {
                !term.properties.is_hidden
                    && term.name.local_name == target_name.local_name
                    && match (&term.name.namespace, &target_name.namespace) {
                        (Some(ns1), Some(ns2)) => ns1 == ns2,
                        (None, None) => true,
                        _ => false,
                    }
            }
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|&m| self.term_can_match_element_name(m, target_name, visited)),
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b| self.term_can_match_element_name(b, target_name, visited)),
            TermKind::GroupRef(target_id) => {
                self.term_can_match_element_name(*target_id, target_name, visited)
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
        let term = match self.schema.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };
        if term.properties.input_value_calc_prop.is_some()
            || !self.schema.term_has_representation(term_id)
        {
            return false;
        }
        match &term.kind {
            TermKind::Element(el) => {
                if term.properties.is_hidden {
                    if let crate::schema::ir::CompiledType::Complex(child_id) = el.type_ir {
                        return (el.min_occurs > 0 || term.properties.output_value_calc_prop.is_some())
                            && self.sequence_member_has_output_from(parent, child_id, start_cursor);
                    }
                    return el.min_occurs > 0 || term.properties.output_value_calc_prop.is_some();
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
                let eff_def = crate::kernel::unparser::effective_default_value(el, &term.properties);
                let can_def_complex = matches!(
                    el.type_ir,
                    crate::schema::ir::CompiledType::Complex(cid) if self.branch_can_be_empty(cid)
                );
                let synthesizes = el.min_occurs > 0
                    && term.properties.occurs_count_kind
                        != crate::schema::ir::OccursCountKind::Parsed
                    && term.properties.occurs_count_kind
                        != crate::schema::ir::OccursCountKind::Expression
                    && (eff_def.is_some()
                        || term.properties.output_value_calc_prop.is_some()
                        || (el.is_nillable && term.properties.use_nil_for_default())
                        || can_def_complex);
                let is_stop = term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::StopValue;
                has_child || synthesizes || is_stop
            }
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .any(|&m| self.sequence_member_has_output_from(parent, m, start_cursor)),
            TermKind::Choice(choice) => choice
                .branches
                .iter()
                .any(|&b| self.sequence_member_has_output_from(parent, b, start_cursor)),
            TermKind::GroupRef(target_id) => {
                self.sequence_member_has_output_from(parent, *target_id, start_cursor)
            }
        }
    }

    /// Evaluates whether `member_id` produces non-empty output while advancing `sim_cursor`
    /// past all infoset children belonging to `member_id` (including nested groups/choices, `P1-57`).
    pub(super) fn member_has_output_and_advance(
        &self,
        parent: &InfosetElement,
        member_id: NodeId,
        following: &[NodeId],
        sim_cursor: &mut usize,
        sep_supp_policy: crate::schema::ir::SeparatorSuppressionPolicy,
        visited: &mut Vec<NodeId>,
    ) -> bool {
        if visited.contains(&member_id) {
            return false;
        }
        let Some(m_term) = self.schema.get_term(member_id) else {
            return false;
        };
        let suppressible = sep_supp_policy != crate::schema::ir::SeparatorSuppressionPolicy::Never;
        visited.push(member_id);
        let produces = match &m_term.kind {
            TermKind::Element(el) if !m_term.properties.is_hidden => {
                let cap = el.max_occurs.filter(|_| {
                    let mut v = Vec::new();
                    following.iter().any(|&next_id| {
                        v.clear();
                        self.term_can_match_element_name(next_id, &m_term.name, &mut v)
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
                if m_term.properties.input_value_calc_prop.is_some()
                    || !self.schema.term_has_representation(member_id)
                {
                    false
                } else if m_term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::StopValue
                {
                    true
                } else if *sim_cursor > start {
                    if suppressible {
                        parent
                            .children
                            .get(start..*sim_cursor)
                            .is_some_and(|slice| {
                                slice.iter().enumerate().any(|(idx, node)| match node {
                                    InfosetNode::Element(ref e) => {
                                        idx < el.min_occurs
                                            || matches!(
                                                m_term.properties.occurs_count_kind,
                                                crate::schema::ir::OccursCountKind::Expression
                                                    | crate::schema::ir::OccursCountKind::Fixed
                                            )
                                            || !self.is_empty_infoset_element(e, member_id)
                                    }
                                })
                            })
                    } else {
                        true
                    }
                } else {
                    let eff_def = crate::kernel::unparser::effective_default_value(el, &m_term.properties);
                    let can_def_complex = matches!(
                        el.type_ir,
                        crate::schema::ir::CompiledType::Complex(cid)
                            if self.branch_can_be_empty(cid)
                    );
                    el.min_occurs > 0
                        && m_term.properties.occurs_count_kind
                            != crate::schema::ir::OccursCountKind::Parsed
                        && m_term.properties.occurs_count_kind
                            != crate::schema::ir::OccursCountKind::Expression
                        && (eff_def.is_some()
                            || m_term.properties.output_value_calc_prop.is_some()
                            || (el.is_nillable && m_term.properties.use_nil_for_default())
                            || can_def_complex)
                }
            }
            TermKind::Element(el) => {
                // Hidden element consumes 0 infoset children.
                if m_term.properties.input_value_calc_prop.is_some()
                    || !self.schema.term_has_representation(member_id)
                {
                    false
                } else if let crate::schema::ir::CompiledType::Complex(child_id) = el.type_ir {
                    (el.min_occurs > 0 || m_term.properties.output_value_calc_prop.is_some())
                        && self.sequence_member_has_output_from(parent, child_id, *sim_cursor)
                } else {
                    el.min_occurs > 0 || m_term.properties.output_value_calc_prop.is_some()
                }
            }
            TermKind::Sequence(seq) => {
                let start_c = *sim_cursor;
                if m_term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered {
                    *sim_cursor =
                        self.skip_term_children_visited(member_id, parent, start_c, visited);
                    self.sequence_member_has_output_from(parent, member_id, start_c)
                } else {
                    let mut any = false;
                    for (j, &nested_id) in seq.members.iter().enumerate() {
                        let rem = seq.members.get(j.saturating_add(1)..).unwrap_or(&[]);
                        if self.member_has_output_and_advance(
                            parent,
                            nested_id,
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
            TermKind::Choice(_) => {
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
            TermKind::GroupRef(target_id) => self.member_has_output_and_advance(
                parent,
                *target_id,
                following,
                sim_cursor,
                sep_supp_policy,
                visited,
            ),
        };
        let _ = visited.pop();
        produces
    }

    /// Precomputes in O(M + N) whether any subsequent member after index `i` produces output,
    /// advancing a simulated child cursor so earlier siblings never cause false positives.
    pub(super) fn compute_subsequent_output_flags(
        &self,
        parent: &InfosetElement,
        members: &[NodeId],
        initial_cursor: usize,
        sep_supp_policy: crate::schema::ir::SeparatorSuppressionPolicy,
    ) -> Vec<bool> {
        let mut has_output = alloc::vec![false; members.len()];
        let mut sim_cursor = initial_cursor;
        let mut visited = Vec::new();

        for (i, &member_id) in members.iter().enumerate() {
            visited.clear();
            let following = members.get(i.saturating_add(1)..).unwrap_or(&[]);
            let produces = self.member_has_output_and_advance(
                parent,
                member_id,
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
        subsequent
    }

    /// Returns exact fixed wire bit width for constant-size binary scalar OVC elements, if known.
    pub(super) fn fixed_term_bit_width(schema: &crate::schema::CompiledSchema, term_id: NodeId) -> Option<usize> {
        let term = schema.get_term(term_id)?;
        let props = &term.properties;
        if let TermKind::Element(ref el) = term.kind {
            if props.representation == crate::schema::ir::Representation::Binary
                && props.initiator_str().is_none_or(str::is_empty)
                && props.terminator_str().is_none_or(str::is_empty)
            {
                if props.length_kind == crate::schema::ir::LengthKind::Explicit {
                    if let Some(len) = props.length {
                        return Some(match props.length_units {
                            crate::schema::ir::LengthUnits::Bits => len,
                            crate::schema::ir::LengthUnits::Bytes => len.saturating_mul(8),
                            crate::schema::ir::LengthUnits::Characters => len.saturating_mul(
                                props.encoding_char_bits.unwrap_or(props.encoding_unit_bits),
                            ),
                        });
                    }
                } else if props.length_kind == crate::schema::ir::LengthKind::Implicit {
                    if let crate::schema::ir::CompiledType::Simple(ref st) = el.type_ir {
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
        let Some(term) = self.schema.get_term(group_id) else {
            return false;
        };
        if term.properties.initiator_str().is_some_and(|s| !s.is_empty())
            || term.properties.terminator_str().is_some_and(|s| !s.is_empty())
        {
            return false;
        }
        visited.push(group_id);
        let ok = match &term.kind {
            TermKind::Element(el) => {
                let is_stop = term.properties.occurs_count_kind
                    == crate::schema::ir::OccursCountKind::StopValue;
                let can_def = el.min_occurs == 0
                    || term.properties.input_value_calc_prop.is_some()
                    || !self.schema.term_has_representation(group_id);
                if !term.properties.is_hidden {
                    let start = *cursor;
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        if el.max_occurs.is_some_and(|m| cursor.saturating_sub(start) >= m) {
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
            TermKind::Sequence(seq) => {
                if term.properties.separator_str().is_some_and(|s| !s.is_empty())
                    && term.properties.separator_suppression_policy
                        == crate::schema::ir::SeparatorSuppressionPolicy::Never
                {
                    false
                } else if term.properties.sequence_kind
                    == crate::schema::ir::SequenceKind::Unordered
                {
                    let mut counts = alloc::vec![0usize; seq.members.len()];
                    let mut ok_u = true;
                    while let Some(InfosetNode::Element(ref c)) = parent.children.get(*cursor) {
                        let matched = seq.members.iter().enumerate().find(|&(_, &mid)| {
                            self.schema.get_term(mid).is_some_and(|mt| {
                                !mt.properties.is_hidden
                                    && matches!(mt.kind, TermKind::Element(_))
                                    && mt.name.local_name == c.name.local_name
                                    && match (&mt.name.namespace, &c.name.namespace) {
                                        (Some(m_ns), Some(c_ns)) => m_ns == c_ns,
                                        (None, None) => true,
                                        _ => false,
                                    }
                            })
                        });
                        let Some((idx, &mid)) = matched else {
                            break;
                        };
                        if let Some(slot) = counts.get_mut(idx) {
                            *slot = slot.saturating_add(1);
                        }
                        *cursor = cursor.saturating_add(1);
                        if !self.is_empty_infoset_element(c, mid) {
                            ok_u = false;
                            break;
                        }
                    }
                    ok_u && seq.members.iter().enumerate().all(|(idx, &mid)| {
                        let cnt = counts.get(idx).copied().unwrap_or(0);
                        self.schema.get_term(mid).is_some_and(|mt| match &mt.kind {
                            TermKind::Element(el) => {
                                cnt >= el.min_occurs
                                    || mt.properties.input_value_calc_prop.is_some()
                                    || !self.schema.term_has_representation(mid)
                            }
                            _ => true,
                        })
                    })
                } else {
                    seq.members.iter().all(|&mid| {
                        self.group_children_are_empty(parent, mid, cursor, visited)
                    })
                }
            }
            TermKind::Choice(_) => {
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
            TermKind::GroupRef(tid) => {
                self.group_children_are_empty(parent, *tid, cursor, visited)
            }
        };
        let _ = visited.pop();
        ok
    }

    /// Determines whether an infoset element is considered empty for separator suppression per DFDL §14.2.3.
    pub(crate) fn is_empty_infoset_element(&self, elem: &InfosetElement, term_id: NodeId) -> bool {
        let term = match self.schema.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };
        let props = &term.properties;
        if props.length_kind == crate::schema::ir::LengthKind::Prefixed
            || props.leading_skip > 0
            || props.trailing_skip > 0
            || props.output_value_calc_prop.is_some()
            || (props.length_kind == crate::schema::ir::LengthKind::Explicit
                && props
                    .length_prop
                    .as_ref()
                    .is_some_and(crate::schema::ir::DfdlProp::is_expression))
        {
            return false;
        }
        let has_initiator = props.initiator_str().is_some_and(|s| !s.is_empty());
        let has_terminator = props.terminator_str().is_some_and(|s| !s.is_empty());

        if elem.nil_attribute == Some(true) || elem.state.is_nil() {
            let has_delims = match props.nil_value_delimiter_policy {
                crate::schema::ir::NilValueDelimiterPolicy::Initiator => has_initiator,
                crate::schema::ir::NilValueDelimiterPolicy::Terminator => has_terminator,
                crate::schema::ir::NilValueDelimiterPolicy::Both => {
                    has_initiator || has_terminator
                }
                crate::schema::ir::NilValueDelimiterPolicy::None => false,
            };
            if has_delims {
                return false;
            }
            if Self::element_will_pad_unparse(term) {
                return false;
            }
            if props.length_kind == crate::schema::ir::LengthKind::Explicit
                && props.length.is_some_and(|l| l > 0)
            {
                return false;
            }
            if props.length_kind == crate::schema::ir::LengthKind::Implicit {
                if let TermKind::Element(el) = &term.kind {
                    if crate::kernel::shared::coercion::effective_nil_representation(
                        Some(&el.type_ir),
                        props,
                    ) == crate::schema::ir::Representation::Binary
                        && crate::kernel::shared::coercion::implicit_binary_nil_bytes(
                            &el.type_ir,
                            props,
                        )
                        .is_some_and(|b| b > 0)
                    {
                        return false;
                    }
                }
            }
            let first_nv_es = props
                .nil_value_str()
                .map(crate::kernel::shared::delimiters::first_delimiter_alternative)
                .is_none_or(crate::kernel::shared::delimiters::delim_token_matches_empty);
            return match props.nil_kind {
                crate::schema::ir::NilKind::LiteralValue => first_nv_es,
                crate::schema::ir::NilKind::LiteralCharacter => props.length == Some(0),
                crate::schema::ir::NilKind::LogicalValue => {
                    matches!(
                        &term.kind,
                        TermKind::Element(el)
                            if matches!(
                                el.type_ir,
                                crate::schema::ir::CompiledType::Simple(
                                    crate::infoset::DfdlSimpleType::String
                                        | crate::infoset::DfdlSimpleType::HexBinary
                                )
                            )
                    ) && first_nv_es
                }
            };
        }

        // DFDL §13.2.1 & §14.2.3: An xs:string element with escapeBlock + generateEscapeBlock="always"
        // always writes escapeBlockStart + escapeBlockEnd (even for empty content), so it is never empty.
        if !matches!(elem.state, ElementState::Absent)
            && matches!(
                &term.kind,
                TermKind::Element(el)
                    if matches!(
                        el.type_ir,
                        crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String)
                    )
            )
            && props.escape_scheme.as_deref().is_some_and(|s| {
                s.escape_kind == crate::schema::ir::EscapeKind::EscapeBlock
                    && s.generate_escape_block == crate::schema::ir::GenerateEscapeBlock::Always
                    && s.escape_block_start.as_deref().is_some_and(|st| !st.is_empty())
                    && s.escape_block_end.as_deref().is_some_and(|en| !en.is_empty())
            })
        {
            return false;
        }
        // Per DFDL §14.2.3 & §12.3.1: "if padding or filling is output, the element does not have
        // empty representation." Delimiters count as empty representation only if emitted under
        // `dfdl:emptyValueDelimiterPolicy`.
        if Self::element_will_pad_unparse(term) {
            return false;
        }
        let has_empty_delims = match props.empty_value_delimiter_policy {
            crate::schema::ir::EmptyValueDelimiterPolicy::Initiator => has_initiator,
            crate::schema::ir::EmptyValueDelimiterPolicy::Terminator => has_terminator,
            crate::schema::ir::EmptyValueDelimiterPolicy::Both => has_initiator || has_terminator,
            crate::schema::ir::EmptyValueDelimiterPolicy::None => false,
        };

        match &elem.state {
            ElementState::Empty => {
                if let TermKind::Element(el) = &term.kind {
                    if let crate::schema::ir::CompiledType::Complex(cid) = el.type_ir {
                        return !(has_initiator || has_terminator)
                            && self.complex_element_is_empty(elem, cid);
                    }
                    if has_empty_delims {
                        return false;
                    }
                    matches!(
                        el.type_ir,
                        crate::schema::ir::CompiledType::Simple(
                            crate::infoset::DfdlSimpleType::String
                                | crate::infoset::DfdlSimpleType::HexBinary,
                        )
                    )
                } else {
                    !has_empty_delims
                }
            }
            ElementState::NoValue => {
                if let TermKind::Element(ref el) = term.kind {
                    if let crate::schema::ir::CompiledType::Complex(cid) = el.type_ir {
                        return !(has_initiator || has_terminator)
                            && self.complex_element_is_empty(elem, cid);
                    }
                    if let Some(def_val) = crate::kernel::unparser::effective_default_value(el, &term.properties) {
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
