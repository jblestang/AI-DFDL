//! DFDL §17 Calculated Value Properties & §7 Statements (Assertions, Discriminators, Variables).
//!
//! # Architecture Role
//!
//! Implements the two-phase resolution and compilation pipeline for DFDL expression-bearing
//! statements and calculated-value properties inside `PropertyStore::to_resolved_properties_with_limits`:
//!
//! 1. **Pre-namespace statement resolution (`resolve_asserts_and_discriminator_meta`)**:
//!    Runs during Phase 1 alongside independent category resolvers. Extracts discriminator
//!    metadata and `dfdl:assert` statements, compiles expression ASTs and DFDL regex patterns
//!    for attribute-form assertions, validates annotation-form regexes, and enforces DFDL's
//!    cardinality and mutual-exclusion constraints.
//! 2. **Namespace validation & expression compilation (`compile_calc_and_statements`)**:
//!    Runs in Phase 2 once `extensions::resolve_extensions` has assembled `effective_ns`
//!    (`in_scope_namespaces`). Validates QName prefixes across local statements, calculated
//!    values, expression-capable `PropertyStore` bindings, and deferred `ExternalExprRefs`
//!    (`length`, `occursCount`, `byteOrder`, `choiceDispatchKey`), then compiles all
//!    remaining ASTs and regexes into `CalcAndStatementProps`.
//!
//! # Key Invariants
//!
//! - `dfdl:inputValueCalc` and `dfdl:outputValueCalc` are mutually exclusive on an element and
//!   must be written as braced `{ ... }` DFDL expressions (bare literals are rejected).
//! - At most one `dfdl:discriminator` is allowed per annotation point, and a component cannot
//!   simultaneously declare both a `dfdl:discriminator` and any `dfdl:assert`.
//! - Namespace validation respects per-binding lexical namespace environments via
//!   `store.binding_namespaces(...)`, falling back to `effective_ns` when inherited.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (Regular Expressions)
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`)
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL Variables)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceDispatchKey`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Value Properties)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ir::{CompiledAssert, DfdlProp, FailureType, TestKind};
use dfdl_core::util::try_push;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use super::super::entities::is_valid_dfdl_regex;
use super::super::store::PropertyStore;

/// Intermediate resolved and compiled properties for DFDL §17 calculated values and §7 statements.
///
/// Returned by `compile_calc_and_statements` and unpacked into `ResolvedProperties` by
/// `PropertyStore::to_resolved_properties_with_limits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variables)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
pub(super) struct CalcAndStatementProps {
    /// Compiled `dfdl:inputValueCalc` expression property, mutually exclusive with `output_value_calc_prop`.
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    /// Compiled `dfdl:outputValueCalc` expression property, mutually exclusive with `input_value_calc_prop`.
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    /// All `dfdl:assert` descriptors attached to this component, with `test_ast` or regex validated/compiled.
    pub asserts: Vec<CompiledAssert>,
    /// Raw `dfdl:discriminator` test expression or pattern string, if present on the component.
    pub discriminator: Option<String>,
    /// Compiled XPath AST for `discriminator` when `discriminator_test_kind` is `TestKind::Expression` and non-empty.
    pub discriminator_ast: Option<dfdl_core::expr::ast::ExprAst>,
    /// Compiled DFDL regex for `discriminator` when `discriminator_test_kind` is `TestKind::Pattern`.
    pub discriminator_regex: Option<dfdl_core::pattern::DfdlRegex>,
    /// Evaluation mode (`TestKind::Expression` or `TestKind::Pattern`) for `discriminator`.
    pub discriminator_test_kind: TestKind,
    /// Optional diagnostic message template evaluated if the discriminator evaluates to false.
    pub discriminator_message: Option<String>,
    /// Compiled `dfdl:setVariable` statements as `(variable_qname, optional_expr_ast, raw_value_or_expr)`.
    ///
    /// When the `value` attribute is a literal rather than `{ ... }`, the AST slot is `None`
    /// and the raw literal text is preserved in the third tuple element.
    pub set_variables_compiled: Vec<(dfdl_types::QName, Option<dfdl_core::expr::ExprAst>, String)>,
    /// Compiled `dfdl:newVariableInstance` declarations as `(variable_qname, optional_default_ast, optional_raw_default)`.
    ///
    /// Both the AST and raw string slots are `None` when no `defaultValue` is specified;
    /// a literal `defaultValue` produces `None` for the AST and `Some(raw)` for the string.
    pub new_variable_instances_compiled: Vec<(
        dfdl_types::QName,
        Option<dfdl_core::expr::ExprAst>,
        Option<String>,
    )>,
}

