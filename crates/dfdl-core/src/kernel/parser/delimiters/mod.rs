//! Delimiter tokenization and matching logic for the DFDL parser engine.
//!
//! Normative reference: [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152).

extern crate alloc;
use alloc::string::String;

use crate::error::DFDLResult;
use crate::infoset::{DfdlValue, InfosetBuilder};

use super::ParserEngine;
pub(crate) use crate::kernel::shared::delimiters::*;

impl<'a> ParserEngine<'a> {
    #[cfg(test)]
    pub(crate) fn evaluate_delimiter_str(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
    ) -> DFDLResult<String> {
        self.evaluate_property_str_at_with_namespaces(delim_str, builder, None, None)
    }

    /// Evaluates a DFDL delimiter property (`initiator` / `terminator` / `separator`) from SIR
    /// without allocating when static, validating runtime entity syntax when specified as an
    /// expression (§6.3.2, §18).
    pub(crate) fn evaluate_delim_sir_cow<'p>(
        &mut self,
        term: &crate::schema::semantic::SemanticTerm,
        prop_name: &'static str,
        static_raw: Option<&'p str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        let origin = crate::schema::semantic::ExprOrigin::DynamicProperty(prop_name);
        if let Some(ast) = self.schema.term_expr_ast(term.id, origin) {
            let ns = self.schema.term_origin_namespaces(term.id, origin);
            let val = self.evaluate_ast_at(ast, builder, None, Some(ns))?;
            crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name, &val,
            )?;
            return Ok(alloc::borrow::Cow::Owned(val));
        }
        Ok(alloc::borrow::Cow::Borrowed(static_raw.unwrap_or("")))
    }

    /// Directly evaluates a pre-compiled [`crate::expr::ast::ExprAst`] in the current parser execution context.
    pub(crate) fn evaluate_ast_at(
        &mut self,
        ast: &crate::expr::ast::ExprAst,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        let current_path = if ast.needs_infoset_doc() {
            builder.try_current_path_for_element(elem_name)?
        } else {
            crate::types::InfosetPath::root()
        };
        let val = self.with_expr_context(builder, &current_path, None, namespaces, |ctx| {
            crate::expr::eval_expr(ast, ctx)
        })?;
        let res = match val {
            DfdlValue::String(s) => s,
            other => alloc::format!("{}", other),
        };
        Ok(res)
    }

    /// Evaluates a property string that may be a `{ expr }`, with relative paths resolved from
    /// the element `elem_name` (not yet pushed on the builder) and namespaces when given.
    pub(crate) fn evaluate_property_str_at_with_namespaces(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        if delim_str.is_empty() {
            return Ok(alloc::string::String::new());
        }
        match crate::expr::PropertySyntax::parse(delim_str) {
            crate::expr::PropertySyntax::Literal(lit) => Ok(alloc::string::String::from(lit)),
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
            }
            crate::expr::PropertySyntax::Expression(inner) => {
                let ast = crate::expr::parse_expr(inner)?;
                self.evaluate_ast_at(&ast, builder, elem_name, namespaces)
            }
        }
    }
}

mod scanning;


#[cfg(test)]
mod tests;
