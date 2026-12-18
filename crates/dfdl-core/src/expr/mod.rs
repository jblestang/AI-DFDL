//! DFDL Property Resolution and Expression Engine.
//!
//! Follows DFDL 1.0 Specification §6, §7, §8, and §18.
//! Features Pest-based expression parsing, typed AST, static type checking, bounded evaluation,
//! and inheritance-based property resolution.
//!
//! # Architecture Role
//!
//! `crate::expr` is the unified facade for all DFDL expression and property handling in `dfdl-core`:
//! - `parser`: Pest grammar parser converting `{ ... }` expressions into `ExprAst`.
//! - `ast`: Immutable typed AST (`ExprAst`, `UnaryOp`, `BinaryOp`) and static path predicates.
//! - `eval`: Bounded runtime evaluator (`eval_expr`, `eval_compiled_expr`), `ExprContext`,
//!   built-in XPath/DFDL/Daffodil function namespaces, and `UserDefinedFunction` registries.
//! - `properties`: Scoped `PropertyStore` and inheritance/merging rules across schema components.
//! - `variables`: `VariableMap` and `VariableCheckpoint` rollback state for `dfdl:newVariableInstance`
//!   and `dfdl:setVariable`.
//! - `PropertySyntax` and `validate_expression_namespaces` (defined in this module): zero-copy
//!   syntactic classification of raw XML attribute/element values and static namespace prefix checks.
//!
//! # Key Invariants
//!
//! - Under DFDL 1.0 §6.3.1 and §6.3.2, a property value beginning with a single `{` (after optional
//!   leading XML whitespace) is a DFDL expression; a leading `{{` escapes a literal `{` without
//!   introducing an expression.
//! - `PropertySyntax::parse` is strictly zero-copy and never allocates; unescaping a leading `{{`
//!   returns a slice starting at the second `{`.
//! - Static namespace validation (`validate_expression_namespaces`) verifies every explicit QName
//!   prefix on variables, function calls, and path steps against the in-scope XML namespace bindings
//!   and rejects unsupported `fn:trace` calls with a Schema Definition Error.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL Properties and Syntax)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (String Literals and `{{` Escaping)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Variables and Statements)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property Scoping and Inheritance)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path Expressions, Variables, Operators)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Base Expression Semantics)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (QNames and Namespace Prefixes)

pub mod ast;
pub mod eval;
pub mod parser;
pub mod properties;
pub mod variables;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

pub use ast::{BinaryOp, ExprAst, UnaryOp};
pub use eval::{
    eval_compiled_expr, eval_expr, get_global_function_registry, ExprContext, FnNamespace,
    FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction, MAX_EVAL_DEPTH,
};
#[cfg(any(feature = "std", test))]
pub use eval::{set_default_function_init, set_global_function_registry};
pub use parser::parse_expr;
pub use properties::{
    NsEnvId, PropertyBinding, PropertyKey, PropertyKeyName, PropertyMergePolicy, PropertyMeta,
    PropertyScope, PropertyStore,
};
pub use variables::{DfdlVariable, VariableCheckpoint, VariableMap};

