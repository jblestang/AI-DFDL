//! Unordered sequence (`dfdl:sequenceKind="unordered"`) parsing logic (§14.3).

extern crate alloc;

use super::super::{ParserEngine, ValidationMode};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::{CompiledElement, CompiledTerm, OccursCountKind, TermKind};

impl<'a> ParserEngine<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_single_unordered_element_occurrence(
        &mut self,
        term: &'a CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        seq_alignment_kind: crate::schema::ir::AlignmentKind,
        seq_bit_order: crate::io::traits::BitOrder,
        total_element_count: usize,
        cur_count: usize,
        parent_initiated_content: bool,
        treat_as_absent_out: &mut bool,
    ) -> DFDLResult<()> {
        let prev_props = self.current_props;
        self.current_props = Some(&term.properties);
        *treat_as_absent_out = false;
        let res = (|| -> DFDLResult<()> {
        if let Some(sep) = sep_opt {
            if !Self::is_empty_only_delimiter(sep)
                && (sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                    || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                        && total_element_count > 0))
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
                    Some((term, elem)),
                )?;
            }
        }

        let prev_occurs_index = self.current_occurs_index;
        let prev_in_array = self.in_array_context;
        if elem.max_occurs != Some(1) {
            self.current_occurs_index = cur_count.saturating_add(1);
            self.in_array_context = true;
        }
        let occ_res = self
            .evaluate_element_pattern_statements(term, elem, builder)
            .and_then(|()| {
                let mut unused_stop = false;
                self.parse_single_element_occurrence_with_stop(
                    term,
                    elem,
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
            if sep_pos == crate::schema::ir::SeparatorPosition::Postfix
                && !Self::is_empty_only_delimiter(sep)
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
                    Some((term, elem)),
                )?;
            }
        }

        Ok(())
        })();
        self.current_props = prev_props;
        res
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_unordered_sequence(
        &mut self,
        seq_term: &CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        sep_policy: crate::schema::ir::SeparatorSuppressionPolicy,
        outer_delims_len: usize,
    ) -> DFDLResult<()> {
        let initiated_content = seq_term.properties.initiated_content;
        let initial_child_count = builder.current_child_count();
        let mut counts = alloc::vec![0usize; seq.members.len()];
        let mut total_element_count: usize = 0;

        fn collect_member_elem_names(
            schema: &crate::schema::ir::CompiledSchema,
            node_id: crate::schema::ir::NodeId,
            visited: &mut alloc::vec::Vec<crate::schema::ir::NodeId>,
            out: &mut alloc::vec::Vec<(Option<crate::types::Namespace>, alloc::string::String)>,
        ) {
            if visited.contains(&node_id) {
                return;
            }
            visited.push(node_id);
            let Some(t) = schema.get_term(node_id) else {
                return;
            };
            match &t.kind {
                TermKind::Element(elem) => {
                    out.push((elem.name.namespace.clone(), elem.name.local_name.clone()));
                }
                TermKind::Sequence(s) => {
                    for &m_id in &s.members {
                        collect_member_elem_names(schema, m_id, visited, out);
                    }
                }
                TermKind::Choice(c) => {
                    for &b_id in &c.branches {
                        collect_member_elem_names(schema, b_id, visited, out);
                    }
                }
                TermKind::GroupRef(g_id) => {
                    collect_member_elem_names(schema, *g_id, visited, out);
                }
            }
        }
        let mut schema_names = alloc::vec::Vec::with_capacity(seq.members.len());
        let mut visited_names = alloc::vec::Vec::new();
        for &member_id in &seq.members {
            collect_member_elem_names(self.schema, member_id, &mut visited_names, &mut schema_names);
        }

        loop {
            let at_eof = self.reader.is_eof();
            let mut matched_any = false;
            for (idx, &member_id) in seq.members.iter().enumerate() {
                let member_term = match self.schema.get_term(member_id) {
                    Some(t) => t,
                    None => continue,
                };

                match &member_term.kind {
                    TermKind::Element(elem) => {
                        if !self.schema.term_has_representation(member_term.id) {
                            continue;
                        }
                        let is_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
                        let max_occurs = if !is_scalar
                            && member_term.properties.occurs_count_kind == OccursCountKind::Parsed
                        {
                            usize::MAX
                        } else {
                            elem.max_occurs.unwrap_or(usize::MAX)
                        };
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        if cur_count >= max_occurs || (at_eof && cur_count >= elem.min_occurs) {
                            continue;
                        }

                        let reader_cp = self.reader.checkpoint();
                        let builder_cp = builder.checkpoint();
                        let vmap_cp = self.checkpoint_variable_map();
                        let val_err_cp = self.validation_errors.len();
                        let warn_cp = self.warnings.len();
                        let delims_cp = self.in_scope_delimiters.len();
                        let terms_cp = self.in_scope_terminators.len();
                        let enc_cp = self.enclosing_complex_elements.len();

                        self.pou_stack.push(crate::kernel::parser::PointOfUncertainty {
                            kind: crate::kernel::parser::PouKind::Occurrence {
                                initiated_content,
                            },
                            is_discriminated: false,
                        });
                        let mut treat_as_absent = false;
                        let parse_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            elem,
                            builder,
                            sep_opt,
                            sep_pos,
                            seq_term.properties.alignment_kind,
                            seq_term.properties.bit_order,
                            total_element_count,
                            cur_count,
                            initiated_content,
                            &mut treat_as_absent,
                        );
                        let discriminated = self
                            .pou_stack
                            .pop()
                            .is_some_and(|p| p.is_discriminated);
                        match parse_res {
                            Ok(()) => {
                                let new_reader_cp = self.reader.checkpoint();
                                let pushed_elem = builder.checkpoint() != builder_cp;
                                let last_is_nilled = pushed_elem
                                    && builder
                                        .last_child_element()
                                        .is_some_and(|e| e.state.is_nil() || e.nil_attribute.is_some());
                                let is_simple_repr =
                                    matches!(elem.type_ir, crate::schema::ir::CompiledType::Simple(_))
                                        && member_term.properties.input_value_calc_prop.is_none();
                                let empty_treat_as_absent = treat_as_absent
                                    || (is_simple_repr
                                        && !last_is_nilled
                                        && member_term.properties.empty_element_parse_policy
                                            == crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent
                                        && (new_reader_cp.bit_position == reader_cp.bit_position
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
                                        && new_reader_cp.bit_position == reader_cp.bit_position
                                        && cur_count >= elem.min_occurs
                                        && ((!last_is_nilled
                                            && sep_policy
                                                != crate::schema::ir::SeparatorSuppressionPolicy::Never)
                                            || (cur_count > 0 && !has_next_sep)))
                                {
                                    let _ = self.reader.rollback(reader_cp);
                                    builder.rollback(builder_cp);
                                    self.rollback_variable_map(vmap_cp);
                                    self.validation_errors.truncate(val_err_cp);
                                    self.warnings.truncate(warn_cp);
                                    self.in_scope_delimiters.truncate(delims_cp);
                                    self.in_scope_terminators.truncate(terms_cp);
                                    self.enclosing_complex_elements.truncate(enc_cp);
                                    continue;
                                }
                                if let Some(bound) = self.schema.max_occurs_bounds {
                                    if cur_count >= bound {
                                        let msg = alloc::format!(
                                            "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                                            bound, elem.name.local_name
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
                                let _ = self.reader.rollback(reader_cp);
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                                self.warnings.truncate(warn_cp);
                                self.in_scope_delimiters.truncate(delims_cp);
                                self.in_scope_terminators.truncate(terms_cp);
                                self.enclosing_complex_elements.truncate(enc_cp);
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
                        let reader_cp = self.reader.checkpoint();
                        let builder_cp = builder.checkpoint();
                        let vmap_cp = self.checkpoint_variable_map();
                        let val_err_cp = self.validation_errors.len();
                        let warn_cp = self.warnings.len();
                        let delims_cp = self.in_scope_delimiters.len();
                        let terms_cp = self.in_scope_terminators.len();
                        let enc_cp = self.enclosing_complex_elements.len();
                        self.pou_stack.push(crate::kernel::parser::PointOfUncertainty {
                            kind: crate::kernel::parser::PouKind::Occurrence {
                                initiated_content,
                            },
                            is_discriminated: false,
                        });
                        let group_res = (|| -> DFDLResult<()> {
                            if let Some(sep) = sep_opt {
                                if !Self::is_empty_only_delimiter(sep)
                                    && (sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                                        || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                                            && total_element_count > 0))
                                {
                                    let seq_enc = self.eff_encoding(&seq_term.properties);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_term.properties.alignment_kind,
                                            bit_order: seq_term.properties.bit_order,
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
                                    && sep_pos == crate::schema::ir::SeparatorPosition::Postfix
                                {
                                    let seq_enc = self.eff_encoding(&seq_term.properties);
                                    self.match_sequence_separator(
                                        super::SeparatorMatchSpec {
                                            sep,
                                            pos: sep_pos,
                                            alignment_kind: seq_term.properties.alignment_kind,
                                            bit_order: seq_term.properties.bit_order,
                                            encoding: &seq_enc,
                                        },
                                        builder,
                                        None,
                                    )?;
                                }
                            }
                            Ok(())
                        })();
                        let discriminated = self
                            .pou_stack
                            .pop()
                            .is_some_and(|p| p.is_discriminated);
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
                                let _ = self.reader.rollback(reader_cp);
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                                self.warnings.truncate(warn_cp);
                                self.in_scope_delimiters.truncate(delims_cp);
                                self.in_scope_terminators.truncate(terms_cp);
                                self.enclosing_complex_elements.truncate(enc_cp);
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

        if sep_policy == crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict {
            if let Some(sep) = sep_opt {
                if !sep.is_empty()
                    && !self.reader.is_eof()
                    && !self.peek_any_in_scope_terminator()
                    && self.peek_literal_delimiter(sep)
                {
                    let allow_outer_sep = self.has_following_enclosing_sibling
                        && sep_pos != crate::schema::ir::SeparatorPosition::Postfix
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
        for (idx, &member_id) in seq.members.iter().enumerate() {
            let member_term = match self.schema.get_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            if let TermKind::Element(elem) = &member_term.kind {
                if !self.schema.term_has_representation(member_term.id) {
                    let (occurrences_parsed, _) = self.parse_element_with_separators(
                        member_term,
                        elem,
                        builder,
                        super::SeparatorParseContext {
                            sep_opt: None,
                            sep_pos,
                            sep_policy,
                            seq_alignment_kind: seq_term.properties.alignment_kind,
                            seq_bit_order: seq_term.properties.bit_order,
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
        }

        let all_min_satisfied = seq.members.iter().enumerate().all(|(idx, &member_id)| {
            self.schema.get_term(member_id).is_none_or(|m_term| match &m_term.kind {
                TermKind::Element(elem) => counts.get(idx).copied().unwrap_or(0) >= elem.min_occurs,
                _ => {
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
            for (idx, &member_id) in seq.members.iter().enumerate() {
                let Some(member_term) = self.schema.get_term(member_id) else {
                    continue;
                };
                if let TermKind::Element(elem) = &member_term.kind {
                    let cur_count = counts.get(idx).copied().unwrap_or(0);
                    if elem.min_occurs == 1
                        && elem.max_occurs == Some(1)
                        && cur_count >= 1
                        && self.schema.term_has_representation(member_term.id)
                    {
                        let reader_cp = self.reader.checkpoint();
                        let builder_cp = builder.checkpoint();
                        let vmap_cp = self.checkpoint_variable_map();
                        let val_err_cp = self.validation_errors.len();
                        let warn_cp = self.warnings.len();
                        let delims_cp = self.in_scope_delimiters.len();
                        let terms_cp = self.in_scope_terminators.len();
                        let enc_cp = self.enclosing_complex_elements.len();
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
                            elem,
                            builder,
                            sep_opt,
                            sep_pos,
                            seq_term.properties.alignment_kind,
                            seq_term.properties.bit_order,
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
                            .saturating_sub(reader_cp.bit_position.0);
                        let _ = self.reader.rollback(reader_cp);
                        builder.rollback(builder_cp);
                        self.rollback_variable_map(vmap_cp);
                        self.validation_errors.truncate(val_err_cp);
                        self.warnings.truncate(warn_cp);
                        self.in_scope_delimiters.truncate(delims_cp);
                        self.in_scope_terminators.truncate(terms_cp);
                        self.enclosing_complex_elements.truncate(enc_cp);
                        if probe_res.is_ok() && consumed_bits > 0 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!(
                                    "Parse Error: Scalar Element Error: Multiple instances detected for scalar element '{}'",
                                    elem.name.local_name
                                ),
                            ));
                        }
                    }
                }
            }
        }

        // Validate minOccurs and maxOccurs constraints (§14.3 & §16.1.4)
        for (idx, &member_id) in seq.members.iter().enumerate() {
            let member_term = match self.schema.get_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            match &member_term.kind {
                TermKind::Element(elem) => {
                    let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                    if parsed_cnt < elem.min_occurs {
                        let is_required_scalar = elem.min_occurs == 1 && elem.max_occurs == Some(1);
                        if !is_required_scalar
                            && member_term.properties.occurs_count_kind == OccursCountKind::Parsed
                        {
                            if self.validation_mode != ValidationMode::Off {
                                let display_name = if let Some(ref pfx) = elem.name.prefix {
                                    alloc::format!("{}:{}", pfx, elem.name.local_name)
                                } else {
                                    elem.name.local_name.clone()
                                };
                                let msg = alloc::format!(
                                    "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                                    display_name,
                                    parsed_cnt,
                                    elem.min_occurs,
                                    parsed_cnt,
                                    elem.min_occurs
                                );
                                let _ = crate::util::try_push(
                                    &mut self.validation_errors,
                                    DFDLError::new(DFDLErrorKind::Validation, &msg),
                                );
                            }
                        } else {
                            let msg = alloc::format!(
                                "Unordered sequence member '{}' failed to meet minOccurs constraint: parsed {} < minOccurs {}",
                                elem.name.local_name, parsed_cnt, elem.min_occurs
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                        }
                    }
                    if self.validation_mode != ValidationMode::Off {
                        if let Some(max_occ) = elem.max_occurs {
                            if parsed_cnt > max_occ {
                                let display_name = if let Some(ref pfx) = elem.name.prefix {
                                    alloc::format!("{}:{}", pfx, elem.name.local_name)
                                } else {
                                    elem.name.local_name.clone()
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
