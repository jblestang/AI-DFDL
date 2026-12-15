//! Error and source location primitives for `dfdl-xml`.
//!
//! Provides `#![no_std]` + `alloc` XML diagnostics independent of DFDL-specific
//! domain layers.
//!
//! Normative reference: [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/).

extern crate alloc;
use alloc::string::String;
use core::fmt;

/// Source location in an XML input stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceLocation {
    /// 1-based line number if available.
    pub line: Option<usize>,
    /// 1-based column number if available.
    pub column: Option<usize>,
    /// 0-based byte offset in stream.
    pub byte_offset: usize,
}

impl SourceLocation {
    /// Creates a new [`SourceLocation`] with byte offset.
    #[inline]
    #[must_use]
    pub const fn at_offset(byte_offset: usize) -> Self {
        Self {
            line: None,
            column: None,
            byte_offset,
        }
    }

    /// Attaches 1-based line and column numbers.
    #[inline]
    #[must_use]
    pub const fn with_line_col(mut self, line: usize, column: usize) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }
}

/// Classification of XML parsing and streaming errors emitted by `dfdl-xml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum XmlErrorKind {
    /// Malformed XML syntax, entity reference, mismatched tag, or undeclared prefix.
    Parse,
    /// Invalid XML namespace declaration such as binding the reserved `xmlns` prefix/URI.
    NamespaceViolation,
    /// Prohibited `<!DOCTYPE>` or `<!ENTITY>` declaration (anti-XXE).
    DisallowedDtd,
    /// Configured resource limit exceeded (depth, attribute count, token length, OOM).
    LimitExceeded,
    /// Unexpected internal parser state invariant violation.
    InternalInvariant,
}

/// Message payload supporting static string slices or heap-allocated messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlErrorMessage {
    /// Zero-allocation static string slice reference.
    Static(&'static str),
    /// Dynamically allocated message string.
    Allocated(String),
}

impl XmlErrorMessage {
    /// Returns a string slice reference to the message payload.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Static(s) => s,
            Self::Allocated(s) => s.as_str(),
        }
    }
}

impl fmt::Display for XmlErrorMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Structured XML parsing error emitted by [`crate::XmlReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError {
    /// Error category.
    pub kind: XmlErrorKind,
    /// Diagnostic message text.
    pub message: XmlErrorMessage,
    /// Optional source location in the XML document.
    pub location: Option<SourceLocation>,
}

impl XmlError {
    /// Constructs a new [`XmlError`] with an allocated message string.
    #[inline]
    #[must_use]
    pub fn new(kind: XmlErrorKind, message: &str) -> Self {
        Self {
            kind,
            message: XmlErrorMessage::Allocated(String::from(message)),
            location: None,
        }
    }

    /// Constructs a const-compatible [`XmlError`] from a static message slice.
    #[inline]
    #[must_use]
    pub const fn new_static(kind: XmlErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message: XmlErrorMessage::Static(message),
            location: None,
        }
    }

    /// Attaches source location details to the error.
    #[inline]
    #[must_use]
    pub const fn with_location(mut self, location: SourceLocation) -> Self {
        self.location = Some(location);
        self
    }
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(loc) = self.location {
            if let (Some(line), Some(col)) = (loc.line, loc.column) {
                return write!(
                    f,
                    "[{:?}] {} (line {}, column {})",
                    self.kind, self.message, line, col
                );
            }
            return write!(
                f,
                "[{:?}] {} (offset {})",
                self.kind, self.message, loc.byte_offset
            );
        }
        write!(f, "[{:?}] {}", self.kind, self.message)
    }
}

impl core::error::Error for XmlError {}

/// Convenience result alias for `dfdl-xml` operations.
pub type XmlResult<T> = Result<T, XmlError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_xml_error_and_location() {
        let loc = SourceLocation::at_offset(42).with_line_col(3, 7);
        assert_eq!(loc.byte_offset, 42);
        assert_eq!(loc.line, Some(3));
        assert_eq!(loc.column, Some(7));

        let err_static =
            XmlError::new_static(XmlErrorKind::DisallowedDtd, "dtd prohibited").with_location(loc);
        assert_eq!(err_static.kind, XmlErrorKind::DisallowedDtd);
        assert_eq!(err_static.message.as_str(), "dtd prohibited");
        assert!(alloc::format!("{err_static}").contains("line 3, column 7"));

        let err_dyn = XmlError::new(XmlErrorKind::Parse, "bad token")
            .with_location(SourceLocation::at_offset(9));
        assert!(alloc::format!("{err_dyn}").contains("offset 9"));
        let err_ref: &dyn core::error::Error = &err_dyn;
        assert!(err_ref.source().is_none());
    }
}
