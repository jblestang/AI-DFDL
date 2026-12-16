//! `xs:choice` dispatch-key selection, speculative PoU branch evaluation, and explicit length padding.
//!
//! Normative reference: [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194), [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::{ParserEngine, PouKind};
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
            let evaluated = self.evaluate_delimiter_prop_cow("initiator", init_prop, builder)?;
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
            self.push_in_scope_terminator_and_delimiter(
                t.clone(),
                term.properties.ignore_case,
                seq_enc,
            );
        }
    }

    let mut inner_choice_res = (|| -> DFDLResult<()> {
        let framing = self.require_framing_plan(term.id)?;
        // DFDL §15.1.2: dfdl:choiceLength is always specified in bytes,
        // regardless of any in-scope dfdl:lengthUnits.
        let explicit_choice_bits = if term.properties.choice_length_kind == LengthKind::Explicit {
            let bits = framing.explicit_bits().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: choiceLength must be specified when choiceLengthKind is 'explicit'",
                )
            })?;
            Some(bits)
        } else {
            None
        };

        if term.properties.choice_dispatch_key_ast.is_some()
            || term.properties.choice_dispatch_key.is_some()
        {
            let dynamic_ast;
            let ast = match term
                .properties
                .choice_dispatch_key_ast
                .as_deref()
                .or_else(|| {
                    self.schema.term_expr_ast(
                        term.id,
                        crate::schema::semantic::ExprOrigin::ChoiceDispatchKey,
                    )
                }) {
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
                builder.try_current_path()?
            } else {
                crate::types::InfosetPath::root()
            };

            let shared_dispatch_key = if self.is_general_expr_eval_forced() {
                None
            } else {
                let cdk_ns = self.schema.term_origin_namespaces(
                    term,
                    crate::schema::semantic::ExprOrigin::ChoiceDispatchKey,
                );
                let global_reg = if self.function_registry.is_none() {
                    crate::expr::get_global_function_registry()
                } else {
                    None
                };
                let active_reg = self.function_registry.or(global_reg.as_deref());
                if let Some(path) = extract_simple_scalar_dispatch_path(
                    ast,
                    self.allow_expression_result_coercion,
                    cdk_ns,
                    active_reg,
                ) {
                    let binding = [crate::kernel::state::SlotBinding {
                        path,
                        current_path: &current_path,
                        namespaces: cdk_ns,
                        policy: self.schema.unqualified_path_step_policy(),
                    }];
                    let view = crate::kernel::state::InfosetBuilderView::with_bindings(
                        builder,
                        &binding,
                        self.current_occurs_index,
                        self.reader.position().0,
                    );
                    crate::kernel::state::read_dispatch_int_key(
                        &view,
                        crate::kernel::state::ValueSlotId(0),
                    )
                    .ok()
                    .flatten()
                    .map(|n| alloc::format!("{n}"))
                } else {
                    None
                }
            };

            let key_str = if let Some(fast_key) = shared_dispatch_key {
                fast_key
            } else {
                let force_general = self.force_general_exec || self.is_general_expr_eval_forced();
                let dispatch_entry = self.schema.term_expr_entry(
                    term.id,
                    crate::schema::semantic::ExprOrigin::ChoiceDispatchKey,
                );
                let val = self.with_expr_context(
                    builder,
                    &current_path,
                    Some(&term.properties),
                    dispatch_entry.and_then(|e| e.ns_env.as_deref()),
                    |ctx| match dispatch_entry {
                        Some(entry) => crate::expr::eval_compiled_expr(entry, ctx, force_general),
                        None => crate::expr::eval_expr(ast, ctx),
                    },
                )?;
                if !self.allow_expression_result_coercion {
                    element::validate_expression_result_coercion(
                        &val,
                        &crate::infoset::DfdlSimpleType::String,
                    )?;
                }
                match val {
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
                }
            };
            if key_str.is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Runtime Schema Definition Error: Non-empty string required for choiceDispatchKey",
                ));
            }

            let matched_branch_id = if let Some(choice_plan) = self.schema.choice_plan(term.id) {
                choice_plan.lookup_dispatch_key(&key_str)
            } else {
                None
            };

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
            let limit_bit =
                explicit_choice_bits.map(|choice_bits| branch_start_pos.saturating_add(choice_bits));
            let dispatch_res =
                self.with_bounded_scope(builder, limit_bit, eval_term.is_some(), |this, builder| {
                    this.parse_term(branch_id, builder)
                });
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
        let mut branch_errors: Vec<crate::error::ErrorMessage> = Vec::new();
        let push_branch_err = |errors: &mut Vec<crate::error::ErrorMessage>,
                               msg: crate::error::ErrorMessage| {
            if errors.len() < 16 {
                errors.push(msg);
            }
        };
        let choice_initiated_content = term.properties.initiated_content;
        let pou = self.begin_pou(PouKind::Choice {
            initiated_content: choice_initiated_content,
        });

        let loop_res: DFDLResult<()> = (|| {
            for &branch_id in &choice.branches {
                let cp = self.checkpoint_state(builder);

                let branch_term = match self.schema.get_term(branch_id) {
                    Some(t) => t,
                    None => continue,
                };
                if term.properties.initiated_content
                    && matches!(branch_term.kind, TermKind::Element(_))
                    && branch_term.properties.input_value_calc_prop.is_some()
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Choice branch with dfdl:inputValueCalc cannot be used inside dfdl:initiatedContent='yes'",
                    ));
                }

                let limit_bit = explicit_choice_bits
                    .map(|choice_bits| cp.reader_cp.bit_position.0.saturating_add(choice_bits));
                let branch_res =
                    self.with_bounded_scope(builder, limit_bit, eval_term.is_some(), |this, builder| {
                        this.parse_term_with_initiated_parent(
                            branch_id,
                            builder,
                            choice_initiated_content,
                        )
                    });
                match branch_res {
                    Ok(()) => {
                        if let Some(choice_bits) = explicit_choice_bits {
                            let start_pos = cp.reader_cp.bit_position.0;
                            let consumed = self.reader.position().0.saturating_sub(start_pos);
                            if consumed > choice_bits {
                                if self.is_pou_discriminated(pou) {
                                    self.rollback_state(builder, &cp)?;
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::Parse,
                                        "Parse Error: All Choice Alternatives Failed: Branch consumed data exceeding explicit choiceLength",
                                    ));
                                }
                                self.rollback_state(builder, &cp)?;
                                push_branch_err(
                                    &mut branch_errors,
                                    crate::error::ErrorMessage::Static(
                                        "Parse Error: Branch consumed data exceeding explicit choiceLength",
                                    ),
                                );
                                continue;
                            }
                            if consumed < choice_bits {
                                self.ensure_bit_order(term.properties.bit_order)?;
                                let pad_bits = choice_bits.saturating_sub(consumed);
                                // DFDL §15.1.2: ChoiceUnused region must exist in the input stream.
                                // If skipping padding bits fails (e.g. truncated input), propagate error
                                // with proper discriminator and backtracking semantics.
                                if let Err(e) = self.reader.skip_bits(pad_bits) {
                                    if self.is_pou_discriminated(pou) {
                                        self.rollback_state(builder, &cp)?;
                                        let msg = alloc::format!(
                                            "Parse Error: All Choice Alternatives Failed: {}",
                                            e
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                                    }
                                    push_branch_err(
                                        &mut branch_errors,
                                        crate::error::ErrorMessage::Allocated(alloc::format!(
                                            "Parse Error: All Choice Alternatives Failed: {}",
                                            e
                                        )),
                                    );
                                    self.rollback_state(builder, &cp)?;
                                    continue;
                                }
                            }
                        }
                        choice_succeeded = true;
                        break;
                    }
                    Err(e) => {
                        if e.is_fatal() {
                            return Err(e);
                        }
                        if self.is_pou_discriminated(pou) {
                            self.rollback_state(builder, &cp)?;
                            let msg = alloc::format!(
                                "Parse Error: All Choice Alternatives Failed: {}",
                                e
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
                        }
                        push_branch_err(&mut branch_errors, e.message);
                        self.rollback_state(builder, &cp)?;
                    }
                }
            }
            Ok(())
        })();

        let _ = self.end_pou(pou);
        loop_res?;

        if !choice_succeeded {
            let err_detail = if !branch_errors.is_empty() {
                let formatted: Vec<String> = branch_errors
                    .iter()
                    .map(|m| alloc::format!("Alternative failed. Reason(s): List({})", m.as_str()))
                    .collect();
                alloc::format!(
                    "Parse Error: All Choice Alternatives Failed (All choice branches failed to parse or satisfy discriminators; All choice alternatives failed). Branch failures: {}",
                    formatted.join("; ")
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

/// Extracts a predicate-free path when `choiceDispatchKey` is directly `{ path }` (with coercion)
/// or `{ xs:string(path) }` / `{ fn:string(path) }` so integer keys can read through
/// [`crate::kernel::state::SemanticValueView`] using full namespace resolution.
fn extract_simple_scalar_dispatch_path<'a>(
    ast: &'a crate::expr::ExprAst,
    allow_coercion: bool,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    active_registry: Option<&crate::expr::FunctionRegistry>,
) -> Option<&'a crate::types::InfosetPath> {
    let is_plain_path = |p: &crate::types::InfosetPath| {
        p.steps()
            .iter()
            .all(|s| s.predicate_expr.is_none() && s.index_predicate.is_none())
    };
    match ast {
        crate::expr::ExprAst::Path(p) if allow_coercion && is_plain_path(p) => Some(p),
        crate::expr::ExprAst::FnCall { name, args } if args.len() == 1 => {
            let (ns, resolved_uri) = crate::expr::eval::functions::namespace::resolve_fn_target(
                name,
                in_scope_namespaces,
                active_registry,
            );
            let is_udf_override = active_registry.is_some_and(|reg| {
                resolved_uri.is_some_and(|uri| reg.contains(uri, &name.local_name))
            });
            if !is_udf_override
                && name.local_name == "string"
                && matches!(
                    ns,
                    crate::expr::FnNamespace::Xsd | crate::expr::FnNamespace::Fn
                )
            {
                if let [crate::expr::ExprAst::Path(p)] = args.as_slice() {
                    return is_plain_path(p).then_some(p);
                }
            }
            None
        }
        _ => None,
    }
}
