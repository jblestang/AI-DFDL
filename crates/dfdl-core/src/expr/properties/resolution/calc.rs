//! DFDL §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables.
//!
//! Normative reference: [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088), [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{CompiledAssert, DfdlProp, FailureType, TestKind};
use crate::util::try_push;

use super::super::entities::is_valid_dfdl_regex;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for §17 Calculated Values & §7 Statements.
pub(super) struct CalcAndStatementProps {
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    pub asserts: Vec<CompiledAssert>,
    pub discriminator: Option<String>,
    pub discriminator_ast: Option<crate::expr::ast::ExprAst>,
    pub discriminator_regex: Option<crate::pattern::DfdlRegex>,
    pub discriminator_test_kind: TestKind,
    pub discriminator_message: Option<String>,
    pub set_variables_compiled: Vec<(crate::types::QName, Option<crate::expr::ExprAst>, String)>,
    pub new_variable_instances_compiled:
        Vec<(crate::types::QName, Option<crate::expr::ExprAst>, Option<String>)>,
}

fn compile_calc_prop(raw_opt: Option<&str>) -> DFDLResult<Option<DfdlProp<String>>> {
    let Some(s) = raw_opt else {
        return Ok(None);
    };
    if s.is_empty() {
        return Ok(None);
    }
    let inner = match crate::expr::PropertySyntax::parse(s) {
        crate::expr::PropertySyntax::Expression(body) => body,
        crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
            return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
        }
        crate::expr::PropertySyntax::Literal(_) => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Value '{}' must be a DFDL expression enclosed in braces '{{...}}'",
                    s.trim()
                ),
            ));
        }
    };
    let ast = crate::expr::parse_expr(inner).map_err(|e| {
        if e.kind == DFDLErrorKind::SchemaDefinition {
            e
        } else {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}",
                    inner, e
                ),
            )
        }
    })?;
    Ok(Some(DfdlProp::expression(s, ast)))
}

/// Pre-resolved metadata for assertions and discriminator passed into statement compilation.
pub(super) struct AssertsAndDiscriminatorMeta {
    pub asserts: Vec<CompiledAssert>,
    pub discriminator: Option<String>,
    pub discriminator_test_kind: TestKind,
    pub discriminator_message: Option<String>,
}

/// Optional expression strings resolved in other category modules that require namespace validation.
pub(super) struct ExternalExprRefs<'a> {
    pub length_expr: Option<&'a str>,
    pub occurs_count_expr: Option<&'a str>,
    pub byte_order_expr: Option<&'a str>,
    pub choice_dispatch_key: Option<&'a str>,
}

/// Parses and validates all assertions and discriminator declarations before full expression compilation.
pub(super) fn resolve_asserts_and_discriminator_meta(
    store: &PropertyStore,
) -> DFDLResult<AssertsAndDiscriminatorMeta> {
    let discriminator = store.get_property("discriminator").map(String::from);
    let discriminator_test_kind = match store.get_property("discriminatorTestKind") {
        Some("pattern") => TestKind::Pattern,
        Some("expression") | None => TestKind::Expression,
        Some(other) => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for discriminator testKind (must be 'expression' or 'pattern')",
                    other
                ),
            ));
        }
    };
    let discriminator_message = store.get_property("discriminatorMessage").map(String::from);

    let mut asserts = store.asserts.clone();
    if let Some(test_expr) = store.get_property("assert") {
        let test_kind = match store.get_property("testKind") {
            Some("pattern") => TestKind::Pattern,
            Some("expression") | None => TestKind::Expression,
            Some(other) => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid value '{}' for assert testKind (must be 'expression' or 'pattern')",
                        other
                    ),
                ));
            }
        };
        let test_ast = if test_kind == TestKind::Expression {
            Some(crate::expr::parse_expr(test_expr)?)
        } else {
            None
        };
        let compiled_regex = if test_kind == TestKind::Pattern {
            let re = crate::pattern::DfdlRegex::new(test_expr).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid regex pattern in dfdl:assert: '{}': {} (The pattern contained invalid syntax)",
                        test_expr, e
                    ),
                )
            })?;
            Some(re)
        } else {
            None
        };
        let _ = try_push(
            &mut asserts,
            CompiledAssert {
                test_kind,
                test_expr: test_expr.to_string(),
                test_ast,
                compiled_regex,
                message: None,
                failure_type: FailureType::ProcessingError,
            },
        );
    }

    if store.discriminator_count > 1 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Only one discriminator is allowed per annotation point.",
        ));
    }

    if (store.get_property("discriminator").is_some() || store.discriminator_count > 0)
        && !asserts.is_empty()
    {
        let msg = "Schema Definition Error: A component cannot have both a discriminator and an assert statement.";
        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
    }

    for assert_item in &mut asserts {
        if assert_item.test_kind == TestKind::Pattern {
            if !is_valid_dfdl_regex(&assert_item.test_expr) {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid regex pattern in dfdl:assert testPattern: '{}' (The pattern contained invalid syntax)",
                    assert_item.test_expr
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        } else if assert_item.test_kind == TestKind::Expression && assert_item.test_ast.is_none()
        {
            assert_item.test_ast = Some(crate::expr::parse_expr(&assert_item.test_expr)?);
        }
    }

    Ok(AssertsAndDiscriminatorMeta {
        asserts,
        discriminator,
        discriminator_test_kind,
        discriminator_message,
    })
}

