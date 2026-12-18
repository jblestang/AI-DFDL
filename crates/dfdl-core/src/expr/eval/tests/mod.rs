//! Unit test harness for DFDL 1.0 and XPath 2.0 expression evaluation.
//!
//! # Architecture Role
//!
//! Serves as the root test module (`crate::expr::eval::tests`) for the evaluator in
//! `crates/dfdl-core/src/expr/eval`. It provides a shared test prelude (`pub(super) use ...`)
//! exposing internal evaluator entrypoints, helpers, AST types, and synthetic infoset builders
//! to six focused test submodules:
//! - `arithmetic`: Exact `xs:decimal` / IEEE 754 arithmetic, rounding, division, and overflow guards.
//! - `casts_and_edges`: Type promotions, Effective Boolean Value, `outputValueCalc`, and schema/calendar edges.
//! - `extended`: Extended built-in functions, math edge cases, and error-branch coverage.
//! - `functions`: `ExprContext` builders, DFDL/XPath built-ins, and Daffodil interoperability functions.
//! - `operators`: Binary and unary operator evaluation across numeric, string, boolean, and binary values.
//! - `paths_and_vars`: Infoset path navigation states (`Value`, `Empty`, `NoValue`, absent) and variable scoping.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL expression language
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL functions
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Constructor functions
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Core expression subset
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Expression evaluation, type promotion, and functions
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in simple datatypes

// Relax strict panic, indexing, and unchecked arithmetic lints within unit-test assertions only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Re-export the parent evaluator module and its internal submodules for child test suites.
pub(super) use super::*;
pub(super) use super::context::*;
pub(super) use super::functions::*;
pub(super) use super::helpers::*;
pub(super) use super::navigation::*;
pub(super) use super::operators::*;
// Re-export expression AST nodes, infoset tree fixtures, qualified names, and `no_std` heap allocation.
pub(super) use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
pub(super) use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};use crate::types::QName;
pub(super) use alloc::boxed::Box;


/// Tests for numeric arithmetic, exact `xs:decimal` rounding, division/NaN rules, and coercion.
mod arithmetic;
/// Tests for constructor casts, type promotions, `outputValueCalc`, namespaces, and calendar edges.
mod casts_and_edges;
/// Tests for extended mathematical functions, conversions, and defensive error branches.
mod extended;
/// Tests for `ExprContext` builders and built-in DFDL/XPath/Daffodil functions.
mod functions;
/// Tests for binary/unary expression operators and value comparisons.
mod operators;
/// Tests for infoset path resolution across element states and variable lookup scoping.
mod paths_and_vars;
