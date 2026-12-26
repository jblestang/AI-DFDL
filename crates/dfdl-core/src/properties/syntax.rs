//! Zero-copy syntactic classification of raw DFDL property values (DFDL 1.0 §6.3.1, §6.3.2).

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Syntactic classification of a raw DFDL property value (DFDL 1.0 §6.3.1, §6.3.2).
///
/// Under DFDL §6.3.1 and §6.3.2, a property value that begins with a single `{` (ignoring
/// leading XML whitespace) is a DFDL expression delimited by `{ ... }`, whereas a leading
/// `{{` escapes a literal `{` character without introducing an expression.
///
/// Zero-copy: every variant borrows directly from the input `&str` without heap allocation.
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
    #[inline]
    #[must_use]
    pub fn parse(raw: &'a str) -> Self {
        let trimmed_start = raw.trim_start();
        let Some(after_open) = trimmed_start.strip_prefix('{') else {
            return Self::Literal(raw);
        };
        if after_open.starts_with('{') {
            return Self::Literal(after_open);
        }
        match after_open.trim_end().strip_suffix('}') {
            Some(body) => Self::Expression(body.trim()),
            None => Self::UnterminatedExpression(trimmed_start.trim_end()),
        }
    }

    /// Returns the trimmed expression body if this is a well-formed `{ ... }` expression.
    #[inline]
    #[must_use]
    pub const fn as_expression(self) -> Option<&'a str> {
        match self {
            Self::Expression(body) => Some(body),
            Self::Literal(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns the literal value (with any leading `{{` unescaped) if this is a literal.
    #[inline]
    #[must_use]
    pub const fn as_literal(self) -> Option<&'a str> {
        match self {
            Self::Literal(lit) => Some(lit),
            Self::Expression(_) | Self::UnterminatedExpression(_) => None,
        }
    }

    /// Returns `true` if this is a well-formed `{ ... }` expression.
    #[inline]
    #[must_use]
    pub const fn is_expression(self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns `true` if this is a literal value (neither expression nor unterminated).
    #[inline]
    #[must_use]
    pub const fn is_literal(self) -> bool {
        matches!(self, Self::Literal(_))
    }

    /// Returns the expression body for IR fields that accept either `{ expr }` or an already-unwrapped
    /// bare expression string.
    #[inline]
    pub fn parse_expression_body(raw: &'a str) -> DFDLResult<Option<&'a str>> {
        match Self::parse(raw) {
            Self::Expression(body) => Ok(Some(body)),
            Self::UnterminatedExpression(u) => Err(Self::unterminated_error(u)),
            Self::Literal(lit) => {
                let trimmed = lit.trim();
                if trimmed.is_empty() || lit.starts_with('{') {
                    Ok(None)
                } else {
                    Ok(Some(trimmed))
                }
            }
        }
    }

    /// Constructs a Schema Definition Error for an unterminated `{ ...` expression.
    #[inline]
    #[must_use]
    pub fn unterminated_error(raw: &str) -> DFDLError {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: '{}' is an unterminated expression (missing closing '}}')",
                raw
            ),
        )
    }
}
