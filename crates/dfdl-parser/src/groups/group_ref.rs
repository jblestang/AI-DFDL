//! `<xs:group ref="...">` framing, initiator/terminator scoping, and statement evaluation.
//!
//! # Architecture Role
//!
//! In DFDL, a model group reference (`GroupRef`) acts as a wrapper term around the referenced
//! global `Sequence` or `Choice` definition (`target_id`). Framing properties (such as
//! `dfdl:initiator`, `dfdl:terminator`, alignment, and trailing skip) and DFDL annotation
//! statements (`dfdl:discriminator` and `dfdl:assert`) attached to the `<xs:group>` reference
//! wrap the execution of the referenced model group without merging into it.
//!
//! # Key Invariants
//!
//! - **Initiator consumption of `initiatedContent`**: If the `GroupRef` defines an initiator,
//!   it satisfies `parent_initiated_content` for the enclosing choice or array PoU, so
//!   `child_initiated_content` passed to `target_id` becomes `false`. Otherwise,
//!   `parent_initiated_content` propagates down to `target_id`.
//! - **Empty initiator rejection under `initiatedContent="yes"`**: Both static and dynamically
//!   evaluated initiators that can match the empty string (`%ES;`) raise a runtime
//!   `SchemaDefinition` error when `parent_initiated_content` is `true`.
//! - **Pre-MTA rollback**: Mandatory text alignment (`align_mandatory_text` /
//!   `enforce_mandatory_text_alignment`) performed before a non-empty-only delimiter is rolled
//!   back if the delimiter actually matched zero bits (e.g., `%ES;` branch of a list).
//! - **Balanced delimiter stack**: Any pushed `in_scope_terminators` / `in_scope_delimiters`
//!   entry is unconditionally popped once `target_id` returns, before attempting to match the
//!   group reference's own terminator.
//! - **Statement order**: Expression discriminators execute before asserts on success, and on
//!   non-fatal failure an expression discriminator is still evaluated to surface fatal errors
//!   or update PoU state.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statements)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters: Initiator and Terminator)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Group References)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)

extern crate alloc;

use super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{AlignmentKind, NodeId};

