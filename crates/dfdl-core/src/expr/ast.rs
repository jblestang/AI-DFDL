//! Abstract Syntax Tree (AST) definitions and static analysis helpers for the DFDL Expression Language.
//!
//! # Architecture Role
//!
//! This module sits between the expression parser (`crate::expr::parser`) and the runtime
//! evaluator (`crate::expr::eval`) as well as compile-time schema validation passes:
//! - Parsing transforms `{ ... }` DFDL expression strings into an `ExprAst` tree allocated
//!   using `alloc` so `dfdl-core` remains `no_std`-compatible.
//! - Schema lowering and validation inspect `ExprAst` nodes statically (for example, to detect
//!   ambiguous path multiplicity or illegal `dfdl:occursCount` relative steps).
//! - Parser and unparser hot paths query lightweight AST predicates (`needs_infoset_doc`,
//!   `is_pure_local_or_self`, `needs_full_current_path`, `has_variable_or_property_ref`) before
//!   materializing expensive Infoset snapshots or full element paths.
//!
//! # Key Invariants
//!
//! - Expressions are immutable once parsed into `ExprAst`; runtime evaluation never mutates the AST.
//! - Path predicates inside `InfosetPath` use 1-based XPath/DFDL indexing (e.g. `[1]`).
//! - Static inspection helpers are conservative: whenever an expression *might* read the Infoset
//!   tree or depend on variables/properties, they return `true` so correctness is preserved.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Operators and Conditionals)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Expression Functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Base Expression Grammar and Semantics)

extern crate alloc;
use alloc::boxed::Box;
use alloc::vec::Vec;

use super::path::InfosetPath;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::types::QName;

/// Unary prefix operators supported in DFDL expressions.
///
/// Covers XPath 2.0 arithmetic unary signs (`+`, `-`) and logical negation (`not`),
/// evaluated according to DFDL numeric coercion and Effective Boolean Value (EBV) rules.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// Unary arithmetic identity (`+expr`).
    ///
    /// Preserves the numeric value of the operand after numeric type validation.
    Plus,
    /// Unary arithmetic negation (`-expr`).
    ///
    /// Negates numeric values (integer, decimal, float, or double), propagating signed-zero
    /// and `NaN` semantics for floating-point operands.
    Negate,
    /// Logical negation (`not expr`).
    ///
    /// Coerces the operand to its Effective Boolean Value (EBV) and inverts the boolean result.
    /// Note that in XPath/DFDL syntax this corresponds to `fn:not(...)` as well as unary logical
    /// negation forms accepted by the parser.
    Not,
}

/// Binary infix operators supported in DFDL expressions.
///
/// Includes arithmetic, value/node comparison, and short-circuiting logical connectives
/// defined by the DFDL 1.0 subset of XPath 2.0.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// Arithmetic addition (`+`).
    ///
    /// Performs numeric promotion across `xs:integer`, `xs:decimal`, `xs:float`, and `xs:double`.
    Add,
    /// Arithmetic subtraction (`-`).
    ///
    /// Subtracts the right-hand numeric operand from the left-hand numeric operand.
    Sub,
    /// Arithmetic multiplication (`*`).
    ///
    /// Multiplies two numeric operands using XPath 2.0 numeric promotion rules.
    Mul,
    /// Numeric division (`div`).
    ///
    /// Returns a floating-point or decimal quotient rather than truncating to an integer
    /// (use `IDiv` for truncating integer division).
    Div,
    /// Truncating integer division (`idiv`).
    ///
    /// Divides two numeric operands and truncates the quotient toward zero as an integer.
    IDiv,
    /// Modulo / remainder operator (`mod`).
    ///
    /// Computes the remainder after truncating division; the result takes the sign of the
    /// dividend per XPath 2.0 rules.
    Mod,
    /// Equality comparison (`=`).
    ///
    /// Compares scalar values (with numeric promotion where applicable) and yields `xs:boolean`.
    Eq,
    /// Inequality comparison (`!=`).
    ///
    /// Returns the logical negation of `Eq` for comparable scalar operands.
    Ne,
    /// Strictly less-than comparison (`<`).
    ///
    /// Orders numeric, string, date/time, or boolean values per XPath 2.0 comparison rules.
    Lt,
    /// Less-than-or-equal comparison (`<=`).
    ///
    /// Returns `true` when the left operand orders before or equal to the right operand.
    Le,
    /// Strictly greater-than comparison (`>`).
    ///
    /// Orders numeric, string, date/time, or boolean values per XPath 2.0 comparison rules.
    Gt,
    /// Greater-than-or-equal comparison (`>=`).
    ///
    /// Returns `true` when the left operand orders after or equal to the right operand.
    Ge,
    /// Logical conjunction (`and`).
    ///
    /// Coerces operands to Effective Boolean Value (EBV) and short-circuits if the left operand
    /// evaluates to `false`.
    And,
    /// Logical disjunction (`or`).
    ///
    /// Coerces operands to Effective Boolean Value (EBV) and short-circuits if the left operand
    /// evaluates to `true`.
    Or,
}

