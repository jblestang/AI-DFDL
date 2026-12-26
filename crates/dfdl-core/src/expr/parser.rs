//! Pest-based parser for the DFDL Expression Language.
//!
//! Conforms to DFDL 1.0 Specification §18 and the DFDL subset of XPath 2.0.
//! Implements non-panicking PEG parsing via `pest` (`expr/dfdl_expression.pest`)
//! to construct `ExprAst` expression trees and `InfosetPath` location paths
//! without panicking or unbounded allocation in `no_std` + `alloc` environments.
//!
//! # Architecture
//!
//! 1. `parse_expr` parses `{ ... }` or bare expression strings via `Rule::expression`
//!    and lowers the concrete `pest::iterators::Pair` tree into `ExprAst` via `build_expr`.
//! 2. `parse_path` and `parse_path_from_pair` parse standalone or embedded XPath
//!    location paths into `InfosetPath`, pre-compiling dynamic step predicates into
//!    `PathStep::predicate_ast` to avoid re-parsing during evaluation.
//!
//! # Key Invariants
//!
//! - **DFDL subset enforcement**: Unsupported XPath 2.0 constructs (such as `text()`,
//!   wildcard `*` steps, descendant `//` axes, `@`/`attribute::` axes, variable steps,
//!   stacked predicates `a[1][2]`, and general comparison operators `=`, `!=`, `<`, `<=`,
//!   `>`, `>=`) are rejected at parse time with `DFDLErrorKind::SchemaDefinition`.
//! - **Exact numeric literals**: Integer literals fit into `i64` (`DfdlValue::Long`),
//!   widen to `u64` (`DfdlValue::UnsignedLong`), or fall back to `DfdlValue::Decimal`
//!   strings. Decimal literals without exponents preserve exact base-10 text, while
//!   exponent literals parse as IEEE-754 `DfdlValue::Double`.
//! - **OOM-safe collection growth**: Vector appends use `try_push` so allocation
//!   failures surface as structured `DFDLError` values rather than panics.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
//! - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::str::FromStr;

use pest::Parser;

use super::path::{InfosetPath, PathAxis, PathStep, StepTarget};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use crate::util::try_push;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::types::QName;

/// Isolated Pest-generated grammar module for DFDL expressions and paths.
///
/// Wraps `DfdlPestParser` and its generated `Rule` enum in a private submodule
/// so `#![allow(missing_docs)]` remains scoped strictly to `pest_derive` macro output.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest PEG parser compiled from `crates/dfdl-core/src/expr/dfdl_expression.pest`.
    #[derive(Parser)]
    #[grammar = "expr/dfdl_expression.pest"]
    pub(super) struct DfdlPestParser;
}
use pest_grammar::{DfdlPestParser, Rule};

/// Maximum allowed UTF-8 byte length for a DFDL expression or location path input (`AUD-008`).
pub const MAX_EXPR_INPUT_BYTES: usize = 65_536;
/// Maximum allowed lexical nesting depth (parens/predicates/comments/unary/if) and AST recursion depth.
pub const MAX_EXPR_AST_DEPTH: usize = 128;

/// Zero-allocation lexical pre-validator rejecting oversized or deeply nested expressions
/// before invoking Pest's recursive-descent parser (`AUD-008`).
///
/// Tracks string literals (with XPath doubled-quote escapes `''` / `""`) so punctuation inside
/// string literals is never miscounted as nesting. Outside strings, bounds nested `(: ... :)`
/// comments, combined `(`/`)` + `[`/`]` nesting depth, consecutive unary `+`/`-` runs, and
/// `if` keyword depth against [`MAX_EXPR_AST_DEPTH`].
fn check_expr_input_limits(input: &str) -> DFDLResult<()> {
    if input.len() > MAX_EXPR_INPUT_BYTES {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: DFDL expression exceeds maximum input byte length",
        ));
    }

    let bytes = input.as_bytes();
    let mut i: usize = 0;
    let mut comment_depth: usize = 0;
    let mut delim_depth: usize = 0;
    let mut unary_run: usize = 0;
    // Track `if` counts per delimiter nesting level so sequential parenthesized
    // `(if (...) then ... else ...) + (if (...) then ... else ...)` expressions
    // release their count at `)`/`]` while nested or unparenthesized chains remain
    // bounded by `MAX_EXPR_AST_DEPTH` (`AUD-L03`).
    let mut if_counts = [0usize; MAX_EXPR_AST_DEPTH + 1];
    let mut active_if_depth: usize = 0;
    let mut active_quote: Option<u8> = None;

    while let Some(&b) = bytes.get(i) {
        // Inside an XPath string literal: skip everything until matching unescaped quote.
        if let Some(q) = active_quote {
            if b == q {
                if bytes.get(i.saturating_add(1)) == Some(&q) {
                    // XPath doubled-quote escape (`''` or `""`): consume both bytes.
                    i = i.saturating_add(2);
                    continue;
                }
                active_quote = None;
            }
            i = i.saturating_add(1);
            continue;
        }

        // Handle XPath nested comments `(: ... :)` (Pest `COMMENT` rule is recursive).
        if b == b'(' && bytes.get(i.saturating_add(1)) == Some(&b':') {
            comment_depth = comment_depth.saturating_add(1);
            if comment_depth > MAX_EXPR_AST_DEPTH {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "Implementation Limit: DFDL expression comment nesting depth exceeded",
                ));
            }
            i = i.saturating_add(2);
            continue;
        }
        if comment_depth > 0 {
            if b == b':' && bytes.get(i.saturating_add(1)) == Some(&b')') {
                comment_depth = comment_depth.saturating_sub(1);
                i = i.saturating_add(2);
                continue;
            }
            i = i.saturating_add(1);
            continue;
        }

        match b {
            b'\'' | b'"' => {
                active_quote = Some(b);
                unary_run = 0;
            }
            b'(' | b'[' => {
                delim_depth = delim_depth.saturating_add(1);
                if delim_depth > MAX_EXPR_AST_DEPTH {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: DFDL expression nesting depth exceeded",
                    ));
                }
                unary_run = 0;
            }
            b')' | b']' => {
                // Release `if` keywords scoped to this closing delimiter level before stepping out.
                if let Some(level_count) = if_counts.get_mut(delim_depth) {
                    active_if_depth = active_if_depth.saturating_sub(*level_count);
                    *level_count = 0;
                }
                delim_depth = delim_depth.saturating_sub(1);
                unary_run = 0;
            }
            b'+' | b'-' => {
                unary_run = unary_run.saturating_add(1);
                if unary_run > MAX_EXPR_AST_DEPTH {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: DFDL expression unary operator chain depth exceeded",
                    ));
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                // Whitespace does not break a unary chain like `- - - 1`.
            }
            b'i' if bytes.get(i.saturating_add(1)) == Some(&b'f') => {
                // Count standalone `if` keywords to bound nested `if ... then ... else` chains
                // even when written without parentheses around nested branches.
                let prev_ident = i
                    .checked_sub(1)
                    .and_then(|p| bytes.get(p))
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':'));
                let next_ident = bytes
                    .get(i.saturating_add(2))
                    .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':'));
                if !prev_ident && !next_ident {
                    if let Some(level_count) = if_counts.get_mut(delim_depth) {
                        *level_count = level_count.saturating_add(1);
                    }
                    active_if_depth = active_if_depth.saturating_add(1);
                    if active_if_depth > MAX_EXPR_AST_DEPTH {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: DFDL expression conditional nesting depth exceeded",
                        ));
                    }
                }
                unary_run = 0;
            }
            _ => {
                unary_run = 0;
            }
        }
        i = i.saturating_add(1);
    }

    Ok(())
}

/// Checks AST recursion depth against [`MAX_EXPR_AST_DEPTH`].
#[inline]
fn check_ast_depth(depth: usize) -> DFDLResult<()> {
    if depth > MAX_EXPR_AST_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: DFDL expression AST recursion depth exceeded",
        ));
    }
    Ok(())
}

/// Maps a Pest parsing error to `DFDLError`, elevating call-limit exhaustion to `ImplementationLimit`.
fn map_pest_error(e: pest::error::Error<Rule>, trimmed: &str, is_expr: bool) -> DFDLError {
    if is_expr && (trimmed.contains("/text()") || trimmed == "text()") {
        return DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Use of text() is unsupported",
        )
        .with_sde_kind(crate::SdeKind::UnsupportedExpression);
    }
    let msg = alloc::format!("Pest parse error: {}", e);
    if msg.contains("call limit") {
        return DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit: DFDL expression exceeded Pest call limit",
        )
        .with_limit_kind(crate::LimitKind::PestCallLimit);
    }
    DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
        .with_sde_kind(crate::SdeKind::ExpressionSyntax)
}

