//! `xs:sequence` model group framing, delimiters, and ordered/unordered member loops.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

extern crate alloc;
use alloc::string::String;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::kernel::parser::element;
use crate::schema::ir::{
    CompiledSequence, CompiledTerm, SeparatorPosition, SeparatorSuppressionPolicy, TermKind,
};

struct SeqNonElemSepCtx<'a> {
    sep_opt: Option<&'a str>,
    sep_pos: SeparatorPosition,
    sep_policy: SeparatorSuppressionPolicy,
    group_has_sep_slot: bool,
    has_rep: bool,
    total_element_count: usize,
    represented_members_seen: usize,
}

struct SeqNonElemOutcome {
    member_consumed_zero_bits: bool,
    group_sep_matched: bool,
    total_element_count: usize,
}

impl<'a> ParserEngine<'a> {
    /// Parses a `TermKind::Sequence` term including framing, layers, delimiters, members, and trailing skips.
    pub(in crate::kernel::parser) fn parse_sequence_term(
        &mut self,
        term: &'a CompiledTerm,
        seq: &CompiledSequence,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let seq_res = self.parse_sequence_body(term, seq, builder, parent_initiated_content);
        let stmt_plan = self.schema.statement_plan(term.id);
        let has_expr_disc = stmt_plan.is_some_and(|sp| sp.has_expr_discriminator);
        let has_asserts = stmt_plan.is_some_and(|sp| sp.has_pattern_asserts || sp.has_expr_asserts);
        if seq_res.is_ok() {
            // DFDL §9.5.1: Evaluate expression discriminator before expression asserts.
            if has_expr_disc {
                self.evaluate_discriminator(term, None, builder)?;
            }
            if has_asserts {
                self.evaluate_asserts(term, None, builder)?;
            }
        } else if let Err(ref orig_err) = seq_res {
            if !orig_err.is_fatal() && has_expr_disc {
                // DFDL §9.5.2: A sequence expression discriminator still evaluates on a failed
                // sequence body against the partial infoset to discriminate enclosing PoUs.
                if let Err(disc_err) = self.evaluate_discriminator(term, None, builder) {
                    if disc_err.is_fatal() {
                        return Err(disc_err);
                    }
                }
            }
        }
        seq_res.map(|_| ())
    }

