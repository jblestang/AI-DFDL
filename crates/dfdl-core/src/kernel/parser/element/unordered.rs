//! Unordered sequence (`dfdl:sequenceKind="unordered"`) parsing logic (§14.3).

extern crate alloc;

use super::super::{ParserEngine, ValidationMode};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::io::traits::ByteSource;
use crate::schema::ir::{CompiledElement, CompiledTerm, OccursCountKind, TermKind};

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_single_unordered_element_occurrence(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        total_element_count: usize,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        if let Some(sep) = sep_opt {
            if !sep.is_empty()
                && (sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                    || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                        && total_element_count > 0))
            {
                if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                    if self.is_in_scope_terminator_longer(sep_len) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Delimiter mismatch: in-scope terminator matches longer than separator",
                        ));
                    }
                }
                self.match_literal_delimiter(sep).map_err(|e| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "elem prefix/infix sep for '{}' failed: {}",
                            elem.name.local_name,
                            e
                        ),
                    )
                })?;
            }
        }

        // Left framing per DFDL §12 grammar: LeadingAlignment = LeadingSkip AlignmentFill.
        if term.properties.leading_skip > 0 {
            let skip_bits = match term.properties.alignment_units {
                crate::schema::ir::AlignmentUnits::Bytes => {
                    term.properties.leading_skip.saturating_mul(8)
                }
                crate::schema::ir::AlignmentUnits::Bits => term.properties.leading_skip,
            };
            if skip_bits > 0 {
                let _ = self.reader.read_bits(skip_bits)?;
            }
        }

        let align_bits = match term.properties.alignment_units {
            crate::schema::ir::AlignmentUnits::Bytes => {
                term.properties.alignment.saturating_mul(8)
            }
            crate::schema::ir::AlignmentUnits::Bits => term.properties.alignment,
        };
        if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
            && align_bits > 1
        {
            let current_pos = self.reader.position().0;
            let rem = current_pos.checked_rem(align_bits).unwrap_or(0);
            if rem > 0 {
                let skip = align_bits.saturating_sub(rem);
                let _ = self.reader.read_bits(skip)?;
            }
        }

        // Enforce bitOrder change only on byte boundary (§11.2)
        // Left framing (leadingSkip / alignment) precedes bitOrder change per DFDL §11.2.
        if term.properties.bit_order != self.reader.bit_order() {
            let current_pos = self.reader.position().0;
            let rem = current_pos % 8;
            if rem != 0 {
                let bit_in_byte_1based = rem.saturating_add(1);
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                    bit_in_byte_1based
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            self.reader.set_bit_order(term.properties.bit_order);
        }

        let prev_occurs_index = self.current_occurs_index;
        if elem.max_occurs != Some(1) {
            let occurrences = builder.count_child_occurrences(&elem.name.local_name);
            self.current_occurs_index = occurrences.saturating_add(1);
        }
        let res = self.parse_single_element_occurrence(
            term,
            elem,
            builder,
            true,
            parent_initiated_content,
        );
        self.current_occurs_index = prev_occurs_index;
        res?;

        if term.properties.trailing_skip > 0 {
            let skip_bits = match term.properties.alignment_units {
                crate::schema::ir::AlignmentUnits::Bytes => {
                    term.properties.trailing_skip.saturating_mul(8)
                }
                crate::schema::ir::AlignmentUnits::Bits => term.properties.trailing_skip,
            };
            if skip_bits > 0 {
                let _ = self.reader.read_bits(skip_bits)?;
            }
        }

        if let Some(sep) = sep_opt {
            if sep_pos == crate::schema::ir::SeparatorPosition::Postfix {
                self.match_literal_delimiter(sep).map_err(|e| {
                    let disp_sep = if sep == "%SP;" { " " } else { sep };
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Separator '{}' not found (elem postfix sep for '{}' failed: {}; Schema context: sequence)",
                            disp_sep,
                            elem.name.local_name,
                            e
                        ),
                    )
                })?;
            }
        }

        Ok(())
    }

    pub(crate) fn parse_unordered_sequence(
        &mut self,
        seq_term: &CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        _sep_policy: crate::schema::ir::SeparatorSuppressionPolicy,
    ) -> DFDLResult<()> {
        let initiated_content = seq_term.properties.initiated_content;
        let initial_child_count = builder.current_child_count();
        let mut counts = alloc::vec![0usize; seq.members.len()];
        let mut total_element_count: usize = 0;

        let mut schema_names = alloc::vec::Vec::with_capacity(seq.members.len());
        for &member_id in &seq.members {
            if let Some(member_term) = self.schema.get_term(member_id) {
                if let TermKind::Element(elem) = &member_term.kind {
                    schema_names.push(elem.name.local_name.clone());
                }
            }
        }

        loop {
            if self.reader.is_eof() {
                break;
            }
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
                        let is_array = elem.max_occurs.is_none() || elem.max_occurs > Some(1);
                        let max_occurs = if is_array
                            && member_term.properties.occurs_count_kind == OccursCountKind::Parsed
                        {
                            usize::MAX
                        } else {
                            elem.max_occurs.unwrap_or(usize::MAX)
                        };
                        let cur_count = counts.get(idx).copied().unwrap_or(0);
                        if cur_count >= max_occurs {
                            continue;
                        }

                        let reader_cp = self.reader.checkpoint();
                        let builder_cp = builder.checkpoint();
                        let vmap_cp = self.checkpoint_variable_map();
                        let val_err_cp = self.validation_errors.len();

                        self.pou_stack.push(crate::kernel::parser::PointOfUncertainty {
                            kind: crate::kernel::parser::PouKind::Occurrence,
                            is_discriminated: false,
                        });
                        let parse_res = self.parse_single_unordered_element_occurrence(
                            member_term,
                            elem,
                            builder,
                            sep_opt,
                            sep_pos,
                            total_element_count,
                            initiated_content,
                        );
                        let discriminated = self
                            .pou_stack
                            .pop()
                            .is_some_and(|p| p.is_discriminated);
                        match parse_res {
                            Ok(()) => {
                                let new_reader_cp = self.reader.checkpoint();
                                if new_reader_cp == reader_cp && cur_count >= elem.min_occurs {
                                    let _ = self.reader.rollback(reader_cp);
                                    builder.rollback(builder_cp);
                                    self.rollback_variable_map(vmap_cp);
                                    self.validation_errors.truncate(val_err_cp);
                                    continue;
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
                                if discriminated {
                                    return Err(e);
                                }
                            }
                        }
                    }
                    _ => {
                        let reader_cp = self.reader.checkpoint();
                        let builder_cp = builder.checkpoint();
                        let vmap_cp = self.checkpoint_variable_map();
                        let val_err_cp = self.validation_errors.len();
                        let group_res = (|| -> DFDLResult<()> {
                            if let Some(sep) = sep_opt {
                                if !sep.is_empty()
                                    && (sep_pos == crate::schema::ir::SeparatorPosition::Prefix
                                        || (sep_pos == crate::schema::ir::SeparatorPosition::Infix
                                            && total_element_count > 0))
                                {
                                    self.match_literal_delimiter(sep)?;
                                }
                            }
                            self.parse_term(member_id, builder)?;
                            if let Some(sep) = sep_opt {
                                if !sep.is_empty()
                                    && sep_pos == crate::schema::ir::SeparatorPosition::Postfix
                                {
                                    self.match_literal_delimiter(sep)?;
                                }
                            }
                            Ok(())
                        })();
                        match group_res {
                            Ok(()) => {
                                if let Some(c) = counts.get_mut(idx) {
                                    *c = c.saturating_add(1);
                                }
                                total_element_count = total_element_count.saturating_add(1);
                                matched_any = true;
                                break;
                            }
                            Err(_) => {
                                let _ = self.reader.rollback(reader_cp);
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                            }
                        }
                    }
                }
            }

            if !matched_any {
                break;
            }
        }

        // Process any inputValueCalc elements in the sequence
        for (idx, &member_id) in seq.members.iter().enumerate() {
            let member_term = match self.schema.get_term(member_id) {
                Some(t) => t,
                None => continue,
            };
            if let TermKind::Element(elem) = &member_term.kind {
                if !self.schema.term_has_representation(member_term.id) {
                    let prev_occurs_index = self.current_occurs_index;
                    if elem.max_occurs != Some(1) {
                        let occurrences = builder.count_child_occurrences(&elem.name.local_name);
                        self.current_occurs_index = occurrences.saturating_add(1);
                    }
                    let res = self.parse_single_element_occurrence(member_term, elem, builder, false, false);
                    self.current_occurs_index = prev_occurs_index;
                    res?;
                    if let Some(c) = counts.get_mut(idx) {
                        *c = 1;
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
            if let TermKind::Element(elem) = &member_term.kind {
                let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
                if parsed_cnt < elem.min_occurs {
                    let msg = alloc::format!(
                        "Unordered sequence member '{}' failed to meet minOccurs constraint: parsed {} < minOccurs {}",
                        elem.name.local_name, parsed_cnt, elem.min_occurs
                    );
                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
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
        }

        // Reorder children added in this sequence according to schema definition order (§14.3)
        let schema_name_refs: alloc::vec::Vec<&str> =
            schema_names.iter().map(|s| s.as_str()).collect();
        builder.reorder_children_from(initial_child_count, &schema_name_refs);

        Ok(())
    }
}