impl<'a> ParserEngine<'a> {
    /// Parses a `GroupRef` term referencing `target_id`, enforcing reference-level framing,
    /// delimiter scoping, and DFDL statement evaluation around the target model group.
    ///
    /// Execution proceeds in five phases:
    /// 1. Resolve and validate `term.framing.initiator` (static fast path or runtime XPath
    ///    expression), rejecting empty-capable initiators when `parent_initiated_content` is
    ///    active, enforcing mandatory text alignment, matching the initiator, and resolving
    ///    enclosing `initiatedContent` PoU frames via `on_initiator_matched`.
    /// 2. Resolve `term.framing.terminator` and push it onto `in_scope_terminators` and
    ///    `in_scope_delimiters` so child components inside `target_id` respect the group
    ///    reference's enclosing delimiter boundary.
    /// 3. Parse `target_id` via `parse_term_with_initiated_parent`, passing `false` for
    ///    `child_initiated_content` if this `GroupRef` already matched its own initiator.
    /// 4. Pop the pushed terminator/delimiter entries unconditionally and, if parsing `target_id`
    ///    succeeded and document-final-terminator omission does not apply, align and match the
    ///    group reference's own terminator, followed by `apply_term_trailing_skip`.
    /// 5. Evaluate `dfdl:discriminator` and `dfdl:assert` statements attached to `term.id`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic IR node representing the `<xs:group ref="..."/>` reference itself
    ///   (carrying reference-level framing, alignment, and statement metadata).
    /// * `target_id` - `NodeId` of the referenced global `Sequence` or `Choice` definition.
    /// * `builder` - Active `InfosetBuilder` receiving elements produced inside `target_id` and
    ///   providing infoset context for dynamic delimiter/statement XPath expressions.
    /// * `parent_initiated_content` - `true` when the immediately enclosing `Choice` or array
    ///   occurrence expects an initiator on this branch/occurrence under
    ///   `dfdl:initiatedContent="yes"`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the group reference framing, target model group, trailing skip, and
    /// attached statements all succeed.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` - If `parent_initiated_content` is `true` and the
    ///   initiator is empty or contains `%ES;`, or if alignment / bit-order preconditions fail.
    /// * `DFDLErrorKind::Parse` - If initiator matching, target group parsing, terminator
    ///   matching, or an assert/discriminator fails.
    /// * Propagates any fatal error raised while evaluating a discriminator after a non-fatal
    ///   group parse failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109) (Resolving Points of Uncertainty)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statements)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`dfdl:documentFinalTerminatorCanBeMissing`)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`dfdl:initiatedContent`)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Group References)
    pub(crate) fn parse_group_ref_term(
        &mut self,
        term: &'a SemanticTerm,
        target_id: NodeId,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
        // Execute framing + target group + trailing skip inside a closure so attached statements
        // (discriminators / asserts) always see the combined framing-and-body outcome.
        let g_res: DFDLResult<()> = (|| -> DFDLResult<()> {
            // Phase 1: Resolve `dfdl:initiator` into `(Option<Cow<str>>, init_is_empty)`.
            // `init_is_empty` is `true` when the delimiter can only match empty (`%ES;` / whitespace).
            let (eval_init, init_is_empty) = match self
                .schema
                .delimiter_static(term.framing.initiator)
            {
                // Whitespace-only static delimiter acts as absent, though marked empty-only;
                // under `initiatedContent="yes"`, reject it with Runtime SDE (`AUD-M04`).
                Some(sd) if sd.is_whitespace_only => {
                    if parent_initiated_content {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Runtime Schema Definition Error: GroupRef initiator evaluated to empty under dfdl:initiatedContent='yes'",
                        ));
                    }
                    (None, true)
                }
                Some(sd) => {
                    // DFDL §14.3: Under `initiatedContent="yes"`, an initiator must not match empty.
                    if parent_initiated_content && sd.can_match_empty {
                        return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: GroupRef initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                    }
                    if sd.raw.is_empty() {
                        (None, true)
                    } else {
                        (
                            Some(alloc::borrow::Cow::Borrowed(sd.raw.as_ref())),
                            sd.is_empty,
                        )
                    }
                }
                // No initiator property configured on this GroupRef.
                None if term.framing.initiator.is_none() => (None, true),
                None => {
                    // Dynamic initiator expression: evaluate at runtime and validate `%ES;` tokens.
                    let evaluated =
                        self.evaluate_delim_sir_cow(term, "initiator", None, builder)?;
                    let is_empty_init = evaluated.is_empty()
                        || evaluated
                            .split_whitespace()
                            .any(Self::delim_token_matches_empty);
                    // Reject dynamic empty-capable initiators when parent expects initiated content.
                    if parent_initiated_content && is_empty_init {
                        return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: GroupRef initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                    }
                    if evaluated.is_empty() {
                        (None, true)
                    } else {
                        let only_empty = Self::is_empty_only_delimiter(&evaluated);
                        (Some(evaluated), only_empty)
                    }
                }
            };
            if let Some(ref init) = eval_init {
                // Checkpoint before mandatory text alignment (MTA) in case the matched alternative
                // turns out to be zero-width (0 bits consumed) and MTA must be undone.
                let pre_mta_cp = self.reader.checkpoint();
                if !init_is_empty {
                    let enc = self.eff_encoding_sir(term);
                    self.enforce_mandatory_text_alignment(&enc, term.framing.alignment_kind)?;
                }
                let post_mta_pos = self.reader.position().0;
                self.match_literal_delimiter(init)?;
                // Roll back pre-initiator MTA if matching consumed zero bits (e.g., `%ES;` branch).
                if !init_is_empty && self.reader.position().0 == post_mta_pos {
                    let _ = self.reader.rollback(pre_mta_cp);
                }
                // Resolve the enclosing Choice / Occurrence PoU if `parent_initiated_content` holds.
                self.on_initiator_matched(false, parent_initiated_content);
            }

            // Phase 2: Evaluate `dfdl:terminator` (if configured) and push onto enclosing scopes.
            let static_term = self.schema.static_delim_raw(term.framing.terminator);
            let eval_term = if !term.framing.terminator.is_none() {
                let evaluated = self
                    .evaluate_delim_sir_cow(term, "terminator", static_term, builder)?
                    .into_owned();
                if evaluated.is_empty() {
                    None
                } else {
                    Some(evaluated)
                }
            } else {
                None
            };
            if let Some(ref t) = eval_term {
                let grp_enc = self.eff_encoding_sir(term);
                // Push onto both terminator and general delimiter stacks so inner scans stop before `t`.
                self.push_in_scope_terminator_and_delimiter(
                    t.clone(),
                    term.framing.ignore_case,
                    grp_enc,
                );
            }
            // Phase 3: If this GroupRef already matched its own initiator, `target_id` does not
            // inherit `parent_initiated_content` responsibility; otherwise propagate it downward.
            let child_initiated_content = if eval_init.is_some() {
                false
            } else {
                parent_initiated_content
            };
            let mut inner_g_res =
                self.parse_term_with_initiated_parent(target_id, builder, child_initiated_content);
            // Phase 4: Always pop the pushed terminator/delimiter entries before checking our own
            // terminator so `match_own_terminator` does not treat our own entry as an outer barrier.
            if let Some(ref t) = eval_term {
                let _ = self.delim_scope.in_scope_terminators.pop();
                let _ = self.delim_scope.in_scope_delimiters.pop();
                // Match the terminator only if the body succeeded and EOF omission does not apply.
                if inner_g_res.is_ok() && !self.can_omit_document_final_terminator_sir(term) {
                    let term_res = (|| -> DFDLResult<()> {
                        let term_is_empty = Self::is_empty_only_delimiter(t);
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            let enc = self.eff_encoding_sir(term);
                            // Automatic alignment aligns to encoding unit before bit-order checks;
                            // manual alignment verifies the reader is already aligned afterward.
                            if term.framing.alignment_kind == AlignmentKind::Automatic {
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(term.framing.bit_order)?;
                            if term.framing.alignment_kind == AlignmentKind::Manual {
                                self.check_mandatory_alignment(&enc)?;
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_own_terminator(t)?;
                        // Undo MTA if the matched terminator alternative consumed zero bits.
                        if !term_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                        Ok(())
                    })();
                    if let Err(e) = term_res {
                        inner_g_res = Err(e);
                    }
                }
            }
            inner_g_res?;
            // Apply trailing alignment/skip on the GroupRef term itself after terminator handling.
            self.apply_term_trailing_skip(term)
        })();
        // Phase 5: Evaluate DFDL statements attached to the GroupRef term.
        let stmt_plan = self.schema.statement_plan(term.id);
        let has_expr_disc = stmt_plan.is_some_and(|sp| sp.has_expr_discriminator);
        let has_asserts = stmt_plan.is_some_and(|sp| sp.has_pattern_asserts || sp.has_expr_asserts);
        if g_res.is_ok() {
            // DFDL §9.5: Expression discriminators run before expression asserts.
            if has_expr_disc {
                self.evaluate_discriminator(term, None, builder)?;
            }
            if has_asserts {
                self.evaluate_asserts(term, None, builder)?;
            }
        } else if let Err(ref orig_err) = g_res {
            // On non-fatal parse failure, still evaluate an expression discriminator so PoU state
            // or fatal discriminator evaluation errors take effect while preserving `orig_err`.
            if !orig_err.is_fatal() && has_expr_disc {
                if let Err(disc_err) = self.evaluate_discriminator(term, None, builder) {
                    if disc_err.is_fatal() {
                        return Err(disc_err);
                    }
                }
            }
        }
        g_res
    }
}
