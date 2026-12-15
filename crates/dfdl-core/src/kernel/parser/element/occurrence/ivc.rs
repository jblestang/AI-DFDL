//! Evaluation and coercion of `dfdl:inputValueCalc` simple elements (§17).
//!
//! Normative reference: [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125).

extern crate alloc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::InfosetEvent;
use crate::infoset::InfosetBuilder;
use crate::kernel::parser::element::coercion::{
    coerce_and_validate_ivc_value, validate_expression_result_coercion,
};
use crate::kernel::parser::{ParserEngine, ValidationMode};
use crate::schema::ir::{CompiledElement, CompiledTerm};

impl<'a> ParserEngine<'a> {
    /// Evaluates `dfdl:inputValueCalc` when configured on `term`, returning `Ok(true)` if handled.
    pub(super) fn try_parse_ivc(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        is_hidden: bool,
    ) -> DFDLResult<bool> {
            let ivc_ast_opt = if let Some(ref ivc_prop) = term.properties.input_value_calc_prop {
                if let Some(sir_ast) = self
                    .schema
                    .term_expr_ast(term.id, crate::schema::semantic::ExprOrigin::InputValueCalc)
                {
                    Some(alloc::borrow::Cow::Borrowed(sir_ast))
                } else {
                    match ivc_prop {
                        crate::schema::ir::DfdlProp::Constant(c) => {
                            let trimmed = c.trim();
                            let ast = crate::expr::parse_expr(trimmed).map_err(|e| {
                                if e.kind == DFDLErrorKind::SchemaDefinition {
                                    e
                                } else {
                                    DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!("Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}", trimmed, e),
                                    )
                                }
                            })?;
                            Some(alloc::borrow::Cow::Owned(ast))
                        }
                        crate::schema::ir::DfdlProp::Expression(expr) => {
                            Some(alloc::borrow::Cow::Borrowed(&expr.ast))
                        }
                    }
                }
            } else {
                None
            };

            if let Some(ast) = ivc_ast_opt {
                let ivc_res: DFDLResult<()> = (|| {
                    let raw_val = {
                        let current_path = if ast.needs_full_current_path() {
                            let mut path = builder.try_current_path()?;
                            path.try_push(&elem.name.local_name)?;
                            path
                        } else {
                            crate::types::InfosetPath::root()
                        };
                        self.with_expr_context(
                            builder,
                            &current_path,
                            Some(&term.properties),
                            None,
                            |ctx| crate::expr::eval_expr(&ast, ctx),
                        )
                    }
                    .map_err(|e| {
                        let err_str = alloc::format!("{}", e);
                        let with_elem = if err_str.contains(&elem.name.local_name) {
                            err_str
                        } else {
                            alloc::format!("{} on element '{}'", err_str, elem.name.local_name)
                        };
                        // Preserve Daffodil Infoset RSDE semantics (missing node / OOB index /
                        // circularity -> SchemaDefinition, required by ockImplicit24 and
                        // arrayIndexOutOfBounds_*) while keeping runtime arithmetic/cast errors
                        // as backtrackable Parse Processing Errors (§9.3.1, §23.5.3).
                        let is_infoset_rsde = e.kind == DFDLErrorKind::ExpressionError
                            && matches!(
                                e.code,
                                Some(
                                    crate::error::DFDLErrorCode::MissingNode
                                        | crate::error::DFDLErrorCode::ArrayIndexOutOfRange
                                        | crate::error::DFDLErrorCode::NodeHasNoValue
                                        | crate::error::DFDLErrorCode::NotSimpleValue
                                        | crate::error::DFDLErrorCode::CircularReference
                                )
                            );
                        if e.kind == DFDLErrorKind::SchemaDefinition || is_infoset_rsde {
                            if with_elem.starts_with("Schema Definition Error")
                                || with_elem.starts_with("Runtime Schema Definition Error")
                            {
                                DFDLError::new(DFDLErrorKind::SchemaDefinition, &with_elem)
                                    .with_element_context()
                            } else {
                                let msg = alloc::format!("Schema Definition Error: {}", with_elem);
                                DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                                    .with_element_context()
                            }
                        } else {
                            DFDLError::new(DFDLErrorKind::Parse, &with_elem)
                        }
                    })?;
                    let value = match &elem.type_ir {
                        crate::schema::ir::CompiledType::Simple(st) => {
                            if !self.allow_expression_result_coercion {
                                validate_expression_result_coercion(&raw_val, st)?;
                            }
                            coerce_and_validate_ivc_value(&raw_val, st, &term.properties)?
                        }
                        crate::schema::ir::CompiledType::Complex(_) => {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:inputValueCalc cannot be used on complex elements",
                            ));
                        }
                    };
                    if self.validation_mode != ValidationMode::Off {
                        let vplan = self.require_validation_plan(term.id)?;
                        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
                        let check_fixed = vplan.has_fixed_constraint;
                        if check_facets {
                            let dropped = term.properties.push_facet_validation_errors(
                                &value,
                                &elem.name,
                                None,
                                &mut self.validation_errors,
                            );
                            self.validation_errors_dropped =
                                self.validation_errors_dropped.saturating_add(dropped);
                        }
                        if check_fixed {
                            if let crate::schema::ir::CompiledType::Simple(st) = &elem.type_ir {
                                if !term.properties.push_fixed_value_validation_error(
                                    &value,
                                    *st,
                                    &elem.name,
                                    None,
                                    &mut self.validation_errors,
                                ) {
                                    self.validation_errors_dropped =
                                        self.validation_errors_dropped.saturating_add(1);
                                }
                            }
                        }
                    }
                    builder.push_event_with_hidden(
                        InfosetEvent::SimpleValue {
                            name: elem.name.clone(),
                            value,
                        },
                        is_hidden,
                    )?;
                    if !term.properties.set_variables_compiled.is_empty() {
                        self.execute_set_variables(term, builder, Some(&elem.name.local_name))?;
                    }
                    Ok(())
                })();
                if let Err(ref orig_err) = ivc_res {
                    if !orig_err.is_fatal()
                        && term.properties.discriminator.is_some()
                        && term.properties.discriminator_test_kind
                            != crate::schema::ir::TestKind::Pattern
                    {
                        if let Err(disc_err) =
                            self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)
                        {
                            if disc_err.is_fatal() {
                                return Err(disc_err);
                            }
                        }
                    }
                }
                ivc_res?;
                // DFDL §9.5.1: Expression discriminators must execute before expression asserts.
                if term.properties.discriminator.is_some()
                    && term.properties.discriminator_test_kind != crate::schema::ir::TestKind::Pattern
                {
                    self.evaluate_discriminator(term, Some(&elem.name.local_name), builder)?;
                }
                if !term.properties.asserts.is_empty() {
                    self.evaluate_asserts(term, Some(&elem.name.local_name), builder)?;
                }
                return Ok(true);
            }
        Ok(false)
    }
}
