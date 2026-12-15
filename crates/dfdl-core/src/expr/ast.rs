//! Abstract Syntax Tree (AST) definitions for DFDL Expression Language.
//!
//! Follows DFDL 1.0 Specification §18. Defines literals, operators, variables,
//! function calls, conditional if-then-else, and relative/absolute path expressions.
//!
//! Normative reference: [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215), [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221), [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [XPath 2.0](https://www.w3.org/TR/xpath20/).

extern crate alloc;
use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::infoset::value::DfdlValue;
use crate::types::{InfosetPath, QName};

/// Unary operators supported in DFDL expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// Arithmetic identity (`+`).
    Plus,
    /// Arithmetic negation (`-`).
    Negate,
    /// Logical negation (`not`).
    Not,
}

/// Binary operators supported in DFDL expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// Arithmetic addition (`+`).
    Add,
    /// Arithmetic subtraction (`-`).
    Sub,
    /// Arithmetic multiplication (`*`).
    Mul,
    /// Floating point / number division (`div`).
    Div,
    /// Integer division (`idiv`).
    IDiv,
    /// Modulo operator (`mod`).
    Mod,
    /// Equality comparison (`=`).
    Eq,
    /// Inequality comparison (`!=`).
    Ne,
    /// Less than (`<`).
    Lt,
    /// Less than or equal (`<=`).
    Le,
    /// Greater than (`>`).
    Gt,
    /// Greater than or equal (`>=`).
    Ge,
    /// Logical AND (`and`).
    And,
    /// Logical OR (`or`).
    Or,
}

/// Abstract Syntax Tree node for a compiled DFDL expression.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprAst {
    /// Constant literal value.
    Literal(DfdlValue),
    /// Variable reference (e.g. `$var` or `$ns:var`).
    Variable(QName),
    /// Infoset path reference (e.g. `../header/len` or `/root/body`).
    Path(InfosetPath),
    /// Conditional if-then-else expression node (`if (cond) then A else B`).
    IfThenElse {
        /// Condition expression evaluated to boolean.
        cond: Box<ExprAst>,
        /// Result expression evaluated if condition is true.
        then_expr: Box<ExprAst>,
        /// Result expression evaluated if condition is false.
        else_expr: Box<ExprAst>,
    },
    /// Unary operation node.
    Unary {
        /// Operator kind.
        op: UnaryOp,
        /// Operand expression.
        expr: Box<ExprAst>,
    },
    /// Binary operation node.
    Binary {
        /// Operator kind.
        op: BinaryOp,
        /// Left-hand operand.
        left: Box<ExprAst>,
        /// Right-hand operand.
        right: Box<ExprAst>,
    },
    /// Function invocation node (e.g., `fn:concat(a, b)`).
    FnCall {
        /// Qualified function name.
        name: QName,
        /// Function argument expressions.
        args: Vec<ExprAst>,
    },
}