/// Parses and compiles a `dfdl:inputValueCalc` or `dfdl:outputValueCalc` property string.
///
/// Both §17 calculated-value properties strictly require a DFDL expression enclosed in
/// `{ ... }`; bare literal values and unterminated expressions are rejected with a
/// `SchemaDefinition` error. Absent (`None`) or empty (`Some("")`) inputs yield `Ok(None)`.
///
/// # Arguments
///
/// * `raw_opt` - Optional raw property attribute value from `PropertyStore`.
///
/// # Returns
///
/// `Ok(Some(DfdlProp<String>))` wrapping the original braced string and its compiled AST,
/// or `Ok(None)` when the property is unset or empty.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `raw_opt` is a literal without `{ ... }`,
/// has an unterminated `{`, or contains invalid XPath expression syntax.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL Expressions)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
fn compile_calc_prop(raw_opt: Option<&str>) -> DFDLResult<Option<DfdlProp<String>>> {
    // Treat missing property as unset.
    let Some(s) = raw_opt else {
        return Ok(None);
    };
    // Treat empty attribute string as unset rather than an invalid literal.
    if s.is_empty() {
        return Ok(None);
    }
    // Extract the inner XPath body; calculated properties forbid non-expression literals.
    let inner = match dfdl_core::expr::PropertySyntax::parse(s) {
        // Valid `{ expr }` wrapper: pass inner expression text to `parse_expr`.
        dfdl_core::expr::PropertySyntax::Expression(body) => body,
        // Unclosed `{`: emit standard unterminated-expression Schema Definition Error.
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                unterminated,
            ));
        }
        // Plain literal without `{ ... }`: §17 calculated properties require dynamic expressions.
        dfdl_core::expr::PropertySyntax::Literal(_) => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Value '{}' must be a DFDL expression enclosed in braces '{{...}}'",
                    s.trim()
                ),
            ));
        }
    };
    // Compile the inner expression into an AST, normalizing non-SchemaDefinition errors
    // into `SchemaDefinition` diagnostics with context on the offending expression.
    let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
        if e.kind == DFDLErrorKind::SchemaDefinition {
            // Preserve existing `SchemaDefinition` diagnostics verbatim.
            e
        } else {
            // Promote lexer/parser errors of other kinds into a `SchemaDefinition` diagnostic.
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}",
                    inner, e
                ),
            )
        }
    })?;
    // Preserve the full `{ ... }` text alongside the compiled AST in `DfdlProp`.
    Ok(Some(DfdlProp::expression(s, ast)))
}

/// Pre-resolved metadata for `dfdl:assert` and `dfdl:discriminator` passed into Phase 2 statement compilation.
///
/// Produced by `resolve_asserts_and_discriminator_meta` before in-scope XML namespaces
/// are collected, then consumed by `compile_calc_and_statements` once `effective_ns` is ready.
pub(super) struct AssertsAndDiscriminatorMeta {
    /// Cloned and validated list of `CompiledAssert` items (with `test_ast` populated for expressions).
    pub asserts: Vec<CompiledAssert>,
    /// Optional raw `dfdl:discriminator` test expression or pattern string from `PropertyStore`.
    pub discriminator: Option<String>,
    /// Evaluation mechanism (`TestKind::Expression` or `TestKind::Pattern`) from `discriminatorTestKind`.
    pub discriminator_test_kind: TestKind,
    /// Optional diagnostic message from `discriminatorMessage` on the annotation point.
    pub discriminator_message: Option<String>,
}