/// Compiles a DFDL expression string into an `ExprAst`.
///
/// Leading and trailing whitespace is trimmed before invoking `DfdlPestParser` at
/// `Rule::expression`, which accepts either a braced `{ expr }` DFDL expression or
/// a bare `expr` body anchored with `SOI`/`EOI`. Nested XPath comments `(: ... :)`
/// are skipped by the Pest grammar.
///
/// # Arguments
///
/// * `input` - Raw DFDL expression text (with or without surrounding `{` and `}`).
///
/// # Returns
///
/// The lowered `ExprAst` on success.
///
/// # Errors
///
/// - `DFDLErrorKind::ExpressionError` if `input` is empty/whitespace-only, fails PEG
///   tokenization/parsing, or yields no root expression pair.
/// - `DFDLErrorKind::SchemaDefinition` if `input` uses unsupported XPath constructs
///   such as `text()`, wildcard `*`, `//`, unsupported axes, or general comparisons.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_expr(input: &str) -> DFDLResult<ExprAst> {
    // Strip surrounding whitespace; empty expression bodies are invalid per DFDL §18.3.
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Empty DFDL expression body",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    }

    // Reject oversized or deeply nested inputs before invoking Pest (`AUD-008`).
    check_expr_input_limits(trimmed)?;
    crate::util::init_pest_call_limit();

    // Parse with Pest from SOI to EOI; surface `text()` node tests as SchemaDefinition errors
    // and call-limit hits as ImplementationLimit.
    let mut pairs = DfdlPestParser::parse(Rule::expression, trimmed)
        .map_err(|e| map_pest_error(e, trimmed, true))?;

    // Unwrap the outer `Rule::expression` wrapper to obtain its inner `Rule::expr` node.
    let inner = pairs
        .next()
        .and_then(|p| p.into_inner().next())
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::ExpressionError,
                "Failed to extract root expression AST node",
            )
            .with_sde_kind(crate::SdeKind::ExpressionSyntax)
        })?;

    // Recursively lower the Pest parse tree into `ExprAst` with explicit depth tracking.
    build_expr_at(inner, 0)
}

/// Recursively converts a Pest `Pair<Rule>` node into an `ExprAst` with an explicit recursion bound.
///
/// Dispatches across the DFDL expression precedence hierarchy:
/// `expression`/`expr` -> `if_expr` -> `logic_or` -> `logic_and` -> `comparison` ->
/// `additive` -> `multiplicative` -> `unary` -> `primary` -> leaf rules
/// (`literal`, `var_ref`, `fn_call`, `path`).
///
/// # Arguments
///
/// * `pair` - Pest parse tree node matching an expression grammar rule.
///
/// # Returns
///
/// The corresponding `ExprAst` subtree.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` when a general comparison operator (`=`, `!=`,
///   `<`, `<=`, `>`, `>=`) or an unsupported path construct is encountered.
/// - `DFDLErrorKind::ExpressionError` on empty wrapper rules, unknown comparison
///   operators, or unexpected non-expression grammar rules.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_expr_at(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    check_ast_depth(depth)?;
    let next_depth = depth.saturating_add(1);
    match pair.as_rule() {
        // Transparent wrapper rules: descend into the single child expression node.
        Rule::expression | Rule::expr => {
            let Some(inner) = pair.into_inner().next() else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::ExpressionError,
                    "Empty expression node",
                )
                .with_sde_kind(crate::SdeKind::ExpressionSyntax));
            };
            build_expr_at(inner, next_depth)
        }
        // Conditional `if (...) then ... else ...` expression.
        Rule::if_expr => build_if_expr(pair, next_depth),
        // Logical disjunction (`or`) folded left-associatively.
        Rule::logic_or => build_binary_chain(pair, next_depth, |_| Ok(BinaryOp::Or)),
        // Logical conjunction (`and`) folded left-associatively.
        Rule::logic_and => build_binary_chain(pair, next_depth, |_| Ok(BinaryOp::And)),
        // Non-associative value comparisons; DFDL §18.5 forbids XPath general comparisons.
        Rule::comparison => build_binary_chain(pair, next_depth, |op_str| {
            match op_str {
                // Reject general equality operators `=` and `!=` in favor of `eq` and `ne`.
                "=" | "!=" => Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Unsupported operation: General comparison operator '{}' is not supported in DFDL expressions; use value comparison operator ('eq' or 'ne') instead",
                        op_str
                    ),
                )),
                // Reject general ordering operators `<`, `<=`, `>`, `>=` in favor of `lt`, `le`, `gt`, `ge`.
                "<=" | ">=" | "<" | ">" => Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Unsupported operation: General comparison operator '{}' is not supported in DFDL expressions; use value comparison operator ('lt', 'le', 'gt', 'ge') instead",
                        op_str
                    ),
                )),
                // Map permitted XPath value comparison keywords to `BinaryOp`.
                "ne" => Ok(BinaryOp::Ne),
                "eq" => Ok(BinaryOp::Eq),
                "lt" => Ok(BinaryOp::Lt),
                "le" => Ok(BinaryOp::Le),
                "ge" => Ok(BinaryOp::Ge),
                "gt" => Ok(BinaryOp::Gt),
                // Defensive guard if grammar introduces an unmapped comparison token.
                other => Err(DFDLError::new(
                    DFDLErrorKind::ExpressionError,
                    &alloc::format!("Unknown comparison operator '{}'", other),
                )
                .with_sde_kind(crate::SdeKind::ExpressionSyntax)),
            }
        }),
        // Additive `+` and `-` chain folded left-associatively.
        Rule::additive => build_binary_chain(pair, next_depth, |op_str| match op_str {
            "-" => Ok(BinaryOp::Sub),
            _ => Ok(BinaryOp::Add),
        }),
        // Multiplicative `*`, `div`, `idiv`, and `mod` chain folded left-associatively.
        Rule::multiplicative => build_binary_chain(pair, next_depth, |op_str| match op_str {
            "div" => Ok(BinaryOp::Div),
            "idiv" => Ok(BinaryOp::IDiv),
            "mod" => Ok(BinaryOp::Mod),
            _ => Ok(BinaryOp::Mul),
        }),
        // Unary prefix `+` / `-` or pass-through to primary.
        Rule::unary => build_unary(pair, next_depth),
        // Parenthesized expression or atomic primary node.
        Rule::primary => build_primary(pair, next_depth),
        // Numeric or string literal leaf.
        Rule::literal => build_literal(pair),
        // `$prefix:name` or `$name` variable reference leaf.
        Rule::var_ref => build_var_ref(pair),
        // Function call `prefix:name(arg0, ...)` or `name(arg0, ...)`.
        Rule::fn_call => build_fn_call(pair, next_depth),
        // Relative or absolute infoset location path.
        Rule::path => build_path(pair, next_depth),
        // Defensive fallback when callers pass a non-expression rule directly to `build_expr`.
        _ => {
            let msg = alloc::format!(
                "Unexpected rule in expression: {:?} ({})",
                pair.as_rule(),
                pair.as_str()
            );
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_sde_kind(crate::SdeKind::ExpressionSyntax))
        }
    }
}

/// Lowers a Pest `Rule::if_expr` pair into an `ExprAst::IfThenElse` node.
///
/// Filters out the boundary keyword tokens (`Rule::kw_if`, `Rule::kw_then`,
/// `Rule::kw_else`) and extracts the three ordered sub-expressions: condition,
/// consequent (`then`), and alternative (`else`).
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `if (expr) then expr else expr`.
///
/// # Returns
///
/// `ExprAst::IfThenElse` containing boxed condition, `then`, and `else` ASTs.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if fewer than three sub-expressions are
/// present, or propagates errors from lowering any branch sub-expression.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_if_expr(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    check_ast_depth(depth)?;
    // Discard `if`, `then`, and `else` keyword pairs to isolate the three expression operands.
    let mut inner = pair
        .into_inner()
        .filter(|p| !matches!(p.as_rule(), Rule::kw_if | Rule::kw_then | Rule::kw_else));
    // Verify all three branches (condition, then-branch, else-branch) exist.
    let (Some(cond_pair), Some(then_pair), Some(else_pair)) =
        (inner.next(), inner.next(), inner.next())
    else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Incomplete if-then-else expression",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };

    // Recursively build the AST for each conditional branch.
    let cond = build_expr_at(cond_pair, depth)?;
    let then_expr = build_expr_at(then_pair, depth)?;
    let else_expr = build_expr_at(else_pair, depth)?;

    Ok(ExprAst::IfThenElse {
        cond: Box::new(cond),
        then_expr: Box::new(then_expr),
        else_expr: Box::new(else_expr),
    })
}

