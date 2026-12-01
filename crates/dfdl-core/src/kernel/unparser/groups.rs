//! Sequence, choice, branch-matching, and deferred suspension unparsing helpers.

extern crate alloc;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::traits::ByteSink;
use crate::io::VecByteSink;
use crate::schema::ir::{NodeId, TermKind};

use super::{fill_byte_value, suspensions, write_fill_padding, UnparserEngine};

/// Context describing a sequence term and its separator configuration during unparsing.
#[derive(Clone, Copy)]
pub(crate) struct SequenceUnparseArgs<'a> {
    pub(crate) term: &'a crate::schema::CompiledTerm,
    pub(crate) seq: &'a crate::schema::ir::CompiledSequence,
    pub(crate) parent_elem: &'a InfosetElement,
    pub(crate) sep_opt: Option<&'a str>,
    pub(crate) sep_pos: crate::schema::ir::SeparatorPosition,
}

impl<'a, S: ByteSink> UnparserEngine<'a, S> {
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
        let term = match self.schema.get_term(branch_term_id) {
            Some(t) => t,
            None => return false,
        };
        match &term.kind {
            TermKind::Element(el) => {
                if term.properties.is_hidden {
                    return false;
                }
                if el.name.local_name != target_name.local_name {
                    return false;
                }
                match (&el.name.namespace, &target_name.namespace) {
                    (Some(ns1), Some(ns2)) => ns1 == ns2,
                    (None, None) => true,
                    _ => false,
                }
            }
            TermKind::Sequence(seq) => {
                for &m_id in &seq.members {
                    if self.branch_matches_element(m_id, target_name) {
                        return true;
                    }
                    if !self.branch_can_be_empty(m_id) {
                        break;
                    }
                }
                false
            }
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b_id| self.branch_matches_element(b_id, target_name)),
            TermKind::GroupRef(target_id) => self.branch_matches_element(*target_id, target_name),
        }
    }

    /// Recursively checks if a branch term can legally produce zero unparsed infoset events.
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        let term = match self.schema.get_term(branch_term_id) {
            Some(t) => t,
            None => return false,
        };
        match &term.kind {
            TermKind::Element(el) => {
                if el.min_occurs == 0 {
                    return true;
                }
                if (el.default_value.is_some() && el.max_occurs == Some(1))
                    || term.properties.output_value_calc_prop.is_some()
                    || el.is_nillable
                {
                    return true;
                }
                if term.properties.input_value_calc_prop.is_some() {
                    return false;
                }
                match el.type_ir {
                    crate::schema::ir::CompiledType::Complex(complex_id) => {
                        self.branch_can_be_empty(complex_id)
                    }
                    crate::schema::ir::CompiledType::Simple(_) => false,
                }
            }
            TermKind::Sequence(seq) => seq
                .members
                .iter()
                .all(|&m_id| self.branch_can_be_empty(m_id)),
            TermKind::Choice(ch) => ch
                .branches
                .iter()
                .any(|&b_id| self.branch_can_be_empty(b_id)),
            TermKind::GroupRef(target_id) => self.branch_can_be_empty(*target_id),
        }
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
    fn term_can_match_element_name(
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
                has_child
                    || el.default_value.is_some()
                    || term.properties.output_value_calc_prop.is_some()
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

    /// Precomputes in O(M + N) whether any subsequent member after index `i` produces output,
    /// advancing a simulated child cursor so earlier siblings never cause false positives.
    fn compute_subsequent_output_flags(
        &self,
        parent: &InfosetElement,
        members: &[NodeId],
        initial_cursor: usize,
    ) -> Vec<bool> {
        let mut has_output = alloc::vec![false; members.len()];
        let mut sim_cursor = initial_cursor;

        for (i, &member_id) in members.iter().enumerate() {
            let Some(m_term) = self.schema.get_term(member_id) else {
                continue;
            };
            let produces = match &m_term.kind {
                TermKind::Element(el) if !m_term.properties.is_hidden => {
                    let start = sim_cursor;
                    while let Some(InfosetNode::Element(ref elem)) = parent.children.get(sim_cursor) {
                        let same_name = elem.name.local_name == m_term.name.local_name
                            && match (&elem.name.namespace, &m_term.name.namespace) {
                                (Some(ns1), Some(ns2)) => ns1 == ns2,
                                (None, None) => true,
                                _ => false,
                            };
                        if same_name {
                            sim_cursor = sim_cursor.saturating_add(1);
                        } else {
                            break;
                        }
                    }
                    if m_term.properties.input_value_calc_prop.is_some()
                        || !self.schema.term_has_representation(member_id)
                    {
                        false
                    } else {
                        sim_cursor > start
                            || el.default_value.is_some()
                            || m_term.properties.output_value_calc_prop.is_some()
                    }
                }
                _ => self.sequence_member_has_output_from(parent, member_id, sim_cursor),
            };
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
    fn fixed_term_bit_width(schema: &crate::schema::CompiledSchema, term_id: NodeId) -> Option<usize> {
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
                            crate::schema::ir::LengthUnits::Characters => {
                                len.saturating_mul(props.encoding_unit_bits)
                            }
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

    /// Determines whether an infoset element is considered empty for separator suppression per DFDL §14.2.3.
    pub(crate) fn is_empty_infoset_element(&self, elem: &InfosetElement, term_id: NodeId) -> bool {
        let term = match self.schema.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };
        let has_initiator = term
            .properties
            .initiator_str()
            .is_some_and(|s| !s.is_empty());
        let has_terminator = term
            .properties
            .terminator_str()
            .is_some_and(|s| !s.is_empty());

        if elem.nil_attribute == Some(true) || elem.state.is_nil() {
            let has_delims = match term.properties.nil_value_delimiter_policy {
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
            if let Some(nv) = term.properties.nil_value_str() {
                return nv.is_empty() || nv == "%ES;";
            }
            return term.properties.nil_kind == crate::schema::ir::NilKind::LiteralValue;
        }

        // Per DFDL §14.2.3: "if padding or filling is output, the element does not have empty representation."
        let will_pad = term.properties.text_output_min_length > 0
            || (term.properties.length_kind == crate::schema::ir::LengthKind::Explicit
                && term.properties.length.is_some_and(|l| l > 0)
                && (term.properties.text_pad_kind == crate::schema::ir::TextPadKind::PadChar
                    || term.properties.fill_byte_defined));
        if will_pad {
            return false;
        }

        match &elem.state {
            ElementState::Empty => !has_initiator && !has_terminator,
            ElementState::NoValue => {
                if let TermKind::Element(ref el) = term.kind {
                    if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
                        return false;
                    }
                }
                elem.children.is_empty() && !has_initiator && !has_terminator
            }
            ElementState::Value(v) => match v {
                DfdlValue::String(s) => {
                    s.is_empty()
                        && !has_initiator
                        && !has_terminator
                        && term.properties.text_output_min_length == 0
                }
                DfdlValue::HexBinary(b) => {
                    b.is_empty() && !has_initiator && !has_terminator
                }
                _ => false,
            },
            ElementState::Nil | ElementState::Absent => true,
        }
    }

    pub(crate) fn unparse_sequence_members(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        start_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
    ) -> DFDLResult<()> {
        let SequenceUnparseArgs {
            term,
            seq,
            parent_elem,
            sep_opt,
            sep_pos,
        } = *ctx;
        // Evaluate any dynamic sequence separator expression once in the sequence's own occursIndex scope.
        let evaluated_sep_owned;
        let sep_opt = if let Some(raw_sep) = sep_opt {
            let trimmed = raw_sep.trim();
            if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
                let inner = trimmed
                    .get(1..trimmed.len().saturating_sub(1))
                    .unwrap_or("")
                    .trim();
                let mut expr_ctx = self.make_expr_context();
                evaluated_sep_owned = crate::expr::parse_expr(inner)
                    .and_then(|ast| crate::expr::eval_expr(&ast, &mut expr_ctx))
                    .ok()
                    .map(super::value_into_string)
                    .unwrap_or_else(|| alloc::string::String::from(raw_sep));
                Some(evaluated_sep_owned.as_str()).filter(|s| !s.is_empty())
            } else {
                Some(raw_sep)
            }
        } else {
            None
        };
        let eval_ctx = SequenceUnparseArgs {
            sep_opt,
            ..*ctx
        };

        let Some(member_slice) = seq.members.get(start_m_idx..) else {
            return Ok(());
        };
        let needs_trailing_check = sep_opt.is_some()
            && matches!(
                term.properties.separator_suppression_policy,
                crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
            );
        let subsequent_flags = if needs_trailing_check {
            self.compute_subsequent_output_flags(parent_elem, member_slice, self.child_cursor)
        } else {
            Vec::new()
        };
        for (rel_idx, &member_id) in member_slice.iter().enumerate() {
            let m_idx = start_m_idx.saturating_add(rel_idx);
            let has_subsequent_output = if needs_trailing_check {
                subsequent_flags.get(rel_idx).copied().unwrap_or(false)
            } else {
                true
            };
            let cap_for_following_sibling = self.schema.get_term(member_id).and_then(|m_term| {
                if let TermKind::Element(ref el) = m_term.kind {
                    if let Some(max) = el.max_occurs {
                        let rem = member_slice.get(rel_idx.saturating_add(1)..).unwrap_or(&[]);
                        let mut visited = Vec::new();
                        if rem.iter().any(|&next_id| {
                            visited.clear();
                            self.term_can_match_element_name(next_id, &m_term.name, &mut visited)
                        }) {
                            return Some(max);
                        }
                    }
                }
                None
            });
            let (c_start, c_end) =
                self.find_child_elements_range_capped(parent_elem, member_id, cap_for_following_sibling);
            let children_count = c_end.saturating_sub(c_start);
            let is_non_repr_ivc = self
                .schema
                .get_term(member_id)
                .is_some_and(|m| {
                    m.properties.input_value_calc_prop.is_some()
                        || (matches!(m.kind, TermKind::Element(_))
                            && !self.schema.term_has_representation(member_id))
                });
            if is_non_repr_ivc {
                if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
                    for (idx, child_node) in children_slice.iter().enumerate() {
                        let InfosetNode::Element(ref child_elem) = child_node;
                        let prev_idx = self.current_occurs_index;
                        let occurs_idx = if children_count > 1 {
                            let oi = idx.saturating_add(1);
                            self.current_occurs_index = oi;
                            Some(oi)
                        } else {
                            None
                        };
                        let elem_res =
                            self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                        self.current_occurs_index = prev_idx;
                        elem_res?;
                    }
                }
                continue;
            }
            if children_count == 0 {
                let is_optional_empty_elem = if let Some(m_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = m_term.kind {
                        el.min_occurs == 0
                            && el.default_value.is_none()
                            && m_term.properties.output_value_calc_prop.is_none()
                            && !m_term.properties.is_hidden
                    } else {
                        false
                    }
                } else {
                    false
                };
                if is_optional_empty_elem {
                    let is_trailing = !has_subsequent_output;
                    let suppress = match term.properties.separator_suppression_policy {
                        crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                            is_trailing
                        }
                    };
                    if suppress && sep_opt.is_some() {
                        continue;
                    }
                    if !suppress
                        && self.emit_omitted_implicit_slots(
                            term,
                            member_id,
                            0,
                            sep_opt,
                            sep_pos,
                            has_subsequent_output,
                            total_element_count,
                        )?
                    {
                        continue;
                    }
                }

                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                        || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                            && *total_element_count > 0)
                    {
                        self.write_evaluated_delimiter(sep, &term.properties)?;
                    }
                }
                let start_pos = self.writer.position().0;
                let has_ovc = self
                    .schema
                    .get_term(member_id)
                    .is_some_and(|m| m.properties.output_value_calc_prop.is_some());
                let term_res = self.unparse_term(member_id, parent_elem);
                if let Err(err) = term_res {
                    if has_ovc && self.writer.position().0 == start_pos {
                        let m_props = self.schema.get_term(member_id).map(|m| &m.properties);
                        let mut base_path = self.base_path.clone();
                        for &(seg, idx) in &self.path_stack {
                            let step = crate::types::PathStep {
                                axis: crate::types::PathAxis::Child,
                                target: crate::types::StepTarget::Unprefixed(
                                    alloc::string::ToString::to_string(seg),
                                ),
                                index_predicate: idx,
                                predicate_expr: None,
                            };
                            let _ = base_path.try_push_step(step);
                        }
                        let suspended = suspensions::SuspendedOvc {
                            term_id: member_id,
                            base_path,
                            namespaces: self.current_namespaces.to_vec(),
                            occurs_index: self.current_occurs_index,
                            bit_order: m_props.map_or(self.writer.bit_order(), |p| p.bit_order),
                            byte_order: m_props.map_or(self.writer.byte_order(), |p| p.byte_order),
                            start_bit_pos: start_pos,
                            child_elem: None,
                        };
                        let tail_base_bit = start_pos.saturating_add(
                            Self::fixed_term_bit_width(self.schema, member_id).unwrap_or(0),
                        );
                        *total_element_count = total_element_count.saturating_add(1);
                        let (trailing_bytes, trailing_bits) = self.capture_sequence_tail(
                            &eval_ctx,
                            m_idx.saturating_add(1),
                            total_element_count,
                            out_segments,
                            sep_pos == crate::schema::ir::SeparatorPosition::Postfix,
                            tail_base_bit,
                        )?;
                        out_segments.insert(
                            0,
                            suspensions::DeferredSegment {
                                suspended,
                                trailing_bytes,
                                trailing_bits,
                            },
                        );
                        return Ok(());
                    }
                    return Err(err);
                }
                let bits_written = self.writer.position().0.saturating_sub(start_pos);
                if let Some(sep) = sep_opt {
                    if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                        let suppress = if bits_written == 0 {
                            match term.properties.separator_suppression_policy {
                                crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                                crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                                crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                                | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                                    !has_subsequent_output
                                }
                            }
                        } else {
                            false
                        };
                        if !suppress {
                            self.write_evaluated_delimiter(sep, &term.properties)?;
                        }
                    }
                }
                *total_element_count = total_element_count.saturating_add(1);
            } else {
                if let Some(member_term) = self.schema.get_term(member_id) {
                    if let TermKind::Element(ref el) = member_term.kind {
                        if member_term.properties.occurs_count_kind
                            != crate::schema::ir::OccursCountKind::Parsed
                        {
                            if member_term.properties.occurs_count_kind
                                != crate::schema::ir::OccursCountKind::Expression
                            {
                                if let Some(max) = el.max_occurs {
                                    if children_count > max {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::Unparse,
                                            &alloc::format!(
                                                "Unparse Error: Expected array end event for '{}' (or expected element end for '{}'), received element start event for '{}' (found {} occurrences exceeding maxOccurs {})",
                                                el.name.local_name,
                                                parent_elem.name.clark_notation(),
                                                el.name.clark_notation(),
                                                children_count,
                                                max
                                            ),
                                        ));
                                    }
                                }
                            }
                            if children_count < el.min_occurs && el.default_value.is_none() {
                                let unexp = parent_elem.children.get(self.child_cursor).map(
                                    |node| match node {
                                        InfosetNode::Element(e) => e.name.clark_notation(),
                                    },
                                );
                                let needed = el.min_occurs.saturating_sub(children_count);
                                let msg = if let Some(found) = unexp {
                                    alloc::format!(
                                        "Unparse Error: Expected element start for '{}' (Expected {} additional), but received element (invalid) start '{}'",
                                        el.name.clark_notation(),
                                        needed,
                                        found
                                    )
                                } else {
                                    alloc::format!(
                                        "Unparse Error: Expected element start event '{}' (Expected {} additional), received array end event / received element end event for '{}' (but found {} occurrences, at least {} required)",
                                        el.name.clark_notation(),
                                        needed,
                                        parent_elem.name.clark_notation(),
                                        children_count,
                                        el.min_occurs
                                    )
                                };
                                return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                            }
                        }
                    }
                }
                let member_term = self.schema.get_term(member_id);
                let is_array = children_count > 1
                    || member_term.is_some_and(|m_term| match m_term.kind {
                        TermKind::Element(ref el) => {
                            el.max_occurs.is_none()
                                || el.max_occurs.is_some_and(|m| m > 1)
                                || (m_term.properties.occurs_count_kind
                                    == crate::schema::ir::OccursCountKind::Expression
                                    && m_term.properties.occurs_count_prop.is_some())
                        }
                        _ => false,
                    });
                let min_occurs = member_term
                    .and_then(|m| match m.kind {
                        TermKind::Element(ref el) => Some(el.min_occurs),
                        _ => None,
                    })
                    .unwrap_or(1);

                if let Some(children_slice) = parent_elem.children.get(c_start..c_end) {
                    for (idx, child_node) in children_slice.iter().enumerate() {
                        let InfosetNode::Element(ref child_elem) = child_node;
                        let is_required = if is_array {
                            idx < min_occurs
                        } else {
                            min_occurs >= 1
                        };

                        let suppress_sep = if sep_opt.is_some() && !is_required {
                            let is_empty = self.is_empty_infoset_element(child_elem, member_id);
                            if is_empty {
                                match term.properties.separator_suppression_policy {
                                    crate::schema::ir::SeparatorSuppressionPolicy::Never => false,
                                    crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => true,
                                    crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                                        !has_subsequent_output
                                            && children_slice
                                                .get(idx.saturating_add(1)..)
                                                .is_none_or(|rem| {
                                                    rem.iter().all(|node| match node {
                                                        InfosetNode::Element(ref c) => {
                                                            self.is_empty_infoset_element(c, member_id)
                                                        }
                                                    })
                                                })
                                    }
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };

                        let prev_idx = self.current_occurs_index;
                        let occurs_idx = if is_array {
                            let oi = idx.saturating_add(1);
                            self.current_occurs_index = oi;
                            Some(oi)
                        } else {
                            None
                        };
                        if suppress_sep {
                            self.current_occurs_index = prev_idx;
                            continue;
                        }
                        if let Some(sep) = sep_opt {
                            if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                                || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                                    && *total_element_count > 0)
                            {
                                let mta_bits =
                                    crate::encoding::encoding_unit_bits(&term.properties.encoding)
                                        .max(1);
                                if mta_bits > 1 {
                                    let current_pos = self.writer.position().0;
                                    let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
                                    if rem > 0 {
                                        let pad = mta_bits.saturating_sub(rem);
                                        let fill = fill_byte_value(&term.properties)?;
                                        write_fill_padding(self.writer, fill, pad)?;
                                    }
                                }
                                self.write_evaluated_delimiter(sep, &term.properties)?;
                            }
                        }
                        let start_pos = self.writer.position().0;
                        let elem_res =
                            self.unparse_element_with_index(member_id, child_elem, occurs_idx);
                        self.current_occurs_index = prev_idx;
                        let bits_written = self.writer.position().0.saturating_sub(start_pos);
                        if let Some(sep) = sep_opt {
                            if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                                let suppress_postfix = bits_written == 0
                                    && match term.properties.separator_suppression_policy {
                                        crate::schema::ir::SeparatorSuppressionPolicy::Never => {
                                            false
                                        }
                                        crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty => {
                                            true
                                        }
                                        crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                                        | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict => {
                                            idx.saturating_add(1) >= children_count
                                                && !has_subsequent_output
                                        }
                                    };
                                if !suppress_postfix {
                                    let mta_bits = crate::encoding::encoding_unit_bits(
                                        &term.properties.encoding,
                                    )
                                    .max(1);
                                    if mta_bits > 1 {
                                        let current_pos = self.writer.position().0;
                                        let rem = current_pos.checked_rem(mta_bits).unwrap_or(0);
                                        if rem > 0 {
                                            let pad = mta_bits.saturating_sub(rem);
                                            let fill = fill_byte_value(&term.properties)?;
                                            write_fill_padding(self.writer, fill, pad)?;
                                        }
                                    }
                                    self.write_evaluated_delimiter(sep, &term.properties)?;
                                }
                            }
                        }
                        self.current_occurs_index = prev_idx;
                        elem_res?;
                        *total_element_count = total_element_count.saturating_add(1);
                    }
                    let _ = self.emit_omitted_implicit_slots(
                        term,
                        member_id,
                        children_count,
                        sep_opt,
                        sep_pos,
                        has_subsequent_output,
                        total_element_count,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Emits separators for omitted positional array slots up to `maxOccurs` when
    /// `separatorSuppressionPolicy` is `never` or non-trailing under `trailingEmpty*`.
    #[allow(clippy::too_many_arguments)]
    fn emit_omitted_implicit_slots(
        &mut self,
        seq_term: &crate::schema::CompiledTerm,
        member_id: NodeId,
        present_count: usize,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        has_subsequent_output: bool,
        total_element_count: &mut usize,
    ) -> DFDLResult<bool> {
        let Some(sep) = sep_opt else {
            return Ok(false);
        };
        let emit_omitted = seq_term.properties.separator_suppression_policy
            == crate::schema::ir::SeparatorSuppressionPolicy::Never
            || (matches!(
                seq_term.properties.separator_suppression_policy,
                crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty
                    | crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict
            ) && has_subsequent_output);
        if !emit_omitted {
            return Ok(false);
        }
        let Some(m_term) = self.schema.get_term(member_id) else {
            return Ok(false);
        };
        if m_term.properties.occurs_count_kind != crate::schema::ir::OccursCountKind::Implicit
            || !self.schema.term_has_representation(member_id)
        {
            return Ok(false);
        }
        let TermKind::Element(ref el) = m_term.kind else {
            return Ok(false);
        };
        let Some(max) = el.max_occurs else {
            return Ok(false);
        };
        if present_count < max && present_count == 0 && max == 1 {
            // Single-slot absent elements keep their existing `unparse_term` empty handling.
            return Ok(false);
        }
        for _slot in present_count..max {
            if sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                    && *total_element_count > 0)
                || sep_pos == crate::schema::ir::SeparatorPosition::Postfix
            {
                self.write_evaluated_delimiter(sep, &seq_term.properties)?;
            }
            *total_element_count = total_element_count.saturating_add(1);
        }
        Ok(present_count < max)
    }

    fn capture_sequence_tail(
        &mut self,
        ctx: &SequenceUnparseArgs<'_>,
        next_m_idx: usize,
        total_element_count: &mut usize,
        out_segments: &mut Vec<suspensions::DeferredSegment>,
        write_leading_postfix: bool,
        tail_base_bit: usize,
    ) -> DFDLResult<(Vec<u8>, usize)> {
        let SequenceUnparseArgs {
            term,
            seq: _,
            parent_elem: _,
            sep_opt,
            sep_pos: _,
        } = *ctx;
        let mut tail_writer = BitWriter::with_bit_offset(
            VecByteSink::new(),
            self.writer.bit_order(),
            self.writer.byte_order(),
            tail_base_bit,
        );
        let mut sub_base = self.base_path.clone();
        for &(seg, idx) in &self.path_stack {
            let step = crate::types::PathStep {
                axis: crate::types::PathAxis::Child,
                target: crate::types::StepTarget::Unprefixed(alloc::string::ToString::to_string(
                    seg,
                )),
                index_predicate: idx,
                predicate_expr: None,
            };
            let _ = sub_base.try_push_step(step);
        }
        let local_ns = self.current_namespaces.to_vec();
        let mut tail_segs = Vec::new();
        let tail_res = {
            let mut sub = UnparserEngine::new(self.schema, &mut tail_writer);
            sub.doc = self.doc;
            sub.base_path = sub_base;
            sub.current_namespaces = &local_ns;
            sub.active_variable_map = self.active_variable_map.take();
            sub.ovc_values = core::mem::take(&mut self.ovc_values);
            sub.active_delimiters = core::mem::take(&mut self.active_delimiters);
            sub.child_cursor = self.child_cursor;
            sub.validation_mode = self.validation_mode;
            *sub.content_length_cache.borrow_mut() =
                core::mem::take(&mut *self.content_length_cache.borrow_mut());

            let run_res = (|| -> DFDLResult<()> {
                if write_leading_postfix {
                    if let Some(sep) = sep_opt {
                        sub.write_evaluated_delimiter(sep, &term.properties)?;
                    }
                }
                sub.unparse_sequence_members(
                    ctx,
                    next_m_idx,
                    total_element_count,
                    &mut tail_segs,
                )
            })();

            self.active_variable_map = sub.active_variable_map;
            self.ovc_values = sub.ovc_values;
            self.active_delimiters = sub.active_delimiters;
            self.child_cursor = sub.child_cursor;
            *self.content_length_cache.borrow_mut() = sub.content_length_cache.into_inner();
            self.validation_errors.extend(sub.validation_errors);
            run_res
        };
        tail_res?;
        out_segments.extend(tail_segs);
        let total_bits = tail_writer.position().0.saturating_sub(tail_base_bit);
        tail_writer.flush()?;
        Ok((tail_writer.into_sink().into_vec(), total_bits))
    }

    pub(super) fn resolve_and_splice_suspensions(
        &mut self,
        segments: &[suspensions::DeferredSegment],
    ) -> DFDLResult<()> {
        let mut resolved: Vec<Option<(Vec<u8>, usize)>> = alloc::vec![None; segments.len()];
        let mut remaining = segments.len();
        let mut shared_delims = core::mem::take(&mut self.active_delimiters);

        for _pass in 0..suspensions::MAX_SUSPENSION_PASSES {
            if remaining == 0 {
                break;
            }
            let mut made_progress = false;
            for (idx, seg) in segments.iter().enumerate() {
                if resolved.get(idx).is_some_and(Option::is_some) {
                    continue;
                }
                let ovc = &seg.suspended;
                let mut seg_writer = BitWriter::with_bit_offset(
                    VecByteSink::new(),
                    ovc.bit_order,
                    ovc.byte_order,
                    ovc.start_bit_pos,
                );
                let try_res = {
                    let mut sub = UnparserEngine::new(self.schema, &mut seg_writer);
                    sub.doc = self.doc;
                    sub.base_path = ovc.base_path.clone();
                    sub.current_namespaces = &ovc.namespaces;
                    sub.current_occurs_index = ovc.occurs_index;
                    sub.active_variable_map = self.active_variable_map.clone();
                    if !self.ovc_values.is_empty() {
                        sub.ovc_values = self.ovc_values.clone();
                    }
                    sub.active_delimiters = core::mem::take(&mut shared_delims);
                    sub.validation_mode = self.validation_mode;
                    if !self.content_length_cache.borrow().is_empty() {
                        *sub.content_length_cache.borrow_mut() =
                            self.content_length_cache.borrow().clone();
                    }

                    let res = if let Some(ref ce) = ovc.child_elem {
                        sub.unparse_element_with_index(ovc.term_id, ce, Some(ovc.occurs_index))
                    } else {
                        let empty_parent =
                            InfosetElement::complex(crate::types::QName::local("parent"));
                        sub.unparse_term(ovc.term_id, &empty_parent)
                    };
                    shared_delims = sub.active_delimiters;
                    if res.is_ok() {
                        for (k, v) in sub.ovc_values {
                            self.ovc_values.insert(k, v);
                        }
                        if let Some(vm) = sub.active_variable_map {
                            self.active_variable_map = Some(vm);
                        }
                        *self.content_length_cache.borrow_mut() =
                            sub.content_length_cache.into_inner();
                        self.validation_errors.extend(sub.validation_errors);
                    }
                    res
                };
                if try_res.is_ok() {
                    let bits = seg_writer.position().0.saturating_sub(ovc.start_bit_pos);
                    seg_writer.flush()?;
                    if let Some(slot) = resolved.get_mut(idx) {
                        *slot = Some((seg_writer.into_sink().into_vec(), bits));
                    }
                    remaining = remaining.saturating_sub(1);
                    made_progress = true;
                }
            }
            if !made_progress {
                break;
            }
        }
        self.active_delimiters = shared_delims;

        if remaining > 0 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: Circular or unresolvable suspension deadlock while evaluating outputValueCalc",
            ));
        }

        for (idx, seg) in segments.iter().enumerate() {
            if let Some(Some((ovc_bytes, ovc_bits))) = resolved.get(idx) {
                suspensions::write_bit_chunk(self.writer, ovc_bytes, *ovc_bits)?;
            }
            suspensions::write_bit_chunk(self.writer, &seg.trailing_bytes, seg.trailing_bits)?;
        }
        Ok(())
    }

}