impl ExprAst {
    /// Returns `true` if evaluating this expression AST may access the active Infoset document.
    ///
    /// Expressions consisting only of literals, variable references, scalar arithmetic,
    /// bitstream lookahead (`dfdlx:lookAhead`), occurs indexing (`dfdl:occursIndex`), or standard
    /// scalar string functions do not require the active Infoset document. Gating document creation
    /// behind this check avoids expensive deep-cloning of in-progress Infoset trees.
    #[must_use]
    pub fn needs_infoset_doc(&self) -> bool {
        match self {
            Self::Literal(_) | Self::Variable(_) => false,
            Self::Path(_) => true,
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                cond.needs_infoset_doc()
                    || then_expr.needs_infoset_doc()
                    || else_expr.needs_infoset_doc()
            }
            Self::Unary { expr, .. } => expr.needs_infoset_doc(),
            Self::Binary { left, right, .. } => {
                left.needs_infoset_doc() || right.needs_infoset_doc()
            }
            Self::FnCall { name, args } => {
                // Functions that inspect the element tree even without explicit path arguments:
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
                args.iter().any(|arg| arg.needs_infoset_doc())
            }
        }
    }

    /// Returns `true` if this expression only references local siblings or self, requiring no multi-step navigation, parent steps, or array indexing.
    #[must_use]
    pub fn is_pure_local_or_self(&self) -> bool {
        match self {
            Self::Literal(_) | Self::Variable(_) => true,
            Self::Path(path) => {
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
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                cond.is_pure_local_or_self()
                    && then_expr.is_pure_local_or_self()
                    && else_expr.is_pure_local_or_self()
            }
            Self::Unary { expr, .. } => expr.is_pure_local_or_self(),
            Self::Binary { left, right, .. } => {
                left.is_pure_local_or_self() && right.is_pure_local_or_self()
            }
            Self::FnCall { name, args } => {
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
                args.iter().all(|arg| arg.is_pure_local_or_self())
            }
        }
    }

    /// Returns `true` if evaluating this expression AST requires constructing the full current path.
    #[must_use]
    pub fn needs_full_current_path(&self) -> bool {
        self.needs_infoset_doc()
    }

    /// Returns `true` if evaluating this AST reads any DFDL variable or calls `dfdl:property`.
    #[must_use]
    pub(crate) fn has_variable_or_property_ref(&self) -> bool {
        match self {
            Self::Variable(_) => true,
            Self::Literal(_) => false,
            Self::Path(path) => path.steps().iter().any(|s| {
                if let Some(ast) = s.predicate_ast.as_deref() {
                    ast.has_variable_or_property_ref()
                } else {
                    s.predicate_expr.as_deref().is_some_and(|pred| {
                        super::parse_expr(pred).is_ok_and(|ast| ast.has_variable_or_property_ref())
                    })
                }
            }),
            Self::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                cond.has_variable_or_property_ref()
                    || then_expr.has_variable_or_property_ref()
                    || else_expr.has_variable_or_property_ref()
            }
            Self::Unary { expr, .. } => expr.has_variable_or_property_ref(),
            Self::Binary { left, right, .. } => {
                left.has_variable_or_property_ref() || right.has_variable_or_property_ref()
            }
            Self::FnCall { name, args } => {
                name.local_name == "property" || args.iter().any(Self::has_variable_or_property_ref)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_needs_infoset_doc_detection() {
        // Literals and variables do not need the document
        let lit = ExprAst::Literal(DfdlValue::Int(42));
        assert!(!lit.needs_infoset_doc());

        let var = ExprAst::Variable(QName::local("my_var"));
        assert!(!var.needs_infoset_doc());

        // Arithmetic between variables and literals does not need doc
        let bin = ExprAst::Binary {
            op: BinaryOp::Add,
            left: Box::new(lit.clone()),
            right: Box::new(var),
        };
        assert!(!bin.needs_infoset_doc());

        // Function call without doc inspection (e.g. lookAhead)
        let fn_la = ExprAst::FnCall {
            name: QName::with_namespace("urn:dfdlx", "lookAhead", Some("dfdlx")),
            args: alloc::vec![lit.clone(), ExprAst::Literal(DfdlValue::Int(8))],
        };
        assert!(!fn_la.needs_infoset_doc());

        // Path expressions ALWAYS need doc
        let path = ExprAst::Path(InfosetPath::parse("../header/len"));
        assert!(path.needs_infoset_doc());

        // Binary with path needs doc
        let bin_with_path = ExprAst::Binary {
            op: BinaryOp::Add,
            left: Box::new(lit),
            right: Box::new(path),
        };
        assert!(bin_with_path.needs_infoset_doc());

        // checkConstraints needs doc
        let cc = ExprAst::FnCall {
            name: QName::with_namespace("urn:dfdl", "checkConstraints", Some("dfdl")),
            args: alloc::vec![],
        };
        assert!(cc.needs_infoset_doc());
    }

    #[test]
    fn test_is_pure_local_or_self() {
        let self_node = ExprAst::Path(InfosetPath::parse("."));
        assert!(!self_node.is_pure_local_or_self());
        assert!(self_node.needs_full_current_path());

        let sibling = ExprAst::Path(InfosetPath::parse("fieldA"));
        assert!(sibling.is_pure_local_or_self());
        assert!(sibling.needs_full_current_path());

        let prefixed_sibling = ExprAst::Path(InfosetPath::parse("ms:WordFormat"));
        assert!(prefixed_sibling.is_pure_local_or_self());
        assert!(prefixed_sibling.needs_full_current_path());

        let multi_step = ExprAst::Path(InfosetPath::parse("header/len"));
        assert!(!multi_step.is_pure_local_or_self());
        assert!(multi_step.needs_full_current_path());

        let parent_step = ExprAst::Path(InfosetPath::parse("../len"));
        assert!(!parent_step.is_pure_local_or_self());
        assert!(parent_step.needs_full_current_path());

        let indexed_step = ExprAst::Path(InfosetPath::parse("item[1]"));
        assert!(!indexed_step.is_pure_local_or_self());
        assert!(indexed_step.needs_full_current_path());

        let comp = ExprAst::Binary {
            op: BinaryOp::Eq,
            left: Box::new(prefixed_sibling),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(0))),
        };
        assert!(comp.is_pure_local_or_self());
        assert!(comp.needs_full_current_path());
    }
}
