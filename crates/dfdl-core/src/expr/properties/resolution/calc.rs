//! DFDL §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{CompiledAssert, DfdlProp, FailureType, TestKind};
use crate::util::try_push;

use super::super::entities::is_valid_dfdl_regex;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for §17 Calculated Values & §7 Statements.
pub(super) struct CalcAndStatementProps {
    pub input_value_calc: Option<String>,
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    pub output_value_calc: Option<String>,
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    pub asserts: Vec<CompiledAssert>,
    pub discriminator: Option<String>,
    pub discriminator_ast: Option<crate::expr::ast::ExprAst>,
    pub discriminator_regex: Option<crate::pattern::DfdlRegex>,
    pub discriminator_test_kind: TestKind,
    pub discriminator_message: Option<String>,
    pub set_variables: Vec<(crate::types::QName, String)>,
    pub set_variables_compiled: Vec<(crate::types::QName, Option<crate::expr::ExprAst>, String)>,
    pub new_variable_instances: Vec<(crate::types::QName, Option<String>)>,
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
    let trimmed = s.trim();
    let inner = if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{")
    {
        trimmed
            .get(1..trimmed.len().saturating_sub(1))
            .unwrap_or("")
            .trim()
    } else {
        trimmed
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
        _ => TestKind::Expression,
    };
    let discriminator_message = store.get_property("discriminatorMessage").map(String::from);

    let mut asserts = store.asserts.clone();
    if let Some(test_expr) = store.get_property("assert") {
        let test_kind = if store.get_property("testKind") == Some("pattern") {
            TestKind::Pattern
        } else {
            TestKind::Expression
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
                        "Schema Definition Error: Invalid regex pattern in dfdl:assert: '{}': {}",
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

    if store.get_property("discriminator").is_some() && !asserts.is_empty() {
        let msg = "Schema Definition Error: A component cannot have both a discriminator and an assert statement.";
        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
    }

    for assert_item in &mut asserts {
        if assert_item.test_kind == TestKind::Pattern {
            if !is_valid_dfdl_regex(&assert_item.test_expr) {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid regex pattern in dfdl:assert testPattern: '{}'",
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

    if !effective_ns.is_empty() {
        if let Some(ref expr) = input_value_calc {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(ref expr) = output_value_calc {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(ref expr) = discriminator {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(expr) = ext_exprs.length_expr {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(expr) = ext_exprs.occurs_count_expr {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(expr) = ext_exprs.byte_order_expr {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        if let Some(expr) = ext_exprs.choice_dispatch_key {
            crate::expr::validate_expression_namespaces(expr, effective_ns)?;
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
            let trimmed = expr.trim();
            let re = crate::pattern::DfdlRegex::new(trimmed).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid regex pattern in discriminator: '{}': {}",
                        trimmed, e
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
            Some(crate::expr::parse_expr(trimmed)?)
        } else {
            None
        }
    } else {
        None
    };

    let set_variables_compiled: Vec<(crate::types::QName, Option<crate::expr::ExprAst>, String)> =
        store
            .set_variables
            .iter()
            .map(|(q, val_expr)| {
                let trimmed = val_expr.trim();
                let ast = if trimmed.starts_with('{')
                    && trimmed.ends_with('}')
                    && !trimmed.starts_with("{{")
                {
                    let expr_body = trimmed
                        .get(1..trimmed.len().saturating_sub(1))
                        .unwrap_or("")
                        .trim();
                    crate::expr::parse_expr(expr_body).ok()
                } else {
                    None
                };
                (q.clone(), ast, val_expr.clone())
            })
            .collect();

    let new_variable_instances_compiled: Vec<(
        crate::types::QName,
        Option<crate::expr::ExprAst>,
        Option<String>,
    )> = store
        .new_variable_instances
        .iter()
        .map(|(q, opt_expr)| {
            let ast = opt_expr.as_ref().and_then(|val_expr| {
                let trimmed = val_expr.trim();
                if trimmed.starts_with('{')
                    && trimmed.ends_with('}')
                    && !trimmed.starts_with("{{")
                {
                    let expr_body = trimmed
                        .get(1..trimmed.len().saturating_sub(1))
                        .unwrap_or("")
                        .trim();
                    crate::expr::parse_expr(expr_body).ok()
                } else {
                    None
                }
            });
            (q.clone(), ast, opt_expr.clone())
        })
        .collect();

    Ok((
        CalcAndStatementProps {
            input_value_calc,
            input_value_calc_prop,
            output_value_calc,
            output_value_calc_prop,
            asserts,
            discriminator,
            discriminator_ast,
            discriminator_regex,
            discriminator_test_kind,
            discriminator_message,
            set_variables: store.set_variables.clone(),
            set_variables_compiled,
            new_variable_instances: store.new_variable_instances.clone(),
            new_variable_instances_compiled,
        },
        choice_dispatch_key_ast,
    ))
}