    fn parse_sequence_body(
        &mut self,
        term: &'a CompiledTerm,
        seq: &CompiledSequence,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<Option<usize>> {
        self.parse_sequence_initiator(term, builder, parent_initiated_content)?;
        let (eval_sep, eval_term) = self.evaluate_and_push_sequence_delimiters(term, builder)?;
        let sep_opt = eval_sep.as_deref();
        let outer_delims_len = self
            .in_scope_delimiters
            .len()
            .saturating_sub(usize::from(eval_sep.is_some()))
            .saturating_sub(usize::from(eval_term.is_some()));
        let sep_pos = term.properties.separator_position;

        let mut inner_seq_res = if let Some(layer_name) = term.properties.layer() {
            self.parse_layered_sequence_body(term, seq, builder, layer_name, sep_opt, sep_pos)
        } else {
            self.parse_sequence_members(term, seq, builder, sep_opt, sep_pos, outer_delims_len)
        };

        if let Some(ref sep) = eval_sep {
            self.apply_sequence_trailing_separator_policy(
                term,
                sep,
                sep_pos,
                eval_term.as_deref(),
                outer_delims_len,
                &mut inner_seq_res,
            );
        }
        if eval_term.is_some() {
            let _ = self.in_scope_terminators.pop();
            let _ = self.in_scope_delimiters.pop();
        }
        if eval_sep.is_some() {
            let _ = self.in_scope_delimiters.pop();
        }
        if let Some(ref t) = eval_term {
            if inner_seq_res.is_ok()
                && !self.can_omit_document_final_terminator(&term.properties)
            {
                if let Err(e) = self.parse_sequence_terminator(term, t) {
                    inner_seq_res = Err(e);
                }
            }
        }
        let seq_val = inner_seq_res?;
        self.apply_term_trailing_skip(term)?;
        Ok(seq_val)
    }

    fn parse_sequence_initiator(
        &mut self,
        term: &CompiledTerm,
        builder: &InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let eval_init = if let Some(ref init_prop) = term.properties.initiator_prop {
            let evaluated = self.evaluate_delimiter_prop("initiator", init_prop, builder)?;
            let is_empty_init = evaluated.is_empty()
                || evaluated
                    .split_whitespace()
                    .any(Self::delim_token_matches_empty);
            if parent_initiated_content && is_empty_init {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'",
                ));
            }
            if evaluated.is_empty() {
                None
            } else {
                Some(evaluated)
            }
        } else if parent_initiated_content {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Sequence under dfdl:initiatedContent='yes' must define dfdl:initiator",
            ));
        } else {
            None
        };
        if let Some(ref init) = eval_init {
            let init_is_empty = Self::is_empty_only_delimiter(init);
            let pre_mta_cp = self.reader.checkpoint();
            if !init_is_empty {
                let enc = self.eff_encoding(&term.properties);
                self.enforce_mandatory_text_alignment(&enc, term.properties.alignment_kind)?;
            }
            let post_mta_pos = self.reader.position().0;
            self.match_literal_delimiter(init)?;
            if !init_is_empty && self.reader.position().0 == post_mta_pos {
                let _ = self.reader.rollback(pre_mta_cp);
            }
            self.on_initiator_matched(false, parent_initiated_content);
        }
        Ok(())
    }

    fn evaluate_and_push_sequence_delimiters(
        &mut self,
        term: &CompiledTerm,
        builder: &InfosetBuilder,
    ) -> DFDLResult<(Option<String>, Option<String>)> {
        let eval_sep = if let Some(ref sep_prop) = term.properties.separator_prop {
            if sep_prop.as_constant().is_some_and(|s| s.is_empty()) {
                None
            } else {
                let evaluated = self.evaluate_delimiter_prop("separator", sep_prop, builder)?;
                if evaluated.trim().is_empty() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Property separator cannot be empty string (Non-empty string required)",
                    ));
                }
                Some(evaluated)
            }
        } else {
            None
        };
        let eval_term = if let Some(ref term_prop) = term.properties.terminator_prop {
            let evaluated = self.evaluate_delimiter_prop("terminator", term_prop, builder)?;
            if evaluated.is_empty() {
                None
            } else {
                Some(evaluated)
            }
        } else {
            None
        };
        if let Some(ref sep) = eval_sep {
            let seq_enc = self.eff_encoding(&term.properties);
            self.push_in_scope_delimiter(sep.clone(), term.properties.ignore_case, seq_enc);
        }
        if let Some(ref t) = eval_term {
            let seq_enc = self.eff_encoding(&term.properties);
            self.push_in_scope_terminator(t.clone(), term.properties.ignore_case, seq_enc.clone());
            self.push_in_scope_delimiter(t.clone(), term.properties.ignore_case, seq_enc);
        }
        Ok((eval_sep, eval_term))
    }

    fn apply_sequence_trailing_separator_policy(
        &mut self,
        term: &CompiledTerm,
        sep: &str,
        sep_pos: SeparatorPosition,
        eval_term: Option<&str>,
        outer_delims_len: usize,
        inner_seq_res: &mut DFDLResult<Option<usize>>,
    ) {
        let outer_shares_sep = self.has_following_enclosing_sibling
            && sep_pos != SeparatorPosition::Postfix
            && eval_term.is_none()
            && self
                .in_scope_delimiters
                .get(..outer_delims_len)
                .is_some_and(|ds| ds.iter().any(|d| d.text == sep));
        if term.properties.separator_suppression_policy
            == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && !outer_shares_sep
            && inner_seq_res.is_ok()
            && self.peek_one_or_more_separators_to_group_end(sep)
        {
            *inner_seq_res = Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Trailing separators found with trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        if !sep.is_empty()
            && term.properties.separator_suppression_policy == SeparatorSuppressionPolicy::TrailingEmpty
            && !outer_shares_sep
            && inner_seq_res.is_ok()
            && self.peek_one_or_more_separators_to_group_end(sep)
        {
            let mut remaining_seps = inner_seq_res.as_ref().ok().copied().flatten();
            while !self.reader.is_eof() {
                if remaining_seps == Some(0) {
                    break;
                }
                if let Some(t) = eval_term {
                    if self.peek_literal_delimiter(t) {
                        break;
                    }
                }
                if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                    if sep_len == 0 || self.is_in_scope_terminator_longer(sep_len) {
                        break;
                    }
                    let _ = self.match_literal_delimiter(sep);
                    if let Some(ref mut rem) = remaining_seps {
                        *rem = rem.saturating_sub(1);
                    }
                } else {
                    break;
                }
            }
        }
    }

    fn parse_sequence_terminator(&mut self, term: &CompiledTerm, terminator: &str) -> DFDLResult<()> {
        let term_is_empty = Self::is_empty_only_delimiter(terminator);
        let pre_mta_cp = self.reader.checkpoint();
        if !term_is_empty {
            let enc = self.eff_encoding(&term.properties);
            if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic {
                self.align_mandatory_text(&enc)?;
            }
            self.ensure_bit_order(term.properties.bit_order)?;
            if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Manual {
                self.check_mandatory_alignment(&enc)?;
            }
        }
        let post_mta_pos = self.reader.position().0;
        self.match_own_terminator(terminator)?;
        if !term_is_empty && self.reader.position().0 == post_mta_pos {
            let _ = self.reader.rollback(pre_mta_cp);
        }
        Ok(())
    }

    /// # Arguments
    ///
    /// * `term` - Compiled sequence term with properties.
    /// * `seq` - Sequence definition containing ordered child member NodeIds.
    /// * `builder` - Target infoset builder receiving parsed events.
    /// * `sep_opt` - Evaluated separator string, if defined on the sequence.
    /// * `sep_pos` - Positional mode for separator parsing (prefix, infix, or postfix).
    ///
    /// # Returns
    ///
    /// On success, returns `Ok(max_trailing_empty_seps)` where `Some(n)` bounds
    /// remaining trailing separators permitted under `trailingEmpty` (or `None`
    /// if an unbounded trailing optional array/group was present), or a `DFDLError`.
    pub(crate) fn parse_sequence_members(
        &mut self,
        term: &crate::schema::ir::CompiledTerm,
        seq: &crate::schema::ir::CompiledSequence,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: crate::schema::ir::SeparatorPosition,
        outer_delims_len: usize,
    ) -> DFDLResult<Option<usize>> {
        if term.properties.sequence_kind == crate::schema::ir::SequenceKind::Unordered {
            self.parse_unordered_sequence(
                term,
                seq,
                builder,
                sep_opt,
                sep_pos,
                term.properties.separator_suppression_policy,
                outer_delims_len,
            )?;
            return Ok(None);
        }
        if sep_opt.is_none() && self.try_parse_fixed_binary_sequence(term, builder)? {
            return Ok(Some(0));
        }
        let mut total_element_count: usize = 0;
        let mut represented_members_seen: usize = 0;
        let mut trailing_empty_slots: Option<usize> = Some(0);
        let sep_policy = term.properties.separator_suppression_policy;
        let seq_plan = self.schema.sequence_plan(term.id);
        let prev_following_sibling = self.has_following_enclosing_sibling;
        for (member_idx, &member_id) in seq.members.iter().enumerate() {
            let member_term = self.schema.get_term(member_id).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Sequence member NodeId missing from compiled schema graph",
                )
            })?;
            let (
                has_rep,
                is_empty_non_hidden_seq,
                group_has_sep_slot,
                has_following_rep_in_seq,
                drop_trailing_infix_sep,
            ) = if let Some(mp) = seq_plan.and_then(|sp| sp.members.get(member_idx)) {
                (
                    mp.has_representation,
                    mp.is_empty_non_hidden_seq,
                    mp.group_has_sep_slot,
                    mp.has_following_rep_in_seq,
                    mp.drop_trailing_infix_sep,
                )
            } else {
                self.compute_sequence_member_flags_fallback(
                    member_term,
                    member_id,
                    seq,
                    member_idx,
                    sep_policy,
                )
            };
            let is_last_member = !has_following_rep_in_seq;
            let member_has_following_rep = prev_following_sibling || has_following_rep_in_seq;
            self.has_following_enclosing_sibling = member_has_following_rep;
            let mut removed_sep_entry = None;
            // Daffodil TDML parity (Facets.tdml::scalarElementsExtra): 1-member infix sequence
            // keeps `,` in scope for its scalar member; >1-member removes it for the final scalar.
            if seq.members.len() > 1
                && has_rep
                && is_last_member
                && drop_trailing_infix_sep
                && sep_pos == crate::schema::ir::SeparatorPosition::Infix
            {
                if let Some(sep) = sep_opt {
                    if let Some(pos) = self.in_scope_delimiters.iter().rposition(|d| d.text == sep) {
                        removed_sep_entry = Some(self.in_scope_delimiters.remove(pos));
                    }
                }
            }

            let mut element_produced_slot = false;
            let mut elem_occurrences_parsed: usize = 0;
            let mut elem_slots_processed: usize = 0;
            let mut member_consumed_zero_bits = false;
            let mut group_sep_matched = false;
            let pre_member_bit_pos = self.reader.position().0;
            let member_res = match &member_term.kind {
                TermKind::Element(elem) => {
                    self.parse_element_with_separators(
                        member_term,
                        elem,
                        builder,
                        element::SeparatorParseContext {
                            sep_opt,
                            sep_pos,
                            sep_policy: term.properties.separator_suppression_policy,
                            seq_alignment_kind: term.properties.alignment_kind,
                            seq_bit_order: term.properties.bit_order,
                            total_element_count,
                            member_idx: represented_members_seen,
                            is_last_member,
                            parent_initiated_content: term.properties.initiated_content,
                        },
                    ).map(|(occurrences_parsed, slots_processed)| {
                        elem_occurrences_parsed = occurrences_parsed;
                        elem_slots_processed = slots_processed;
                        member_consumed_zero_bits = self.reader.position().0 == pre_member_bit_pos;
                        // A stopValue array always consumes a physical stop-token slot even with 0 logical items.
                        element_produced_slot = occurrences_parsed > 0
                            || member_term.properties.occurs_count_kind
                                == crate::schema::ir::OccursCountKind::StopValue
                            || (term.properties.separator_suppression_policy
                                != crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                                && member_term.properties.occurs_count_kind
                                    == crate::schema::ir::OccursCountKind::Implicit);
                        if has_rep {
                            total_element_count =
                                total_element_count.saturating_add(occurrences_parsed);
                        }
                    })
                }
                _ => {
                    let mut outcome = SeqNonElemOutcome {
                        member_consumed_zero_bits,
                        group_sep_matched,
                        total_element_count,
                    };
                    let r = self.parse_non_element_sequence_member(
                        term,
                        member_id,
                        builder,
                        &SeqNonElemSepCtx {
                            sep_opt,
                            sep_pos,
                            sep_policy,
                            group_has_sep_slot,
                            has_rep,
                            total_element_count,
                            represented_members_seen,
                        },
                        &mut outcome,
                    );
                    member_consumed_zero_bits = outcome.member_consumed_zero_bits;
                    group_sep_matched = outcome.group_sep_matched;
                    total_element_count = outcome.total_element_count;
                    r
                }
            };

            if let Some(entry) = removed_sep_entry {
                let _ = crate::util::try_push(&mut self.in_scope_delimiters, entry);
            }
            if member_res.is_err() {
                self.has_following_enclosing_sibling = prev_following_sibling;
            }
            member_res?;

            let count_as_represented = if matches!(member_term.kind, TermKind::Element(_)) {
                has_rep && element_produced_slot
            } else if term.properties.separator_suppression_policy
                == crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty
                && member_consumed_zero_bits
                && !group_sep_matched
                && !is_empty_non_hidden_seq
            {
                false
            } else {
                // DFDL §14.2: a non-hidden empty model group still reserves a positional separator slot.
                has_rep || is_empty_non_hidden_seq
            };
            if count_as_represented {
                represented_members_seen = represented_members_seen.saturating_add(1);
            }
            if has_rep {
                match &member_term.kind {
                    TermKind::Element(elem) => {
                        let tail_slots = match elem.max_occurs {
                            None => match member_term.properties.occurs_count_kind {
                                crate::schema::ir::OccursCountKind::Fixed
                                | crate::schema::ir::OccursCountKind::Expression => Some(0),
                                _ => None,
                            },
                            Some(max) => Some(max.saturating_sub(elem_slots_processed)),
                        };
                        if !member_consumed_zero_bits {
                            trailing_empty_slots = tail_slots;
                        } else {
                            trailing_empty_slots = match (trailing_empty_slots, tail_slots) {
                                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                                _ => None,
                            };
                        }
                    }
                    _ => {
                        if !member_consumed_zero_bits {
                            trailing_empty_slots = Some(0);
                        } else {
                            trailing_empty_slots = None;
                        }
                    }
                }
            }
        }
        self.has_following_enclosing_sibling = prev_following_sibling;
        let max_trailing_seps = if sep_pos == crate::schema::ir::SeparatorPosition::Infix
            && total_element_count == 0
        {
            trailing_empty_slots.map(|k| k.saturating_sub(1))
        } else {
            trailing_empty_slots
        };
        Ok(max_trailing_seps)
    }

    #[cold]
    #[inline(never)]
    fn compute_sequence_member_flags_fallback(
        &self,
        member_term: &CompiledTerm,
        member_id: crate::schema::ir::NodeId,
        seq: &crate::schema::ir::CompiledSequence,
        member_idx: usize,
        sep_policy: SeparatorSuppressionPolicy,
    ) -> (bool, bool, bool, bool, bool) {
        let has_rep = self.schema.term_has_representation(member_id);
        let is_empty_non_hidden_seq = matches!(
            member_term.kind,
            TermKind::Sequence(ref s) if s.members.is_empty() && !member_term.properties.is_hidden
        );
        let group_has_sep_slot =
            has_rep || (is_empty_non_hidden_seq && sep_policy == SeparatorSuppressionPolicy::Never);
        let has_following_rep_in_seq = seq.members.get(member_idx.saturating_add(1)..).is_some_and(|rem| {
            rem.iter().any(|&m| {
                self.schema.term_has_representation(m)
                    || (sep_policy == SeparatorSuppressionPolicy::Never
                        && self.schema.get_term(m).is_some_and(|mt| {
                            matches!(
                                mt.kind,
                                TermKind::Sequence(ref s)
                                    if s.members.is_empty() && !mt.properties.is_hidden
                            )
                        }))
            })
        });
        let drop_trailing_infix_sep = match &member_term.kind {
            TermKind::Element(e) => {
                let ock = member_term.properties.occurs_count_kind;
                e.max_occurs == Some(1)
                    && ock != crate::schema::ir::OccursCountKind::Expression
                    && (e.min_occurs == 1
                        || !matches!(
                            ock,
                            crate::schema::ir::OccursCountKind::Parsed
                                | crate::schema::ir::OccursCountKind::StopValue
                        ))
            }
            _ => false,
        };
        (
            has_rep,
            is_empty_non_hidden_seq,
            group_has_sep_slot,
            has_following_rep_in_seq,
            drop_trailing_infix_sep,
        )
    }

    fn parse_non_element_sequence_member(
        &mut self,
        term: &CompiledTerm,
        member_id: crate::schema::ir::NodeId,
        builder: &mut InfosetBuilder,
        sep_ctx: &SeqNonElemSepCtx<'_>,
        outcome: &mut SeqNonElemOutcome,
    ) -> DFDLResult<()> {
        let member_consumed_zero_bits = &mut outcome.member_consumed_zero_bits;
        let group_sep_matched = &mut outcome.group_sep_matched;
        let total_element_count = &mut outcome.total_element_count;
        let mut sep_matched = false;
        if sep_ctx.group_has_sep_slot {
            if let Some(sep) = sep_ctx.sep_opt {
                if sep_ctx.sep_pos == SeparatorPosition::Prefix
                    || (sep_ctx.sep_pos == SeparatorPosition::Infix
                        && (sep_ctx.total_element_count > 0 || sep_ctx.represented_members_seen > 0))
                {
                    let pre_sep_mta_cp = self.reader.checkpoint();
                    let sep_is_empty = Self::is_empty_only_delimiter(sep);
                    let mut mta_blocked = false;
                    if !sep_is_empty {
                        let seq_enc = self.eff_encoding(&term.properties);
                        if term.properties.alignment_kind
                            == crate::schema::ir::AlignmentKind::Automatic
                        {
                            self.align_mandatory_text(&seq_enc)?;
                        } else if let Err(e) = self.check_mandatory_alignment(&seq_enc) {
                            if sep.split_whitespace().any(Self::delim_token_matches_empty)
                                || sep_ctx.sep_policy != SeparatorSuppressionPolicy::Never
                            {
                                mta_blocked = true;
                            } else {
                                return Err(e);
                            }
                        }
                    }
                    let longer_term_blocks_sep = if !mta_blocked {
                        self.peek_delimiter_match_length(sep)
                            .is_some_and(|sep_len| self.is_in_scope_terminator_longer(sep_len))
                    } else {
                        false
                    };
                    if mta_blocked && sep.split_whitespace().any(Self::delim_token_matches_empty) {
                        let _ = self.reader.rollback(pre_sep_mta_cp);
                        sep_matched = true;
                        *group_sep_matched = true;
                    } else if !mta_blocked
                        && !longer_term_blocks_sep
                        && self.peek_literal_delimiter(sep)
                    {
                        if !sep_is_empty {
                            self.ensure_bit_order(term.properties.bit_order)?;
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_literal_delimiter(sep).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("seq prefix/infix sep failed: {}", e),
                            )
                        })?;
                        if !sep_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_sep_mta_cp);
                        }
                        sep_matched = true;
                        *group_sep_matched = true;
                    } else if sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never {
                        if longer_term_blocks_sep {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Delimiter mismatch: in-scope terminator matches longer than separator",
                            ));
                        }
                        let disp_sep = if sep == "%SP;" { " " } else { sep };
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Separator '{}' not found (seq prefix/infix sep failed: [Parse]: Delimiter mismatch in bitstream: delimiter='{}'; Schema context: sequence)",
                                disp_sep, sep
                            ),
                        )
                        .with_schema_context());
                    } else {
                        let _ = self.reader.rollback(pre_sep_mta_cp);
                    }
                }
            }
        }

        // Tentatively parse the non-element member (e.g. child sequence, choice, or group-ref).
        // Per DFDL v1.0 §14.2.3, if a separator is omitted under a suppression policy
        // (such as trailingEmpty or anyEmpty), the omitted separator is only valid if the
        // component evaluates to an empty representation (consumes zero bits).
        let pre_cp = self.checkpoint_state(builder);
        let res = self.parse_term_with_initiated_parent(
            member_id,
            builder,
            term.properties.initiated_content && sep_ctx.has_rep,
        );
        if let Err(e) = res {
            // P1-7: Preserve partial infoset/variables for enclosing §9.5.2 on-error
            // discriminators; enclosing Choice / Element / Unordered callers restore checkpoints.
            self.rollback_scope_stacks(&pre_cp);
            return Err(e);
        }

        let post_term_cp = self.reader.checkpoint();
        let member_consumed_zero = post_term_cp.bit_position == pre_cp.reader_cp.bit_position;
        *member_consumed_zero_bits = member_consumed_zero;
        if sep_matched
            && member_consumed_zero
            && builder.checkpoint() == pre_cp.builder_cp
            && sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
            && (self.reader.is_eof()
                || sep_ctx
                    .sep_opt
                    .is_some_and(|s| self.peek_only_separators_to_group_end(s)))
        {
            self.rollback_state(builder, &pre_cp)?;
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Trailing separator found with empty group member under trailingEmptyStrict separatorSuppressionPolicy",
            ));
        }
        if !sep_matched
            && !member_consumed_zero
            && sep_ctx.sep_opt.is_some_and(|s| !s.is_empty())
            && (sep_ctx.sep_pos == SeparatorPosition::Prefix
                || (sep_ctx.sep_pos == SeparatorPosition::Infix
                    && (sep_ctx.total_element_count > 0 || sep_ctx.represented_members_seen > 0)))
        {
            self.rollback_state(builder, &pre_cp)?;
            let sep_str = sep_ctx.sep_opt.unwrap_or_default();
            let disp_sep = if sep_str == "%SP;" { " " } else { sep_str };
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Separator '{}' not found (seq prefix/infix sep failed: [Parse]: Delimiter mismatch in bitstream: delimiter='{}'; Schema context: sequence)",
                    disp_sep, sep_str
                ),
            )
            .with_schema_context());
        }

        if sep_ctx.group_has_sep_slot {
            if let Some(sep) = sep_ctx.sep_opt {
                let must_have_postfix_sep = !member_consumed_zero
                    || sep_ctx.sep_policy == SeparatorSuppressionPolicy::Never
                    || (matches!(
                        sep_ctx.sep_policy,
                        SeparatorSuppressionPolicy::TrailingEmpty
                            | SeparatorSuppressionPolicy::TrailingEmptyStrict
                    ) && !(self.reader.is_eof()
                        || self.peek_only_separators_to_group_end(sep)));
                if sep_ctx.sep_pos == SeparatorPosition::Postfix
                    && !Self::is_empty_only_delimiter(sep)
                    && (must_have_postfix_sep
                        || (!(sep_ctx.sep_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
                            && self.peek_one_or_more_separators_to_group_end(sep))
                            && {
                                let pre_post_mta_cp = self.reader.checkpoint();
                                let seq_enc = self.eff_encoding(&term.properties);
                                let mta_ok = if term.properties.alignment_kind
                                    == crate::schema::ir::AlignmentKind::Automatic
                                {
                                    self.align_mandatory_text(&seq_enc)?;
                                    true
                                } else {
                                    self.check_mandatory_alignment(&seq_enc).is_ok()
                                };
                                let sep_not_blocked = !self
                                    .peek_delimiter_match_length(sep)
                                    .is_some_and(|l| self.is_in_scope_terminator_longer(l));
                                if mta_ok && sep_not_blocked && self.peek_literal_delimiter(sep) {
                                    true
                                } else {
                                    let _ = self.reader.rollback(pre_post_mta_cp);
                                    false
                                }
                            }))
                {
                    let pre_mta_cp = self.reader.checkpoint();
                    let mut skip_match_empty = false;
                    let seq_enc = self.eff_encoding(&term.properties);
                    if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Automatic
                    {
                        self.align_mandatory_text(&seq_enc)?;
                    }
                    self.ensure_bit_order(term.properties.bit_order)?;
                    if term.properties.alignment_kind == crate::schema::ir::AlignmentKind::Manual {
                        if let Err(e) = self.check_mandatory_alignment(&seq_enc) {
                            if sep.split_whitespace().any(Self::delim_token_matches_empty) {
                                let _ = self.reader.rollback(pre_mta_cp);
                                skip_match_empty = true;
                            } else {
                                return Err(e);
                            }
                        }
                    }
                    if !skip_match_empty {
                        if let Some(sep_len) = self.peek_delimiter_match_length(sep) {
                            if self.is_in_scope_terminator_longer(sep_len) {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Delimiter mismatch: in-scope terminator matches longer than separator",
                                ));
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_literal_delimiter(sep).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("seq postfix sep failed: {}", e),
                            )
                        })?;
                        if self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                    }
                    *group_sep_matched = true;
                }
            }
            if sep_ctx.has_rep && !member_consumed_zero {
                *total_element_count = total_element_count.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Executes the fused Phase B fixed-binary sequence path when eligible.
    ///
    /// Returns `Ok(true)` if the entire sequence was consumed cleanly into `builder`, or `Ok(false)`
    /// (with no reader or infoset mutation) to hand off to general member-by-member execution.
    fn try_parse_fixed_binary_sequence(
        &mut self,
        term: &CompiledTerm,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<bool> {
        use crate::infoset::{DfdlSimpleType, DfdlValue};
        use crate::io::traits::{BitOrder, ByteOrder};
        use crate::schema::semantic::FixedBinaryScalarCodec;

        if self.force_general_exec {
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            return Ok(false);
        };
        if self.validation_mode != crate::kernel::ValidationMode::Off && fb.any_step_has_facets {
            return Ok(false);
        }
        if self.reader.bit_order() != fb.bit_order
            || !self
                .alignment_bit_position()
                .is_multiple_of(fb.required_alignment_bits)
            || self.reader.available_bits() < fb.total_bits
        {
            return Ok(false);
        }

        let is_hidden = self.in_hidden_group;
        let is_lsbf = fb.bit_order == BitOrder::LeastSignificantBitFirst;

        for step in &fb.steps {
            for _occ in 0..step.repeat_count {
                let start_bit = self.reader.position().0;
                let value = match step.codec {
                    FixedBinaryScalarCodec::Int {
                        simple_type,
                        signed,
                        bits,
                        byte_order,
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = if byte_order == ByteOrder::LittleEndian && is_lsbf {
                            ByteOrder::BigEndian
                        } else {
                            byte_order
                        };
                        let ordered = if bits_usize <= 8 {
                            raw_u64
                        } else {
                            crate::util::order_integer_bytes(raw_u64, bits_usize, int_bo)
                        };
                        if signed {
                            let ext = crate::kernel::parser::binary::sign_extend(ordered, bits_usize);
                            match simple_type {
                                DfdlSimpleType::Byte => DfdlValue::Byte(ext as i8),
                                DfdlSimpleType::Short => DfdlValue::Short(ext as i16),
                                DfdlSimpleType::Int => DfdlValue::Int(ext as i32),
                                _ => DfdlValue::Long(ext),
                            }
                        } else {
                            match simple_type {
                                DfdlSimpleType::UnsignedByte => DfdlValue::UnsignedByte(ordered as u8),
                                DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(ordered as u16),
                                DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(ordered as u32),
                                _ => DfdlValue::UnsignedLong(ordered),
                            }
                        }
                    }
                    FixedBinaryScalarCodec::Float32 { byte_order } => {
                        let raw_u32 = self.reader.read_bits(32)? as u32;
                        let int_bo = if byte_order == ByteOrder::LittleEndian && is_lsbf {
                            ByteOrder::BigEndian
                        } else {
                            byte_order
                        };
                        let ordered = match int_bo {
                            ByteOrder::BigEndian => raw_u32,
                            ByteOrder::LittleEndian => raw_u32.swap_bytes(),
                        };
                        DfdlValue::Float(f32::from_bits(ordered))
                    }
                    FixedBinaryScalarCodec::Float64 { byte_order } => {
                        let raw_u64 = self.reader.read_bits(64)?;
                        let int_bo = if byte_order == ByteOrder::LittleEndian && is_lsbf {
                            ByteOrder::BigEndian
                        } else {
                            byte_order
                        };
                        let ordered = match int_bo {
                            ByteOrder::BigEndian => raw_u64,
                            ByteOrder::LittleEndian => raw_u64.swap_bytes(),
                        };
                        DfdlValue::Double(f64::from_bits(ordered))
                    }
                    FixedBinaryScalarCodec::Bool {
                        bits,
                        byte_order,
                        true_rep,
                        false_rep,
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = if byte_order == ByteOrder::LittleEndian && is_lsbf {
                            ByteOrder::BigEndian
                        } else {
                            byte_order
                        };
                        let ordered = crate::util::order_integer_bytes(raw_u64, bits_usize, int_bo);
                        let is_true = match (true_rep, false_rep) {
                            (Some(t), Some(f)) => {
                                if ordered == t {
                                    true
                                } else if ordered == f {
                                    false
                                } else {
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        &alloc::format!(
                                            "Parse Error: Unable to parse xs:boolean: Binary boolean value {} matches neither binaryBooleanTrueRep ({}) nor binaryBooleanFalseRep ({})",
                                            ordered, t, f
                                        ),
                                    ));
                                }
                            }
                            (Some(t), None) => ordered == t,
                            (None, Some(f)) => ordered != f,
                            (None, None) => ordered != 0,
                        };
                        DfdlValue::Boolean(is_true)
                    }
                    FixedBinaryScalarCodec::FixedAsciiString {
                        byte_len,
                        replace_invalid,
                    } => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        let mut stack_buf = [0u8; 64];
                        let mut heap_buf = alloc::vec::Vec::new();
                        let slice: &mut [u8] = if let Some(sub) = stack_buf.get_mut(..len_usize) {
                            sub
                        } else {
                            heap_buf.resize(len_usize, 0);
                            heap_buf.as_mut_slice()
                        };
                        self.reader.read_bytes(slice)?;
                        let decoded = if slice.is_ascii() {
                            match core::str::from_utf8(slice) {
                                Ok(s) => alloc::string::String::from(s),
                                Err(_) => {
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::Parse,
                                        "Parse Error: Invalid ASCII byte sequence",
                                    ));
                                }
                            }
                        } else if replace_invalid {
                            crate::encoding::EncodingKind::Ascii.decode_text_bytes(slice)?
                        } else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Non-ASCII byte encountered under encodingErrorPolicy='error'",
                            ));
                        };
                        DfdlValue::String(decoded)
                    }
                    FixedBinaryScalarCodec::BinaryBcdCalendar {
                        simple_type,
                        byte_len,
                    } => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed BCD calendar field length exceeds addressable usize",
                            ));
                        };
                        let step_term = self.schema.get_term(step.term_id).ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Missing CompiledTerm for FixedBinaryFieldStep calendar field",
                            )
                        })?;
                        self.parse_binary_calendar(
                            simple_type,
                            &step_term.properties,
                            Some(len_usize),
                            crate::schema::ir::LengthUnits::Bytes,
                            false,
                        )?
                    }
                };
                builder.push_simple_value_with_location(
                    step.name.clone(),
                    value,
                    is_hidden,
                    Some((start_bit, step.bits_per_occ)),
                )?;
            }
        }
        Ok(true)
    }
}
