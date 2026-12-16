//! Unordered sequence (`dfdl:sequenceKind="unordered"`) parsing logic (§14.3).
//!
//! Normative reference: [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187), [DFDL 1.0 §14.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570189).

extern crate alloc;

use super::super::{ParserEngine, ValidationMode};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::ResolvedProperties;
use crate::schema::semantic::{EffectFlags, SemanticSchema, SemanticTerm, SemanticTermKind, SequencePlan};
use crate::schema::types::{
    AlignmentKind, EmptyElementParsePolicy, NodeId, OccursCountKind, SeparatorPosition,
    SeparatorSuppressionPolicy,
};

impl<'a> ParserEngine<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_single_unordered_element_occurrence(
        &mut self,
        term: &'a SemanticTerm,
        props: &'a ResolvedProperties,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: SeparatorPosition,
        seq_alignment_kind: AlignmentKind,
        seq_bit_order: crate::io::traits::BitOrder,
        total_element_count: usize,
        cur_count: usize,
        parent_initiated_content: bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let prev_term_id = self.current_term_id;
        self.current_term_id = Some(term.id);
        *treat_as_absent_out = false;
        let res = (|| -> DFDLResult<()> {
        if let Some(sep) = sep_opt {
            if !Self::is_empty_only_delimiter(sep)
                && (sep_pos == SeparatorPosition::Prefix
                    || (sep_pos == SeparatorPosition::Infix && total_element_count > 0))
            {
                let d_enc = self.delim_encoding.clone();
                self.match_sequence_separator(
                    super::SeparatorMatchSpec {
                        sep,
                        pos: sep_pos,
                        alignment_kind: seq_alignment_kind,
                        bit_order: seq_bit_order,
                        encoding: &d_enc,
                    },
                    builder,
                    Some((term, props)),
                )?;
            }
        }

        let prev_occurs_index = self.current_occurs_index;
        let prev_in_array = self.in_array_context;
        if term.max_occurs() != Some(1) {
            self.current_occurs_index = cur_count.saturating_add(1);
            self.in_array_context = true;
        }
        let occ_res = self
            .evaluate_element_pattern_statements(term, props, builder)
            .and_then(|()| {
                let mut unused_stop = false;
                self.parse_single_element_occurrence_with_stop(
                    term,
                    props,
                    builder,
                    true,
                    parent_initiated_content,
                    true,
                    false,
                    &mut unused_stop,
                    treat_as_absent_out,
                )
            });
        self.current_occurs_index = prev_occurs_index;
        self.in_array_context = prev_in_array;
        occ_res?;

        if let Some(sep) = sep_opt {
            if sep_pos == SeparatorPosition::Postfix && !Self::is_empty_only_delimiter(sep) {
                let d_enc = self.delim_encoding.clone();
                self.match_sequence_separator(
                    super::SeparatorMatchSpec {
                        sep,
                        pos: sep_pos,
                        alignment_kind: seq_alignment_kind,
                        bit_order: seq_bit_order,
                        encoding: &d_enc,
                    },
                    builder,
                    Some((term, props)),
                )?;
            }
        }

        Ok(())
        })();
        self.current_term_id = prev_term_id;
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_unordered_sequence(
        &mut self,
        seq_props: &ResolvedProperties,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: SeparatorPosition,
        sep_policy: SeparatorSuppressionPolicy,
        outer_delims_len: usize,
    ) -> DFDLResult<()> {
        let initiated_content = seq_props.initiated_content;
        let initial_child_count = builder.current_child_count();
        let mut counts = alloc::vec![0usize; seq.members.len()];
        let mut total_element_count: usize = 0;

        fn collect_member_elem_names(
            schema: &SemanticSchema,
            node_id: NodeId,
            visited: &mut alloc::vec::Vec<NodeId>,
            out: &mut alloc::vec::Vec<(Option<crate::types::Namespace>, alloc::string::String)>,
        ) {
            if visited.contains(&node_id) {
                return;
            }
            visited.push(node_id);
            let Some(t) = schema.semantic_term(node_id) else {
                return;
            };
            match &t.kind {
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => {
                    out.push((t.name.namespace.clone(), t.name.local_name.clone()));
                }
                SemanticTermKind::Sequence(s) => {
                    for m in &s.members {
                        collect_member_elem_names(schema, m.member_id, visited, out);
                    }
                }
                SemanticTermKind::Choice(c) => {
                    for b in &c.branches {
                        collect_member_elem_names(schema, b.branch_id, visited, out);
                    }
                }
                SemanticTermKind::GroupRef(g) => {
                    collect_member_elem_names(schema, g.immediate_target, visited, out);
                }
            }
        }
        let mut schema_names = alloc::vec::Vec::with_capacity(seq.members.len());
        let mut visited_names = alloc::vec::Vec::new();
        for member in &seq.members {
            collect_member_elem_names(
                self.schema,
                member.member_id,
                &mut visited_names,
                &mut schema_names,
            );
        }

        loop {
            let at_eof = self.reader.is_eof();
            let mut matched_any = false;
            for (idx, member) in seq.members.iter().enumerate() {
                let member_id = member.member_id;
                let member_term = match self.schema.semantic_term(member_id) {
                    Some(t) => t,
                    None => continue,
                };

                match &member_term.kind {
                    SemanticTermKind::SimpleElement { occurrence, .. }
                    | SemanticTermKind::ComplexElement { occurrence, .. } => {
                        if !self.schema.term_has_representation(member_id) {
                            continue;
                        }
                        let member_props = self.term_props(member_id)?;
                        let min_occurs = occurrence.min_occurs;
                        let max_occ_opt = occurrence.max_occurs;
                        let is_scalar = min_occurs == 1 && max_occ_opt == Some(1);
                        let max_occurs = if !is_scalar
                            && occurrence.occurs_count_kind == OccursCountKind::Parsed
                        {
                            usize::MAX
                        } else {
                            max_occ_opt.unwrap_or(usize::MAX)
                        };
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        if cur_count >= max_occurs || (at_eof && cur_count >= min_occurs) {
                            continue;
                        }

                        let cp = self.checkpoint_state(builder);

                        let pou = self.begin_pou(crate::kernel::parser::PouKind::Occurrence {
                            initiated_content,
                        });
                        let mut treat_as_absent = false;
                        let parse_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            member_props,
                            builder,
                            sep_opt,
                            sep_pos,
                            seq_props.alignment_kind,
                            seq_props.bit_order,
                            total_element_count,
                            cur_count,
                            initiated_content,
                            &mut treat_as_absent,
                        );
                        let discriminated = self.end_pou(pou);
                        match parse_res {
                            Ok(()) => {
                                let new_reader_cp = self.reader.checkpoint();
                                let pushed_elem = builder.checkpoint() != cp.builder_cp;
                                let last_is_nilled = pushed_elem
                                    && builder
                                        .last_child_element()
                                        .is_some_and(|e| e.state.is_nil() || e.nil_attribute.is_some());
                                let is_simple_repr = member_term.simple_type().is_some()
                                    && !member_term
                                        .analysis
                                        .local_effects
                                        .contains(EffectFlags::HAS_INPUT_VALUE_CALC);
                                let empty_treat_as_absent = treat_as_absent
                                    || (is_simple_repr
                                        && !last_is_nilled
                                        && member_props.empty_element_parse_policy
                                            == EmptyElementParsePolicy::TreatAsAbsent
                                        && (new_reader_cp.bit_position == cp.reader_cp.bit_position
                                            || (pushed_elem
                                                && builder.last_child_element().is_some_and(|e| {
                                                    e.location.is_none_or(|(_, len)| len == 0)
                                                        && (matches!(
                                                            e.state,
                                                            crate::infoset::state::ElementState::Value(crate::infoset::DfdlValue::String(ref s)) if s.is_empty()
                                                        ) || matches!(
                                                            e.state,
                                                            crate::infoset::state::ElementState::Value(crate::infoset::DfdlValue::HexBinary(ref b)) if b.is_empty()
                                                        ))
                                                }))));
                                let has_next_sep = sep_opt.is_some_and(|sep| {
                                    !Self::is_empty_only_delimiter(sep)
                                        && self
                                            .peek_delimiter_match_length(sep)
                                            .is_some_and(|len| len > 0)
                                });
                                if empty_treat_as_absent
                                    || (!discriminated
                                        && new_reader_cp.bit_position == cp.reader_cp.bit_position
                                        && cur_count >= min_occurs
                                        && ((!last_is_nilled
                                            && sep_policy != SeparatorSuppressionPolicy::Never)
                                            || (cur_count > 0 && !has_next_sep)))
                                {
                                    let _ = self.rollback_state(builder, &cp);
                                    continue;
                                }
                                if let Some(bound) = self.schema.max_occurs_bounds() {
                                    if cur_count >= bound {
                                        let msg = alloc::format!(
                                            "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                                            bound, member_term.name.local_name
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                    }
                                }
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = c.saturating_add(1);
                                }
                                total_element_count = total_element_count.saturating_add(1);
                                matched_any = true;
                                break;
                            }
                            Err(e) => {
                                let _ = self.rollback_state(builder, &cp);
                                if e.is_fatal() || discriminated {
                                    return Err(e);
                                }
                            }
                        }
                    }
                    _ => {
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        if cur_count >= 1
                            || (at_eof && self.schema.term_requires_representation(member_id))
                        {
                            continue;
                        }
                        let cp = self.checkpoint_state(builder);
                        let pou = self.begin_pou(crate::kernel::parser::PouKind::Occurrence {
                            initiated_content,
                        });
                        let group_res = (|| -> DFDLResult<()> {
                            if let Some(sep) = sep_opt {
                                if !Self::is_empty_only_delimiter(sep)
                                    && (sep_pos == SeparatorPosition::Prefix
                                        || (sep_pos == SeparatorPosition::Infix
                                            && total_element_count > 0))
                                {
                                    let seq_enc = self.eff_encoding(seq_props);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_props.alignment_kind,
                                            bit_order: seq_props.bit_order,
                                            encoding: &seq_enc,
                                        },
                                        builder,
                                        None,
                                    )?;
                                }
                            }
                            self.parse_term_with_initiated_parent(
                                member_id,
                                builder,
                                initiated_content && self.schema.term_has_representation(member_id),
                            )?;
                            if let Some(sep) = sep_opt {
                                if !Self::is_empty_only_delimiter(sep)
                                    && sep_pos == SeparatorPosition::Postfix
                                {
                                    let seq_enc = self.eff_encoding(seq_props);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_props.alignment_kind,
                                            bit_order: seq_props.bit_order,
                                            encoding: &seq_enc,
                                        },
                                        builder,
                                        None,
                                    )?;
                                }
                            }
                            Ok(())
                        })();
                        let discriminated = self.end_pou(pou);
                        match group_res {
                            Ok(()) => {
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = c.saturating_add(1);
                                }
                                total_element_count = total_element_count.saturating_add(1);
                                matched_any = true;
                                break;
                            }
                            Err(e) => {
                                let _ = self.rollback_state(builder, &cp);
                                if e.is_fatal() || discriminated {
                                    return Err(e);
                                }
                            }
                        }
                    }
                }
            }

            if !matched_any {
                break;
            }
        }

        if sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict {
            if let Some(sep) = sep_opt {
                if !sep.is_empty()
                    && !self.reader.is_eof()
                    && !self.peek_any_in_scope_terminator()
                    && self.peek_literal_delimiter(sep)
                {
                    let allow_outer_sep = self.has_following_enclosing_sibling
                        && sep_pos != SeparatorPosition::Postfix
                        && self.peek_outer_in_scope_delimiter(outer_delims_len);
                    if !allow_outer_sep {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Trailing separators found with trailingEmptyStrict separatorSuppressionPolicy",
                        ));
                    }
                }
            }
        }

        // Process non-represented (e.g. inputValueCalc) elements with full minOccurs/maxOccurs/occursCount support.
        for (idx, member) in seq.members.iter().enumerate() {
            let member_id = member.member_id;
            let member_term = match self.schema.semantic_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            if member_term.is_element() && !self.schema.term_has_representation(member_id) {
                let member_props = self.term_props(member_id)?;
                let (occurrences_parsed, _) = self.parse_element_with_separators(
                    member_term,
                    member_props,
                    builder,
                    super::SeparatorParseContext {
                        sep_opt: None,
                        sep_pos,
                        sep_policy,
                        seq_alignment_kind: seq_props.alignment_kind,
                        seq_bit_order: seq_props.bit_order,
                        total_element_count,
                        member_idx: idx,
                        is_last_member: idx == seq.members.len().saturating_sub(1),
                        parent_initiated_content: false,
                    },
                )?;
                if let Some(c) = counts.get_mut(idx) {
                    *c = occurrences_parsed;
                }
            }
        }

        let all_min_satisfied = seq.members.iter().enumerate().all(|(idx, member)| {
            let member_id = member.member_id;
            self.schema.semantic_term(member_id).is_none_or(|m_term| {
                if m_term.is_element() {
                    counts.get(idx).copied().unwrap_or(0) >= m_term.min_occurs()
                } else {
                    counts.get(idx).copied().unwrap_or(0) >= 1
                        || !self.schema.term_requires_representation(member_id)
                }
            })
        });
        let at_enclosing_terminator = self.peek_any_in_scope_terminator();
        // Only probe duplicate scalar occurrences when we are not already at an enclosing
        // terminator and either no outer following sibling exists or required members remain missing.
        if !self.reader.is_eof()
            && !at_enclosing_terminator
            && (!self.has_following_enclosing_sibling || !all_min_satisfied)
        {
            // Probe already-satisfied scalar members (maxOccurs=1) so duplicate scalar
            // occurrences report a clear Scalar Element Error instead of Left Over Data (§14.3).
            for (idx, member) in seq.members.iter().enumerate() {
                let member_id = member.member_id;
                let Some(member_term) = self.schema.semantic_term(member_id) else {
                    continue;
                };
                if member_term.is_element() {
                    let cur_count = counts.get(idx).copied().unwrap_or(0);
                    if member_term.min_occurs() == 1
                        && member_term.max_occurs() == Some(1)
                        && cur_count >= 1
                        && self.schema.term_has_representation(member_id)
                    {
                        let member_props = self.term_props(member_id)?;
                        let cp = self.checkpoint_state(builder);
                        let saved_pou_stack = core::mem::replace(
                            &mut self.pou_stack,
                            alloc::vec![crate::kernel::parser::PointOfUncertainty {
                                kind: crate::kernel::parser::PouKind::Occurrence {
                                    initiated_content,
                                },
                                is_discriminated: false,
                            }],
                        );
                        let mut unused_taa = false;
                        let probe_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            member_props,
                            builder,
                            sep_opt,
                            sep_pos,
                            seq_props.alignment_kind,
                            seq_props.bit_order,
                            total_element_count,
                            cur_count,
                            initiated_content,
                            &mut unused_taa,
                        );
                        self.pou_stack = saved_pou_stack;
                        let consumed_bits = self
                            .reader
                            .position()
                            .0
                            .saturating_sub(cp.reader_cp.bit_position.0);
                        let _ = self.rollback_state(builder, &cp);
                        if probe_res.is_ok() && consumed_bits > 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Scalar Element Error: Multiple instances detected for scalar element '{}'",
                                    member_term.name.local_name
                                ),
                            ));
                        }
                    }
                }
            }
        }

        // Validate minOccurs and maxOccurs constraints (§14.3 & §16.1.4)
        for (idx, member) in seq.members.iter().enumerate() {
            let member_id = member.member_id;
            let member_term = match self.schema.semantic_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            match &member_term.kind {
                SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. } => {
                    let min_occurs = occurrence.min_occurs;
                    let max_occurs = occurrence.max_occurs;
                    let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                    if parsed_cnt < min_occurs {
                        let is_required_scalar = min_occurs == 1 && max_occurs == Some(1);
                        if !is_required_scalar
                            && occurrence.occurs_count_kind == OccursCountKind::Parsed
                        {
                            if self.validation_mode != ValidationMode::Off {
                                let display_name = if let Some(ref pfx) = member_term.name.prefix {
                                    alloc::format!("{}:{}", pfx, member_term.name.local_name)
                                } else {
                                    member_term.name.local_name.clone()
                                };
                                let msg = alloc::format!(
                                    "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                                    display_name,
                                    parsed_cnt,
                                    min_occurs,
                                    parsed_cnt,
                                    min_occurs
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        } else {
                            let msg = alloc::format!(
                                "Unordered sequence member '{}' failed to meet minOccurs constraint: parsed {} < minOccurs {}",
                                member_term.name.local_name, parsed_cnt, min_occurs
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                        }
                    }
                    if self.validation_mode != ValidationMode::Off {
                        if let Some(max_occ) = max_occurs {
                            if parsed_cnt > max_occ {
                                let display_name = if let Some(ref pfx) = member_term.name.prefix {
                                    alloc::format!("{}:{}", pfx, member_term.name.local_name)
                                } else {
                                    member_term.name.local_name.clone()
                                };
                                let msg = alloc::format!(
                                    "Validation Error: Element '{}' failed check: occurrence count {} exceeds maxOccurs {}",
                                    display_name,
                                    parsed_cnt,
                                    max_occ
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        }
                    }
                }
                _ => {
                    let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                    if parsed_cnt == 0 && self.schema.term_requires_representation(member_id) {
                        let msg = alloc::format!(
                            "Parse Error: Required unordered sequence group member '{}' did not occur",
                            member_term.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                }
            }
        }

        // Reorder children added in this sequence according to schema definition order (§14.3)
        let schema_name_refs: alloc::vec::Vec<(Option<&str>, &str)> = schema_names
            .iter()
            .map(|(ns, ln)| (ns.as_deref(), ln.as_str()))
            .collect();
        builder.reorder_children_qname_from(initial_child_count, &schema_name_refs);

        Ok(())
    }
}
