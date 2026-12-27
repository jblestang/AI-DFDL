//! Ordered sequence parsing with `dfdl:floating="yes"` elements (GFD.240 §14.4).
//!
//! When an ordered `<xs:sequence>` contains one or more direct element members with
//! `dfdl:floating="yes"`, floating occurrences may appear anywhere in the physical
//! bitstream—before, between, or after non-floating siblings—while fixed (non-floating)
//! members still appear in strict schema declaration order relative to one another.
//! After parsing, all child infoset elements added by the sequence are stably reordered
//! back into schema declaration order.
//!
//! Reuses `unordered::collect_member_elem_names` and
//! `ParserEngine::parse_single_unordered_element_occurrence` so delimiter matching,
//! MTA alignment, empty-element suppression, and PoU backtracking share a single path.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use super::super::{ParserEngine, ValidationMode};
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_sir::semantic::{SemanticTerm, SemanticTermKind, SequencePlan};
use dfdl_sir::types::{OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

use super::unordered::{collect_member_elem_names, UnorderedElemCtx, UnorderedSeqSepOpts};
use super::SeparatorParseContext;

/// Immutable sequence and separator context shared across [`ParserEngine::drain_floating_members`] calls.
#[derive(Clone, Copy)]
struct FloatingDrainCtx<'a> {
    /// Enclosing ordered sequence term containing the floating members.
    seq_term: &'a SemanticTerm,
    /// Lowered sequence plan describing member flags and ordering.
    seq: &'a SequencePlan,
    /// Indices of represented floating element members in schema order.
    floating_indices: &'a [usize],
    /// Optional sequence separator literal/entity string.
    sep_opt: Option<&'a str>,
    /// Sequence `dfdl:separatorPosition`.
    sep_pos: SeparatorPosition,
    /// Sequence `dfdl:separatorSuppressionPolicy`.
    sep_policy: SeparatorSuppressionPolicy,
    /// Whether the enclosing sequence sets `dfdl:initiatedContent="yes"`.
    initiated_content: bool,
}

impl<'a> ParserEngine<'a> {
    /// Parses an ordered `<xs:sequence>` containing at least one `dfdl:floating="yes"` element.
    ///
    /// If every represented member is floating, delegates directly to
    /// [`Self::parse_unordered_sequence`] since the physical grammar is identical.
    /// Otherwise, runs a greedy Point-of-Uncertainty loop for floating members before each
    /// non-floating member and once after the final non-floating member, parses non-floating
    /// members strictly in schema order, evaluates deferred non-represented (`inputValueCalc`)
    /// members, validates cardinality constraints on floating members, and stably reorders
    /// the emitted infoset children into schema declaration order.
    ///
    /// # Errors
    ///
    /// Returns fatal errors immediately, `ParseError` when a required floating/fixed member
    /// fails to match or `trailingEmptyStrict` encounters a trailing separator, and records
    /// recoverable `ValidationError` diagnostics for `occursCountKind="parsed"` bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570191) — Floating elements
    pub(crate) fn parse_floating_sequence(
        &mut self,
        seq_term: &SemanticTerm,
        seq: &SequencePlan,
        builder: &mut InfosetBuilder,
        sep_opts: UnorderedSeqSepOpts<'_>,
    ) -> DFDLResult<()> {
        let all_represented_floating = seq
            .members
            .iter()
            .all(|m| !self.core.schema.term_has_representation(m.member_id) || m.is_floating);
        if all_represented_floating {
            return self.parse_unordered_sequence(seq_term, seq, builder, sep_opts);
        }

        let UnorderedSeqSepOpts {
            sep_opt,
            sep_pos,
            sep_policy,
            outer_delims_len,
        } = sep_opts;
        let initiated_content = seq.initiated_content;
        let initial_child_count = builder.current_child_count();
        let mut counts = vec![0usize; seq.members.len()];
        let mut total_element_count: usize = 0;

        // Collect canonical schema declaration order once before parsing begins.
        let mut schema_names = Vec::with_capacity(seq.members.len());
        let mut visited_names = Vec::new();
        for member in &seq.members {
            collect_member_elem_names(
                self.core.schema,
                member.member_id,
                &mut visited_names,
                &mut schema_names,
            );
        }

        // Indices of represented floating element members in schema declaration order.
        let floating_indices: Vec<usize> = seq
            .members
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| {
                (m.is_floating && self.core.schema.term_has_representation(m.member_id))
                    .then_some(idx)
            })
            .collect();

