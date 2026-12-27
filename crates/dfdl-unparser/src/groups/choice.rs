//! DFDL choice group unparsing helpers backed by precomputed Gate 2 SIR analyses.
//!
//! During unparsing, selecting a branch of a `<xs:choice>` or determining whether a missing
//! complex element can still be serialized via defaulting requires inspecting branch leading
//! QNames and branch emptiness without re-traversing the schema graph on every event.
//! This module exposes O(1) lookup helpers on `UnparserEngine<'a>` that read the precomputed
//! `TermAnalysis` metadata attached to lowered `SemanticTerm` nodes:
//!
//! - `branch_can_be_empty`: reads `can_be_empty_on_unparse` to decide if a branch (or a
//!   complex element's model group) can legally consume zero infoset events.
//! - `element_can_default_complex`: gates complex-element defaulting on the absence of
//!   `dfdl:inputValueCalc` and emptiness of the complex type's model group.
//! - `branch_matches_element` (`#[cfg(test)]`): delegates to `branch_matches_qname_for_test`
//!   to verify leading visible element QName matching across hidden/skippable prefixes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::tree::InfosetElement;
use dfdl_core::io::VecByteSink;
use dfdl_sir::semantic::{ChoicePlan, SemanticTerm};
use dfdl_sir::types::NodeId;

use crate::{suspensions, UnparserEngine};

/// Maximum fixed-point replay passes for a root `<xs:choice>` suspension.
const MAX_CHOICE_SUSPENSION_PASSES: usize = 4;

