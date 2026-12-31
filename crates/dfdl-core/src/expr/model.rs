//! Core DFDL expression AST and Infoset path data model.
//!
//! Co-locating `ExprAst` and `InfosetPath` (along with their supporting enums and structs)
//! in a leaf module eliminates the mutual dependency cycles `expr::ast <-> expr::path` and
//! `expr::parser <-> expr::path` while preserving all existing public re-exports under
//! `crate::expr::ast` and `crate::expr::path`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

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

/// Path navigation axis for an XPath / DFDL path step.
///
/// DFDL restricts path expressions to downward child steps, upward parent steps, and
/// self-context references; downward wildcard axes such as `descendant-or-self` (`//`)
/// are prohibited by the DFDL expression subset.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathAxis {
    /// Default child axis (`child::` or bare element name).
    #[default]
    Child,
    /// Parent axis (`parent::` or `..` / `..(name)`).
    Parent,
    /// Self axis (`self::` or `.` / `.(name)`).
    SelfAxis,
}

/// Target node test in a DFDL / XPath path step.
///
/// Captures the syntactic form of the step target (unprefixed name, prefixed QName,
/// Clark-notated `{uri}local`, wildcard `*`, current node `.`, or parent node `..`)
/// without eagerly resolving XML prefixes against a namespace scope.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, Eq)]
pub enum StepTarget {
    /// Unprefixed element name (for example `item`), resolved according to `UnqualifiedPathStepPolicy`.
    Unprefixed(String),
    /// Prefixed element name (for example `ex:item`).
    Prefixed {
        /// Lexical element namespace prefix (for example `"ex"`).
        prefix: String,
        /// Element local name (for example `"item"`).
        local: String,
        /// Full raw target string `prefix:local` preserved for canonical formatting.
        raw: String,
    },
    /// Clark-notated element name (for example `{urn:test}item`) carrying an explicit namespace URI.
    Clark {
        /// Target namespace URI inside `{...}`.
        uri: String,
        /// Target local name following `}`.
        local: String,
        /// Full raw target string `{uri}local` preserved for canonical formatting.
        raw: String,
    },
    /// Shared compiled/infoset `QName` step avoiding per-step `String` allocations (`Arc` clone).
    QName(QName),
    /// Wildcard step (`*`) matching any child element regardless of name.
    Wildcard,
    /// Current element self-reference (`.`).
    SelfNode,
    /// Parent element reference (`..`).
    ParentNode,
}

/// Structural equality on `StepTarget` with cross-representation matching for `StepTarget::QName`.
///
/// Allows compiled `StepTarget::QName` steps to compare equal symmetrically against
/// `StepTarget::Unprefixed` (when `namespace` is `None`) and `StepTarget::Clark` (when
/// `namespace` URI and `local_name` match). `StepTarget::Prefixed` is intentionally not
/// equated with `StepTarget::QName` because lexical prefix equality alone is insufficient
/// without in-scope namespace resolution.
impl PartialEq for StepTarget {
    /// Returns `true` when both step targets represent the same syntactic or expanded node test.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unprefixed(a), Self::Unprefixed(b)) => a == b,
            (Self::QName(a), Self::QName(b)) => a == b,
            // Match unnamespaced `QName` symmetrically with `Unprefixed`.
            (Self::QName(q), Self::Unprefixed(s)) | (Self::Unprefixed(s), Self::QName(q)) => {
                q.namespace.is_none() && q.local_name == *s
            }
            // Match namespaced `QName` symmetrically with explicit Clark `{uri}local`.
            (Self::QName(q), Self::Clark { uri, local, .. })
            | (Self::Clark { uri, local, .. }, Self::QName(q)) => {
                q.namespace.as_deref() == Some(uri.as_str()) && q.local_name == *local
            }
            (
                Self::Prefixed {
                    prefix: p1,
                    local: l1,
                    raw: r1,
                },
                Self::Prefixed {
                    prefix: p2,
                    local: l2,
                    raw: r2,
                },
            ) => p1 == p2 && l1 == l2 && r1 == r2,
            (
                Self::Clark {
                    uri: u1,
                    local: l1,
                    raw: r1,
                },
                Self::Clark {
                    uri: u2,
                    local: l2,
                    raw: r2,
                },
            ) => u1 == u2 && l1 == l2 && r1 == r2,
            (Self::Wildcard, Self::Wildcard)
            | (Self::SelfNode, Self::SelfNode)
            | (Self::ParentNode, Self::ParentNode) => true,
            _ => false,
        }
    }
}

/// A structured step in an `InfosetPath`.
///
/// Combines a navigation `PathAxis`, a `StepTarget` node test, an optional 1-based static
/// integer index predicate (e.g., `[1]`), an optional dynamic predicate expression string,
/// and an optional pre-parsed predicate `ExprAst` cache.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone)]
pub struct PathStep {
    /// Navigation axis (`Child`, `Parent`, or `SelfAxis`).
    pub axis: PathAxis,
    /// Target node test (`Unprefixed`, `Prefixed`, `Clark`, `Wildcard`, `SelfNode`, or `ParentNode`).
    pub target: StepTarget,
    /// Optional 1-based array occurrence index when the predicate is a static integer literal (e.g., `[1]`).
    pub index_predicate: Option<usize>,
    /// Optional raw predicate expression string when present (excluding outer `[` and `]`).
    pub predicate_expr: Option<String>,
    /// Pre-parsed predicate AST populated by `crate::expr::parser::parse_path` to avoid runtime re-parsing.
    ///
    /// Excluded from `PartialEq` because it is a derived cache of `predicate_expr`.
    pub predicate_ast: Option<Box<ExprAst>>,
}

/// Structural equality on `PathStep`, ignoring the derived `predicate_ast` cache.
impl PartialEq for PathStep {
    /// Compares `axis`, `target`, `index_predicate`, and `predicate_expr`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.axis == other.axis
            && self.target == other.target
            && self.index_predicate == other.index_predicate
            && self.predicate_expr == other.predicate_expr
    }
}

/// Marks `PathStep` as a total equivalence relation; reflexivity holds because `PartialEq` ignores `predicate_ast`.
impl Eq for PathStep {}

/// Structured path navigating the DFDL Infoset tree.
///
/// Represents either an absolute path rooted at the Document Information Item (`/`) or
/// a relative path evaluated from the current context Element Information Item.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InfosetPath {
    /// Ordered sequence of path steps from root or context element.
    pub(super) steps: Vec<PathStep>,
    /// `true` when anchored at the Infoset document root (`/`), `false` when relative.
    pub(super) is_absolute: bool,
}