/// Syntactic classification of a raw DFDL property value (DFDL 1.0 §6.3.1, §6.3.2).
///
/// Under DFDL §6.3.1 and §6.3.2, a property value that begins with a single `{` (ignoring
/// leading XML whitespace) is a DFDL expression delimited by `{ ... }`, whereas a leading
/// `{{` escapes a literal `{` character without introducing an expression.
///
/// Zero-copy: every variant borrows directly from the input `&str` without heap allocation.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Escaping leading `{` with `{{`)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Expression delimiter syntax)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertySyntax<'a> {
    /// Well-formed `{ expr }` DFDL expression; holds the trimmed inner expression body
    /// with both outer `{` / `}` braces and surrounding whitespace stripped.
    Expression(&'a str),
    /// Literal property value; any leading `{{` escape is already collapsed to `{`
    /// as a borrowed slice without allocating, while plain literals retain their exact slice.
    Literal(&'a str),
    /// Begins with an unescaped `{` without a closing `}` (DFDL §6.3.2 Schema Definition Error);
    /// holds the leading- and trailing-whitespace-trimmed slice starting at the opening `{`.
    UnterminatedExpression(&'a str),
}

impl<'a> PropertySyntax<'a> {
    /// Classifies a raw DFDL property value once without allocating (DFDL 1.0 §6.3.1, §6.3.2).
    ///
    /// Preserves raw whitespace for plain literals and preserves trailing whitespace after a
    /// leading `{{` escape (for example, `"{{ "` becomes `Literal("{ ")`).
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw property string slice from XML schema attributes or IR fields.
    ///
    /// # Returns
    ///
    /// A `PropertySyntax<'a>` classifying `raw` as `Expression`, `Literal`, or
    /// `UnterminatedExpression` with zero heap allocations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    #[must_use]
    pub fn parse(raw: &'a str) -> Self {
        // Ignore leading whitespace only when checking for an opening `{`; plain literals keep `raw` intact.
        let trimmed_start = raw.trim_start();
        let Some(after_open) = trimmed_start.strip_prefix('{') else {
            return Self::Literal(raw);
        };
        // Leading `{{` is an escaped literal `{` (DFDL §6.3.1).
        // `after_open` already starts with the second `{`, so unescaping is zero-copy.
        if after_open.starts_with('{') {
            return Self::Literal(after_open);
        }
        // Trim trailing whitespace before matching the closing `}` so `{ expr } ` is recognized.
        match after_open.trim_end().strip_suffix('}') {
            Some(body) => Self::Expression(body.trim()),
            None => Self::UnterminatedExpression(trimmed_start.trim_end()),
        }
    }

    /// Returns the trimmed expression body if this is a well-formed `{ ... }` expression.
    ///
    /// # Returns
    ///
    /// `Some(body)` for `PropertySyntax::Expression(body)`, or `None` for literals and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn as_expression(self) -> Option<&'a str> {
        match self {
            Self::Expression(body) => Some(body),
            Self::Literal(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns the literal value (with any leading `{{` unescaped) if this is a literal.
    ///
    /// # Returns
    ///
    /// `Some(lit)` for `PropertySyntax::Literal(lit)`, or `None` for expressions and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn as_literal(self) -> Option<&'a str> {
        match self {
            Self::Literal(lit) => Some(lit),
            Self::Expression(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns `true` if this is a well-formed `{ ... }` expression.
    ///
    /// # Returns
    ///
    /// `true` solely for `PropertySyntax::Expression(_)`; `false` for literals and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn is_expression(self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns `true` if this is a literal value (neither expression nor unterminated).
    ///
    /// # Returns
    ///
    /// `true` solely for `PropertySyntax::Literal(_)`.
    #[inline]
    #[must_use]
    pub const fn is_literal(self) -> bool {
        matches!(self, Self::Literal(_))
    }

    /// Returns the expression body for IR fields that accept either `{ expr }` or an already-unwrapped
    /// bare expression string.
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw IR expression string, which may be braced (`{ expr }`), bare (`expr`),
    ///   empty/whitespace, escaped (`{{...`), or unterminated (`{ expr`).
    ///
    /// # Returns
    ///
    /// `Ok(None)` when `raw` is empty or starts with an escaped `{{` literal, or
    /// `Ok(Some(body))` for a well-formed `{ body }` expression or non-empty bare expression string.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLErrorKind::SchemaDefinition)` via `Self::unterminated_error` if `raw`
    /// begins with an unescaped `{` without a matching closing `}`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    pub fn parse_expression_body(raw: &'a str) -> DFDLResult<Option<&'a str>> {
        match Self::parse(raw) {
            Self::Expression(body) => Ok(Some(body)),
            Self::UnterminatedExpression(u) => Err(Self::unterminated_error(u)),
            Self::Literal(lit) => {
                let trimmed = lit.trim();
                // Reject empty strings and unescaped-collapsed `{{` literals (which begin with `{`),
                // while treating other non-empty bare strings as already-unwrapped expressions.
                if trimmed.is_empty() || lit.starts_with('{') {
                    Ok(None)
                } else {
                    Ok(Some(trimmed))
                }
            }
        }
    }

    /// Constructs a Schema Definition Error for an unterminated `{ ...` expression.
    ///
    /// # Arguments
    ///
    /// - `raw`: Offending raw or trimmed expression slice missing its closing `}` delimiter.
    ///
    /// # Returns
    ///
    /// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition` describing the missing closing brace.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    #[must_use]
    pub fn unterminated_error(raw: &str) -> DFDLError {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: '{}' is an unterminated expression (missing closing '}}')",
                raw
            ),
        )
    }
}

/// Returns whether `text` represents a DFDL expression (DFDL 1.0 §6.3.2).
///
/// Under the DFDL specification, a property value is an expression if and only if
/// it is enclosed in curly braces `{...}` and does not begin with an escaped brace `{{`.
///
/// # Arguments
///
/// - `text`: Raw property value string to inspect.
///
/// # Returns
///
/// `true` if `PropertySyntax::parse(text)` classifies `text` as a well-formed `{ ... }`
/// expression; `false` for literals and unterminated expressions.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
#[inline]
#[must_use]
pub fn is_expression(text: &str) -> bool {
    PropertySyntax::parse(text).is_expression()
}

/// Evaluates a DFDL property string that may be either an expression or a literal string (DFDL §6.3.2, §18).
///
/// If `text` is enclosed in `{...}` (and not escaped `{{...}}`), it is parsed and evaluated
/// against the given expression context. If evaluation succeeds, the formatted string value
/// is returned; if parsing or evaluation fails, the original string is returned unchanged.
///
/// If `text` is a literal string, any leading `{{` escape is collapsed to `{` and returned.
///
/// # Arguments
///
/// - `text`: Raw DFDL property value (expression, escaped literal, or plain literal).
/// - `ctx`: Mutable `ExprContext` providing the current infoset node, variables, and function registry.
///
/// # Returns
///
/// The evaluated string representation on expression success, the unescaped literal for
/// `PropertySyntax::Literal`, or `text` verbatim on parse/eval failure or unterminated input.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
pub fn eval_property_or_literal(text: &str, ctx: &mut ExprContext) -> alloc::string::String {
    match PropertySyntax::parse(text) {
        // Best-effort evaluation: fall back to the raw string if parsing or runtime evaluation errors.
        PropertySyntax::Expression(body) => parse_expr(body)
            .ok()
            .and_then(|ast| eval_expr(&ast, ctx).ok())
            .map(|val| alloc::format!("{val}"))
            .unwrap_or_else(|| text.into()),
        // Return the unescaped literal (e.g. leading `{{` already collapsed to `{`).
        PropertySyntax::Literal(lit) => lit.into(),
        // Preserve malformed `{ ...` input as-is since this helper is non-fallible.
        PropertySyntax::UnterminatedExpression(_) => text.into(),
    }
}

/// Validates that all prefixes used in QNames, function calls, variables, and path steps
/// within a DFDL expression are bound in the in-scope XML namespaces (DFDL §6.1, §18.4).
///
/// Also rejects `fn:trace` calls statically because `fn:trace` is unsupported by the runtime.
/// Non-expression literals and expressions that fail syntactic parsing are ignored here so
/// syntax errors are reported by the dedicated expression compiler.
///
/// # Arguments
///
/// - `raw_expr`: Raw property string (typically `{ ... }`) to validate.
/// - `in_scope_namespaces`: Slice of `(prefix, namespace_uri)` bindings active at the
///   enclosing schema component. When empty, validation is skipped immediately.
///
/// # Returns
///
/// `Ok(())` when `raw_expr` is not a well-formed expression, `in_scope_namespaces` is empty,
/// or every explicit non-`xml` prefix in the parsed AST is declared.
///
/// # Errors
///
/// Returns `Err(DFDLErrorKind::SchemaDefinition)` if any QName prefix in a variable reference,
/// function call, path step, or predicate lacks a binding in `in_scope_namespaces`, or if the
/// expression invokes `fn:trace`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
pub fn validate_expression_namespaces(
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
    // Skip checks when the caller did not supply any namespace context.
    if in_scope_namespaces.is_empty() {
        return Ok(());
    }

    // Only braced DFDL expressions contain XPath QNames; literal values pass through.
    let trimmed = raw_expr.trim();
    if !is_expression(trimmed) {
        return Ok(());
    }

    // Defer malformed expression syntax errors to `parse_expr` callers; validate any parsed AST.
    if let Ok(ast) = parse_expr(trimmed) {
        validate_ast_namespaces(&ast, raw_expr, in_scope_namespaces)?;
    }
    Ok(())
}

/// Recursively walks an `ExprAst` tree to enforce in-scope namespace bindings and static
/// function restrictions (`fn:trace` rejection) across all subexpressions.
///
/// # Arguments
///
/// - `ast`: Parsed expression AST node to inspect.
/// - `raw_expr`: Original expression text included verbatim in Schema Definition Error messages.
/// - `in_scope_namespaces`: Active `(prefix, namespace_uri)` bindings at the schema component.
///
/// # Returns
///
/// `Ok(())` if `ast` and all nested subexpressions (including path step predicates) pass
/// prefix validation.
///
/// # Errors
///
/// Returns `Err(DFDLErrorKind::SchemaDefinition)` on the first undeclared prefix or `fn:trace` call.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
fn validate_ast_namespaces(
    ast: &ExprAst,
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
    match ast {
        // Scalar literals have no QName prefixes.
        ExprAst::Literal(_) => Ok(()),
        // Variable references (`$prefix:name`) must declare any explicit prefix.
        ExprAst::Variable(ref qname) => {
            if let Some(ref p) = qname.prefix {
                check_prefix(
                    p,
                    &alloc::format!("${}:{}", p, qname.local_name),
                    raw_expr,
                    in_scope_namespaces,
                )?;
            }
            Ok(())
        }
        // Function calls check for banned `fn:trace`, validate explicit prefixes, and recurse on arguments.
        ExprAst::FnCall { ref name, ref args } => {
            // `fn:trace` is explicitly unsupported even when `fn` is implicitly or explicitly bound.
            let is_fn_trace = name.local_name == "trace"
                && eval::functions::resolve_fn_uri(name, in_scope_namespaces)
                    .map(FnNamespace::from_uri)
                    == Some(FnNamespace::Fn);
            if is_fn_trace {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Unsupported function: fn:trace",
                ));
            }
            if let Some(ref p) = name.prefix {
                check_prefix(
                    p,
                    &alloc::format!("{}:{}", p, name.local_name),
                    raw_expr,
                    in_scope_namespaces,
                )?;
            }
            for arg in args {
                validate_ast_namespaces(arg, raw_expr, in_scope_namespaces)?;
            }
            Ok(())
        }
        // Path expressions validate every step's QName prefix and any attached predicate expression.
        ExprAst::Path(ref path) => {
            for step in path.steps() {
                if let Some(prefix) = step.prefix() {
                    let seg = step.to_segment_string();
                    check_prefix(prefix, &seg, raw_expr, in_scope_namespaces)?;
                }
                // Prefer the pre-compiled `predicate_ast`, falling back to parsing `predicate_expr` if needed.
                if let Some(pred_ast) = step.predicate_ast.as_deref() {
                    validate_ast_namespaces(pred_ast, raw_expr, in_scope_namespaces)?;
                } else if let Some(ref pred_expr) = step.predicate_expr {
                    if let Ok(pred_ast) = parse_expr(pred_expr) {
                        validate_ast_namespaces(&pred_ast, raw_expr, in_scope_namespaces)?;
                    }
                }
            }
            Ok(())
        }
        // Conditionals validate condition, then-branch, and else-branch in order.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            validate_ast_namespaces(cond, raw_expr, in_scope_namespaces)?;
            validate_ast_namespaces(then_expr, raw_expr, in_scope_namespaces)?;
            validate_ast_namespaces(else_expr, raw_expr, in_scope_namespaces)?;
            Ok(())
        }
        // Unary and binary operators forward validation to their operand subexpressions.
        ExprAst::Unary { expr, .. } => {
            validate_ast_namespaces(expr, raw_expr, in_scope_namespaces)
        }
        ExprAst::Binary { left, right, .. } => {
            validate_ast_namespaces(left, raw_expr, in_scope_namespaces)?;
            validate_ast_namespaces(right, raw_expr, in_scope_namespaces)
        }
    }
}

