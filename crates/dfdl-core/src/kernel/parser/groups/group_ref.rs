//! `xs:group` reference framing, initiator/terminator scoping, and statement evaluation.
//!
//! Normative reference: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

extern crate alloc;

use super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::{CompiledTerm, NodeId};

impl<'a> ParserEngine<'a> {
    /// Parses a `TermKind::GroupRef` term referencing `target_id`.
    pub(in crate::kernel::parser) fn parse_group_ref_term(
        &mut self,
        term: &'a CompiledTerm,
        target_id: NodeId,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
    let g_res: DFDLResult<()> = (|| -> DFDLResult<()> {
        let eval_init = if let Some(ref init_prop) = term.properties.initiator_prop {
            if init_prop.as_constant().is_some_and(|s| s.trim().is_empty()) {
                None
            } else {
                let evaluated =
                    self.evaluate_delimiter_prop("initiator", init_prop, builder)?;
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

        let eval_term = if let Some(ref term_prop) = term.properties.terminator_prop {
            let evaluated =
                self.evaluate_delimiter_prop("terminator", term_prop, builder)?;
            if evaluated.is_empty() {
                None
            } else {
                Some(evaluated)
            }
        } else {
            None
        };
        if let Some(ref t) = eval_term {
            let grp_enc = self.eff_encoding(&term.properties);
            self.push_in_scope_terminator(
                t.clone(),
                term.properties.ignore_case,
                grp_enc.clone(),
            );
            self.push_in_scope_delimiter(
                t.clone(),
                term.properties.ignore_case,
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
            if inner_g_res.is_ok()
                && !self.can_omit_document_final_terminator(&term.properties)
            {
                let term_res = (|| -> DFDLResult<()> {
                    let term_is_empty = Self::is_empty_only_delimiter(t);
                    let pre_mta_cp = self.reader.checkpoint();
                    if !term_is_empty {
                        let enc = self.eff_encoding(&term.properties);
                        if term.properties.alignment_kind
                            == crate::schema::ir::AlignmentKind::Automatic
                        {
                            self.align_mandatory_text(&enc)?;
                        }
                        self.ensure_bit_order(term.properties.bit_order)?;
                        if term.properties.alignment_kind
                            == crate::schema::ir::AlignmentKind::Manual
                        {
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
    if g_res.is_ok() {
        // DFDL §9.5.1: Expression discriminators run before expression asserts.
        if term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind
                != crate::schema::ir::TestKind::Pattern
        {
            self.evaluate_discriminator(term, None, builder)?;
        }
        if !term.properties.asserts.is_empty() {
            self.evaluate_asserts(term, None, builder)?;
        }
    } else if let Err(ref orig_err) = g_res {
        if !orig_err.is_fatal()
            && term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind
                != crate::schema::ir::TestKind::Pattern
        {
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
