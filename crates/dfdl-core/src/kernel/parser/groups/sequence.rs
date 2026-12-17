//! `xs:sequence` model group framing, delimiters, and ordered/unordered member loops.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

extern crate alloc;
use alloc::borrow::Cow;

type SequenceDelimiterPair<'a> = (Option<Cow<'a, str>>, Option<Cow<'a, str>>);

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::kernel::parser::element;
use crate::schema::semantic::{DelimiterKind, SemanticTerm, SemanticTermKind, SequencePlan};
use crate::schema::types::{
    AlignmentKind, LengthUnits, NodeId, OccursCountKind, SeparatorPosition,
    SeparatorSuppressionPolicy, SequenceKind,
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
    /// Parses a `SemanticTermKind::Sequence` term including framing, layers, delimiters, members, and trailing skips.
    pub(in crate::kernel::parser) fn parse_sequence_term(
        &mut self,
        term: &'a SemanticTerm,
        seq: &SequencePlan,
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
        term: &'a SemanticTerm,
        seq: &SequencePlan,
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
        let sep_pos = seq.separator_position;

        let layer_opt = term
            .extended_framing(self.schema)
            .and_then(|fe| fe.layer.as_deref());
        let mut inner_seq_res = if let Some(layer_name) = layer_opt {
            self.parse_layered_sequence_body(term, seq, builder, layer_name, sep_opt)
        } else {
            self.parse_sequence_members(term, seq, builder, sep_opt, sep_pos, outer_delims_len)
        };

        if let Some(ref sep) = eval_sep {
            self.apply_sequence_trailing_separator_policy(
                seq.separator_policy,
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
            if inner_seq_res.is_ok() && !self.can_omit_document_final_terminator_sir(term) {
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
        term: &'a SemanticTerm,
        builder: &InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        let (eval_init, init_is_empty) = match self.schema.delimiter_static(term.framing.initiator)
        {
            Some(sd) => {
                if parent_initiated_content && sd.can_match_empty {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                }
                if sd.raw.is_empty() {
                    (None, true)
                } else {
                    (Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref())), sd.is_empty)
                }
            }
            None if !term.framing.initiator.is_none() => {
                let evaluated = self.evaluate_delim_sir_cow(term, "initiator", None, builder)?;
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
                    (None, true)
                } else {
                    let only_empty = Self::is_empty_only_delimiter(&evaluated);
                    (Some(evaluated), only_empty)
                }
            }
            None if parent_initiated_content => {
                let msg = if term.framing.initiator_defined {
                    "Runtime Schema Definition Error: Sequence initiator evaluated to empty under dfdl:initiatedContent='yes'"
                } else {
                    "Schema Definition Error: Sequence under dfdl:initiatedContent='yes' must define dfdl:initiator"
                };
                return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
            }
            None => (None, true),
        };
        if let Some(ref init) = eval_init {
            let pre_mta_cp = self.reader.checkpoint();
            if !init_is_empty {
                let enc = self.eff_encoding_sir(term);
                self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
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
        term: &'a SemanticTerm,
        builder: &InfosetBuilder,
    ) -> DFDLResult<SequenceDelimiterPair<'a>> {
        let eval_sep = match self.schema.delimiter_static(term.framing.separator) {
            Some(sd) => {
                if sd.is_whitespace_only {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Property separator cannot be empty string (Non-empty string required)",
                    ));
                }
                Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref()))
            }
            None if matches!(term.framing.separator, DelimiterKind::None) => None,
            None => {
                let evaluated = self.evaluate_delim_sir_cow(term, "separator", None, builder)?;
                if evaluated.trim().is_empty() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Property separator cannot be empty string (Non-empty string required)",
                    ));
                }
                Some(evaluated)
            }
        };
        let eval_term = match self.schema.delimiter_static(term.framing.terminator) {
            Some(sd) => (!sd.raw.is_empty()).then_some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref())),
            None if term.framing.terminator.is_none() => None,
            None => {
                let evaluated =
                    self.evaluate_delim_sir_cow(term, "terminator", None, builder)?;
                if evaluated.is_empty() {
                    None
                } else {
                    Some(evaluated)
                }
            }
        };
        if let Some(ref sep) = eval_sep {
            let seq_enc = self.eff_encoding_sir(term);
            self.push_in_scope_delimiter(
                sep.clone().into_owned(),
                term.framing.ignore_case,
                seq_enc,
            );
        }
        if let Some(ref t) = eval_term {
            let seq_enc = self.eff_encoding_sir(term);
            self.push_in_scope_terminator_and_delimiter(
                t.clone().into_owned(),
                term.framing.ignore_case,
                seq_enc,
            );
        }
        Ok((eval_sep, eval_term))
    }

    fn apply_sequence_trailing_separator_policy(
        &mut self,
        separator_policy: SeparatorSuppressionPolicy,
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
        if separator_policy == SeparatorSuppressionPolicy::TrailingEmptyStrict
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
            && separator_policy == SeparatorSuppressionPolicy::TrailingEmpty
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

    fn parse_sequence_terminator(&mut self, term: &SemanticTerm, terminator: &str) -> DFDLResult<()> {
        let term_is_empty = Self::is_empty_only_delimiter(terminator);
        let pre_mta_cp = self.reader.checkpoint();
        if !term_is_empty {
            let enc = self.eff_encoding_sir(term);
            if term.framing.alignment_kind == AlignmentKind::Automatic {
                self.align_mandatory_text(&enc)?;
            }
            self.ensure_bit_order(term.framing.bit_order)?;
            if term.framing.alignment_kind == AlignmentKind::Manual {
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
    /// * `term` - Semantic sequence term.
    /// * `seq` - Lowered sequence plan containing ordered child members.
    /// * `builder` - Target infoset builder receiving parsed events.
    /// * `sep_opt` - Evaluated separator string, if defined on the sequence.
    /// * `sep_pos` - Positional mode for separator parsing (prefix, infix, or postfix).
    ///
    /// # Returns
    ///
    /// On success, returns `Ok(max_trailing_empty_seps)` where `Some(n)` bounds
    /// remaining trailing separators permitted under `trailingEmpty` (or `None`
    /// if an unbounded trailing optional array/group was present), or a `DFDLError`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_sequence_members(
        &mut self,
        term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        sep_opt: Option<&str>,
        sep_pos: SeparatorPosition,
        outer_delims_len: usize,
    ) -> DFDLResult<Option<usize>> {
        if seq.kind == SequenceKind::Unordered {
            self.parse_unordered_sequence(
                term,
                seq,
                builder,
                sep_opt,
                sep_pos,
                seq.separator_policy,
                outer_delims_len,
            )?;
            return Ok(None);
        }
        if sep_opt.is_none() && self.try_parse_fixed_binary_sequence(term, builder)? {
            return Ok(Some(0));
        }
        builder.reserve_current_children(seq.members.len().min(64));
        let seq_initiated_content = seq.initiated_content;
        let mut total_element_count: usize = 0;
        let mut represented_members_seen: usize = 0;
        let mut trailing_empty_slots: Option<usize> = Some(0);
        let sep_policy = seq.separator_policy;
        let prev_following_sibling = self.has_following_enclosing_sibling;
        for mp in &seq.members {
            let member_id = mp.member_id;
            let member_term = self.schema.semantic_term(member_id).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Sequence member NodeId missing from compiled schema graph",
                )
            })?;
            let has_rep = mp.has_representation;
            let is_empty_non_hidden_seq = mp.is_empty_non_hidden_seq;
            let group_has_sep_slot = mp.group_has_sep_slot;
            let has_following_rep_in_seq = mp.has_following_rep_in_seq;
            let drop_trailing_infix_sep = mp.drop_trailing_infix_sep;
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
                && sep_pos == SeparatorPosition::Infix
            {
                if let Some(sep) = sep_opt {
                    if let Some(pos) = self.in_scope_delimiters.iter().rposition(|d| d.text == sep) {
                        removed_sep_entry = Some(self.in_scope_delimiters.remove(pos));
                    }
                }
            }

            let mut element_produced_slot = false;
            let mut elem_slots_processed: usize = 0;
            let mut member_consumed_zero_bits = false;
            let mut group_sep_matched = false;
            let pre_member_bit_pos = self.reader.position().0;
            let member_res = match &member_term.kind {
                SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. } => {
                    self.parse_element_with_separators(
                        member_term,
                        builder,
                        element::SeparatorParseContext {
                            sep_opt,
                            sep_pos,
                            sep_policy,
                            seq_alignment_kind: term.framing.alignment_kind,
                            seq_bit_order: term.framing.bit_order,
                            total_element_count,
                            member_idx: represented_members_seen,
                            is_last_member,
                            parent_initiated_content: seq_initiated_content,
                        },
                    )
                    .map(|(occurrences_parsed, slots_processed)| {
                        elem_slots_processed = slots_processed;
                        member_consumed_zero_bits = self.reader.position().0 == pre_member_bit_pos;
                        // A stopValue array always consumes a physical stop-token slot even with 0 logical items.
                        element_produced_slot = occurrences_parsed > 0
                            || occurrence.occurs_count_kind == OccursCountKind::StopValue
                            || (sep_policy != SeparatorSuppressionPolicy::AnyEmpty
                                && occurrence.occurs_count_kind == OccursCountKind::Implicit);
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
                        seq_initiated_content,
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

            let count_as_represented = if member_term.is_element() {
                has_rep && element_produced_slot
            } else if sep_policy == SeparatorSuppressionPolicy::AnyEmpty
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
                    SemanticTermKind::SimpleElement { occurrence, .. }
                    | SemanticTermKind::ComplexElement { occurrence, .. } => {
                        let tail_slots = match occurrence.max_occurs {
                            None => match occurrence.occurs_count_kind {
                                OccursCountKind::Fixed | OccursCountKind::Expression => Some(0),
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
        let max_trailing_seps =
            if sep_pos == SeparatorPosition::Infix && total_element_count == 0 {
                trailing_empty_slots.map(|k| k.saturating_sub(1))
            } else {
                trailing_empty_slots
            };
        Ok(max_trailing_seps)
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_non_element_sequence_member(
        &mut self,
        term: &SemanticTerm,
        seq_initiated_content: bool,
        member_id: NodeId,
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
                        let seq_enc = self.eff_encoding_sir(term);
                        if term.framing.alignment_kind == AlignmentKind::Automatic {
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
                            self.ensure_bit_order(term.framing.bit_order)?;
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
            seq_initiated_content && sep_ctx.has_rep,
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
                                let seq_enc = self.eff_encoding_sir(term);
                                let mta_ok =
                                    if term.framing.alignment_kind == AlignmentKind::Automatic {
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
                    let seq_enc = self.eff_encoding_sir(term);
                    if term.framing.alignment_kind == AlignmentKind::Automatic {
                        self.align_mandatory_text(&seq_enc)?;
                    }
                    self.ensure_bit_order(term.framing.bit_order)?;
                    if term.framing.alignment_kind == AlignmentKind::Manual {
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
    pub(in crate::kernel::parser) fn try_parse_fixed_binary_sequence(
        &mut self,
        term: &SemanticTerm,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<bool> {
        use crate::infoset::DfdlValue;
        use crate::kernel::shared::binary_scalar::{
            decode_aligned_int_slice, decode_aligned_raw_u64, decode_bcd_layout,
            decode_binary_boolean_bits, decode_binary_standard_int_bits, decode_fixed_ascii_bytes,
            effective_int_byte_order_parse, reorder_float32_bits_parse,
            reorder_float64_bits_parse,
        };
        use crate::schema::semantic::FixedBinaryScalarCodec;

        if self.force_general_exec {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }
        let Some(fb) = self
            .schema
            .sequence_plan(term.id)
            .and_then(|sp| sp.fixed_binary.as_ref())
        else {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        };
        if (self.validation_mode != crate::kernel::ValidationMode::Off && fb.any_step_has_facets)
            || self.reader.bit_order() != fb.bit_order
            || !self
                .alignment_bit_position()
                .is_multiple_of(fb.required_alignment_bits)
            || self.reader.available_bits() < fb.total_bits
        {
            self.fused_sequence_fallbacks = self.fused_sequence_fallbacks.saturating_add(1);
            return Ok(false);
        }

        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        let total_occs = fb
            .steps
            .iter()
            .map(|s| s.repeat_count as usize)
            .fold(0usize, usize::saturating_add);
        builder.reserve_current_children(total_occs.min(256));
        let is_hidden = self.in_hidden_group;

        // Zero-vtable slice fast path when MSB-first, byte-aligned, and total wire bytes are contiguous.
        let mut resume_from: Option<(usize, u32)> = None;
        if fb.all_byte_aligned && self.reader.is_byte_aligned() {
            let total_bytes = fb.total_bits / 8;
            let base_bit = self.reader.position().0;
            let mut off: usize = 0;
            let mut slice_err: Option<DFDLError> = None;
            let mut handled_aligned = false;

            if let Some(wire) = self.reader.peek_bytes(total_bytes).filter(|w| w.len() == total_bytes) {
                handled_aligned = true;
                'aligned_steps: for (s_idx, step) in fb.steps.iter().enumerate() {
                    let occ_bytes = step.bits_per_occ / 8;
                    for occ_idx in 0..step.repeat_count {
                        let start_bit = base_bit.saturating_add(off.saturating_mul(8));
                        let Some(occ_slice) = wire.get(off..off.saturating_add(occ_bytes)) else {
                            slice_err = Some(DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Fixed-binary aligned wire slice out of bounds",
                            ));
                            break 'aligned_steps;
                        };
                        let value = match step.codec {
                            FixedBinaryScalarCodec::Int {
                                simple_type,
                                byte_order,
                                ..
                            } => {
                                let Some(v) = decode_aligned_int_slice(
                                    occ_slice,
                                    simple_type,
                                    byte_order,
                                ) else {
                                    fallback_marker(&mut resume_from, s_idx, occ_idx);
                                    break 'aligned_steps;
                                };
                                v
                            }
                            FixedBinaryScalarCodec::Float32 { byte_order } => {
                                let Ok(arr): Result<[u8; 4], _> = occ_slice.try_into() else {
                                    fallback_marker(&mut resume_from, s_idx, occ_idx);
                                    break 'aligned_steps;
                                };
                                let f = match byte_order {
                                    crate::io::ByteOrder::BigEndian => f32::from_be_bytes(arr),
                                    crate::io::ByteOrder::LittleEndian => f32::from_le_bytes(arr),
                                };
                                DfdlValue::Float(f)
                            }
                            FixedBinaryScalarCodec::Float64 { byte_order } => {
                                let Ok(arr): Result<[u8; 8], _> = occ_slice.try_into() else {
                                    fallback_marker(&mut resume_from, s_idx, occ_idx);
                                    break 'aligned_steps;
                                };
                                let d = match byte_order {
                                    crate::io::ByteOrder::BigEndian => f64::from_be_bytes(arr),
                                    crate::io::ByteOrder::LittleEndian => f64::from_le_bytes(arr),
                                };
                                DfdlValue::Double(d)
                            }
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            } => {
                                let Some(raw_u64) = decode_aligned_raw_u64(occ_slice, byte_order)
                                else {
                                    fallback_marker(&mut resume_from, s_idx, occ_idx);
                                    break 'aligned_steps;
                                };
                                match decode_binary_boolean_bits(
                                    raw_u64,
                                    step.bits_per_occ,
                                    crate::io::ByteOrder::BigEndian,
                                    true_rep,
                                    false_rep,
                                ) {
                                    Ok(b) => DfdlValue::Boolean(b),
                                    Err(e) => {
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::FixedAsciiString { replace_invalid, .. } => {
                                match decode_fixed_ascii_bytes(occ_slice, replace_invalid) {
                                    Ok(s) => DfdlValue::String(s),
                                    Err(e) => {
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
                                let fast_decoded =
                                    if self.dynamic_overrides.calendar_language.is_none()
                                        && self.dynamic_overrides.calendar_time_zone.is_none()
                                    {
                                        self.schema
                                            .calendar(calendar_id)
                                            .and_then(|cal| cal.bcd_layout.as_ref())
                                            .and_then(|layout| decode_bcd_layout(layout, occ_slice))
                                    } else {
                                        None
                                    };
                                if let Some(val) = fast_decoded {
                                    val
                                } else {
                                    fallback_marker(&mut resume_from, s_idx, occ_idx);
                                    break 'aligned_steps;
                                }
                            }
                        };
                        off = off.saturating_add(occ_bytes);
                        if let Err(e) = builder.push_simple_value_with_location(
                            step.name.clone(),
                            value,
                            is_hidden,
                            Some((start_bit, step.bits_per_occ)),
                        ) {
                            slice_err = Some(e);
                            break 'aligned_steps;
                        }
                    }
                }
            }
            if handled_aligned {
                if off > 0 {
                    self.reader.skip_bits(off.saturating_mul(8))?;
                }
                if let Some(err) = slice_err {
                    return Err(err);
                }
                if resume_from.is_none() {
                    return Ok(true);
                }
            }
        }

        let (start_s_idx, start_occ_idx) = resume_from.unwrap_or((0, 0));
        for (s_idx, step) in fb.steps.iter().enumerate() {
            if s_idx < start_s_idx {
                continue;
            }
            let first_occ = if s_idx == start_s_idx { start_occ_idx } else { 0 };
            for _occ in first_occ..step.repeat_count {
                let start_bit = self.reader.position().0;
                let value = match step.codec {
                    FixedBinaryScalarCodec::Int {
                        simple_type,
                        bits,
                        byte_order,
                        ..
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        decode_binary_standard_int_bits(raw_u64, simple_type, bits_usize, int_bo)
                    }
                    FixedBinaryScalarCodec::Float32 { byte_order } => {
                        let raw_u32 = self.reader.read_bits(32)? as u32;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        DfdlValue::Float(f32::from_bits(reorder_float32_bits_parse(
                            raw_u32, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Float64 { byte_order } => {
                        let raw_u64 = self.reader.read_bits(64)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        DfdlValue::Double(f64::from_bits(reorder_float64_bits_parse(
                            raw_u64, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Bool {
                        bits,
                        byte_order,
                        true_rep,
                        false_rep,
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        let is_true = decode_binary_boolean_bits(
                            raw_u64,
                            bits_usize,
                            int_bo,
                            true_rep,
                            false_rep,
                        )?;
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
                        DfdlValue::String(decode_fixed_ascii_bytes(slice, replace_invalid)?)
                    }
                    FixedBinaryScalarCodec::BinaryBcdCalendar {
                        simple_type,
                        byte_len,
                        ..
                    } => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed BCD calendar field length exceeds addressable usize",
                            ));
                        };
                        let step_term = self.schema.semantic_term(step.term_id).ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Internal Semantic IR invariant violation: missing SemanticTerm for BCD step",
                            )
                        })?;
                        self.parse_binary_calendar(
                            simple_type,
                            step_term,
                            Some(len_usize),
                            LengthUnits::Bytes,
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

#[inline]
const fn fallback_marker(slot: &mut Option<(usize, u32)>, s_idx: usize, occ_idx: u32) {
    *slot = Some((s_idx, occ_idx));
}