/// Abstract Syntax Tree (AST) node representing a compiled DFDL expression.
///
/// Produced by `crate::expr::parse_expr` and consumed by both compile-time schema analysis
/// and runtime expression evaluation across parser/unparser contexts.
///
/// # Normative References
///
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
#[derive(Debug, Clone, PartialEq)]
pub enum ExprAst {
    /// Constant literal value (integer, decimal, double, string, or boolean).
    ///
    /// Never accesses the Infoset document or external variables.
    Literal(DfdlValue),
    /// DFDL variable reference (e.g., `$var`, `$ns:var`, or Clark-expanded `$QName`).
    ///
    /// Resolved against the active variable map in scope, including `dfdl:newVariableInstance`
    /// and `dfdl:setVariable` bindings.
    Variable(QName),
    /// Infoset location path reference (e.g., `../header/len`, `/root/body`, or `.`).
    ///
    /// Resolved relative to the current Infoset evaluation node (or document root for absolute
    /// paths) using 1-based predicate indexing where specified.
    Path(InfosetPath),
    /// Conditional `if (cond) then A else B` expression node.
    ///
    /// Evaluates `cond` to its Effective Boolean Value first and only evaluates the selected
    /// branch (`then_expr` or `else_expr`).
    IfThenElse {
        /// Condition sub-expression coerced to an Effective Boolean Value (`xs:boolean`).
        cond: Box<ExprAst>,
        /// Branch expression evaluated and returned when `cond` is `true`.
        then_expr: Box<ExprAst>,
        /// Branch expression evaluated and returned when `cond` is `false`.
        else_expr: Box<ExprAst>,
    },
    /// Unary prefix operation node (`+expr`, `-expr`, or `not expr`).
    Unary {
        /// Unary operator applied to `expr`.
        op: UnaryOp,
        /// Operand sub-expression.
        expr: Box<ExprAst>,
    },
    /// Binary infix operation node (`left op right`).
    Binary {
        /// Binary arithmetic, comparison, or logical operator.
        op: BinaryOp,
        /// Left-hand operand sub-expression (evaluated first for short-circuiting ops).
        left: Box<ExprAst>,
        /// Right-hand operand sub-expression.
        right: Box<ExprAst>,
    },
    /// Function invocation node (e.g., `fn:concat(a, b)` or `dfdl:valueLength(., 'bytes')`).
    FnCall {
        /// Qualified function name (namespace URI/prefix plus local function name).
        name: QName,
        /// Positional argument sub-expressions evaluated left-to-right before dispatch.
        args: Vec<ExprAst>,
    },
}