        // Shared immutable context passed to each floating-member drain pass.
        let drain_ctx = FloatingDrainCtx {
            seq_term,
            seq,
            floating_indices: &floating_indices,
            sep_opt,
            sep_pos,
            sep_policy,
            initiated_content,
        };

        // Save caller's sibling context so nested fixed members receive accurate delimiter cues.
        let prev_following_sibling = self.has_following_enclosing_sibling;

        // Parse each represented non-floating member strictly in schema order, draining any
        // intervening floating occurrences before it.
        for (idx, member) in seq.members.iter().enumerate() {
            if member.is_floating || !self.core.schema.term_has_representation(member.member_id) {
                continue;
            }
            self.drain_floating_members(drain_ctx, &mut counts, &mut total_element_count, builder)?;
            let Some(member_term) = self.core.schema.semantic_term(member.member_id) else {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Sequence member NodeId missing from compiled schema graph",
                ));
            };
            let is_last_member = !member.has_following_rep_in_seq && floating_indices.is_empty();
            self.has_following_enclosing_sibling = prev_following_sibling
                || member.has_following_rep_in_seq
                || !floating_indices.is_empty();
            let member_res = self.parse_element_with_separators(
                member_term,
                builder,
                SeparatorParseContext {
                    sep_opt,
                    sep_pos,
                    sep_policy,
                    seq_alignment_kind: seq_term.framing.alignment_kind,
                    seq_bit_order: seq_term.framing.bit_order,
                    total_element_count,
                    member_idx: total_element_count,
                    is_last_member,
                    parent_initiated_content: initiated_content,
                },
            );
            if member_res.is_err() {
                self.has_following_enclosing_sibling = prev_following_sibling;
            }
            let (occurrences_parsed, _slots) = member_res?;
            if let Some(c) = counts.get_mut(idx) {
                *c = occurrences_parsed;
            }
            total_element_count = total_element_count.saturating_add(occurrences_parsed);
        }
        self.has_following_enclosing_sibling = prev_following_sibling;

        // Drain any floating occurrences trailing after the last fixed member.
        self.drain_floating_members(drain_ctx, &mut counts, &mut total_element_count, builder)?;

        // Under `trailingEmptyStrict`, reject unconsumed trailing separators before group end.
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
                        return Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::SeparatorMismatch,
                            "Parse Error: Trailing separators found with trailingEmptyStrict separatorSuppressionPolicy",
                        ));
                    }
                }
            }
        }

        // Evaluate non-represented members (e.g., `dfdl:inputValueCalc`) after physical parsing so
        // expressions see all parsed siblings (both fixed and floating).
        for (idx, member) in seq.members.iter().enumerate() {
            let member_id = member.member_id;
            let Some(member_term) = self.core.schema.semantic_term(member_id) else {
                continue;
            };
            if member_term.is_element() && !self.core.schema.term_has_representation(member_id) {
                let (occurrences_parsed, _) = self.parse_element_with_separators(
                    member_term,
                    builder,
                    SeparatorParseContext {
                        sep_opt: None,
                        sep_pos,
                        sep_policy,
                        seq_alignment_kind: seq_term.framing.alignment_kind,
                        seq_bit_order: seq_term.framing.bit_order,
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

        // Probe already-satisfied required floating scalars (`1..=1`) so duplicate instances
        // emit `UnorderedScalarMultiplicity` instead of `Left Over Data` (GFD.240 §14.4).
        let all_floating_min_satisfied = floating_indices.iter().all(|&idx| {
            let Some(member) = seq.members.get(idx) else {
                return true;
            };
            self.core
                .schema
                .semantic_term(member.member_id)
                .is_none_or(|m_term| counts.get(idx).copied().unwrap_or(0) >= m_term.min_occurs())
        });
        if !self.reader.is_eof()
            && !self.peek_any_in_scope_terminator()
            && (!self.has_following_enclosing_sibling || !all_floating_min_satisfied)
        {
            for &idx in &floating_indices {
                let Some(member) = seq.members.get(idx) else {
                    continue;
                };
                let Some(member_term) = self.core.schema.semantic_term(member.member_id) else {
                    continue;
                };
                let cur_count = counts.get(idx).copied().unwrap_or(0);
                if member_term.min_occurs() == 1
                    && member_term.max_occurs() == Some(1)
                    && cur_count >= 1
                {
                    self.probe_duplicate_scalar_member(
                        member_term,
                        builder,
                        UnorderedElemCtx {
                            sep_opt,
                            sep_pos,
                            seq_alignment_kind: seq_term.framing.alignment_kind,
                            seq_bit_order: seq_term.framing.bit_order,
                            total_element_count,
                            cur_count,
                            parent_initiated_content: initiated_content,
                        },
                        initiated_content,
                    )?;
                }
            }
        }

        // Enforce `minOccurs`/`maxOccurs` on floating members (mirrors `parse_unordered_sequence`).
        for &idx in &floating_indices {
            let Some(member) = seq.members.get(idx) else {
                continue;
            };
            let Some(member_term) = self.core.schema.semantic_term(member.member_id) else {
                continue;
            };
            let (SemanticTermKind::SimpleElement { occurrence, .. }
            | SemanticTermKind::ComplexElement { occurrence, .. }) = &member_term.kind
            else {
                continue;
            };
            let min_occurs = occurrence.min_occurs;
            let max_occurs = occurrence.max_occurs;
            let parsed_cnt = counts.get(idx).copied().unwrap_or(0);
            if parsed_cnt < min_occurs {
                let is_required_scalar = min_occurs == 1 && max_occurs == Some(1);
                if !is_required_scalar && occurrence.occurs_count_kind == OccursCountKind::Parsed {
                    if self.core.validation_mode != ValidationMode::Off {
                        let display_name = if let Some(ref pfx) = member_term.name.prefix {
                            alloc::format!("{}:{}", pfx, member_term.name.local_name)
                        } else {
                            member_term.name.local_name.clone()
                        };
                        let msg = alloc::format!(
                            "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {} (occurred {} times, expected minimum of '{}')",
                            display_name, parsed_cnt, min_occurs, parsed_cnt, min_occurs
                        );
                        self.push_validation_error(DFDLError::validation(
                            dfdl_core::ValidationKind::MinOccurs,
                            &msg,
                        ));
                    }
                } else {
                    let msg = alloc::format!(
                        "Floating element '{}' failed to meet minOccurs constraint: parsed {} < minOccurs {}",
                        member_term.name.local_name, parsed_cnt, min_occurs
                    );
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::MinOccursViolation,
                        &msg,
                    ));
                }
            }
            if self.core.validation_mode != ValidationMode::Off {
                if let Some(max_occ) = max_occurs {
                    if parsed_cnt > max_occ {
                        let display_name = if let Some(ref pfx) = member_term.name.prefix {
                            alloc::format!("{}:{}", pfx, member_term.name.local_name)
                        } else {
                            member_term.name.local_name.clone()
                        };
                        let msg = alloc::format!(
                            "Validation Error: Element '{}' failed check: occurrence count {} exceeds maxOccurs {}",
                            display_name, parsed_cnt, max_occ
                        );
                        self.push_validation_error(DFDLError::validation(
                            dfdl_core::ValidationKind::MinOccurs,
                            &msg,
                        ));
                    }
                }
            }
        }

        // Stably reorder emitted children into schema declaration order (GFD.240 §14.4).
        let schema_name_refs: Vec<(Option<&str>, &str)> = schema_names
            .iter()
            .map(|(ns, ln)| (ns.as_deref(), ln.as_str()))
            .collect();
        builder.reorder_children_qname_from(initial_child_count, &schema_name_refs);
        Ok(())
    }

    /// Greedily consumes zero or more floating element occurrences at the current bitstream
    /// position, restarting from the first floating member in schema order after each match.
    fn drain_floating_members(
        &mut self,
        ctx: FloatingDrainCtx<'_>,
        counts: &mut [usize],
        total_element_count: &mut usize,
        builder: &mut InfosetBuilder,
    ) -> DFDLResult<()> {
        let FloatingDrainCtx {
            seq_term,
            seq,
            floating_indices,
            sep_opt,
            sep_pos,
            sep_policy,
            initiated_content,
        } = ctx;
        loop {
            let at_eof = self.reader.is_eof();
            let mut matched_any = false;
            for &idx in floating_indices {
                let Some(member) = seq.members.get(idx) else {
                    continue;
                };
                let Some(member_term) = self.core.schema.semantic_term(member.member_id) else {
                    continue;
                };
                let (SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. }) = &member_term.kind
                else {
                    continue;
                };
                let min_occurs = occurrence.min_occurs;
                let max_occ_opt = occurrence.max_occurs;
                let is_scalar = min_occurs == 1 && max_occ_opt == Some(1);
                // Non-scalar `Parsed` arrays are bounded during validation rather than parsing.
                let max_occurs =
                    if !is_scalar && occurrence.occurs_count_kind == OccursCountKind::Parsed {
                        usize::MAX
                    } else {
                        max_occ_opt.unwrap_or(usize::MAX)
                    };
                let cur_count = counts.get(idx).copied().unwrap_or(0);
                if cur_count >= max_occurs || (at_eof && cur_count >= min_occurs) {
                    continue;
                }

                let cp = self.checkpoint_state(builder);
                let pou = self.begin_pou(crate::PouKind::Occurrence { initiated_content });
                let mut treat_as_absent = false;
                let parse_res = self.parse_single_unordered_element_occurrence(
                    member_term,
                    builder,
                    UnorderedElemCtx {
                        sep_opt,
                        sep_pos,
                        seq_alignment_kind: seq_term.framing.alignment_kind,
                        seq_bit_order: seq_term.framing.bit_order,
                        total_element_count: *total_element_count,
                        cur_count,
                        parent_initiated_content: initiated_content,
                    },
                    &mut treat_as_absent,
                );
                let discriminated = self.end_pou(pou);
                match parse_res {
                    Ok(()) => {
                        // Reuse shared unordered/floating zero-bit suppression predicate (§14.4).
                        if self.should_suppress_zero_bit_occurrence(
                            member_term,
                            builder,
                            super::unordered::ZeroBitSuppressionCtx {
                                cp: &cp,
                                treat_as_absent,
                                discriminated,
                                cur_count,
                                min_occurs,
                                sep_opt,
                                sep_policy,
                            },
                        ) {
                            self.rollback_state(builder, &cp)?;
                            continue;
                        }
                        if let Some(bound) = self.core.schema.max_occurs_bounds() {
                            if cur_count >= bound {
                                let msg = alloc::format!(
                                    "Tunable Limit Exceeded Error: maxOccursBounds limit of {} exceeded for element '{}'",
                                    bound, member_term.name.local_name
                                );
                                return Err(DFDLError::limit(
                                    dfdl_core::LimitKind::ArrayOccurrences,
                                    &msg,
                                ));
                            }
                        }
                        if !self
                            .core
                            .limits
                            .check_array_occurrences(cur_count.saturating_add(1))
                        {
                            let msg = alloc::format!(
                                "Implementation Limit: max_array_occurrences limit of {} exceeded for element '{}'",
                                self.core.limits.max_array_occurrences,
                                member_term.name.local_name
                            );
                            return Err(DFDLError::limit(
                                dfdl_core::LimitKind::ArrayOccurrences,
                                &msg,
                            ));
                        }
                        if let Some(c) = counts.get_mut(idx) {
                            *c = c.saturating_add(1);
                        }
                        *total_element_count = total_element_count.saturating_add(1);
                        matched_any = true;
                        break;
                    }
                    Err(e) => {
                        if e.is_fatal() || discriminated {
                            let _ = self.rollback_checkpoint(
                                builder,
                                &cp,
                                crate::checkpoint::RollbackMode::FatalPreserveDiagnostics,
                            );
                            return Err(e);
                        }
                        if let Err(rb_err) = self.rollback_state(builder, &cp) {
                            if rb_err.is_fatal() {
                                return Err(rb_err);
                            }
                        }
                    }
                }
            }
            if !matched_any {
                break;
            }
        }
        Ok(())
    }
}
