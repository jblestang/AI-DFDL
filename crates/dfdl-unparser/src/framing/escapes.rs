//! Dynamic escape-character evaluation and escape-scheme application for unparsing.

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::UnparserEngine;
use dfdl_core::error::DFDLResult;
use dfdl_kernel::shared::CompiledEscapeSchemeExt;

impl<'a> UnparserEngine<'a> {
    /// Evaluates, entity-validates, decodes, and checks character length for an escape character
    /// property by delegating to `dfdl_expression::navigation::eval_escape_char_property`.
    pub(crate) fn eval_escape_char_prop(
        &mut self,
        raw: &str,
        precompiled_ast: Option<&dfdl_core::expr::ExprAst>,
        key: &'static str,
        allow_empty: bool,
    ) -> DFDLResult<String> {
        let needs_full_path = precompiled_ast
            .or_else(|| {
                self.core.current_term_id.and_then(|tid| {
                    let prop_key = dfdl_sir::semantic::DynamicPropertyKey::from_dfdl_name(key)?;
                    self.core.schema.term_expr_ast(
                        tid,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_key),
                    )
                })
            })
            .is_none_or(|ast| ast.needs_full_current_path());
        if !dfdl_core::expr::is_expression(raw) {
            let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
                dfdl_core::expr::PropertySyntax::Literal(l) => l,
                _ => raw,
            };
            return Ok(String::from(lit));
        }
        let schema = self.core.schema;
        let term_id = self.core.current_term_id;
        let mut ctx = self.try_make_expr_context_opt(needs_full_path)?;
        dfdl_expression::navigation::eval_escape_char_property(
            raw,
            precompiled_ast,
            Some(schema),
            term_id,
            key,
            allow_empty,
            &mut ctx,
        )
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
            let mut out = Vec::with_capacity(self.active_delimiters.len());
            for entry in &self.active_delimiters {
                match entry {
                    crate::ActiveDelimiter::Resolved {
                        text, ignore_case, ..
                    } if !text.is_empty() => out.push((text.as_str(), *ignore_case)),
                    crate::ActiveDelimiter::Resolved { .. } => {}
                    crate::ActiveDelimiter::Deferred { prop_name } => {
                        return Err(dfdl_core::DFDLError::unparse(
                            dfdl_core::UnparseKind::General,
                            &alloc::format!(
                                "Unparse Error: Deferred dynamic dfdl:{} must resolve before applying escape scheme",
                                prop_name
                            ),
                        )
                        .into_suspension_retryable());
                    }
                }
            }
            out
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
