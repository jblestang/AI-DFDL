//! `xs:group` reference framing, initiator/terminator scoping, and statement evaluation.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

extern crate alloc;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::semantic::{DelimiterKind, SemanticTerm};
use crate::schema::types::{AlignmentKind, NodeId};

impl<'a> ParserEngine<'a> {
    /// Parses a `GroupRef` term referencing `target_id`.
    pub(in crate::kernel::parser) fn parse_group_ref_term(
        &mut self,
        term: &'a SemanticTerm,
        target_id: NodeId,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
    let extras = term.framing_extras(self.schema);
    let g_res: DFDLResult<()> = (|| -> DFDLResult<()> {
        let static_init = extras.and_then(|fe| fe.initiator_raw.as_deref());
        let eval_init = match (term.framing.initiator, static_init) {
            (DelimiterKind::None, _) => None,
            (DelimiterKind::Static { .. }, Some(s)) if s.trim().is_empty() => None,
            _ => {
                let evaluated = self.evaluate_delim_sir_cow(
                    term,
                    "initiator",
                    static_init,
                    builder,
                )?;
                let is_empty_init = evaluated.is_empty()
                    || evaluated
                        .split_whitespace()
                        .any(Self::delim_token_matches_empty);
                if parent_initiated_content && is_empty_init {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Runtime Schema Definition Error: GroupRef initiator evaluated to empty under dfdl:initiatedContent='yes'",
                    ));
                }
                if evaluated.is_empty() {
                    None
                } else {
                    Some(evaluated)
                }
            }
        };
        if let Some(ref init) = eval_init {
            let init_is_empty = Self::is_empty_only_delimiter(init);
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

        let static_term = extras.and_then(|fe| fe.terminator_raw.as_deref());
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
            self.push_in_scope_terminator_and_delimiter(
                t.clone(),
                term.framing.ignore_case,
                grp_enc,
            );
        }
        let child_initiated_content = if eval_init.is_some() {
            false
        } else {
            parent_initiated_content
        };
        let mut inner_g_res = self.parse_term_with_initiated_parent(
            target_id,
            builder,
            child_initiated_content,
        );
        if let Some(ref t) = eval_term {
            let _ = self.in_scope_terminators.pop();
            let _ = self.in_scope_delimiters.pop();
            if inner_g_res.is_ok() && !self.can_omit_document_final_terminator_sir(term) {
                let term_res = (|| -> DFDLResult<()> {
                    let term_is_empty = Self::is_empty_only_delimiter(t);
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
                    self.match_own_terminator(t)?;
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
        self.apply_term_trailing_skip(term)
    })();
    let stmt_plan = self.schema.statement_plan(term.id);
    let has_expr_disc = stmt_plan.is_some_and(|sp| sp.has_expr_discriminator);
    let has_asserts = stmt_plan.is_some_and(|sp| sp.has_pattern_asserts || sp.has_expr_asserts);
    if g_res.is_ok() {
        // DFDL §9.5.1: Expression discriminators run before expression asserts.
        if has_expr_disc {
            self.evaluate_discriminator(term, None, builder)?;
        }
        if has_asserts {
            self.evaluate_asserts(term, None, builder)?;
        }
    } else if let Err(ref orig_err) = g_res {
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