/// Folds a flat sequence of `operand (op operand)*` Pest pairs left-associatively into `ExprAst::Binary`.
///
/// Used for `logic_or`, `logic_and`, `comparison`, `additive`, and `multiplicative`
/// rules. If only a single operand is present (no operator pairs), returns that
/// operand's `ExprAst` directly without wrapping in a binary node.
///
/// # Arguments
///
/// * `pair` - Pest parse pair whose inner pairs alternate `operand, op, operand, ...`.
/// * `map_op` - Closure converting an operator lexeme `&str` into a `BinaryOp` or error.
///
/// # Returns
///
/// Left-associated `ExprAst::Binary` tree (or the single operand AST if no operator follows).
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if the left or right operand is missing,
/// or propagates errors from `map_op` and recursive `build_expr` calls.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_binary_chain<FMapOp>(
    pair: pest::iterators::Pair<Rule>,
    depth: usize,
    map_op: FMapOp,
) -> DFDLResult<ExprAst>
where
    FMapOp: Fn(&str) -> DFDLResult<BinaryOp>,
{
    check_ast_depth(depth)?;
    // Extract the mandatory initial left-hand operand.
    let mut inner = pair.into_inner();
    let Some(first_pair) = inner.next() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Missing left operand in binary expression",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };
    let mut current = build_expr_at(first_pair, depth)?;

    // Fold each subsequent `(operator, right_operand)` pair onto `current` from left to right.
    while let Some(op_pair) = inner.next() {
        let op = map_op(op_pair.as_str())?;
        let Some(right_pair) = inner.next() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ExpressionError,
                "Missing right operand in binary expression",
            )
            .with_sde_kind(crate::SdeKind::ExpressionSyntax));
        };
        let right = build_expr_at(right_pair, depth)?;
        current = ExprAst::Binary {
            op,
            left: Box::new(current),
            right: Box::new(right),
        };
    }

    Ok(current)
}

/// Lowers a Pest `Rule::unary` pair into `ExprAst::Unary` or delegates to `primary`.
///
/// Because `unary` is right-recursive in the PEG grammar (`unary_op ~ unary | primary`),
/// chained signs such as `--1` nest cleanly as `Unary(Negate, Unary(Negate, 1))`.
/// Note that XPath `not(...)` is a function call (`fn:not`) rather than a unary keyword
/// operator and is therefore handled by `build_fn_call`.
///
/// # Arguments
///
/// * `pair` - Pest parse pair for `Rule::unary`.
///
/// # Returns
///
/// `ExprAst::Unary` for `+`/`-` prefixes, or the underlying `primary` AST otherwise.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if the `unary` pair is empty or lacks an
/// operand after `Rule::unary_op`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_unary(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    check_ast_depth(depth)?;
    // Inspect the leading child to distinguish a prefix `unary_op` from a bare `primary`.
    let mut inner = pair.into_inner();
    let Some(first) = inner.next() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Empty unary expression pair",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };

    if first.as_rule() == Rule::unary_op {
        // Map `+` to `UnaryOp::Plus` and `-` to `UnaryOp::Negate`.
        let op = match first.as_str() {
            "+" => UnaryOp::Plus,
            _ => UnaryOp::Negate,
        };
        let Some(next_pair) = inner.next() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::ExpressionError,
                "Missing operand for unary operator",
            )
            .with_sde_kind(crate::SdeKind::ExpressionSyntax));
        };
        let sub_expr = build_expr_at(next_pair, depth)?;
        Ok(ExprAst::Unary {
            op,
            expr: Box::new(sub_expr),
        })
    } else {
        // No unary prefix operator; lower the `primary` child directly.
        build_expr_at(first, depth)
    }
}

/// Unwraps a Pest `Rule::primary` pair and lowers its inner expression or leaf node.
///
/// Handles `literal`, `fn_call`, `var_ref`, `path`, and parenthesized `( expr )` forms.
///
/// # Arguments
///
/// * `pair` - Pest parse pair for `Rule::primary`.
///
/// # Returns
///
/// The lowered `ExprAst` of the single inner child node.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if `pair` contains no inner child pair.
fn build_primary(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    check_ast_depth(depth)?;
    // Extract the single matched primary alternative (parentheses are silent in Pest).
    let Some(inner_pair) = pair.into_inner().next() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Empty primary node",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };

    build_expr_at(inner_pair, depth)
}

/// Parses an integer literal token into the narrowest exact `DfdlValue` representation.
///
/// Uses a three-tier widening strategy so valid DFDL/XPath integer literals never
/// silently wrap or lose precision:
/// 1. Fits in signed `i64` -> `DfdlValue::Long`
/// 2. Fits in unsigned `u64` (above `i64::MAX`) -> `DfdlValue::UnsignedLong`
/// 3. Exceeds `u64::MAX` -> `DfdlValue::Decimal` preserving exact base-10 digits
///
/// # Arguments
///
/// * `s` - Raw integer literal text matched by `Rule::int_literal` or `Rule::int_predicate`.
///
/// # Returns
///
/// An `ExprAst::Literal` holding the parsed integer or decimal value.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn int_str_to_ast(s: &str) -> ExprAst {
    // Prefer signed 64-bit integer when within `[i64::MIN, i64::MAX]`.
    if let Ok(val) = i64::from_str(s) {
        ExprAst::Literal(DfdlValue::Long(val))
    // Widen to unsigned 64-bit when positive and between `i64::MAX + 1` and `u64::MAX`.
    } else if let Ok(uval) = u64::from_str(s) {
        ExprAst::Literal(DfdlValue::UnsignedLong(uval))
    // Preserve arbitrary-precision base-10 digits as `Decimal` beyond `u64::MAX`.
    } else {
        ExprAst::Literal(DfdlValue::Decimal(alloc::string::ToString::to_string(s)))
    }
}

/// Extracts an optional namespace prefix and local name from a Pest `var_ref` or `fn_name` pair.
///
/// Scans inner `Rule::prefix` and `Rule::qname_ident` tokens and constructs a `QName`
/// with `namespace_uri` set to `None` (resolved later against schema namespace bindings).
///
/// # Arguments
///
/// * `pair` - Pest parse pair containing `Rule::qname_ident` and optionally `Rule::prefix`.
///
/// # Returns
///
/// `Some(QName)` if a `Rule::qname_ident` local name was found, or `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn qname_from_pest_pair(pair: pest::iterators::Pair<Rule>) -> Option<QName> {
    let mut prefix: Option<String> = None;
    let mut local: Option<String> = None;
    // Collect optional namespace prefix and required NCName local part in grammar order.
    for part in pair.into_inner() {
        match part.as_rule() {
            Rule::prefix => prefix = Some(alloc::string::ToString::to_string(part.as_str())),
            Rule::qname_ident => local = Some(alloc::string::ToString::to_string(part.as_str())),
            _ => {}
        }
    }
    // Construct `QName` only when a local identifier was present.
    local.map(|l| QName::new(l, prefix, None))
}

