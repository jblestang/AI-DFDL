//! Delimiter property evaluation, entity validation, and scanning dispatch for `ParserEngine`.
//!
//! # Architecture Role
//!
//! Serves as the parser-side delimiter facade by:
//! - Re-exporting direction-agnostic delimiter tokenization and Unicode matching helpers from
//!   `dfdl_kernel::shared::delimiters`.
//! - Evaluating static and dynamic (`{ expr }`) delimiter properties (`initiator`, `separator`,
//!   `terminator`) against the current `ParserEngine` expression context (`with_expr_context`).
//! - Exposing low-level byte, character, and sub-byte delimiter scanning routines via `scanning`.
//!
//! # Key Invariants
//!
//! - Static delimiter properties borrow directly from schema storage (`Cow::Borrowed`) with zero
//!   heap allocation.
//! - Dynamically evaluated delimiter properties are validated at runtime for DFDL string-literal
//!   entity syntax (`validate_dfdl_property_entities_evaluated`) before being tokenized or scanned.
//! - Expressions requiring relative XPath navigation resolve against `elem_name` (when supplied)
//!   prior to pushing the target element node onto `InfosetBuilder`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions in Properties)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimiter Scanning Semantics)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)

extern crate alloc;
use alloc::string::String;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::{DfdlValue, InfosetBuilder, InfosetBuilderQueryExt};

use super::ParserEngine;
/// Re-exports direction-agnostic delimiter tokenization, character-entity matching,
/// and case-folding utilities shared between parser and unparser kernels.
pub(crate) use dfdl_kernel::shared::delimiters::*;

impl<'a> ParserEngine<'a> {
    /// Test convenience wrapper for evaluating a raw delimiter property string without an active
    /// element name or XML namespace binding table.
    ///
    /// Delegates to `evaluate_property_str_at_with_namespaces` with `elem_name = None` and
    /// `namespaces = None`.
    ///
    /// # Arguments
    ///
    /// - `delim_str`: Raw property literal, `{{`-escaped literal, or `{ expr }` expression string.
    /// - `builder`: Active `InfosetBuilder` providing XPath evaluation context.
    ///
    /// # Returns
    ///
    /// The resolved delimiter string.
    ///
    /// # Errors
    ///
    /// Propagates syntax errors for unterminated `{` expressions and XPath evaluation errors.
    #[cfg(test)]
    pub(crate) fn evaluate_delimiter_str(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
    ) -> DFDLResult<String> {
        self.evaluate_property_str_at_with_namespaces(delim_str, builder, None, None)
    }