impl ExprAst {
    /// Returns `true` if evaluating this expression AST may access the active Infoset document.
    ///
    /// Expressions consisting only of literals, variable references, scalar arithmetic,
    /// bitstream lookahead (`dfdlx:lookAhead`), occurs indexing (`dfdl:occursIndex`), or standard
    /// scalar string functions do not require the active Infoset document. Gating document creation
    /// behind this check avoids expensive deep-cloning of in-progress Infoset trees and skipping
    /// full element path construction on hot parser paths.
    ///
    /// # Arguments
    ///
    /// - `&self`: The compiled expression AST node to inspect recursively.
    ///
    /// # Returns
    ///
    /// `true` if evaluation may inspect any Infoset node, element metadata, or schema property
    /// tied to the current evaluation node; `false` if evaluation only depends on literals,
    /// variables, and pure scalar arguments.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[must_use]
    pub fn needs_infoset_doc(&self) -> bool {
        match self {
            // Literals and `$var` lookups resolve without touching the Infoset tree.
            Self::Literal(_) | Self::Variable(_) => false,
            // Any path expression (`.` or `..` or `/root/...` or `sibling`) requires Infoset access.
            Self::Path(_) => true,
            // Conditionals are evaluated conservatively across condition and both branches.
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                // Any sub-expression requiring the Infoset forces document availability.
                cond.needs_infoset_doc()
                    || then_expr.needs_infoset_doc()
                    || else_expr.needs_infoset_doc()
            }
            // Unary operators inherit Infoset dependency from their single operand.
            Self::Unary { expr, .. } => expr.needs_infoset_doc(),
            // Binary operators require the Infoset if either operand does.
            Self::Binary { left, right, .. } => {
                left.needs_infoset_doc() || right.needs_infoset_doc()
            }
            Self::FnCall { name, args } => {
                // Functions that inspect the element tree even without explicit path arguments:
                // - Node/facet checks (`checkConstraints`, `nilled`, `property`, `namespace-uri`, `local-name`)
                // - Sequence/length queries (`count`, `exists`, `empty`, `valueLength`, `contentLength`)
                // - Zero-argument `fn:string()` / `fn:string-length()`, which implicitly target `.`
                if name.local_name == "checkConstraints"
                    || name.local_name == "count"
                    || name.local_name == "exists"
                    || name.local_name == "empty"
                    || name.local_name == "valueLength"
                    || name.local_name == "contentLength"
                    || name.local_name == "namespace-uri"
                    || name.local_name == "local-name"
                    || name.local_name == "nilled"
                    || name.local_name == "property"
                    || (args.is_empty()
                        && matches!(name.local_name.as_str(), "string" | "string-length"))
                {
                    return true;
                }
                // Otherwise, only require the Infoset if any function argument requires it.
                args.iter().any(|arg| arg.needs_infoset_doc())
            }
        }
    }

    /// Returns `true` if this expression only references direct unindexed child/sibling names
    /// (plus literals, variables, and pure scalar operations), requiring no multi-step navigation,
    /// `.` / `..` axis traversal, absolute rooting, or predicate indexing.
    ///
    /// Despite the historical method name, note that a bare self path (`.`) intentionally
    /// returns `false` because `.` inspects the current node itself rather than a named direct
    /// child/sibling step.
    ///
    /// # Arguments
    ///
    /// - `&self`: The compiled expression AST node to inspect recursively.
    ///
    /// # Returns
    ///
    /// `true` when every path node in the AST is a single relative, unpredicated, non-`.`/`..`
    /// step and no node-inspecting built-in functions are called; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    #[must_use]
    pub fn is_pure_local_or_self(&self) -> bool {
        match self {
            // Literals and variables do not perform path navigation.
            Self::Literal(_) | Self::Variable(_) => true,
            Self::Path(path) => {
                // Accept only a relative, single-step named element reference without predicates
                // or `.`/`..` axis markers (e.g., `fieldA` or `ms:WordFormat`).
                !path.is_absolute()
                    && matches!(
                        path.steps(),
                        [step]
                            if step.index_predicate.is_none()
                                && step.predicate_expr.is_none()
                                && !step.is_parent()
                                && !step.is_self()
                    )
            }
            // Conditionals satisfy the property only if condition and both branches do.
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                cond.is_pure_local_or_self()
                    && then_expr.is_pure_local_or_self()
                    && else_expr.is_pure_local_or_self()
            }
            // Unary operators delegate to their operand.
            Self::Unary { expr, .. } => expr.is_pure_local_or_self(),
            // Binary operators satisfy the property when both sides do.
            Self::Binary { left, right, .. } => {
                left.is_pure_local_or_self() && right.is_pure_local_or_self()
            }
            Self::FnCall { name, args } => {
                // Built-ins that inspect node identity, multiplicity, length, constraints,
                // schema properties, or implicit `.` context disqualifies pure-local status.
                if name.local_name == "checkConstraints"
                    || name.local_name == "count"
                    || name.local_name == "exists"
                    || name.local_name == "empty"
                    || name.local_name == "valueLength"
                    || name.local_name == "contentLength"
                    || name.local_name == "namespace-uri"
                    || name.local_name == "local-name"
                    || name.local_name == "nilled"
                    || name.local_name == "property"
                    || (args.is_empty()
                        && matches!(name.local_name.as_str(), "string" | "string-length"))
                {
                    return false;
                }
                // Pure scalar functions (e.g., `fn:concat`, `dfdlx:lookAhead`) preserve locality
                // when all of their argument sub-expressions are pure local.
                args.iter().all(|arg| arg.is_pure_local_or_self())
            }
        }
    }

    /// Returns `true` if evaluating this expression AST requires constructing the full current path.
    ///
    /// Parser hot paths (`evaluate_asserts`, `evaluate_discriminator`,
    /// `evaluate_length_property_slow`, `resolve_element_max_occurs`, `try_parse_ivc`) use this
    /// predicate to skip allocating and joining the current Infoset path vector when an expression
    /// only touches literals, variables, or pure bitstream/scalar functions.
    ///
    /// # Arguments
    ///
    /// - `&self`: The compiled expression AST node to inspect.
    ///
    /// # Returns
    ///
    /// `true` iff `self.needs_infoset_doc()` is `true`.
    #[must_use]
    pub fn needs_full_current_path(&self) -> bool {
        // Full current-path construction is gated by the exact same Infoset-access criteria.
        self.needs_infoset_doc()
    }

    /// Returns `true` if evaluating this AST reads any DFDL variable (`$var`) or calls `dfdl:property`.
    ///
    /// Used by `dfdl:outputValueCalc` (OVC) deferred evaluation in `eval_ovc_for_path` to detect
    /// whether variable scoping (`dfdl:newVariableInstance` / `dfdl:setVariable`) or contextual
    /// schema property lookups must be preserved or re-evaluated rather than assuming pure path
    /// dependence.
    ///
    /// # Arguments
    ///
    /// - `&self`: The compiled expression AST node to inspect recursively.
    ///
    /// # Returns
    ///
    /// `true` if any sub-expression, path step predicate, or function argument references a
    /// `Variable` or calls `dfdl:property`; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[must_use]
    #[doc(hidden)]
    pub fn has_variable_or_property_ref(&self) -> bool {
        match self {
            // Direct variable reference (`$var` or `$ns:var`).
            Self::Variable(_) => true,
            // Constants cannot depend on variables or DFDL properties.
            Self::Literal(_) => false,
            // Inspect dynamic predicates inside each path step (e.g., `item[$idx]`).
            Self::Path(path) => path.steps().iter().any(|s| {
                if let Some(ast) = s.predicate_ast.as_deref() {
                    // Fast path: reuse the pre-parsed predicate AST attached during path parsing.
                    ast.has_variable_or_property_ref()
                } else {
                    // Fallback: parse raw `predicate_expr` text if no cached AST is present;
                    // invalid predicate syntax evaluates to `false` here and fails during eval.
                    s.predicate_expr.as_deref().is_some_and(|pred| {
                        super::parse_expr(pred).is_ok_and(|ast| ast.has_variable_or_property_ref())
                    })
                }
            }),
            // Check condition and both branches of conditional expressions.
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                cond.has_variable_or_property_ref()
                    || then_expr.has_variable_or_property_ref()
                    || else_expr.has_variable_or_property_ref()
            }
            // Check unary operand.
            Self::Unary { expr, .. } => expr.has_variable_or_property_ref(),
            // Check both binary operands.
            Self::Binary { left, right, .. } => {
                left.has_variable_or_property_ref() || right.has_variable_or_property_ref()
            }
            // Match `dfdl:property` by local name, or recurse into function call arguments.
            Self::FnCall { name, args } => {
                name.local_name == "property" || args.iter().any(Self::has_variable_or_property_ref)
            }
        }
    }
}