/// Lowers a Pest `Rule::literal` pair into `ExprAst::Literal`.
///
/// Distinguishes integer (`int_literal`), exact decimal (`decimal_literal`),
/// IEEE-754 double (`double_literal`), and quoted string (`string_literal`) tokens.
/// String literals unescape XPath doubled delimiter quotes (`""` -> `"`, `''` -> `'`).
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::literal`.
///
/// # Returns
///
/// `ExprAst::Literal` wrapping the typed `DfdlValue`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if `pair` has no inner literal token or
/// wraps an unrecognized child rule.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_literal(pair: pest::iterators::Pair<Rule>) -> DFDLResult<ExprAst> {
    // Unwrap the concrete literal sub-rule (`int_literal`, `decimal_literal`, `double_literal`, or `string_literal`).
    let Some(child) = pair.into_inner().next() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Empty literal node",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };

    match child.as_rule() {
        // Integer literals without `.` or `e`/`E`.
        Rule::int_literal => Ok(int_str_to_ast(child.as_str())),
        // Per XPath 2.0 §3.1.1: literals with `.` and no `e`/`E` are exact `xs:decimal`;
        // literals with `e`/`E` are `xs:double`.
        Rule::decimal_literal => Ok(ExprAst::Literal(DfdlValue::Decimal(
            alloc::string::ToString::to_string(child.as_str()),
        ))),
        // Scientific-notation floating-point literal parsed as `f64` (`xs:double`).
        Rule::double_literal => {
            let val = f64::from_str(child.as_str()).unwrap_or(0.0);
            Ok(ExprAst::Literal(DfdlValue::Double(val)))
        }
        // Quoted string literal: strip outer delimiters and collapse XPath doubled quotes.
        Rule::string_literal => {
            let raw = child.as_str();
            // Guard slice end with `saturating_sub(1)` so malformed <2-byte inputs never underflow.
            let content = raw.get(1..raw.len().saturating_sub(1)).unwrap_or_default();
            let unescaped = if raw.starts_with('"') {
                content.replace("\"\"", "\"")
            } else {
                content.replace("''", "'")
            };
            Ok(ExprAst::Literal(DfdlValue::String(unescaped)))
        }
        // Reject unexpected child rule kinds cleanly.
        _ => {
            let msg = alloc::format!("Unknown literal rule: {}", child.as_str());
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_sde_kind(crate::SdeKind::ExpressionSyntax))
        }
    }
}

/// Lowers a Pest `Rule::var_ref` pair (`$name` or `$prefix:name`) into `ExprAst::Variable`.
///
/// Extracts structured `prefix` and `qname_ident` components via `qname_from_pest_pair`,
/// falling back to `QName::parse_element_name` on the `$`-stripped lexeme if needed.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::var_ref`.
///
/// # Returns
///
/// `ExprAst::Variable` holding the parsed `QName`.
///
/// # Errors
///
/// Currently infallible (`Ok`), returning `DFDLResult<ExprAst>` for uniform builder dispatch.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_var_ref(pair: pest::iterators::Pair<Rule>) -> DFDLResult<ExprAst> {
    // Strip the leading `$` sigil for fallback QName parsing.
    let raw = pair.as_str().trim_start_matches('$');
    let qname = qname_from_pest_pair(pair).unwrap_or_else(|| QName::parse_element_name(raw));
    Ok(ExprAst::Variable(qname))
}

/// Lowers a Pest `Rule::fn_call` pair into `ExprAst::FnCall`.
///
/// Extracts the function `QName` from the leading `Rule::fn_name` pair, recursively
/// builds each argument `ExprAst`, and appends arguments via OOM-safe `try_push`.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `fn_name(arg0, arg1, ...)`.
///
/// # Returns
///
/// `ExprAst::FnCall` with the parsed function `QName` and ordered argument list.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` if the function name is missing, or
/// propagates errors from argument lowering or `try_push` allocation failure.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn build_fn_call(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    check_ast_depth(depth)?;
    let mut inner = pair.into_inner();
    // First inner pair is always `Rule::fn_name`.
    let Some(fn_name_pair) = inner.next() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ExpressionError,
            "Missing function name",
        )
        .with_sde_kind(crate::SdeKind::ExpressionSyntax));
    };
    let raw_name = fn_name_pair.as_str();
    let qname =
        qname_from_pest_pair(fn_name_pair).unwrap_or_else(|| QName::parse_element_name(raw_name));
    let mut args = Vec::new();

    // Lower each comma-separated argument expression in call order.
    for arg_pair in inner {
        let arg_ast = build_expr_at(arg_pair, depth)?;
        try_push(&mut args, arg_ast)?;
    }

    Ok(ExprAst::FnCall { name: qname, args })
}

/// Parses a standalone DFDL location path string into an `InfosetPath`.
///
/// Normalizes Windows-style backslashes (`\`) to forward slashes (`/`) and trims
/// surrounding whitespace before parsing with `Rule::standalone_path` (`SOI ~ path ~ EOI`),
/// rejecting trailing non-path tokens.
///
/// # Arguments
///
/// * `path_str` - Raw location path string (e.g., `"/root/header/length"` or `"../item[1]"`).
///
/// # Returns
///
/// A validated `InfosetPath` with pre-compiled dynamic predicates when present.
///
/// # Errors
///
/// - `DFDLErrorKind::ExpressionError` if the path syntax is invalid, empty, or contains trailing tokens.
/// - `DFDLErrorKind::SchemaDefinition` if the path uses unsupported axes, wildcards, variables,
///   stacked predicates, or descendant `//` separators.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_path(path_str: &str) -> DFDLResult<InfosetPath> {
    // DFDL §18.4 / XPath 2.0: `/` is the sole path step separator (do not rewrite `\`).
    let trimmed = path_str.trim();
    // Reject oversized or deeply nested paths before invoking Pest (`AUD-008`).
    check_expr_input_limits(trimmed)?;
    crate::util::init_pest_call_limit();
    // Parse with `Rule::standalone_path` so SOI/EOI anchoring rejects trailing junk.
    let mut pairs = DfdlPestParser::parse(Rule::standalone_path, trimmed)
        .map_err(|e| map_pest_error(e, trimmed, false))?;
    // Extract the inner `Rule::path` node inside `standalone_path`.
    let pair = pairs
        .next()
        .and_then(|p| p.into_inner().find(|inner| inner.as_rule() == Rule::path))
        .ok_or_else(|| {
            DFDLError::new_static(DFDLErrorKind::ExpressionError, "Empty path pair")
                .with_sde_kind(crate::SdeKind::ExpressionSyntax)
        })?;
    parse_path_from_pair_at(pair, 0)
}

/// Converts a Pest `Rule::path` parse tree pair into an `InfosetPath`.
///
/// Processes each `Rule::path_step` sequentially to resolve its `PathAxis` (`Child`,
/// `Parent`, or `SelfAxis`), `StepTarget` (`..`, `.`, `node()`, unprefixed QName, or
/// prefixed QName), and at most one predicate:
/// - Integer literals (`[1]`, 1-based per XPath) populate `PathStep::index_predicate`.
/// - General expressions (`[$idx + 1]`) populate both `predicate_expr` and pre-compiled
///   `predicate_ast` to avoid runtime re-parsing.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::path`.
///
/// # Returns
///
/// An `InfosetPath` recording step sequence and whether the path is root-anchored (`/`).
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` for unsupported axes (`@`, `attribute::`, `ancestor::`,
///   etc.), wildcard `*` or `ns:*` steps, `$var` steps, multiple predicates on one step,
///   or the descendant axis `//`.
/// - `DFDLErrorKind::ExpressionError` for malformed predicate expressions or allocation failures.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_path_from_pair(pair: pest::iterators::Pair<Rule>) -> DFDLResult<InfosetPath> {
    parse_path_from_pair_at(pair, 0)
}