/// Borrowed expression strings resolved in sibling category modules awaiting namespace validation.
///
/// Categories resolved in Phase 1 (`length`, `groups`, `framing`) defer QName prefix validation
/// (and, for `choiceDispatchKey`, AST compilation) to `compile_calc_and_statements` so every
/// expression is checked uniformly against `effective_ns` and per-binding namespaces.
pub(super) struct ExternalExprRefs<'a> {
    /// Raw `{ ... }` expression from `dfdl:length` (when `lengthKind="explicit"` uses an expression).
    pub length_expr: Option<&'a str>,
    /// Raw `{ ... }` expression from `dfdl:occursCount` on dynamic arrays.
    pub occurs_count_expr: Option<&'a str>,
    /// Raw `{ ... }` expression from `dfdl:byteOrder` when byte order is computed dynamically.
    pub byte_order_expr: Option<&'a str>,
    /// Raw `{ ... }` expression from `dfdl:choiceDispatchKey`, also compiled into an `ExprAst` in Phase 2.
    pub choice_dispatch_key: Option<&'a str>,
}

/// Parses and validates `dfdl:assert` and `dfdl:discriminator` declarations prior to namespace validation.
///
/// Inspects both pre-lowered `store.asserts` (from `<dfdl:assert>` statement elements) and
/// property-form `"assert"` / `"discriminator"` keys in `store`. Enforces DFDL §7.5–§7.6
/// structural constraints (at most one discriminator per annotation point; discriminators and
/// assertions cannot be combined on the same component), compiles any missing expression ASTs,
/// and validates pattern syntax.
///
/// # Arguments
///
/// * `store` - Raw `PropertyStore` for the schema component being resolved.
///
/// # Returns
///
/// `Ok(AssertsAndDiscriminatorMeta)` holding validated assertions and discriminator metadata.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - `discriminatorTestKind` or `testKind` is not `"expression"` or `"pattern"`,
/// - an expression assertion fails to parse,
/// - a pattern assertion has invalid DFDL regex syntax,
/// - `store.discriminator_count > 1`, or
/// - both a discriminator and one or more assertions are present on the component.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (Regular Expressions)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (DFDL Regular Expressions)
pub(super) fn resolve_asserts_and_discriminator_meta(
    store: &PropertyStore,
) -> DFDLResult<AssertsAndDiscriminatorMeta> {
    // Extract raw discriminator test string and its testKind (defaulting to `Expression`).
    let discriminator = store.get_property("discriminator").map(String::from);
    let discriminator_test_kind = match store.get_property("discriminatorTestKind") {
        // Explicit pattern matching mode (DFDL regex evaluated against input stream).
        Some("pattern") => TestKind::Pattern,
        // Default DFDL testKind is `"expression"` (boolean XPath expression).
        Some("expression") | None => TestKind::Expression,
        // Reject any unrecognized `testKind` enumeration value.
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

    // Start from element-form assertions already attached to `store.asserts`, then append any
    // property-form `assert` binding if present.
    let mut asserts = store.asserts.clone();
    if let Some(test_expr) = store.get_property("assert") {
        // Resolve the `testKind` for the property-form assertion (default: `Expression`).
        let test_kind = match store.get_property("testKind") {
            // Pattern-based assertion matched via `DfdlRegex`.
            Some("pattern") => TestKind::Pattern,
            // Default expression-based assertion evaluated via XPath AST.
            Some("expression") | None => TestKind::Expression,
            // Reject unsupported `testKind` tokens.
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
        // Pre-compile XPath AST for expression-kind assertions.
        let test_ast = if test_kind == TestKind::Expression {
            Some(dfdl_core::expr::parse_expr(test_expr)?)
        } else {
            None
        };
        // Pre-compile DFDL regex for pattern-kind assertions, mapping syntax errors to `SchemaDefinition`.
        let compiled_regex = if test_kind == TestKind::Pattern {
            let re = dfdl_core::pattern::DfdlRegex::new(test_expr).map_err(|e| {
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
        // Append the compiled property-form assertion with default `ProcessingError` failure severity.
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

    // DFDL §7.6: at most one discriminator statement is permitted per annotation point.
    if store.discriminator_count > 1 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Only one discriminator is allowed per annotation point.",
        ));
    }

    // DFDL §7.5 / §7.6: a single schema component cannot hold both a discriminator and assertions.
    if (store.get_property("discriminator").is_some() || store.discriminator_count > 0)
        && !asserts.is_empty()
    {
        let msg = "Schema Definition Error: A component cannot have both a discriminator and an assert statement.";
        return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
    }

    // Validate/compile any assertions that originated in `store.asserts` without pre-built
    // ASTs or verified regexes.
    for assert_item in &mut asserts {
        if assert_item.test_kind == TestKind::Pattern {
            // Verify regex validity for pattern assertions (e.g., element-form `<dfdl:assert testKind="pattern">`).
            if !is_valid_dfdl_regex(&assert_item.test_expr) {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid regex pattern in dfdl:assert testPattern: '{}' (The pattern contained invalid syntax)",
                    assert_item.test_expr
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        } else if assert_item.test_kind == TestKind::Expression && assert_item.test_ast.is_none() {
            // Lazily parse expression AST if it was not already compiled during annotation lowering.
            assert_item.test_ast = Some(dfdl_core::expr::parse_expr(&assert_item.test_expr)?);
        }
    }

    Ok(AssertsAndDiscriminatorMeta {
        asserts,
        discriminator,
        discriminator_test_kind,
        discriminator_message,
    })
}

/// Validates expression QName namespaces and compiles §17 calculated values and §7 statements.
///
/// Performs two coordinated duties in Phase 2 of property resolution:
/// 1. Validates all expression QName prefixes (and `fn:trace` restrictions via
///    `validate_expression_namespaces`) across local properties, statements, expression-capable
///    `store.bindings`, and `ext_exprs`, preferring per-binding lexical namespace environments
///    over `effective_ns` when available.
/// 2. Compiles ASTs and regexes for `inputValueCalc`, `outputValueCalc`, `discriminator`,
///    `choiceDispatchKey`, `setVariable`, and `newVariableInstance`.
///
/// # Arguments
///
/// * `store` - Source `PropertyStore` holding local bindings, statements, and per-binding namespace IDs.
/// * `effective_ns` - Component-level `(prefix, uri)` namespace bindings resolved by `extensions`;
///   when empty, namespace validation is skipped.
/// * `meta` - Pre-validated assertion and discriminator metadata from `resolve_asserts_and_discriminator_meta`.
/// * `ext_exprs` - Expression strings resolved in sibling modules (`length`, `groups`, `framing`).
///
/// # Returns
///
/// A tuple `(CalcAndStatementProps, Option<ExprAst>)`, where the second element is the
/// compiled AST for `ext_exprs.choice_dispatch_key` (if present and non-empty).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` (or `ResourceLimit` from `try_push`) when:
/// - both `inputValueCalc` and `outputValueCalc` are specified on the same element,
/// - any expression references an unbound namespace prefix or disallowed function,
/// - `inputValueCalc`, `outputValueCalc`, or `choiceDispatchKey` is not a `{ ... }` expression,
/// - any XPath expression fails to parse, or
/// - a pattern `discriminator` contains invalid DFDL regex syntax.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert`)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator`)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:newVariableInstance`)
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:setVariable`)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceDispatchKey`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc` / `outputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
pub(super) fn compile_calc_and_statements(
    store: &PropertyStore,
    effective_ns: &[(String, String)],
    meta: AssertsAndDiscriminatorMeta,
    ext_exprs: ExternalExprRefs<'_>,
) -> DFDLResult<(CalcAndStatementProps, Option<dfdl_core::expr::ast::ExprAst>)> {
    // Unpack Phase 1 statement metadata.
    let AssertsAndDiscriminatorMeta {
        asserts,
        discriminator,
        discriminator_test_kind,
        discriminator_message,
    } = meta;
    // DFDL §17: an element cannot specify both input-side and output-side value calculation.
    let input_value_calc = store.get_property("inputValueCalc").map(String::from);
    let output_value_calc = store.get_property("outputValueCalc").map(String::from);
    if input_value_calc.is_some() && output_value_calc.is_some() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
        ));
    }

    // Helper choosing the binding's own lexical namespace environment (e.g. from a referenced
    // `dfdl:defineFormat`) when present, otherwise falling back to the component's `effective_ns`.
    let binding_ns_for =
        |pk_name: dfdl_core::expr::properties::keys::PropertyKeyName| -> &[(String, String)] {
            let ns = store.binding_namespaces(pk_name);
            if ns.is_empty() {
                effective_ns
            } else {
                ns
            }
        };

    // Validate QName prefixes across all expressions only when namespace context is available.
    if !effective_ns.is_empty() {
        // Calculated-value properties (§17).
        if let Some(ref expr) = input_value_calc {
            let ns = binding_ns_for(
                dfdl_core::expr::properties::keys::PropertyKey::InputValueCalc.into(),
            );
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(ref expr) = output_value_calc {
            let ns = binding_ns_for(
                dfdl_core::expr::properties::keys::PropertyKey::OutputValueCalc.into(),
            );
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        // Discriminator expression (§7.6).
        if let Some(ref expr) = discriminator {
            let ns = binding_ns_for(dfdl_core::expr::properties::keys::PropertyKeyName::from(
                "discriminator",
            ));
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        // External category expressions forwarded from `length`, `groups`, and `framing`.
        if let Some(expr) = ext_exprs.length_expr {
            let ns = binding_ns_for(dfdl_core::expr::properties::keys::PropertyKey::Length.into());
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.occurs_count_expr {
            let ns =
                binding_ns_for(dfdl_core::expr::properties::keys::PropertyKey::OccursCount.into());
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.byte_order_expr {
            let ns =
                binding_ns_for(dfdl_core::expr::properties::keys::PropertyKey::ByteOrder.into());
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        if let Some(expr) = ext_exprs.choice_dispatch_key {
            let ns = binding_ns_for(
                dfdl_core::expr::properties::keys::PropertyKey::ChoiceDispatchKey.into(),
            );
            dfdl_core::expr::validate_expression_namespaces(expr, ns)?;
        }
        // Local statement expressions (`assert`, `setVariable`, `newVariableInstance`) use `effective_ns`.
        for a in &asserts {
            dfdl_core::expr::validate_expression_namespaces(&a.test_expr, effective_ns)?;
        }
        for (_, expr) in &store.set_variables {
            dfdl_core::expr::validate_expression_namespaces(expr, effective_ns)?;
        }
        for (_, opt_expr) in &store.new_variable_instances {
            if let Some(expr) = opt_expr {
                dfdl_core::expr::validate_expression_namespaces(expr, effective_ns)?;
            }
        }
        // Sweep any remaining expression-capable property bindings in `store.bindings`
        // (e.g. delimiters, separators, text booleans, escape chars) using their own namespace scope.
        for binding in &store.bindings {
            if let dfdl_core::expr::properties::keys::PropertyKeyName::Known(pk) = binding.key {
                if pk.allows_expression() {
                    let ns = binding_ns_for(pk.into());
                    dfdl_core::expr::validate_expression_namespaces(&binding.value, ns)?;
                }
            }
        }
    }

    // Compile §17 calculated-value properties into `DfdlProp<String>`.
    let input_value_calc_prop = compile_calc_prop(input_value_calc.as_deref())?;
    let output_value_calc_prop = compile_calc_prop(output_value_calc.as_deref())?;

    // Compile discriminator XPath AST when `testKind` is `Expression` and the test body is non-empty.
    // Note: `discriminator` test expressions are parsed directly (not via `PropertySyntax::parse`),
    // matching how `dfdl:discriminator` stores its inner or braced test expression in `PropertyStore`.
    let discriminator_ast = if let Some(ref expr) = discriminator {
        if discriminator_test_kind == TestKind::Expression {
            let trimmed = expr.trim();
            if !trimmed.is_empty() {
                // Parse non-empty discriminator expression into an XPath AST.
                Some(dfdl_core::expr::parse_expr(trimmed)?)
            } else {
                // Empty discriminator expression leaves AST unset.
                None
            }
        } else {
            // Pattern-kind discriminators do not use an XPath AST.
            None
        }
    } else {
        None
    };

    // Compile discriminator DFDL regex when `testKind` is `Pattern`.
    let discriminator_regex = if let Some(ref expr) = discriminator {
        if discriminator_test_kind == TestKind::Pattern {
            // Compile regex upfront so invalid DFDL pattern syntax fails at schema compile time.
            let re = dfdl_core::pattern::DfdlRegex::new(expr).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid regex pattern in discriminator: '{}': {}",
                        expr,
                        e
                    ),
                )
            })?;
            Some(re)
        } else {
            // Expression-kind discriminators do not compile a regex.
            None
        }
    } else {
        None
    };

    // Compile `dfdl:choiceDispatchKey` (§15.1.3): non-empty values must be braced `{ ... }` expressions.
    let choice_dispatch_key_ast = if let Some(expr) = ext_exprs.choice_dispatch_key {
        let trimmed = expr.trim();
        if !trimmed.is_empty() {
            match dfdl_core::expr::PropertySyntax::parse(trimmed) {
                // Braced expression: parse inner XPath AST for dispatch key evaluation.
                dfdl_core::expr::PropertySyntax::Expression(body) => {
                    Some(dfdl_core::expr::parse_expr(body)?)
                }
                // Unterminated `{`: propagate standard syntax error.
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                // Bare literal: `dfdl:choiceDispatchKey` must be a DFDL expression per §15.1.3.
                dfdl_core::expr::PropertySyntax::Literal(_) => {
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
            // Blank `choiceDispatchKey` yields no AST.
            None
        }
    } else {
        None
    };

    // Compile `dfdl:setVariable` value expressions (§7.7.3); static literals retain `None` for AST.
    let mut set_variables_compiled: Vec<(
        dfdl_types::QName,
        Option<dfdl_core::expr::ExprAst>,
        String,
    )> = Vec::with_capacity(store.set_variables.len());
    for (q, val_expr) in &store.set_variables {
        let ast = match dfdl_core::expr::PropertySyntax::parse(val_expr) {
            dfdl_core::expr::PropertySyntax::Expression(body) => {
                Some(dfdl_core::expr::parse_expr(body)?)
            }
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                    unterminated,
                ));
            }
            // Literal value: evaluated directly as a typed constant at runtime without an AST.
            dfdl_core::expr::PropertySyntax::Literal(_) => None,
        };
        try_push(
            &mut set_variables_compiled,
            (q.clone(), ast, val_expr.clone()),
        )?;
    }

    // Compile `dfdl:newVariableInstance` optional `defaultValue` expressions (§7.7.2).
    let mut new_variable_instances_compiled: Vec<(
        dfdl_types::QName,
        Option<dfdl_core::expr::ExprAst>,
        Option<String>,
    )> = Vec::with_capacity(store.new_variable_instances.len());
    for (q, opt_expr) in &store.new_variable_instances {
        let ast = match opt_expr {
            Some(val_expr) => match dfdl_core::expr::PropertySyntax::parse(val_expr) {
                dfdl_core::expr::PropertySyntax::Expression(body) => {
                    Some(dfdl_core::expr::parse_expr(body)?)
                }
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                        unterminated,
                    ));
                }
                // Literal default value: no AST required, raw string preserved in `opt_expr`.
                dfdl_core::expr::PropertySyntax::Literal(_) => None,
            },
            // Variable instance declared without an inline `defaultValue` override.
            None => None,
        };
        try_push(
            &mut new_variable_instances_compiled,
            (q.clone(), ast, opt_expr.clone()),
        )?;
    }

    // Assemble compiled statement/calc bundle alongside the optional `choiceDispatchKey` AST.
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
