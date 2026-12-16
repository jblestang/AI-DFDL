//! DFDL Property Resolution and Expression Engine.
//!
//! Follows DFDL 1.0 Specification §6, §7, §8, and §18.
//! Features Pest-based expression parsing, typed AST, static type checking, bounded evaluation,
//! and inheritance-based property resolution.
//!
//! Normative reference: [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073), [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221).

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
/// Zero-copy: every variant borrows directly from the input `&str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertySyntax<'a> {
    /// Well-formed `{ expr }` DFDL expression; holds the trimmed inner expression body.
    Expression(&'a str),
    /// Literal property value; any leading `{{` escape is already collapsed to `{`
    /// as a borrowed slice without allocating.
    Literal(&'a str),
    /// Begins with an unescaped `{` without a closing `}` (DFDL §6.3.2 Schema Definition Error).
    UnterminatedExpression(&'a str),
}

impl<'a> PropertySyntax<'a> {
    /// Classifies a raw DFDL property value once without allocating (DFDL 1.0 §6.3.1, §6.3.2).
    ///
    /// Preserves raw whitespace for plain literals and preserves trailing whitespace after a
    /// leading `{{` escape (e.g. `"{{ "` -> `Literal("{ ")`).
    #[inline]
    #[must_use]
    pub fn parse(raw: &'a str) -> Self {
        let trimmed_start = raw.trim_start();
        let Some(after_open) = trimmed_start.strip_prefix('{') else {
            return Self::Literal(raw);
        };
        // Leading `{{` is an escaped literal `{` (DFDL §6.3.1).
        // `after_open` already starts with the second `{`, so unescaping is zero-copy.
        if after_open.starts_with('{') {
            return Self::Literal(after_open);
        }
        match after_open.trim_end().strip_suffix('}') {
            Some(body) => Self::Expression(body.trim()),
            None => Self::UnterminatedExpression(trimmed_start.trim_end()),
        }
    }

    /// Returns the trimmed expression body if this is a well-formed `{ ... }` expression.
    #[inline]
    #[must_use]
    pub const fn as_expression(self) -> Option<&'a str> {
        match self {
            Self::Expression(body) => Some(body),
            Self::Literal(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns the literal value (with any leading `{{` unescaped) if this is a literal.
    #[inline]
    #[must_use]
    pub const fn as_literal(self) -> Option<&'a str> {
        match self {
            Self::Literal(lit) => Some(lit),
            Self::Expression(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns `true` if this is a well-formed `{ ... }` expression.
    #[inline]
    #[must_use]
    pub const fn is_expression(self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns `true` if this is a literal value (neither expression nor unterminated).
    #[inline]
    #[must_use]
    pub const fn is_literal(self) -> bool {
        matches!(self, Self::Literal(_))
    }

    /// Returns the expression body for IR fields that accept either `{ expr }` or an already-unwrapped
    /// bare expression string.
    ///
    /// Returns `Ok(None)` when `raw` is empty or starts with an escaped `{{` literal,
    /// `Err` on an unterminated `{ ...` expression, and `Ok(Some(body))` for a well-formed
    /// `{ body }` expression or an unbraced expression string.
    #[inline]
    pub fn parse_expression_body(raw: &'a str) -> DFDLResult<Option<&'a str>> {
        match Self::parse(raw) {
            Self::Expression(body) => Ok(Some(body)),
            Self::UnterminatedExpression(u) => Err(Self::unterminated_error(u)),
            Self::Literal(lit) => {
                let trimmed = lit.trim();
                if trimmed.is_empty() || lit.starts_with('{') {
                    Ok(None)
                } else {
                    Ok(Some(trimmed))
                }
            }
        }
    }

    /// Constructs a Schema Definition Error for an unterminated `{ ...` expression.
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
#[inline]
#[must_use]
pub fn is_expression(text: &str) -> bool {
    PropertySyntax::parse(text).is_expression()
}

/// Evaluates a DFDL property string that may be either an expression or a literal string (DFDL §6.3.2, §18).
///
/// If `text` is enclosed in `{...}` (and not escaped `{{...}}`), it is parsed and evaluated
/// against the given expression context. If evaluation succeeds, the formatted string value
/// is returned; if parsing or evaluation fails, the original string is returned.
///
/// If `text` is a literal string, any leading `{{` escape is collapsed to `{` and returned.
pub fn eval_property_or_literal(text: &str, ctx: &mut ExprContext) -> alloc::string::String {
    match PropertySyntax::parse(text) {
        PropertySyntax::Expression(body) => parse_expr(body)
            .ok()
            .and_then(|ast| eval_expr(&ast, ctx).ok())
            .map(|val| alloc::format!("{val}"))
            .unwrap_or_else(|| text.into()),
        PropertySyntax::Literal(lit) => lit.into(),
        PropertySyntax::UnterminatedExpression(_) => text.into(),
    }
}

/// Validates that all prefixes used in QNames, function calls, variables, and path steps
/// within a DFDL expression are bound in the in-scope XML namespaces (DFDL §6.1, §18.4).
pub fn validate_expression_namespaces(
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
    if in_scope_namespaces.is_empty() {
        return Ok(());
    }

    let trimmed = raw_expr.trim();
    if !is_expression(trimmed) {
        return Ok(());
    }

    if let Ok(ast) = parse_expr(trimmed) {
        validate_ast_namespaces(&ast, raw_expr, in_scope_namespaces)?;
    }
    Ok(())
}

fn validate_ast_namespaces(
    ast: &ExprAst,
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
    match ast {
        ExprAst::Literal(_) => Ok(()),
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
        ExprAst::FnCall { ref name, ref args } => {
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
        ExprAst::Path(ref path) => {
            for step in path.steps() {
                if let Some(prefix) = step.prefix() {
                    let seg = step.to_segment_string();
                    check_prefix(prefix, &seg, raw_expr, in_scope_namespaces)?;
                }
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
        ExprAst::Unary { expr, .. } => {
            validate_ast_namespaces(expr, raw_expr, in_scope_namespaces)
        }
        ExprAst::Binary { left, right, .. } => {
            validate_ast_namespaces(left, raw_expr, in_scope_namespaces)?;
            validate_ast_namespaces(right, raw_expr, in_scope_namespaces)
        }
    }
}

fn check_prefix(
    prefix: &str,
    target: &str,
    raw_expr: &str,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
) -> DFDLResult<()> {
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