impl<'a> UnparserEngine<'a> {
    /// Unparses a root-level `<xs:choice>` together with its initiator, branch body,
    /// `choiceLength` padding, and right framing (terminator/`trailingSkip`), catching
    /// forward-reference `outputValueCalc` or dynamic delimiter suspensions when
    /// `self.sequence_depth == 0`.
    ///
    /// When `self.sequence_depth > 0`, runs directly so any suspension bubbles up to the
    /// enclosing sequence's suspension resolver. On a root choice with no suspension, runs
    /// directly without allocating a scratch writer.
    pub(crate) fn unparse_choice_with_suspensions(
        &mut self,
        term: &SemanticTerm,
        choice: &ChoicePlan,
        parent_elem: &InfosetElement,
        outer_saved_bit_order: dfdl_core::io::traits::BitOrder,
    ) -> DFDLResult<()> {
        let framing = &term.framing;
        if self.sequence_depth > 0 {
            self.emit_term_delimiter(term, "initiator", framing.initiator)?;
            self.unparse_choice_term(term, choice, parent_elem)?;
            return self.apply_right_framing(framing, term, true, outer_saved_bit_order);
        }

        // Snapshot transactional state so a root choice suspension can replay cleanly.
        let choice_start_cp = self.writer.checkpoint();
        let choice_start_bit = self.writer.position().0;
        let init_bo = self.writer.bit_order();
        let eff_bo = self.eff_byte_order(term);
        let start_cursor = self.child_cursor;
        let start_delims_len = self.active_delimiters.len();
        let start_diag_errs = self.diagnostics.errors.len();
        let start_diag_warns = self.diagnostics.warnings.len();
        let start_diag_dropped = self.diagnostics.errors_dropped;
        let start_vmap = self
            .active_variable_map
            .as_ref()
            .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
        let start_ovc = self.ovc_values.clone_map();
        let start_bits = if self.schema.needs_unparsed_start_bits() {
            self.unparsed_start_bits.clone()
        } else {
            BTreeMap::new()
        };

        // Optimistic direct attempt: zero scratch overhead when nothing suspends.
        let mut initiator_failed = false;
        let direct_res: DFDLResult<()> = (|| {
            if let Err(e) = self.emit_term_delimiter(term, "initiator", framing.initiator) {
                initiator_failed = true;
                return Err(e);
            }
            self.unparse_choice_term(term, choice, parent_elem)?;
            self.apply_right_framing(framing, term, true, outer_saved_bit_order)
        })();
        let first_err = match direct_res {
            Ok(()) => return Ok(()),
            Err(e) if !super::is_suspendable_ovc_error(&e) => return Err(e),
            Err(e) => e,
        };

        // Restore writer and engine state back to choice entry before replaying.
        self.writer.rollback(choice_start_cp)?;
        self.child_cursor = start_cursor;
        self.active_delimiters.truncate(start_delims_len);
        self.diagnostics.errors.truncate(start_diag_errs);
        self.diagnostics.warnings.truncate(start_diag_warns);
        self.diagnostics.errors_dropped = start_diag_dropped;
        self.active_variable_map = start_vmap.clone();
        self.ovc_values.replace_map(start_ovc.clone());
        if self.schema.needs_unparsed_start_bits() {
            self.unparsed_start_bits = start_bits.clone();
        }
        self.content_length_cache.borrow_mut().clear();

        if self.suspension_replay_budget == 0 {
            return Err(DFDLError::limit_static(
                dfdl_core::LimitKind::NestingDepth,
                "Implementation Limit: unparser suspension replay budget exceeded",
            ));
        }
        self.suspension_replay_budget = self.suspension_replay_budget.saturating_sub(1);

        let mut carry_vmap = start_vmap;
        let mut carry_ovc = start_ovc;
        let mut carry_bits = start_bits;
        let max_passes =
            MAX_CHOICE_SUSPENSION_PASSES.min(self.limits.max_suspension_replays.max(1));

        // If the dynamic initiator suspended, probe the branch once to seed forward state
        // (OVC values, start-bit anchors, and variables) before running full fixed-point passes.
        if initiator_failed {
            let probe_sink = VecByteSink::new();
            let mut probe_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
                probe_sink,
                init_bo,
                eff_bo,
                choice_start_bit,
            );
            let mut probe = self.fork_scratch(&mut probe_writer);
            probe.child_cursor = start_cursor;
            probe.active_delimiters = self.active_delimiters.clone();
            probe.active_variable_map = carry_vmap.clone();
            probe.ovc_values.replace_map(carry_ovc.clone());
            if self.schema.needs_unparsed_start_bits() {
                probe.unparsed_start_bits = carry_bits.clone();
            }
            probe.content_length_cache.borrow_mut().clear();
            let probe_res = (|| {
                probe.unparse_choice_term(term, choice, parent_elem)?;
                probe.apply_right_framing(framing, term, true, outer_saved_bit_order)
            })();
            // Harvest any state populated before or during probe completion.
            if probe.active_variable_map.is_some() {
                carry_vmap = probe
                    .active_variable_map
                    .as_ref()
                    .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
            }
            for (k, v) in probe.ovc_values.into_map() {
                carry_ovc.insert(k, v);
            }
            if self.schema.needs_unparsed_start_bits() {
                for (k, v) in probe.unparsed_start_bits {
                    carry_bits.insert(k, v);
                }
            }
            if let Err(e) = probe_res {
                if !super::is_suspendable_ovc_error(&e) {
                    return Err(e);
                }
            }
        }