/// Checks that a single XML namespace `prefix` is bound in `in_scope_namespaces`.
///
/// Empty prefixes and the reserved `"xml"` prefix are always permitted without an explicit
/// declaration per XML Namespaces 1.0 rules.
///
/// # Arguments
///
/// - `prefix`: Namespace prefix extracted from a QName (without `:`).
/// - `target`: Formatted QName or path segment (e.g. `$ns:var` or `ns:elem`) used in error diagnostics.
/// - `raw_expr`: Enclosing raw DFDL expression string for error context.
/// - `in_scope_namespaces`: Active `(prefix, namespace_uri)` declarations in scope.
///
/// # Returns
///
/// `Ok(())` when `prefix` is empty, `"xml"`, or present in `in_scope_namespaces`.
///
/// # Errors
///
/// Returns `Err(DFDLErrorKind::SchemaDefinition)` when `prefix` is undeclared.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn check_prefix(
    prefix: &str,
    target: &str,
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
    // Empty prefixes and the built-in `xml` prefix do not require explicit `xmlns:` declarations.
    if prefix.is_empty() || prefix == "xml" {
        return Ok(());
    }
    let is_declared = in_scope_namespaces.iter().any(|(p, _)| p == prefix);
    if !is_declared {
        let msg = alloc::format!(
            "Schema Definition Error: The prefix '{}' for '{}' in expression '{}' has no corresponding namespace declaration.",
            prefix,
            target,
            raw_expr
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
