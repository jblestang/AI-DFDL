//! `xs:choice` dispatch-key selection, speculative PoU branch evaluation, and explicit length padding.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::{ParserEngine, PointOfUncertainty, PouKind};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlValue, InfosetBuilder};
use crate::kernel::parser::element;
use crate::schema::ir::{CompiledChoice, CompiledTerm, LengthKind, TermKind};

impl<'a> ParserEngine<'a> {
    /// Parses a `TermKind::Choice` term via `choiceDispatchKey` or backtracking branch exploration.
    pub(in crate::kernel::parser) fn parse_choice_term(
        &mut self,
        term: &'a CompiledTerm,
        choice: &CompiledChoice,
        builder: &mut InfosetBuilder,
        parent_initiated_content: bool,
    ) -> DFDLResult<()> {
    let choice_res: DFDLResult<()> = (|| -> DFDLResult<()> {
        let eval_init = if let Some(ref init_prop) = term.properties.initiator_prop {
            let evaluated = self.evaluate_delimiter_prop("initiator", init_prop, builder)?;
            let is_empty_init = evaluated.is_empty()
                || evaluated
                    .split_whitespace()
                    .any(Self::delim_token_matches_empty);
            if parent_initiated_content && is_empty_init {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Runtime Schema Definition Error: Choice initiator evaluated to empty under dfdl:initiatedContent='yes'",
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
                "Schema Definition Error: Choice under dfdl:initiatedContent='yes' must define dfdl:initiator",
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
    let pushed_choice_term = eval_term.is_some()
        && term.properties.choice_length_kind != LengthKind::Explicit;
    if pushed_choice_term {
        if let Some(ref t) = eval_term {
            let seq_enc = self.eff_encoding(&term.properties);
            self.push_in_scope_terminator(t.clone(), term.properties.ignore_case, seq_enc.clone());
            self.push_in_scope_delimiter(t.clone(), term.properties.ignore_case, seq_enc);
        }
    }

    let mut inner_choice_res = (|| -> DFDLResult<()> {
        // DFDL §15.1.2: dfdl:choiceLength is always specified in bytes,
        // regardless of any in-scope dfdl:lengthUnits.
        let explicit_choice_bits = if term.properties.choice_length_kind == LengthKind::Explicit {
            let len_bytes = term.properties.choice_length.ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: choiceLength must be specified when choiceLengthKind is 'explicit'",
                )
            })?;
            Some(len_bytes.saturating_mul(8))
        } else {
            None
        };

        if term.properties.choice_dispatch_key_ast.is_some()
            || term.properties.choice_dispatch_key.is_some()
        {
            let dynamic_ast;
            let ast = match term.properties.choice_dispatch_key_ast.as_ref() {
                Some(a) => a,
                None => {
                    let raw_key = term
                        .properties
                        .choice_dispatch_key
                        .as_deref()
                        .unwrap_or("");
                    let inner = match crate::expr::PropertySyntax::parse(raw_key.trim()) {
                        crate::expr::PropertySyntax::Expression(body) => body,
                        crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(crate::expr::PropertySyntax::unterminated_error(u));
                        }
                        crate::expr::PropertySyntax::Literal(_) => {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                                    raw_key
                                ),
                            ));
                        }
                    };
                    dynamic_ast = crate::expr::parse_expr(inner)?;
                    &dynamic_ast
                }
            };
            let current_path = if ast.needs_infoset_doc() {
                builder.current_path()
            } else {
                crate::types::InfosetPath::root()
            };
            let val = self.with_expr_context(
                builder,
                &current_path,
                Some(&term.properties),
                None,
                |ctx| crate::expr::eval_expr(ast, ctx),
            )?;
            if !self.allow_expression_result_coercion {
                element::validate_expression_result_coercion(
                    &val,
                    &crate::infoset::DfdlSimpleType::String,
                )?;
            }
            let key_str = match val {
                DfdlValue::String(s) => s,
                DfdlValue::Int(n) => alloc::format!("{}", n),
                DfdlValue::Long(n) => alloc::format!("{}", n),
                DfdlValue::Short(n) => alloc::format!("{}", n),
                DfdlValue::Byte(n) => alloc::format!("{}", n),
                DfdlValue::UnsignedInt(n) => alloc::format!("{}", n),
                DfdlValue::UnsignedLong(n) => alloc::format!("{}", n),
                DfdlValue::UnsignedShort(n) => alloc::format!("{}", n),
                DfdlValue::UnsignedByte(n) => alloc::format!("{}", n),
                _ => alloc::format!("{}", val),
            };
            if key_str.is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Runtime Schema Definition Error: Non-empty string required for choiceDispatchKey",
                ));
            }

            let mut matched_branch_id = None;
            let key_int_opt = key_str.parse::<i128>().ok();

            for &b_id in &choice.branches {
                if let Some(branch_term) = self.schema.get_term(b_id) {
                    if let Some(ref bk) = branch_term.properties.choice_branch_key {
                        if bk.split_whitespace().any(|k| {
                            crate::expr::properties::decode_dfdl_character_entities(k) == key_str
                        }) {
                            matched_branch_id = Some(b_id);
                            break;
                        }
                    }
                    if let Some(ref br) =
                        branch_term.properties.choice_branch_key_ranges
                    {
                        if let Some(key_num) = key_int_opt {
                            let tokens: Vec<&str> = br.split_whitespace().collect();
                            for chunk in tokens.chunks(2) {
                                if let (Some(c0), Some(c1)) =
                                    (chunk.first(), chunk.get(1))
                                {
                                    if let (Ok(r_min), Ok(r_max)) =
                                        (c0.parse::<i128>(), c1.parse::<i128>())
                                    {
                                        if key_num >= r_min && key_num <= r_max {
                                            matched_branch_id = Some(b_id);
                                            break;
                                        }
                                    }
                                }
                            }
                            if matched_branch_id.is_some() {
                                break;
                            }
                        }
                    }
                }
            }

            let branch_id = match matched_branch_id {
                Some(id) => id,
                None => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Choice dispatch key ({}) failed to match any of the branch keys",
                            key_str
                        ),
                    ));
                }
            };

            let branch_start_pos = self.reader.position().0;
            let prev_bit_limit = self.reader.bit_limit();
            let saved_bounded_delims = if let Some(choice_bits) = explicit_choice_bits {
                let limit = branch_start_pos.saturating_add(choice_bits);
                let bounded = Some(prev_bit_limit.map_or(limit, |l| l.min(limit)));
                self.reader.set_bit_limit(bounded);
                let prev_outer = self.outer_bounded_terminators;
                let prev_following = self.has_following_enclosing_sibling;
                self.has_following_enclosing_sibling = false;
                let d = core::mem::take(&mut self.in_scope_delimiters);
                let t = core::mem::take(&mut self.in_scope_terminators);
                if !t.is_empty() || eval_term.is_some() {
                    self.outer_bounded_terminators =
                        self.outer_bounded_terminators.saturating_add(1);
                }
                Some((d, t, prev_outer, prev_following))
            } else {
                None
            };
            let dispatch_res = self.parse_term(branch_id, builder);
            if let Some((d, t, prev_outer, prev_following)) = saved_bounded_delims {
                self.in_scope_delimiters = d;
                self.in_scope_terminators = t;
                self.outer_bounded_terminators = prev_outer;
                self.has_following_enclosing_sibling = prev_following;
            }
            self.reader.set_bit_limit(prev_bit_limit);
            match dispatch_res {
                Ok(()) => {
                    if let Some(choice_bits) = explicit_choice_bits {
                        let consumed = self.reader.position().0.saturating_sub(branch_start_pos);
                        if consumed > choice_bits {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Branch consumed data exceeding explicit choiceLength",
                            ));
                        }
                        if consumed < choice_bits {
                            self.ensure_bit_order(term.properties.bit_order)?;
                            let pad_bits = choice_bits.saturating_sub(consumed);
                            self.reader.skip_bits(pad_bits)?;
                        }
                    }
                    return Ok(());
                }
                Err(e) => {
                    if e.is_fatal() {
                        return Err(e);
                    }
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Choice dispatch branch failed: {}",
                            e
                        ),
                    ));
                }
            }
        }

        let mut choice_succeeded = false;
        let mut branch_errors: Vec<String> = Vec::new();
        let push_branch_err = |errors: &mut Vec<String>, msg: String| {
            if errors.len() < 16 {
                errors.push(msg);
            }
        };
        let choice_initiated_content = term.properties.initiated_content;
        self.pou_stack.push(PointOfUncertainty {
            kind: PouKind::Choice {
                initiated_content: choice_initiated_content,
            },
            is_discriminated: false,
        });
        let top_pou_idx = self.pou_stack.len().saturating_sub(1);

        for &branch_id in &choice.branches {
            let reader_cp = self.reader.checkpoint();
            let builder_cp = builder.checkpoint();
            let vmap_cp = self.checkpoint_variable_map();
            let val_err_cp = self.validation_errors.len();
            let warn_cp = self.warnings.len();
            let delims_cp = self.in_scope_delimiters.len();
            let terms_cp = self.in_scope_terminators.len();
            let enc_cp = self.enclosing_complex_elements.len();

            let branch_term = match self.schema.get_term(branch_id) {
                Some(t) => t,
                None => continue,
            };
            if term.properties.initiated_content
                && matches!(branch_term.kind, TermKind::Element(_))
                && branch_term.properties.input_value_calc_prop.is_some()
            {
                self.pou_stack.pop();
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Choice branch with dfdl:inputValueCalc cannot be used inside dfdl:initiatedContent='yes'",
                ));
            }

            let prev_bit_limit = self.reader.bit_limit();
            let saved_bounded_delims = if let Some(choice_bits) = explicit_choice_bits {
                let limit = reader_cp.bit_position.0.saturating_add(choice_bits);
                let bounded = Some(prev_bit_limit.map_or(limit, |l| l.min(limit)));
                self.reader.set_bit_limit(bounded);
                let prev_outer = self.outer_bounded_terminators;
                let prev_following = self.has_following_enclosing_sibling;
                self.has_following_enclosing_sibling = false;
                let d = core::mem::take(&mut self.in_scope_delimiters);
                let t = core::mem::take(&mut self.in_scope_terminators);
                if !t.is_empty() || eval_term.is_some() {
                    self.outer_bounded_terminators =
                        self.outer_bounded_terminators.saturating_add(1);
                }
                Some((d, t, prev_outer, prev_following))
            } else {
                None
            };
            let branch_res = self.parse_term_with_initiated_parent(
                branch_id,
                builder,
                choice_initiated_content,
            );
            if let Some((d, t, prev_outer, prev_following)) = saved_bounded_delims {
                self.in_scope_delimiters = d;
                self.in_scope_terminators = t;
                self.outer_bounded_terminators = prev_outer;
                self.has_following_enclosing_sibling = prev_following;
            }
            self.reader.set_bit_limit(prev_bit_limit);
            match branch_res {
                Ok(()) => {
                    if let Some(choice_bits) = explicit_choice_bits {
                        let start_pos = reader_cp.bit_position.0;
                        let consumed = self.reader.position().0.saturating_sub(start_pos);
                        if consumed > choice_bits {
                            if self.pou_stack.get(top_pou_idx).map(|p| p.is_discriminated).unwrap_or(false) {
                                self.pou_stack.pop();
                                self.reader.rollback(reader_cp)?;
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                                self.warnings.truncate(warn_cp);
                                self.in_scope_delimiters.truncate(delims_cp);
                                self.in_scope_terminators.truncate(terms_cp);
                                self.enclosing_complex_elements.truncate(enc_cp);
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: All Choice Alternatives Failed: Branch consumed data exceeding explicit choiceLength",
                                ));
                            }
                            self.reader.rollback(reader_cp)?;
                            builder.rollback(builder_cp);
                            self.rollback_variable_map(vmap_cp);
                            self.validation_errors.truncate(val_err_cp);
                            self.warnings.truncate(warn_cp);
                            self.in_scope_delimiters.truncate(delims_cp);
                            self.in_scope_terminators.truncate(terms_cp);
                            self.enclosing_complex_elements.truncate(enc_cp);
                            push_branch_err(
                                &mut branch_errors,
                                String::from("Parse Error: Branch consumed data exceeding explicit choiceLength"),
                            );
                            continue;
                        }
                        if consumed < choice_bits {
                            if let Err(e) = self.ensure_bit_order(term.properties.bit_order) {
                                self.pou_stack.pop();
                                return Err(e);
                            }
                            let pad_bits = choice_bits.saturating_sub(consumed);
                            // DFDL §15.1.2: ChoiceUnused region must exist in the input stream.
                            // If skipping padding bits fails (e.g. truncated input), propagate error
                            // with proper discriminator and backtracking semantics.
                            if let Err(e) = self.reader.skip_bits(pad_bits) {
                                if self.pou_stack.get(top_pou_idx).map(|p| p.is_discriminated).unwrap_or(false) {
                                    self.pou_stack.pop();
                                    self.reader.rollback(reader_cp)?;
                                    builder.rollback(builder_cp);
                                    self.rollback_variable_map(vmap_cp);
                                    self.validation_errors.truncate(val_err_cp);
                                    self.warnings.truncate(warn_cp);
                                    self.in_scope_delimiters.truncate(delims_cp);
                                    self.in_scope_terminators.truncate(terms_cp);
                                    self.enclosing_complex_elements.truncate(enc_cp);
                                    let msg = alloc::format!(
                                        "Parse Error: All Choice Alternatives Failed: {}",
                                        e
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                }
                                push_branch_err(
                                    &mut branch_errors,
                                    alloc::format!("Alternative failed. Reason(s): List({})", e.message.as_str()),
                                );
                                self.reader.rollback(reader_cp)?;
                                builder.rollback(builder_cp);
                                self.rollback_variable_map(vmap_cp);
                                self.validation_errors.truncate(val_err_cp);
                                self.warnings.truncate(warn_cp);
                                self.in_scope_delimiters.truncate(delims_cp);
                                self.in_scope_terminators.truncate(terms_cp);
                                self.enclosing_complex_elements.truncate(enc_cp);
                                continue;
                            }
                        }
                    }
                    choice_succeeded = true;
                    break;
                }
                Err(e) => {
                    if e.is_fatal() {
                        self.pou_stack.pop();
                        return Err(e);
                    }
                    if self.pou_stack.get(top_pou_idx).map(|p| p.is_discriminated).unwrap_or(false) {
                        self.pou_stack.pop();
                        self.reader.rollback(reader_cp)?;
                        builder.rollback(builder_cp);
                        self.rollback_variable_map(vmap_cp);
                        self.validation_errors.truncate(val_err_cp);
                        self.warnings.truncate(warn_cp);
                        self.in_scope_delimiters.truncate(delims_cp);
                        self.in_scope_terminators.truncate(terms_cp);
                        self.enclosing_complex_elements.truncate(enc_cp);
                        let msg = alloc::format!(
                            "Parse Error: All Choice Alternatives Failed: {}",
                            e
                        );
                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                    }
                    push_branch_err(
                        &mut branch_errors,
                        alloc::format!("Alternative failed. Reason(s): List({})", e.message.as_str()),
                    );
                    self.reader.rollback(reader_cp)?;
                    builder.rollback(builder_cp);
                    self.rollback_variable_map(vmap_cp);
                    self.validation_errors.truncate(val_err_cp);
                    self.warnings.truncate(warn_cp);
                    self.in_scope_delimiters.truncate(delims_cp);
                    self.in_scope_terminators.truncate(terms_cp);
                    self.enclosing_complex_elements.truncate(enc_cp);
                }
            }
        }

        self.pou_stack.pop();

        if !choice_succeeded {
            let err_detail = if !branch_errors.is_empty() {
                alloc::format!(
                    "Parse Error: All Choice Alternatives Failed (All choice branches failed to parse or satisfy discriminators; All choice alternatives failed). Branch failures: {}",
                    branch_errors.join("; ")
                )
            } else {
                alloc::string::String::from(
                    "Parse Error: All Choice Alternatives Failed (All choice branches failed to parse or satisfy discriminators; All choice alternatives failed)",
                )
            };
            return Err(DFDLError::new(DFDLErrorKind::Parse, &err_detail));
        }

        Ok(())
    })();

    if let Some(ref t) = eval_term {
        if pushed_choice_term {
            let _ = self.in_scope_terminators.pop();
            let _ = self.in_scope_delimiters.pop();
        }
        if inner_choice_res.is_ok()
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
                inner_choice_res = Err(e);
            }
        }
    }
        inner_choice_res?;
        self.apply_term_trailing_skip(term)
    })();
    if choice_res.is_ok() {
        // DFDL §9.5.1: Evaluate expression discriminator and asserts after terminator.
        if term.properties.discriminator.is_some()
            && term.properties.discriminator_test_kind
                != crate::schema::ir::TestKind::Pattern
        {
            self.evaluate_discriminator(term, None, builder)?;
        }
        if !term.properties.asserts.is_empty() {
            self.evaluate_asserts(term, None, builder)?;
        }
    } else if let Err(ref orig_err) = choice_res {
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

    choice_res
    }
}