        let mut prev_pass_sig: Option<(usize, Vec<u8>)> = None;
        let mut last_err: Option<DFDLError> = Some(first_err);
        for pass in 0..max_passes {
            let sink = VecByteSink::new();
            let mut sub_writer = dfdl_core::io::bitstream::BitWriter::with_bit_offset(
                sink,
                init_bo,
                eff_bo,
                choice_start_bit,
            );
            let mut sub = self.fork_scratch(&mut sub_writer);
            sub.child_cursor = start_cursor;
            sub.active_delimiters = self.active_delimiters.clone();
            sub.active_variable_map = carry_vmap.clone();
            sub.ovc_values.replace_map(carry_ovc.clone());
            if self.schema.needs_unparsed_start_bits() {
                sub.unparsed_start_bits = carry_bits.clone();
            }
            sub.content_length_cache.borrow_mut().clear();

            let pass_res: DFDLResult<()> = (|| {
                sub.emit_term_delimiter(term, "initiator", framing.initiator)?;
                sub.unparse_choice_term(term, choice, parent_elem)?;
                sub.apply_right_framing(framing, term, true, outer_saved_bit_order)
            })();
            match pass_res {
                Err(e) => {
                    if !super::is_suspendable_ovc_error(&e) {
                        return Err(e);
                    }
                    let mut progressed = false;
                    if sub.active_variable_map.is_some() {
                        let next_vm = sub
                            .active_variable_map
                            .as_ref()
                            .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
                        if next_vm != carry_vmap {
                            carry_vmap = next_vm;
                            progressed = true;
                        }
                    }
                    for (k, v) in sub.ovc_values.into_map() {
                        if carry_ovc.get(&k) != Some(&v) {
                            carry_ovc.insert(k, v);
                            progressed = true;
                        }
                    }
                    if self.schema.needs_unparsed_start_bits() {
                        for (k, v) in sub.unparsed_start_bits {
                            if carry_bits.get(&k) != Some(&v) {
                                carry_bits.insert(k, v);
                                progressed = true;
                            }
                        }
                    }
                    last_err = Some(e);
                    if !progressed && pass > 0 {
                        break;
                    }
                }
                Ok(()) => {
                    let sub_cursor = sub.child_cursor;
                    let sub_vmap = sub.active_variable_map.take();
                    let sub_ovc = core::mem::take(&mut sub.ovc_values).into_map();
                    let sub_bits = core::mem::take(&mut sub.unparsed_start_bits);
                    let sub_val_errs = core::mem::take(&mut sub.diagnostics.errors);
                    let sub_val_dropped = sub.diagnostics.errors_dropped;
                    let sub_warns = core::mem::take(&mut sub.diagnostics.warnings);
                    let sub_cache = core::mem::take(&mut *sub.content_length_cache.borrow_mut());
                    drop(sub);

                    let emitted_bits = sub_writer.position().0.saturating_sub(choice_start_bit);
                    let end_bo = sub_writer.bit_order();
                    if emitted_bits > 0 {
                        sub_writer.flush()?;
                    }
                    let emitted_bytes = sub_writer.into_sink().into_vec();
                    let state_changed = sub_ovc != carry_ovc
                        || (self.schema.needs_unparsed_start_bits() && sub_bits != carry_bits);
                    let converged = prev_pass_sig
                        .as_ref()
                        .is_some_and(|(pb, bytes)| *pb == emitted_bits && *bytes == emitted_bytes)
                        && !state_changed;

                    carry_vmap = sub_vmap
                        .as_ref()
                        .map(dfdl_core::expr::variables::VariableMap::clone_without_undo_log);
                    carry_ovc = sub_ovc.clone();
                    if self.schema.needs_unparsed_start_bits() {
                        carry_bits = sub_bits.clone();
                    }

                    // Commit once converged, or on the final replay pass after a clean result.
                    if converged
                        || (!initiator_failed && !state_changed)
                        || pass.saturating_add(1) == max_passes
                    {
                        if emitted_bits > 0 {
                            suspensions::write_bit_chunk(
                                self.writer,
                                &emitted_bytes,
                                emitted_bits,
                                choice_start_bit % 8,
                                init_bo,
                                end_bo,
                            )?;
                        }
                        self.child_cursor = sub_cursor;
                        if sub_vmap.is_some() {
                            self.active_variable_map = sub_vmap;
                        }
                        self.ovc_values.replace_map(sub_ovc);
                        if self.schema.needs_unparsed_start_bits() {
                            self.unparsed_start_bits = sub_bits;
                        }
                        for err in sub_val_errs {
                            self.diagnostics.push_error(err);
                        }
                        self.diagnostics.errors_dropped = self
                            .diagnostics
                            .errors_dropped
                            .saturating_add(sub_val_dropped);
                        self.diagnostics.warnings.extend(sub_warns);
                        *self.content_length_cache.borrow_mut() = sub_cache;
                        return Ok(());
                    }
                    prev_pass_sig = Some((emitted_bits, emitted_bytes));
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            DFDLError::unparse_static(
                dfdl_core::UnparseKind::General,
                "Unparse Error: Root choice suspension failed to converge",
            )
        }))
    }

    /// Test-only helper that checks whether `branch_term_id` can start with `target_name`.
    ///
    /// Delegates to `SemanticSchema::branch_matches_qname_for_test` on the lowered Semantic IR, which
    /// recomputes per-term skippability (such as hidden groups and zero-event terms) and walks
    /// leading visible elements of `branch_term_id` to see if `target_name` can appear first.
    ///
    /// # Arguments
    ///
    /// * `branch_term_id` - `NodeId` of the candidate choice branch in `self.schema`.
    /// * `target_name` - Infoset element `QName` being matched against leading visible elements.
    ///
    /// # Returns
    ///
    /// `true` if `target_name` can legally appear as the first visible infoset element of
    /// `branch_term_id`; `false` otherwise (or if `branch_term_id` is absent).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    #[cfg(test)]
    pub(crate) fn branch_matches_element(
        &self,
        branch_term_id: NodeId,
        target_name: &dfdl_core::types::QName,
    ) -> bool {
        // Delegate directly to the Semantic IR test helper using `self.schema`'s lowered terms.
        self.schema
            .branch_matches_qname_for_test(branch_term_id, target_name)
    }

    /// Returns in O(1) whether `branch_term_id` can legally produce zero unparsed infoset events.
    ///
    /// Queries the precomputed `TermAnalysis::can_be_empty_on_unparse` flag on `branch_term_id`
    /// in `self.schema`. This is used both when selecting an empty/defaultable choice branch and
    /// when checking whether a complex element's child model group can be defaulted on unparse.
    ///
    /// # Arguments
    ///
    /// * `branch_term_id` - `NodeId` of the choice branch or model-group term to inspect.
    ///
    /// # Returns
    ///
    /// `true` if `branch_term_id` resolves to a valid `TermAnalysis` with
    /// `can_be_empty_on_unparse == true`; `false` if the flag is `false` or the `NodeId` is
    /// missing from the schema's lowered term table.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    pub(crate) fn branch_can_be_empty(&self, branch_term_id: NodeId) -> bool {
        // Look up precomputed Gate 2 SIR analysis; missing terms conservatively return `false`.
        self.schema
            .term_analysis(branch_term_id)
            .is_some_and(|a| a.can_be_empty_on_unparse)
    }

    /// Returns `true` if `term` is a complex element whose entire model group can default on unparse.
    ///
    /// A missing complex element in an infoset can only be synthesized during unparsing when:
    /// 1. `term` is a complex element with an inner model group (`complex_child_id()` is `Some`),
    /// 2. `term` does not declare `dfdl:inputValueCalc` (`EffectFlags::HAS_INPUT_VALUE_CALC`),
    ///    since input-value-calculated elements have no unparse representation/defaulting path, and
    /// 3. the inner model group itself can legally produce zero infoset events (`branch_can_be_empty`).
    ///
    /// # Arguments
    ///
    /// * `term` - Lowered `SemanticTerm` representing the candidate element in `self.schema`.
    ///
    /// # Returns
    ///
    /// `true` when `term` is a complex element eligible for complex-type defaulting on unparse;
    /// `false` for simple elements, groups, `dfdl:inputValueCalc` elements, or complex elements
    /// with at least one required non-defaultable child.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    pub(crate) fn element_can_default_complex(
        &self,
        term: &dfdl_sir::semantic::SemanticTerm,
    ) -> bool {
        // Only `ComplexElement` terms carry an inner sequence/choice `NodeId`.
        if let Some(cid) = term.complex_child_id() {
            // Elements with `dfdl:inputValueCalc` are parse-only and must not default on unparse.
            let has_ivc = term
                .analysis
                .local_effects
                .contains(dfdl_sir::semantic::EffectFlags::HAS_INPUT_VALUE_CALC);
            // Defaulting succeeds iff IVC is absent and the inner model group can be empty.
            return !has_ivc && self.branch_can_be_empty(cid);
        }
        // Simple elements and non-element group terms are never complex-defaulted here.
        false
    }
}