/// Depth-bounded implementation of [`parse_path_from_pair`].
fn parse_path_from_pair_at(
    pair: pest::iterators::Pair<Rule>,
    depth: usize,
) -> DFDLResult<InfosetPath> {
    check_ast_depth(depth)?;
    // Determine root-anchoring from leading `/` before consuming `pair`.
    let raw_str = pair.as_str();
    let is_absolute = raw_str.starts_with('/');
    let mut steps = Vec::new();
    let mut has_descendant_axis = false;

    for step in pair.into_inner() {
        // Record `//` occurrence; rejected after step validation with SchemaDefinition error.
        if step.as_rule() == Rule::descendant_sep {
            has_descendant_axis = true;
            continue;
        }
        if step.as_rule() == Rule::path_step {
            // Default axis is `Child` when no explicit `axis::` specifier precedes the node test.
            let mut axis = PathAxis::Child;
            let mut target = StepTarget::Unprefixed(String::new());
            let mut step_node_empty = true;
            let mut index_predicate = None;
            let mut predicate_expr = None;
            let mut predicate_ast = None;

            for sub in step.into_inner() {
                match sub.as_rule() {
                    // Validate optional explicit XPath axis specifier; DFDL §18.4 allows only child/parent/self.
                    Rule::axis_specifier => match sub.as_str() {
                        "parent::" => axis = PathAxis::Parent,
                        "self::" => axis = PathAxis::SelfAxis,
                        "child::" => axis = PathAxis::Child,
                        "@" | "attribute::" => {
                            let msg = "Schema Definition Error: The 'attribute' axis is an unsupported axis in path expression.";
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, msg));
                        }
                        other => {
                            let axis_name = other.strip_suffix("::").unwrap_or(other);
                            let msg = alloc::format!(
                                "Schema Definition Error: Unsupported axis '{}' in path expression.",
                                axis_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    },
                    // Classify the node test following any axis specifier.
                    Rule::step_node => {
                        step_node_empty = false;
                        for node_inner in sub.into_inner() {
                            match node_inner.as_rule() {
                                Rule::parent_step => target = StepTarget::ParentNode,
                                Rule::self_step => target = StepTarget::SelfNode,
                                // KindTest `node()` is excluded from the DFDL §23.2 XPath 2.0 subset.
                                Rule::node_test => {
                                    let msg = "Schema Definition Error: Node kind test 'node()' is unsupported in DFDL Expression Syntax.";
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        msg,
                                    ));
                                }
                                // Bare `*` wildcard is forbidden in DFDL §18.4 path expressions.
                                Rule::wildcard_step => {
                                    let msg = "Schema Definition Error: Wildcard '*' is unsupported in DFDL Expression Syntax.";
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        msg,
                                    ));
                                }
                                // Variables (`$x`) cannot appear as path steps in DFDL expressions.
                                Rule::var_step => {
                                    let msg = "Schema Definition Error: Variables cannot be used in path expressions.";
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        msg,
                                    ));
                                }
                                // Qualified or unqualified element name step (`prefix:local` or `local`).
                                Rule::qname_step => {
                                    let mut prefix = None;
                                    let mut local = String::new();
                                    let raw =
                                        alloc::string::ToString::to_string(node_inner.as_str());
                                    for qpart in node_inner.into_inner() {
                                        match qpart.as_rule() {
                                            Rule::prefix => {
                                                prefix = Some(alloc::string::ToString::to_string(
                                                    qpart.as_str(),
                                                ))
                                            }
                                            Rule::local_name => {
                                                local = alloc::string::ToString::to_string(
                                                    qpart.as_str(),
                                                )
                                            }
                                            _ => {}
                                        }
                                    }
                                    // Also reject namespace-qualified wildcards such as `ns:*`.
                                    if local == "*" {
                                        let msg = "Schema Definition Error: Wildcard '*' is unsupported in DFDL Expression Syntax.";
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            msg,
                                        ));
                                    }
                                    if let Some(pfx) = prefix {
                                        target = StepTarget::Prefixed {
                                            prefix: pfx,
                                            local,
                                            raw,
                                        };
                                    } else {
                                        target = StepTarget::Unprefixed(local);
                                    }
                                }
                                // Fallback to `StepTarget::parse` for any other node-test rule.
                                _ => {
                                    target = StepTarget::parse(node_inner.as_str());
                                }
                            }
                        }
                    }
                    // Parse at most one `[...]` occurrence predicate on this step.
                    Rule::predicate => {
                        // DFDL §18.4 permits only a single predicate per step (no `a[1][2]`).
                        if predicate_expr.is_some() || index_predicate.is_some() {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Multiple predicates on a single path step are not supported in DFDL.",
                            ));
                        }
                        let pred_pair = sub.into_inner().next().ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::ExpressionError,
                                "Empty predicate expression",
                            )
                            .with_sde_kind(crate::SdeKind::ExpressionSyntax)
                        })?;
                        match pred_pair.as_rule() {
                            // Static 1-based integer index predicate (falls back to dynamic AST if > usize::MAX).
                            Rule::int_predicate => {
                                let raw = pred_pair.as_str();
                                if let Ok(idx) = raw.parse::<usize>() {
                                    index_predicate = Some(idx);
                                } else {
                                    predicate_expr = Some(alloc::string::ToString::to_string(raw));
                                    predicate_ast = Some(Box::new(int_str_to_ast(raw)));
                                }
                            }
                            // General dynamic predicate expression: preserve source text and pre-compile AST.
                            _ => {
                                predicate_expr = Some(alloc::string::ToString::to_string(
                                    pred_pair.as_str().trim(),
                                ));
                                predicate_ast = Some(Box::new(build_expr_at(
                                    pred_pair,
                                    depth.saturating_add(1),
                                )?));
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Reject invalid abbreviated node tests `parent::.`, `parent::..`, and `self::.` (`AUD-M06`).
            if axis == PathAxis::Parent
                && (target == StepTarget::ParentNode || target == StepTarget::SelfNode)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Invalid abbreviated step after 'parent::' axis",
                ));
            }
            if axis == PathAxis::SelfAxis && target == StepTarget::SelfNode {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Invalid abbreviated step after 'self::' axis",
                ));
            }
            // Normalize bare axis steps (`parent::` / `self::`) when no node test was provided.
            if axis == PathAxis::Parent && step_node_empty {
                target = StepTarget::ParentNode;
            } else if axis == PathAxis::SelfAxis && step_node_empty {
                target = StepTarget::SelfNode;
            }

            // Skip synthetic empty `Child` steps while keeping explicit axis steps.
            if !step_node_empty || axis != PathAxis::Child {
                let path_step = PathStep {
                    axis,
                    target,
                    index_predicate,
                    predicate_expr,
                    predicate_ast,
                };
                try_push(&mut steps, path_step)?;
            }
        }
    }

    // Reject descendant-or-self (`//`) paths per DFDL §18.4.
    if has_descendant_axis {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Descendant axis '//' is not supported in DFDL expressions.",
        ));
    }

    Ok(InfosetPath::from_steps(steps, is_absolute))
}

/// Lowers a Pest `Rule::path` pair into an `ExprAst::Path` node.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::path`.
///
/// # Returns
///
/// `ExprAst::Path` wrapping the parsed `InfosetPath`.
///
/// # Errors
///
/// Propagates any `ExpressionError` or `SchemaDefinition` returned by `parse_path_from_pair`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
fn build_path(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    let path = parse_path_from_pair_at(pair, depth)?;
    Ok(ExprAst::Path(path))
}

