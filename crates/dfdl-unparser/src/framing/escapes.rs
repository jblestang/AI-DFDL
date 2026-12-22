//! Dynamic escape-character evaluation and escape-scheme application for unparsing.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};

impl<'a> UnparserEngine<'a> {
    /// Evaluates, entity-validates, decodes, and checks character length for an escape character property.
    ///
    /// Used for dynamic `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter` properties. Static
    /// literals are returned immediately without expression evaluation; dynamic expressions are
    /// evaluated (with escape-scheme in-scope namespaces when `current_term_id` is set), entity-
    /// validated, decoded, and checked to yield 1 character (or `<= 1` when `allow_empty` is `true`).
    ///
    /// # Arguments
    /// - `raw`: Raw DFDL property string or `{expr}`.
    /// - `precompiled_ast`: Optional precompiled `ExprAst` stored on the `CompiledEscapeScheme`.
    /// - `key`: Property name (`"escapeCharacter"` or `"escapeEscapeCharacter"`).
    /// - `allow_empty`: `true` for optional `escapeEscapeCharacter`, `false` for `escapeCharacter`.
    ///
    /// # Returns
    /// Decoded single-character string (or `""` when `allow_empty` is `true` and expression evaluates empty).
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` if the evaluated string has invalid DFDL entities or
    /// violates the single-character cardinality requirement, or propagates expression errors.
    ///
    /// # Implementation Notes
    /// Uses `ExprOrigin::EscapeScheme(key)` to recover the `defineEscapeScheme` definition's in-scope
    /// XML namespace bindings when evaluating precompiled ASTs, ensuring prefix lookups in XPath
    /// expressions resolve against the escape scheme rather than the referencing element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape scheme properties
    pub(crate) fn eval_escape_char_prop(
        &mut self,
        raw: &str,
        precompiled_ast: Option<&dfdl_core::expr::ExprAst>,
        key: &'static str,
        allow_empty: bool,
    ) -> DFDLResult<String> {
        // Static literals were already validated and entity-decoded during escape-scheme compilation.
        if !dfdl_core::expr::is_expression(raw) {
            let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
                dfdl_core::expr::PropertySyntax::Literal(l) => l,
                _ => raw,
            };
            return Ok(String::from(lit));
        }
        // Look up precompiled AST first from the escape scheme, then from the current term's `ExprPlan`.
        let esc_origin = dfdl_sir::semantic::ExprOrigin::EscapeScheme(key);
        let ast_opt = precompiled_ast.or_else(|| {
            self.current_term_id
                .and_then(|tid| self.schema.term_expr_ast(tid, esc_origin))
        });
        let evaluated: alloc::borrow::Cow<'_, str> = if let Some(ast) = ast_opt {
            // Preserve the defineEscapeScheme's XML namespace bindings when evaluating the expression.
            let ns_override = self
                .current_term_id
                .map(|tid| self.schema.term_origin_namespaces(tid, esc_origin));
            let mut ctx = self.try_make_expr_context_opt(ast.needs_full_current_path())?;
            if let Some(ns) = ns_override {
                ctx.in_scope_namespaces = ns;
            }
            let val = dfdl_expression::eval_expr(ast, &mut ctx)?;
            alloc::borrow::Cow::Owned(alloc::format!("{}", val))
        } else {
            // Fallback when no compiled AST is available: parse and evaluate `raw` dynamically.
            self.eval_runtime_prop_str(raw)?
        };
        // Validate any DFDL character entities returned by the evaluated expression.
        dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
            key, &evaluated,
        )?;
        let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(&evaluated);
        // DFDL §13.2.1 requires `escapeCharacter` to be exactly 1 char and `escapeEscapeCharacter` <= 1 char.
        let char_len = decoded.chars().count();
        if (!allow_empty && char_len != 1) || (allow_empty && char_len > 1) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Property '{}' must evaluate to a single character, got '{}'",
                    key, decoded
                ),
            ));
        }
        Ok(decoded)
    }

    /// Escapes `text` using `scheme` against all currently active enclosing delimiters.
    ///
    /// Convenience wrapper around `apply_escape_scheme_with_delims` with `use_active_delims = true`
    /// and `encoding = None`.
    ///
    /// # Arguments
    /// - `text`: Logical element text to escape.
    /// - `scheme`: Compiled `dfdl:escapeScheme` definition.
    ///
    /// # Returns
    /// Escaped wire text string ready for character encoding.
    ///
    /// # Errors
    /// Propagates errors from evaluating escape character expressions or applying `scheme`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes
    #[allow(dead_code)]
    pub(crate) fn apply_escape_scheme(
        &mut self,
        text: &str,
        scheme: &dfdl_sir::semantic::CompiledEscapeScheme,
    ) -> DFDLResult<String> {
        // Default to using all active enclosing delimiters without encoding-specific overrides.
        self.apply_escape_scheme_with_delims(text, scheme, true, None)
    }

    /// Evaluates dynamic escape-scheme characters and escapes `text` for unparsing.
    ///
    /// Resolves `escapeCharacter` and optional `escapeEscapeCharacter` (treating an empty dynamic
    /// `escapeEscapeCharacter` as `None`), passes pre-decoded `escapeBlockStart`/`escapeBlockEnd`,
    /// and optionally supplies `self.active_delimiters` so occurrences of in-scope delimiters in
    /// `text` are escaped or block-quoted per `scheme`.
    ///
    /// # Arguments
    /// - `text`: Logical element string to escape.
    /// - `scheme`: Compiled escape scheme descriptor.
    /// - `use_active_delims`: When `true`, passes non-empty entries from `self.active_delimiters`.
    /// - `encoding`: Optional `EncodingKind` used by `scheme.escape_text_with_encoding` for
    ///   charset-aware delimiter/padding decisions.
    ///
    /// # Returns
    /// Escaped string ready for wire encoding.
    ///
    /// # Errors
    /// Propagates dynamic escape property evaluation/validation errors and escape-scheme errors.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes
    pub(crate) fn apply_escape_scheme_with_delims(
        &mut self,
        text: &str,
        scheme: &dfdl_sir::semantic::CompiledEscapeScheme,
        use_active_delims: bool,
        encoding: Option<&dfdl_core::encoding::EncodingKind>,
    ) -> DFDLResult<String> {
        // Resolve `dfdl:escapeCharacter` (required for escapeCharacter schemes; must be 1 char).
        let eval_ec = match scheme.escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_character_ast.as_deref(),
                "escapeCharacter",
                false,
            )?),
            None => None,
        };
        // Empty evaluated `escapeEscapeCharacter` disables escape-escaping (`None`).
        let eval_eec = match scheme.escape_escape_character.as_deref() {
            Some(s) => Some(self.eval_escape_char_prop(
                s,
                scheme.escape_escape_character_ast.as_deref(),
                "escapeEscapeCharacter",
                true,
            )?)
            .filter(|v| !v.is_empty()),
            None => None,
        };
        // escapeBlockStart and escapeBlockEnd are DFDL string literals decoded once at resolution.
        let eval_bs = scheme.escape_block_start.as_deref();
        let eval_be = scheme.escape_block_end.as_deref();

        // Collect in-scope enclosing delimiters (ignoring empty entries) when requested.
        // Active delimiters determine when `escapeBlock` quoting triggers and which delimiter
        // characters/prefixes must be escaped by `escapeCharacter`.
        let delims: Vec<(&str, bool)> = if use_active_delims {
            self.active_delimiters
                .iter()
                .filter(|(s, _, _)| !s.is_empty())
                .map(|(s, ic, _)| (s.as_str(), *ic))
                .collect()
        } else {
            Vec::new()
        };

        // Delegate actual character/block escaping and `extraEscapedCharacters` handling to `scheme`.
        scheme.escape_text_with_encoding(
            text,
            &dfdl_sir::common::EscapeTextOverrides {
                eval_ec: eval_ec.as_deref(),
                eval_eec: eval_eec.as_deref(),
                eval_bs,
                eval_be,
            },
            &delims,
            encoding,
        )
    }
}