/// Validates expression namespaces and compiles `inputValueCalc`, `outputValueCalc`,
/// `discriminator`, `choiceDispatchKey`, `setVariable`, and `newVariableInstance` ASTs/regexes.
pub(super) fn compile_calc_and_statements(
    store: &PropertyStore,
    effective_ns: &[(String, String)],
    meta: AssertsAndDiscriminatorMeta,
    ext_exprs: ExternalExprRefs<'_>,
) -> DFDLResult<(
    CalcAndStatementProps,
    Option<crate::expr::ast::ExprAst>,
)> {
    let AssertsAndDiscriminatorMeta {
        asserts,
        discriminator,
        discriminator_test_kind,
        discriminator_message,
    } = meta;
    let input_value_calc = store.get_property("inputValueCalc").map(String::from);
    let output_value_calc = store.get_property("outputValueCalc").map(String::from);
    if input_value_calc.is_some() && output_value_calc.is_some() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
        ));
    }

    let binding_ns_for = |pk_name: crate::expr::properties::keys::PropertyKeyName| -> &[(String, String)] {
        let ns = store.binding_namespaces(pk_name);
        if ns.is_empty() {
            effective_ns
        } else {
            ns
        }
    };

    if !effective_ns.is_empty() {
        if let Some(ref expr) = input_value_calc {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::InputValueCalc.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(ref expr) = output_value_calc {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::OutputValueCalc.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(ref expr) = discriminator {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKeyName::from("discriminator"));
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.length_expr {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::Length.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.occurs_count_expr {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::OccursCount.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.byte_order_expr {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::ByteOrder.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.choice_dispatch_key {
            let ns = binding_ns_for(crate::expr::properties::keys::PropertyKey::ChoiceDispatchKey.into());
            crate::expr::validate_expression_namespaces(expr, ns)?;
        }
        for a in &asserts {
            crate::expr::validate_expression_namespaces(&a.test_expr, effective_ns)?;
        }
        for (_, expr) in &store.set_variables {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        for (_, opt_expr) in &store.new_variable_instances {
            if let Some(expr) = opt_expr {
                crate::expr::validate_expression_namespaces(expr, effective_ns)?;
            }
        }
        for binding in &store.bindings {
            if let crate::expr::properties::keys::PropertyKeyName::Known(pk) = binding.key {
                if pk.allows_expression() {
                    let ns = binding_ns_for(pk.into());
                    crate::expr::validate_expression_namespaces(&binding.value, ns)?;
                }
            }
        }
    }

    let input_value_calc_prop = compile_calc_prop(input_value_calc.as_deref())?;
    let output_value_calc_prop = compile_calc_prop(output_value_calc.as_deref())?;

    let discriminator_ast = if let Some(ref expr) = discriminator {
        if discriminator_test_kind == TestKind::Expression {
            let trimmed = expr.trim();
            if !trimmed.is_empty() {
                Some(crate::expr::parse_expr(trimmed)?)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let discriminator_regex = if let Some(ref expr) = discriminator {
        if discriminator_test_kind == TestKind::Pattern {
            let re = crate::pattern::DfdlRegex::new(expr).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid regex pattern in discriminator: '{}': {}",
                        expr, e
                    ),
                )
            })?;
            Some(re)
        } else {
            None
        }
    } else {
        None
    };

    let choice_dispatch_key_ast = if let Some(expr) = ext_exprs.choice_dispatch_key {
        let trimmed = expr.trim();
        if !trimmed.is_empty() {
            match crate::expr::PropertySyntax::parse(trimmed) {
                crate::expr::PropertySyntax::Expression(body) => {
                    Some(crate::expr::parse_expr(body)?)
                }
                crate::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(u));
                }
                crate::expr::PropertySyntax::Literal(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                            expr
                        ),
                    ));
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut set_variables_compiled: Vec<(crate::types::QName, Option<crate::expr::ExprAst>, String)> =
        Vec::with_capacity(store.set_variables.len());
    for (q, val_expr) in &store.set_variables {
        let ast = match crate::expr::PropertySyntax::parse(val_expr) {
            crate::expr::PropertySyntax::Expression(body) => {
                Some(crate::expr::parse_expr(body)?)
            }
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
            }
            crate::expr::PropertySyntax::Literal(_) => None,
        };
        try_push(&mut set_variables_compiled, (q.clone(), ast, val_expr.clone()))?;
    }

    let mut new_variable_instances_compiled: Vec<(
        crate::types::QName,
        Option<crate::expr::ExprAst>,
        Option<String>,
    )> = Vec::with_capacity(store.new_variable_instances.len());
    for (q, opt_expr) in &store.new_variable_instances {
        let ast = match opt_expr {
            Some(val_expr) => match crate::expr::PropertySyntax::parse(val_expr) {
                crate::expr::PropertySyntax::Expression(body) => {
                    Some(crate::expr::parse_expr(body)?)
                }
                crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
                }
                crate::expr::PropertySyntax::Literal(_) => None,
            },
            None => None,
        };
        try_push(&mut new_variable_instances_compiled, (q.clone(), ast, opt_expr.clone()))?;
    }

    Ok((
        CalcAndStatementProps {
            input_value_calc_prop,
            output_value_calc_prop,
            asserts,
            discriminator,
            discriminator_ast,
            discriminator_regex,
            discriminator_test_kind,
            discriminator_message,
            set_variables_compiled,
            new_variable_instances_compiled,
        },
        choice_dispatch_key_ast,
    ))
}