/// Unit test suite for the Pest-based DFDL expression and location-path parser.
///
/// Covers expression precedence, literal widening, XPath 2.0 nested comments,
/// path axes and predicates, and DFDL 1.0 §18 / §23 schema definition rejections.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
    use dfdl_infoset::value::DfdlValue;

    /// Verifies that empty and whitespace-only expression strings are rejected cleanly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    #[test]
    fn test_parse_empty_or_whitespace_expression() {
        // Empty input string must fail with ExpressionError.
        let err_empty = parse_expr("").unwrap_err();
        assert!(err_empty.message.as_str().contains("Empty DFDL expression"));

        // Tabs, spaces, and newlines trim to empty and must be rejected identically.
        let err_ws = parse_expr("   \t\n  ").unwrap_err();
        assert!(err_ws.message.as_str().contains("Empty DFDL expression"));
    }

    /// Verifies parsing of conditional `if (...) then ... else ...` expressions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    #[test]
    fn test_parse_if_then_else() {
        // Act: parse a conditional with an integer condition and string branches.
        let ast = parse_expr("if (1) then 'yes' else 'no'").unwrap();
        // Assert: verify all three AST sub-trees match expected literal nodes.
        assert!(matches!(
            ast,
            ExprAst::IfThenElse { ref cond, ref then_expr, ref else_expr }
                if matches!(**cond, ExprAst::Literal(DfdlValue::Long(1)))
                    && matches!(**then_expr, ExprAst::Literal(DfdlValue::String(ref s)) if s == "yes")
                    && matches!(**else_expr, ExprAst::Literal(DfdlValue::String(ref s)) if s == "no")
        ));
    }

    /// Verifies parsing of unary operations (`+`, `-`) and function-style `not(...)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    #[test]
    fn test_parse_unary_operators() {
        // Prefix `+` maps to `UnaryOp::Plus`.
        let ast_pos = parse_expr("+42").unwrap();
        assert!(matches!(
            ast_pos,
            ExprAst::Unary {
                op: UnaryOp::Plus,
                ..
            }
        ));

        // Prefix `-` maps to `UnaryOp::Negate`.
        let ast_neg = parse_expr("-100").unwrap();
        assert!(matches!(
            ast_neg,
            ExprAst::Unary {
                op: UnaryOp::Negate,
                ..
            }
        ));

        // XPath `not($flag)` parses as a function call rather than a unary operator.
        let ast_not = parse_expr("not($flag)").unwrap();
        assert!(matches!(
            ast_not,
            ExprAst::FnCall { .. }
                | ExprAst::Unary {
                    op: UnaryOp::Not,
                    ..
                }
        ));
    }

    /// Verifies parsing of integer, float, and string literals (and rejection of 0x hex literals).
    #[test]
    fn test_parse_literals() {
        // P2-21: XPath 2.0 / DFDL §23 does not support C-style 0x hex literals.
        assert!(parse_expr("0x1A2B").is_err());
        assert!(parse_expr("0X7F").is_err());
        assert!(parse_expr("0x8000000000000000").is_err());

        // String literals: empty and non-empty
        let ast_empty_str = parse_expr("''").unwrap();
        assert_eq!(
            ast_empty_str,
            ExprAst::Literal(DfdlValue::String(alloc::string::String::new()))
        );

        let ast_str = parse_expr("'Hello DFDL'").unwrap();
        assert_eq!(
            ast_str,
            ExprAst::Literal(DfdlValue::String(alloc::string::String::from("Hello DFDL")))
        );

        // Exact decimal literal vs scientific-notation Double literal
        let ast_dec = parse_expr("12.34").unwrap();
        assert_eq!(
            ast_dec,
            ExprAst::Literal(DfdlValue::Decimal(String::from("12.34")))
        );
        let ast_flt = parse_expr("1.234e1").unwrap();
        assert!(
            matches!(ast_flt, ExprAst::Literal(DfdlValue::Double(d)) if (d - 12.34).abs() < 1e-6)
        );
    }

    /// Verifies parsing of binary operations with comparison, boolean logic, and arithmetic.
    #[test]
    fn test_parse_binary_expressions() {
        let ast_add = parse_expr("1 + 2 * 3").unwrap();
        assert!(matches!(
            ast_add,
            ExprAst::Binary { op: BinaryOp::Add, ref left, ref right }
                if matches!(**left, ExprAst::Literal(DfdlValue::Long(1)))
                    && matches!(**right, ExprAst::Binary { op: BinaryOp::Mul, .. })
        ));

        let ast_comp = parse_expr("10 gt 5 and 2 lt 3").unwrap();
        assert!(matches!(
            ast_comp,
            ExprAst::Binary {
                op: BinaryOp::And,
                ..
            }
        ));

        let ast_eq = parse_expr("$a eq $b or $c ne $d").unwrap();
        assert!(matches!(
            ast_eq,
            ExprAst::Binary {
                op: BinaryOp::Or,
                ..
            }
        ));

        // General comparisons must be rejected per DFDL specification
        let err_gen = parse_expr("10 > 5").unwrap_err();
        assert_eq!(err_gen.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies parsing of function calls with zero or multiple arguments.
    #[test]
    fn test_parse_function_calls() {
        let ast_zero_arg = parse_expr("fn:true()").unwrap();
        assert!(
            matches!(ast_zero_arg, ExprAst::FnCall { ref name, ref args } if name.local_name == "true" && args.is_empty())
        );

        let ast_multi_arg = parse_expr("fn:concat('a', 'b', 'c')").unwrap();
        assert!(
            matches!(ast_multi_arg, ExprAst::FnCall { ref name, ref args } if name.local_name == "concat" && args.len() == 3)
        );
    }

    /// Verifies parsing of XPath paths with axes, predicates, self, parent, and relative steps.
    #[test]
    fn test_parse_paths() {
        // Absolute path
        let p_abs = parse_path("/root/header/length").unwrap();
        assert!(p_abs.is_absolute());
        assert_eq!(&p_abs.segments()[..], &["root", "header", "length"]);

        // Relative path
        let p_rel = parse_path("items/item[1]").unwrap();
        assert!(!p_rel.is_absolute());
        assert_eq!(&p_rel.segments()[..], &["items", "item[1]"]);

        // Self axis steps: `self::.` is rejected (`AUD-M06`).
        assert!(parse_path("self::.").is_err());

        let p_self_elem = parse_path("self::child").unwrap();
        assert_eq!(&p_self_elem.segments()[..], &[".(child)"]);

        let p_self_pred = parse_path("self::child[2]").unwrap();
        assert_eq!(&p_self_pred.segments()[..], &[".(child)[2]"]);

        // Parent axis steps
        let p_parent_dot = parse_path("..").unwrap();
        assert_eq!(&p_parent_dot.segments()[..], &[".."]);

        // KindTest `node()` is excluded from DFDL §23.2 path expressions.
        let err_node = parse_path("parent::node()").unwrap_err();
        assert_eq!(err_node.kind, DFDLErrorKind::SchemaDefinition);

        let p_parent_pred = parse_path("parent::item[1]").unwrap();
        assert_eq!(&p_parent_pred.segments()[..], &["..(item)[1]"]);

        // Path syntax error rejection (invalid leading character)
        let err_path = parse_path("!invalid").unwrap_err();
        assert_eq!(err_path.kind, DFDLErrorKind::ExpressionError);

        // Unsupported axis rejection
        let err_attr = parse_path("@invalid").unwrap_err();
        assert_eq!(err_attr.kind, DFDLErrorKind::SchemaDefinition);

        // Wildcard step rejection
        let err_wild = parse_path("items/*").unwrap_err();
        assert_eq!(err_wild.kind, DFDLErrorKind::SchemaDefinition);

        // Anchored path rejects trailing garbage
        let err_trailing = parse_path("a/b invalid_trailing").unwrap_err();
        assert_eq!(err_trailing.kind, DFDLErrorKind::ExpressionError);

        // Dynamic predicate caches AST on the PathStep without re-parsing
        let p_dyn = parse_path("items[$idx + 1]").unwrap();
        assert_eq!(p_dyn.steps()[0].predicate_expr.as_deref(), Some("$idx + 1"));
        assert!(p_dyn.steps()[0].predicate_ast.is_some());
    }

    /// Verifies syntax error reporting for invalid or incomplete expressions.
    #[test]
    fn test_parse_syntax_errors() {
        let err_incomplete = parse_expr("1 +").unwrap_err();
        assert_eq!(err_incomplete.kind, DFDLErrorKind::ExpressionError);

        let err_bad_paren = parse_expr("(1 + 2").unwrap_err();
        assert_eq!(err_bad_paren.kind, DFDLErrorKind::ExpressionError);

        // Empty expression body
        let err_empty = parse_expr("   ").unwrap_err();
        assert_eq!(err_empty.kind, DFDLErrorKind::ExpressionError);

        // General comparison operators must be rejected with SchemaDefinition error
        assert_eq!(
            parse_expr("5 = 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("5 != 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("5 < 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("5 <= 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("5 > 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("5 >= 5").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies additional binary and unary operators (idiv, mod, unary plus).
    #[test]
    fn test_parse_arithmetic_and_literal_extensions() {
        // Multiplicative idiv and mod
        let ast_idiv = parse_expr("10 idiv 2").unwrap();
        assert_eq!(
            ast_idiv,
            ExprAst::Binary {
                op: BinaryOp::IDiv,
                left: Box::new(ExprAst::Literal(DfdlValue::Long(10))),
                right: Box::new(ExprAst::Literal(DfdlValue::Long(2))),
            }
        );

        let ast_mod = parse_expr("10 mod 3").unwrap();
        assert_eq!(
            ast_mod,
            ExprAst::Binary {
                op: BinaryOp::Mod,
                left: Box::new(ExprAst::Literal(DfdlValue::Long(10))),
                right: Box::new(ExprAst::Literal(DfdlValue::Long(3))),
            }
        );

        // Unary plus
        let ast_plus = parse_expr("+42").unwrap();
        assert_eq!(
            ast_plus,
            ExprAst::Unary {
                op: UnaryOp::Plus,
                expr: Box::new(ExprAst::Literal(DfdlValue::Long(42))),
            }
        );

        // Signed/unsigned 64-bit decimal literals
        assert!(parse_expr("0xFFFFFFFFFFFFFFFF").is_err());

        // Unsigned 64-bit int literal (greater than i64::MAX)
        let ast_u64_dec = parse_expr("18446744073709551615").unwrap();
        assert_eq!(
            ast_u64_dec,
            ExprAst::Literal(DfdlValue::UnsignedLong(u64::MAX))
        );

        // Arbitrary precision decimal literal beyond u64::MAX
        let ast_big_dec = parse_expr("999999999999999999999999999999").unwrap();
        assert_eq!(
            ast_big_dec,
            ExprAst::Literal(DfdlValue::Decimal(String::from(
                "999999999999999999999999999999"
            )))
        );

        // Backslashes are NOT valid path step separators per DFDL §18.4 / XPath 2.0.
        assert!(parse_path(r"root\child\subchild").is_err());

        // Function call with multiple arguments
        let ast_fn = parse_expr("concat('a', 'b', 'c')").unwrap();
        assert!(
            matches!(ast_fn, ExprAst::FnCall { ref name, ref args } if name.local_name == "concat" && args.len() == 3)
        );
    }

    /// Verifies parsing of additional operators, axis variations, and if-then-else branches.
    #[test]
    fn test_parse_additional_expressions_and_paths() {
        // Additional binary operators
        let ast_div = parse_expr("20 div 4").unwrap();
        assert!(matches!(
            ast_div,
            ExprAst::Binary {
                op: BinaryOp::Div,
                ..
            }
        ));

        let ast_sub = parse_expr("20 - 4").unwrap();
        assert!(matches!(
            ast_sub,
            ExprAst::Binary {
                op: BinaryOp::Sub,
                ..
            }
        ));

        let ast_le = parse_expr("10 le 20").unwrap();
        assert!(matches!(
            ast_le,
            ExprAst::Binary {
                op: BinaryOp::Le,
                ..
            }
        ));

        let ast_ge = parse_expr("20 ge 10").unwrap();
        assert!(matches!(
            ast_ge,
            ExprAst::Binary {
                op: BinaryOp::Ge,
                ..
            }
        ));

        // Axis steps variations: parent::., parent::.., self::. rejected (`AUD-M06`); named allowed.
        assert!(parse_path("parent::.").is_err());
        assert!(parse_path("parent::..").is_err());

        let p_par_name = parse_path("parent::item").unwrap();
        assert_eq!(&p_par_name.segments()[..], &["..(item)"]);

        let p_self_name = parse_path("self::item").unwrap();
        assert_eq!(&p_self_name.segments()[..], &[".(item)"]);

        // Axis steps with predicates
        let p_par_pred = parse_path("parent::item[1]").unwrap();
        assert_eq!(&p_par_pred.segments()[..], &["..(item)[1]"]);

        let p_self_pred = parse_path("self::item[1]").unwrap();
        assert_eq!(&p_self_pred.segments()[..], &[".(item)[1]"]);

        // Self::. rejected (`AUD-M06`).
        assert!(parse_path("self::.").is_err());

        // Wildcard path step rejected per DFDL expression syntax
        assert!(parse_path("/root/*").is_err());

        // IDiv operator
        let ast_idiv = parse_expr("10 idiv 3").unwrap();
        assert!(matches!(
            ast_idiv,
            ExprAst::Binary {
                op: BinaryOp::IDiv,
                ..
            }
        ));

        // General comparisons must be rejected
        assert!(parse_expr("5 = 5").is_err());
        assert!(parse_expr("5 != 5").is_err());
        assert!(parse_expr("5 < 5").is_err());
        assert!(parse_expr("5 <= 5").is_err());
        assert!(parse_expr("5 >= 5").is_err());
        assert!(parse_expr("5 > 5").is_err());

        // If then else
        let ast_if = parse_expr("if (10 gt 5) then 'yes' else 'no'").unwrap();
        assert!(matches!(ast_if, ExprAst::IfThenElse { .. }));

        // Unary plus
        let ast_plus = parse_expr("+42").unwrap();
        assert!(matches!(
            ast_plus,
            ExprAst::Unary {
                op: UnaryOp::Plus,
                ..
            }
        ));

        // Parent axis with .. and . rejected (`AUD-M06`).
        assert!(parse_path("parent::..").is_err());
        assert!(parse_path("parent::.").is_err());

        // Function call with multiple arguments and 0 arguments
        let ast_fn = parse_expr("fn:concat('a', 'b', 'c')").unwrap();
        assert!(matches!(ast_fn, ExprAst::FnCall { .. }));
        let ast_fn0 = parse_expr("fn:true()").unwrap();
        assert!(matches!(ast_fn0, ExprAst::FnCall { .. }));

        // Absolute path
        let p_abs = parse_path("/a/b/c").unwrap();
        assert!(p_abs.is_absolute());

        // Empty string with double quotes (line 334)
        let ast_empty_dq = parse_expr("\"\"").unwrap();
        assert_eq!(
            ast_empty_dq,
            ExprAst::Literal(DfdlValue::String(alloc::string::String::new()))
        );

        // build_expr with unexpected rule fallback (lines 143-148)
        let pair_sep = DfdlPestParser::parse(Rule::descendant_sep, "//")
            .unwrap()
            .next()
            .unwrap();
        assert!(build_expr_at(pair_sep, 0).is_err());

        // General comparisons rejection (lines 86-92, 102-108)
        assert!(parse_expr("1 = 1").is_err());
        assert!(parse_expr("1 != 2").is_err());
        assert!(parse_expr("1 <= 2").is_err());
        assert!(parse_expr("1 >= 2").is_err());
        assert!(parse_expr("1 < 2").is_err());
        assert!(parse_expr("1 > 2").is_err());

        // Value comparisons acceptance
        assert!(parse_expr("1 eq 1").is_ok());
        assert!(parse_expr("1 ne 2").is_ok());
        assert!(parse_expr("1 le 2").is_ok());
        assert!(parse_expr("1 ge 2").is_ok());
        assert!(parse_expr("1 lt 2").is_ok());
        assert!(parse_expr("1 gt 2").is_ok());

        // Overflow and rejected hex literals
        assert!(parse_expr("0x8000000000000000").is_err());
        assert!(parse_expr("0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF").is_err());

        let dec_u64 = parse_expr("9223372036854775808").unwrap();
        assert_eq!(
            dec_u64,
            ExprAst::Literal(DfdlValue::UnsignedLong(9223372036854775808))
        );

        let dec_huge = parse_expr("9999999999999999999999999999999999").unwrap();
        assert_eq!(
            dec_huge,
            ExprAst::Literal(DfdlValue::Decimal(
                "9999999999999999999999999999999999".into()
            ))
        );

        // Single quoted string literal
        let sq_str = parse_expr("'single quoted string'").unwrap();
        assert_eq!(
            sq_str,
            ExprAst::Literal(DfdlValue::String("single quoted string".into()))
        );
    }

    /// Tests additional expression parser branches including unary operators,
    /// arithmetic binary chains, conditional expressions, path axis qualifiers, and wildcard rejection.
    ///
    /// Verifies that:
    /// 1. Unary `+` and `-` operators are parsed correctly.
    /// 2. Binary arithmetic operators (`+`, `-`, `*`, `div`, `idiv`, `mod`) produce expected AST nodes.
    /// 3. `if (...) then ... else ...` constructs are converted to `ExprAst::IfThenElse`.
    /// 4. Path expressions with `parent::` and `self::` axes and predicates format internal steps.
    /// 5. Wildcard steps (`*`) in path expressions are rejected with a schema definition error.
    /// 6. Defensive AST building methods reject mismatched rule pairs.
    #[test]
    fn test_expr_parser_extended_coverage() {
        // 1. Unary operators (lines 237, 238)
        let ast_uplus = parse_expr("+42").unwrap();
        assert!(matches!(
            ast_uplus,
            ExprAst::Unary {
                op: UnaryOp::Plus,
                ..
            }
        ));
        let ast_uminus = parse_expr("-42").unwrap();
        assert!(matches!(
            ast_uminus,
            ExprAst::Unary {
                op: UnaryOp::Negate,
                ..
            }
        ));

        // 2. Binary arithmetic operators (lines 120, 121, 129, 130, 131, 132)
        assert!(matches!(
            parse_expr("10 + 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::Add,
                ..
            }
        ));
        assert!(matches!(
            parse_expr("10 - 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::Sub,
                ..
            }
        ));
        assert!(matches!(
            parse_expr("10 * 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::Mul,
                ..
            }
        ));
        assert!(matches!(
            parse_expr("10 div 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::Div,
                ..
            }
        ));
        assert!(matches!(
            parse_expr("10 idiv 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::IDiv,
                ..
            }
        ));
        assert!(matches!(
            parse_expr("10 mod 2").unwrap(),
            ExprAst::Binary {
                op: BinaryOp::Mod,
                ..
            }
        ));

        // 3. If-then-else expressions (lines 169-173)
        let ast_if = parse_expr("if (fn:true()) then 10 else 20").unwrap();
        assert!(matches!(ast_if, ExprAst::IfThenElse { .. }));

        // 4. Path axis qualifiers (lines 444, 456, 458)
        let p_parent_pred = parse_path("parent::item[1]").unwrap();
        assert_eq!(&p_parent_pred.segments()[..], &["..(item)[1]"]);

        let p_self_pred = parse_path("self::item[1]").unwrap();
        assert_eq!(&p_self_pred.segments()[..], &[".(item)[1]"]);

        let p_self_bare = parse_path("self::item").unwrap();
        assert_eq!(&p_self_bare.segments()[..], &[".(item)"]);

        // 5. Wildcard rejection in path (line 415)
        let err_wildcard = parse_path("/root/*").unwrap_err();
        assert!(err_wildcard
            .message
            .as_str()
            .contains("Wildcard '*' is unsupported"));

        // 6. Defensive AST building errors (lines 245, 342)
        let pair_primary = DfdlPestParser::parse(Rule::primary, "(1)")
            .unwrap()
            .next()
            .unwrap();
        assert!(build_literal(pair_primary).is_err());

        let pair_uop = DfdlPestParser::parse(Rule::unary_op, "+")
            .unwrap()
            .next()
            .unwrap();
        assert!(build_unary(pair_uop, 0).is_err());

        // 7. Path axis step node forms: parent::.., parent::., self::. rejected (`AUD-M06`).
        assert!(parse_path("parent::..").is_err());
        assert!(parse_path("parent::.").is_err());
        assert!(parse_path("self::.").is_err());

        // 8. Variable reference AST building (lines 348-352)
        let pair_var = DfdlPestParser::parse(Rule::var_ref, "$myVar")
            .unwrap()
            .next()
            .unwrap();
        let ast_var = build_var_ref(pair_var).unwrap();
        assert!(matches!(ast_var, ExprAst::Variable(ref q) if q.local_name == "myVar"));

        // 9. Function-style not(fn:true()) (bare `not` is a child path per XPath 2.0)
        let pair_fn_not = DfdlPestParser::parse(Rule::primary, "not(fn:true())")
            .unwrap()
            .next()
            .unwrap();
        let ast_not = build_primary(pair_fn_not, 0).unwrap();
        assert!(matches!(ast_not, ExprAst::FnCall { ref name, .. } if name.local_name == "not"));

        // 10. Axis with and without predicate (lines 438-442, 450-454)
        let p_parent_pred = parse_path("parent::item[1]").unwrap();
        assert_eq!(&p_parent_pred.segments()[..], &["..(item)[1]"]);

        let p_parent_no_pred = parse_path("parent::item").unwrap();
        assert_eq!(&p_parent_no_pred.segments()[..], &["..(item)"]);

        let p_self_pred = parse_path("self::item[1]").unwrap();
        assert_eq!(&p_self_pred.segments()[..], &[".(item)[1]"]);

        let p_self_no_pred = parse_path("self::item").unwrap();
        assert_eq!(&p_self_no_pred.segments()[..], &[".(item)"]);

        // 11. Defensive error checks on inner-less AST builders (lines 140, 166, 225, 236, 300)
        let pair_axis = DfdlPestParser::parse(Rule::axis_specifier, "self::")
            .unwrap()
            .next()
            .unwrap();
        assert!(build_if_expr(pair_axis.clone(), 0).is_err());
        assert!(build_binary_chain(pair_axis.clone(), 0, |_| Ok(BinaryOp::Or)).is_err());
        assert!(build_primary(pair_axis.clone(), 0).is_err());
        assert!(build_literal(pair_axis.clone()).is_err());
        assert!(build_fn_call(pair_axis, 0).is_err());

        // 12. Expression containing path invokes build_path (lines 415-417)
        let ast_path = parse_expr("/foo/bar").unwrap();
        assert!(matches!(ast_path, ExprAst::Path(_)));

        let ast_path_rel = parse_expr("../sibling").unwrap();
        assert!(matches!(ast_path_rel, ExprAst::Path(_)));

        // 13. High-precision decimal literal without exponent preserves Decimal precision
        let ast_dec = parse_expr("1098491072963113850.743607693961454047").unwrap();
        assert_eq!(
            ast_dec,
            ExprAst::Literal(DfdlValue::Decimal(String::from(
                "1098491072963113850.743607693961454047"
            )))
        );
    }

    /// Verifies Wave C3 XPath 2.0 / DFDL v1.0 §18 grammar and path restrictions:
    /// decimal literals without exponents, keyword-prefixed element names,
    /// descendant-or-self rejection, namespace wildcards, chained predicates,
    /// and non-associative comparison operators.
    #[test]
    fn test_wave_c3_xpath_grammar_and_path_restrictions() {
        // Non-exponent numeric literals with a decimal point parse as Decimal so
        // binary Decimal arithmetic retains exact base-10 precision (e.g. 0.1 + 0.2 eq 0.3).
        let ast_dec_cmp = parse_expr("0.1 + 0.2 eq 0.3").unwrap();
        assert!(matches!(
            ast_dec_cmp,
            ExprAst::Binary {
                op: BinaryOp::Eq,
                ..
            }
        ));
        assert_eq!(
            parse_expr("0.1").unwrap(),
            ExprAst::Literal(DfdlValue::Decimal(String::from("0.1")))
        );

        // Identifier boundaries: element names starting with keyword prefixes
        // must parse as element paths rather than keywords followed by trailing junk.
        for elem_name in ["trueFlag", "notFound", "ifValue", "andMore"] {
            let parsed = parse_expr(elem_name).unwrap();
            assert!(
                matches!(parsed, ExprAst::Path(_)),
                "expected Path for identifier '{}', got {:?}",
                elem_name,
                parsed
            );
        }

        // Unsupported XPath features rejected at parse time:
        // - descendant axis ('//'), namespace wildcard ('ns:*'), stacked predicates ('a[1][2]') -> SchemaDefinition
        // - non-associative chained comparisons ('1 lt 2 lt 3') rejected by Pest grammar -> ExpressionError
        assert_eq!(
            parse_expr("//a").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_path("/root/ns:*").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_path("a[1][2]").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            parse_expr("1 lt 2 lt 3").unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );
    }

    /// Verifies parsing of nested XPath 2.0 comments `(: ... :)` inside expressions.
    ///
    /// Ensures Pest's recursive `COMMENT` rule strips arbitrarily nested comment blocks
    /// while rejecting unclosed nested comments with a parse error.
    ///
    /// # Normative References
    ///
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave_pu41_xpath_comments() {
        // Nested comment prefix must be ignored and yield the same AST as the bare expression.
        assert_eq!(
            parse_expr("(: outer (: inner :) still comment :) 1 + 2").unwrap(),
            parse_expr("1 + 2").unwrap()
        );
        // Unclosed outer comment (only inner `:)` closed) must fail to parse.
        assert!(parse_expr("(: outer (: inner :) 1").is_err());
    }

    /// Verifies distinction between static 1-based integer predicates, dynamic expression
    /// predicates, and `EOI` anchoring in `parse_path`.
    ///
    /// Ensures `[1]` and `[ 2 ]` populate `index_predicate` without creating a `predicate_ast`,
    /// `[1 + 1]` compiles a dynamic `predicate_ast`, and trailing tokens like `"a b"` fail.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_path_predicates_and_standalone_anchoring() {
        // Tight integer predicate `[1]` populates static `index_predicate` only.
        let p1 = parse_path("item[1]").unwrap();
        assert_eq!(p1.steps()[0].index_predicate, Some(1));
        assert!(p1.steps()[0].predicate_ast.is_none());

        // Whitespace-padded integer predicate `[ 2 ]` still resolves as static `index_predicate`.
        let p2 = parse_path("item[ 2 ]").unwrap();
        assert_eq!(p2.steps()[0].index_predicate, Some(2));
        assert!(p2.steps()[0].predicate_ast.is_none());

        // Non-literal arithmetic predicate `[1 + 1]` pre-compiles into `predicate_ast`.
        let p3 = parse_path("item[1 + 1]").unwrap();
        assert_eq!(p3.steps()[0].index_predicate, None);
        assert!(p3.steps()[0].predicate_ast.is_some());

        // Standalone path grammar must reject trailing tokens after a valid step.
        assert!(parse_path("a b").is_err());
    }

    /// Regression test for `AUD-008`: deeply nested parentheses, comments, unary chains,
    /// and oversized inputs must return `ImplementationLimit` without overflowing the stack,
    /// while string literals containing delimiter characters remain valid.
    #[test]
    fn test_aud008_expression_depth_and_length_limits() {
        let deep_parens = alloc::format!("{}1{}", "(".repeat(2000), ")".repeat(2000));
        assert_eq!(
            parse_expr(&deep_parens).unwrap_err().kind,
            DFDLErrorKind::ImplementationLimit
        );

        let deep_comments = alloc::format!("{}{} 1", "(:".repeat(2000), ":)".repeat(2000));
        assert_eq!(
            parse_expr(&deep_comments).unwrap_err().kind,
            DFDLErrorKind::ImplementationLimit
        );

        let deep_unary = alloc::format!("{}1", "-".repeat(2000));
        assert_eq!(
            parse_expr(&deep_unary).unwrap_err().kind,
            DFDLErrorKind::ImplementationLimit
        );

        let oversized = alloc::format!("'{}'", "a".repeat(MAX_EXPR_INPUT_BYTES + 1));
        assert_eq!(
            parse_expr(&oversized).unwrap_err().kind,
            DFDLErrorKind::ImplementationLimit
        );

        // Punctuation inside quoted string literals must not trigger nesting limits.
        let benign_str = alloc::format!("'{}'", "(".repeat(200));
        assert!(parse_expr(&benign_str).is_ok());
        let benign_comment_in_str = alloc::format!("'{}'", "(:".repeat(200));
        assert!(parse_expr(&benign_comment_in_str).is_ok());
    }
}