    /// Evaluates a DFDL delimiter property (`initiator`, `terminator`, or `separator`) from the
    /// Semantic IR without allocating when static, and validates entity syntax when dynamic.
    ///
    /// Looks up a pre-compiled `ExprOrigin::DynamicProperty(prop_name)` AST on `term` first. When
    /// present, it evaluates the XPath expression with the term's namespace bindings and validates
    /// the resulting string as a DFDL delimiter literal (rejecting malformed `%...;` entities or
    /// disallowed tokens such as standalone `%WSP*;` on `separator`). When static, borrows
    /// `static_raw` (or `""` if absent) directly.
    ///
    /// # Arguments
    ///
    /// - `term`: Semantic IR term owning the delimiter property and optional dynamic AST.
    /// - `prop_name`: Unprefixed DFDL property name (`"initiator"`, `"separator"`, or `"terminator"`).
    /// - `static_raw`: Pre-resolved static literal from the schema IR, if the property is static.
    /// - `builder`: Active `InfosetBuilder` supplying infoset context to dynamic expressions.
    ///
    /// # Returns
    ///
    /// `Cow::Owned` containing the evaluated and validated delimiter string when dynamic, or
    /// `Cow::Borrowed` referencing `static_raw` (defaulting to `""`) when static.
    ///
    /// # Errors
    ///
    /// - Propagates XPath evaluation errors from `evaluate_ast_at`.
    /// - Returns `DFDLErrorKind::SchemaDefinition` if `validate_dfdl_property_entities_evaluated`
    ///   rejects invalid DFDL character entities or forbidden delimiter classes in the evaluated value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    pub(crate) fn evaluate_delim_sir_cow<'p>(
        &mut self,
        term: &dfdl_sir::semantic::SemanticTerm,
        prop_name: &'static str,
        static_raw: Option<&'p str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<alloc::borrow::Cow<'p, str>> {
        let origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_name);
        // Check whether the semantic IR compiled a runtime expression entry for this property.
        if let Some(entry) = self.schema.term_expr_entry(term.id, origin) {
            let ns = self.schema.term_origin_namespaces(term.id, origin);
            let needs_doc = entry.ast.as_ref().is_none_or(|a| a.needs_infoset_doc());
            let current_path = if needs_doc {
                builder.try_current_path_for_element(None)?
            } else {
                dfdl_core::types::InfosetPath::root()
            };
            let force_general = self.is_general_expr_eval_forced();
            let raw_val =
                self.with_expr_context(builder, &current_path, None, Some(ns), |ctx| {
                    dfdl_expression::eval_compiled_expr(entry, ctx, force_general)
                })?;
            let val = match raw_val {
                DfdlValue::String(s) => s,
                other => alloc::format!("{}", other),
            };
            // Validate DFDL character entities and property-specific constraints at runtime
            // because dynamic expressions bypass static schema-compile literal validation.
            dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                prop_name, &val,
            )?;
            return Ok(alloc::borrow::Cow::Owned(val));
        }
        // Static property fast path: borrow directly without heap allocation.
        Ok(alloc::borrow::Cow::Borrowed(static_raw.unwrap_or("")))
    }

    /// Evaluates a pre-compiled `ExprAst` in the current parser execution context and coerces the
    /// result to a string.
    ///
    /// Materializes a full `InfosetPath` only when `ast.needs_infoset_doc()` is true, avoiding
    /// path construction overhead for expressions that reference only constants or variables.
    ///
    /// # Arguments
    ///
    /// - `ast`: Pre-compiled DFDL/XPath expression AST.
    /// - `builder`: Active `InfosetBuilder` used to resolve infoset paths and node values.
    /// - `elem_name`: Optional name of the element currently being parsed (before it is pushed onto
    ///   `builder`), enabling relative XPath path resolution from that element's prospective slot.
    /// - `namespaces`: Optional `(prefix, uri)` XML namespace bindings scoped to the expression origin.
    ///
    /// # Returns
    ///
    /// Evaluated expression value as a `String` (`DfdlValue::String` directly, or formatted via
    /// `Display` for numeric/boolean/other scalar `DfdlValue` variants).
    ///
    /// # Errors
    ///
    /// - Propagates allocation/path errors from `InfosetBuilder::try_current_path_for_element`.
    /// - Propagates XPath runtime errors from `dfdl_expression::eval_expr`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    pub(crate) fn evaluate_ast_at(
        &mut self,
        ast: &dfdl_core::expr::ast::ExprAst,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        // Skip constructing the current element InfosetPath if the AST never accesses the infoset.
        let current_path = if ast.needs_infoset_doc() {
            builder.try_current_path_for_element(elem_name)?
        } else {
            dfdl_core::types::InfosetPath::root()
        };
        // Evaluate inside a short-lived ExprContext bound to the reader's current bit position,
        // active variable map, enclosing complex element lengths, and function registry.
        let val = self.with_expr_context(builder, &current_path, None, namespaces, |ctx| {
            dfdl_expression::eval_expr(ast, ctx)
        })?;
        // Convert non-string scalar results via Display formatting.
        let res = match val {
            DfdlValue::String(s) => s,
            other => alloc::format!("{}", other),
        };
        Ok(res)
    }

    /// Evaluates a raw DFDL property string that may be a plain literal, a `{{`-escaped literal,
    /// or a `{ expr }` expression, resolving relative XPath paths from `elem_name`.
    ///
    /// # Arguments
    ///
    /// - `delim_str`: Raw property string from schema or runtime configuration.
    /// - `builder`: Active `InfosetBuilder` supplying infoset context for expressions.
    /// - `elem_name`: Optional prospective element name not yet pushed onto `builder`.
    /// - `namespaces`: Optional `(prefix, uri)` XML namespace bindings for QName resolution.
    ///
    /// # Returns
    ///
    /// Resolved string value, returning an empty `String` immediately when `delim_str` is empty.
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::SchemaDefinition` when `delim_str` starts with an unescaped `{`
    ///   without a matching closing `}` (`PropertySyntax::UnterminatedExpression`).
    /// - Propagates expression parse errors (`parse_expr`) and evaluation errors (`evaluate_ast_at`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    pub(crate) fn evaluate_property_str_at_with_namespaces(
        &mut self,
        delim_str: &str,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
        namespaces: Option<&[(alloc::string::String, alloc::string::String)]>,
    ) -> DFDLResult<String> {
        // Fast path: empty property strings require no syntax classification or allocation.
        if delim_str.is_empty() {
            return Ok(alloc::string::String::new());
        }
        match dfdl_core::expr::PropertySyntax::parse(delim_str) {
            // Plain literal or `{{`-escaped literal: return the unescaped slice as an owned String.
            dfdl_core::expr::PropertySyntax::Literal(lit) => Ok(alloc::string::String::from(lit)),
            // Unescaped opening `{` without a closing `}` violates DFDL §6.3.2.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => Err(
                dfdl_core::expr::PropertySyntax::unterminated_error(unterminated),
            ),
            // `{ expr }`: parse inner XPath text and evaluate in the parser's expression context.
            dfdl_core::expr::PropertySyntax::Expression(inner) => {
                let ast = dfdl_core::expr::parse_expr(inner)?;
                self.evaluate_ast_at(&ast, builder, elem_name, namespaces)
            }
        }
    }
}

// Low-level bitstream/UTF-8 delimiter scanning, longest-match disambiguation, and escape-scheme helpers.
mod scanning;

// Unit tests covering PropertySyntax escaping, entity matching, and delimiter expression evaluation.
#[cfg(test)]
mod tests;
