//! Zero-copy syntactic classification of raw DFDL property values (DFDL 1.0 §6.3.1, §6.3.2).
//!
//! Hosted in `crate::properties` so property validators (`properties::entities`) can classify
//! `{ ... }` expressions vs escaped `{{` literals without depending on `crate::expr`.

use crate::error::{DFDLError, DFDLResult};

/// Syntactic classification of a raw DFDL property value (DFDL 1.0 §6.3.1, §6.3.2).
///
/// Under DFDL §6.3.1 and §6.3.2, a property value that begins with a single `{` (ignoring
/// leading XML whitespace) is a DFDL expression delimited by `{ ... }`, whereas a leading
/// `{{` escapes a literal `{` character without introducing an expression.
///
/// Zero-copy: every variant borrows directly from the input `&str` without heap allocation.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Escaping leading `{` with `{{`)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Expression delimiter syntax)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertySyntax<'a> {
    /// Well-formed `{ expr }` DFDL expression; holds the trimmed inner expression body
    /// with both outer `{` / `}` braces and surrounding whitespace stripped.
    Expression(&'a str),
    /// Literal property value; any leading `{{` escape is already collapsed to `{`
    /// as a borrowed slice without allocating, while plain literals retain their exact slice.
    Literal(&'a str),
    /// Begins with an unescaped `{` without a closing `}` (DFDL §6.3.2 Schema Definition Error);
    /// holds the leading- and trailing-whitespace-trimmed slice starting at the opening `{`.
    UnterminatedExpression(&'a str),
}

impl<'a> PropertySyntax<'a> {
    /// Classifies a raw DFDL property value once without allocating (DFDL 1.0 §6.3.1, §6.3.2).
    ///
    /// Preserves raw whitespace for plain literals and preserves trailing whitespace after a
    /// leading `{{` escape (for example, `"{{ "` becomes `Literal("{ ")`).
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw property string slice from XML schema attributes or IR fields.
    ///
    /// # Returns
    ///
    /// A `PropertySyntax<'a>` classifying `raw` as `Expression`, `Literal`, or
    /// `UnterminatedExpression` with zero heap allocations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    #[must_use]
    pub fn parse(raw: &'a str) -> Self {
        // Ignore leading whitespace only when checking for an opening `{`; plain literals keep `raw` intact.
        let trimmed_start = raw.trim_start();
        let Some(after_open) = trimmed_start.strip_prefix('{') else {
            return Self::Literal(raw);
        };
        // Leading `{{` is an escaped literal `{` (DFDL §6.3.1).
        // `after_open` already starts with the second `{`, so unescaping is zero-copy.
        if after_open.starts_with('{') {
            return Self::Literal(after_open);
        }
        // Trim trailing whitespace before matching the closing `}` so `{ expr } ` is recognized.
        match after_open.trim_end().strip_suffix('}') {
            Some(body) => Self::Expression(body.trim()),
            None => Self::UnterminatedExpression(trimmed_start.trim_end()),
        }
    }

    /// Returns the trimmed expression body if this is a well-formed `{ ... }` expression.
    ///
    /// # Returns
    ///
    /// `Some(body)` for `PropertySyntax::Expression(body)`, or `None` for literals and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn as_expression(self) -> Option<&'a str> {
        match self {
            Self::Expression(body) => Some(body),
            Self::Literal(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns the literal value (with any leading `{{` unescaped) if this is a literal.
    ///
    /// # Returns
    ///
    /// `Some(lit)` for `PropertySyntax::Literal(lit)`, or `None` for expressions and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn as_literal(self) -> Option<&'a str> {
        match self {
            Self::Literal(lit) => Some(lit),
            Self::Expression(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns `true` if this is a well-formed `{ ... }` expression.
    ///
    /// # Returns
    ///
    /// `true` solely for `PropertySyntax::Expression(_)`; `false` for literals and
    /// unterminated expressions.
    #[inline]
    #[must_use]
    pub const fn is_expression(self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns `true` if this is a literal value (neither expression nor unterminated).
    ///
    /// # Returns
    ///
    /// `true` solely for `PropertySyntax::Literal(_)`.
    #[inline]
    #[must_use]
    pub const fn is_literal(self) -> bool {
        matches!(self, Self::Literal(_))
    }

    /// Returns the expression body for IR fields that accept either `{ expr }` or an already-unwrapped
    /// bare expression string.
    ///
    /// # Arguments
    ///
    /// - `raw`: Raw IR expression string, which may be braced (`{ expr }`), bare (`expr`),
    ///   empty/whitespace, escaped (`{{...`), or unterminated (`{ expr`).
    ///
    /// # Returns
    ///
    /// `Ok(None)` when `raw` is empty or starts with an escaped `{{` literal, or
    /// `Ok(Some(body))` for a well-formed `{ body }` expression or non-empty bare expression string.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLErrorKind::SchemaDefinition)` via `Self::unterminated_error` if `raw`
    /// begins with an unescaped `{` without a matching closing `}`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    pub fn parse_expression_body(raw: &'a str) -> DFDLResult<Option<&'a str>> {
        match Self::parse(raw) {
            Self::Expression(body) => Ok(Some(body)),
            Self::UnterminatedExpression(u) => Err(Self::unterminated_error(u)),
            Self::Literal(lit) => {
                let trimmed = lit.trim();
                // Reject empty strings and unescaped-collapsed `{{` literals (which begin with `{`),
                // while treating other non-empty bare strings as already-unwrapped expressions.
                if trimmed.is_empty() || lit.starts_with('{') {
                    Ok(None)
                } else {
                    Ok(Some(trimmed))
                }
            }
        }
    }

    /// Constructs a Schema Definition Error for an unterminated `{ ...` expression.
    ///
    /// # Arguments
    ///
    /// - `raw`: Offending raw or trimmed expression slice missing its closing `}` delimiter.
    ///
    /// # Returns
    ///
    /// A `DFDLError` of kind `DFDLErrorKind::SchemaDefinition` describing the missing closing brace.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    #[inline]
    #[must_use]
    pub fn unterminated_error(raw: &str) -> DFDLError {
        DFDLError::sde(
            crate::SdeKind::ExpressionSyntax,
            &alloc::format!(
                "Schema Definition Error: '{}' is an unterminated expression (missing closing '}}')",
                raw
            ),
        )
    }
}