/// Unit tests for `ExprAst` static analysis predicates (`needs_infoset_doc`,
/// `is_pure_local_or_self`, and `needs_full_current_path`).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `ExprAst::needs_infoset_doc` distinguishes pure scalar/variable/lookahead
    /// expressions from path- or node-inspecting expressions.
    ///
    /// # Cases Covered
    ///
    /// - Literals, `$var` references, and arithmetic over them return `false`.
    /// - `dfdlx:lookAhead` with literal arguments returns `false`.
    /// - Relative paths (`../header/len`), binary ops containing paths, and `dfdl:checkConstraints`
    ///   return `true`.
    #[test]
    fn test_needs_infoset_doc_detection() {
        // Arrange & Assert: literals and variables do not need the Infoset document.
        let lit = ExprAst::Literal(DfdlValue::Int(42));
        assert!(!lit.needs_infoset_doc());

        let var = ExprAst::Variable(QName::local("my_var"));
        assert!(!var.needs_infoset_doc());

        // Act & Assert: arithmetic between variables and literals does not need the document.
        let bin = ExprAst::Binary {
            op: BinaryOp::Add,
            left: Box::new(lit.clone()),
            right: Box::new(var),
        };
        assert!(!bin.needs_infoset_doc());

        // Act & Assert: bitstream-only function call without doc inspection (`dfdlx:lookAhead`).
        let fn_la = ExprAst::FnCall {
            name: QName::with_namespace("urn:dfdlx", "lookAhead", Some("dfdlx")),
            args: alloc::vec![lit.clone(), ExprAst::Literal(DfdlValue::Int(8))],
        };
        assert!(!fn_la.needs_infoset_doc());

        // Act & Assert: path expressions always need the Infoset document.
        let path = ExprAst::Path(InfosetPath::parse("../header/len"));
        assert!(path.needs_infoset_doc());

        // Act & Assert: binary expressions containing a path propagate the requirement.
        let bin_with_path = ExprAst::Binary {
            op: BinaryOp::Add,
            left: Box::new(lit),
            right: Box::new(path),
        };
        assert!(bin_with_path.needs_infoset_doc());

        // Act & Assert: zero-arg node constraint inspection (`dfdl:checkConstraints`) needs doc.
        let cc = ExprAst::FnCall {
            name: QName::with_namespace("urn:dfdl", "checkConstraints", Some("dfdl")),
            args: alloc::vec![],
        };
        assert!(cc.needs_infoset_doc());
    }

    /// Verifies `ExprAst::is_pure_local_or_self` and `ExprAst::needs_full_current_path` across
    /// self, sibling, prefixed, multi-step, parent-axis, 1-based indexed, and binary AST forms.
    ///
    /// # Cases Covered
    ///
    /// - `.` returns `false` for `is_pure_local_or_self` (self axis) and `true` for
    ///   `needs_full_current_path`.
    /// - Unprefixed (`fieldA`) and prefixed (`ms:WordFormat`) single sibling steps return `true`.
    /// - Multi-step (`header/len`), parent (`../len`), and 1-based indexed (`item[1]`) paths
    ///   return `false`.
    /// - Binary comparisons wrapping a pure-local path and a literal preserve `true`.
    #[test]
    fn test_is_pure_local_or_self() {
        // Assert: `.` is excluded by `!step.is_self()` while still needing the current path.
        let self_node = ExprAst::Path(InfosetPath::parse("."));
        assert!(!self_node.is_pure_local_or_self());
        assert!(self_node.needs_full_current_path());

        // Assert: single unprefixed child/sibling step is pure local.
        let sibling = ExprAst::Path(InfosetPath::parse("fieldA"));
        assert!(sibling.is_pure_local_or_self());
        assert!(sibling.needs_full_current_path());

        // Assert: single namespace-prefixed child/sibling step is also pure local.
        let prefixed_sibling = ExprAst::Path(InfosetPath::parse("ms:WordFormat"));
        assert!(prefixed_sibling.is_pure_local_or_self());
        assert!(prefixed_sibling.needs_full_current_path());

        // Assert: multi-step downward navigation disqualifies pure-local status.
        let multi_step = ExprAst::Path(InfosetPath::parse("header/len"));
        assert!(!multi_step.is_pure_local_or_self());
        assert!(multi_step.needs_full_current_path());

        // Assert: upward parent-axis (`..`) navigation disqualifies pure-local status.
        let parent_step = ExprAst::Path(InfosetPath::parse("../len"));
        assert!(!parent_step.is_pure_local_or_self());
        assert!(parent_step.needs_full_current_path());

        // Assert: 1-based predicate indexing (`[1]`) disqualifies pure-local status.
        let indexed_step = ExprAst::Path(InfosetPath::parse("item[1]"));
        assert!(!indexed_step.is_pure_local_or_self());
        assert!(indexed_step.needs_full_current_path());

        // Act & Assert: binary equality between a pure-local path and literal stays pure local.
        let comp = ExprAst::Binary {
            op: BinaryOp::Eq,
            left: Box::new(prefixed_sibling),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(0))),
        };
        assert!(comp.is_pure_local_or_self());
        assert!(comp.needs_full_current_path());
    }
}
