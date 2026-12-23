//! Error and source location primitives for `dfdl-xml`.
//!
//! Provides `#![no_std]` + `alloc` XML diagnostics decoupled from DFDL-specific
//! schema and runtime error hierarchies so `dfdl-xml` remains a standalone
//! parsing foundation.
//!
//! # Design & Invariants
//!
//! - [`SourceLocation`] always carries a 0-based UTF-8 `byte_offset` into the
//!   input stream, while 1-based `line` and `column` coordinates are optional
//!   so hot paths can defer line-index computation until an error occurs.
//! - [`XmlErrorMessage`] supports both `'static` string slices (zero heap
//!   allocation, `const`-constructible) and heap-allocated `String` payloads
//!   for contextual diagnostics.
//! - [`XmlError`] implements `core::error::Error` with no `std` dependency.
//!
//! # Normative References
//!
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)

extern crate alloc;
use alloc::string::String;
use core::fmt;

/// Source location in an XML input stream.
///
/// Tracks the exact 0-based byte offset within the input slice and optionally
/// stores 1-based human-readable line and column numbers for diagnostic display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceLocation {
    /// 1-based line number if available (`None` when only byte offset is recorded).
    pub line: Option<usize>,
    /// 1-based column number (in characters/bytes as reported by the reader) if available.
    pub column: Option<usize>,
    /// 0-based byte offset from the start of the XML input stream.
    pub byte_offset: usize,
}

impl SourceLocation {
    /// Creates a new [`SourceLocation`] anchored at a 0-based byte offset.
    ///
    /// # Arguments
    ///
    /// * `byte_offset` - 0-based UTF-8 byte index in the source XML input.
    ///
    /// # Returns
    ///
    /// A [`SourceLocation`] with `line: None` and `column: None`.
    #[inline]
    #[must_use]
    pub const fn at_offset(byte_offset: usize) -> Self {
        Self {
            line: None,
            column: None,
            byte_offset,
        }
    }

    /// Attaches 1-based line and column numbers to this source location.
    ///
    /// # Arguments
    ///
    /// * `line` - 1-based line number in the XML input.
    /// * `column` - 1-based column number within `line`.
    ///
    /// # Returns
    ///
    /// The updated [`SourceLocation`] preserving `byte_offset`.
    #[inline]
    #[must_use]
    pub const fn with_line_col(mut self, line: usize, column: usize) -> Self {
        // Store optional 1-based coordinates for human-facing error formatting.
        self.line = Some(line);
        self.column = Some(column);
        self
    }
}

/// Classification of XML parsing and streaming errors emitted by `dfdl-xml`.
///
/// Enables callers (such as DFDL schema compilers or TDML test runners) to
/// distinguish syntactic well-formedness failures from namespace violations,
/// prohibited DTD constructs, resource exhaustion, and internal bugs.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum XmlErrorKind {
    /// Malformed XML syntax, invalid character/entity reference, mismatched
    /// start/end tag, unexpected EOF, or undeclared prefix under strict mode.
    Parse,
    /// Invalid XML namespace declaration, such as rebinding or illegally using
    /// the reserved `xmlns` or `xml` prefix/URI per Namespaces in XML 1.0.
    NamespaceViolation,
    /// Prohibited `<!DOCTYPE>` or `<!ENTITY>` declaration rejected as an
    /// anti-XXE and anti-entity-expansion security control.
    DisallowedDtd,
    /// Configured resource limit exceeded (nesting depth, attribute count,
    /// token length, or allocation failure / OOM).
    LimitExceeded,
    /// Unexpected internal parser state invariant violation indicating a bug
    /// rather than malformed input.
    InternalInvariant,
}

/// Message payload supporting static string slices or heap-allocated messages.
///
/// Allows common static diagnostics to be constructed in `const` contexts or
/// without heap allocation, while still permitting formatted error messages
/// containing offending token names or counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlErrorMessage {
    /// Zero-allocation static string slice reference.
    Static(&'static str),
    /// Dynamically allocated message string.
    Allocated(String),
}

impl XmlErrorMessage {
    /// Returns a string slice reference to the message payload.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` view over either the static literal or owned `String`.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            // Static variant borrows directly with no indirection.
            Self::Static(s) => s,
            // Allocated variant exposes the inner String as a slice.
            Self::Allocated(s) => s.as_str(),
        }
    }
}

impl fmt::Display for XmlErrorMessage {
    /// Formats the underlying diagnostic message text verbatim.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Structured XML parsing error emitted by [`crate::XmlReader`].
///
/// Combines a coarse [`XmlErrorKind`] discriminant, a human-readable
/// [`XmlErrorMessage`], and an optional [`SourceLocation`] pinning the failure
/// to a byte offset (and optionally line/column) in the XML input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError {
    /// Error category used for programmatic matching.
    pub kind: XmlErrorKind,
    /// Diagnostic message text describing the failure.
    pub message: XmlErrorMessage,
    /// Optional source location in the XML document where the error occurred.
    pub location: Option<SourceLocation>,
}

impl XmlError {
    /// Constructs a new [`XmlError`] with a heap-allocated message string.
    ///
    /// # Arguments
    ///
    /// * `kind` - Semantic error classification.
    /// * `message` - Diagnostic message slice copied into [`XmlErrorMessage::Allocated`].
    ///
    /// # Returns
    ///
    /// A new [`XmlError`] with `location: None`.
    #[inline]
    #[must_use]
    pub fn new(kind: XmlErrorKind, message: &str) -> Self {
        Self {
            kind,
            message: XmlErrorMessage::Allocated(String::from(message)),
            location: None,
        }
    }

    /// Constructs a `const`-compatible [`XmlError`] from a static message slice.
    ///
    /// # Arguments
    ///
    /// * `kind` - Semantic error classification.
    /// * `message` - `'static` diagnostic literal stored without heap allocation.
    ///
    /// # Returns
    ///
    /// A new [`XmlError`] with `location: None`.
    #[inline]
    #[must_use]
    pub const fn new_static(kind: XmlErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message: XmlErrorMessage::Static(message),
            location: None,
        }
    }

    /// Attaches source location details to the error using a builder pattern.
    ///
    /// # Arguments
    ///
    /// * `location` - Input position where the error was detected.
    ///
    /// # Returns
    ///
    /// The modified [`XmlError`] with `self.location = Some(location)`.
    #[inline]
    #[must_use]
    pub const fn with_location(mut self, location: SourceLocation) -> Self {
        // Attach or overwrite source coordinates for downstream diagnostics.
        self.location = Some(location);
        self
    }
}

impl fmt::Display for XmlError {
    /// Formats the error as `[Kind] message` with optional `(line L, column C)`
    /// or `(offset B)` suffix depending on location granularity.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(loc) = self.location {
            // Prefer 1-based line and column when both coordinates were computed.
            if let (Some(line), Some(col)) = (loc.line, loc.column) {
                return write!(
                    f,
                    "[{:?}] {} (line {}, column {})",
                    self.kind, self.message, line, col
                );
            }
            // Fall back to 0-based byte offset when line/column are unavailable.
            return write!(
                f,
                "[{:?}] {} (offset {})",
                self.kind, self.message, loc.byte_offset
            );
        }
        // Omit location suffix entirely when no SourceLocation is attached.
        write!(f, "[{:?}] {}", self.kind, self.message)
    }
}

/// Implements `core::error::Error` (no underlying `source()` error chain).
impl core::error::Error for XmlError {}

/// Convenience result alias for `dfdl-xml` operations.
///
/// # Type Parameters
///
/// * `T` - Success value returned by the XML parsing or resolution operation.
pub type XmlResult<T> = Result<T, XmlError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies `SourceLocation` builder methods, static vs dynamic `XmlError`
    /// formatting, and `core::error::Error` trait conformance.
    #[test]
    fn test_xml_error_and_location() {
        // Arrange: create a SourceLocation with both byte offset and line/column.
        let loc = SourceLocation::at_offset(42).with_line_col(3, 7);
        assert_eq!(loc.byte_offset, 42);
        assert_eq!(loc.line, Some(3));
        assert_eq!(loc.column, Some(7));

        // Act & Assert: static error with full line/column formats as "(line 3, column 7)".
        let err_static =
            XmlError::new_static(XmlErrorKind::DisallowedDtd, "dtd prohibited").with_location(loc);
        assert_eq!(err_static.kind, XmlErrorKind::DisallowedDtd);
        assert_eq!(err_static.message.as_str(), "dtd prohibited");
        assert!(alloc::format!("{err_static}").contains("line 3, column 7"));

        // Act & Assert: dynamic error with offset-only location formats as "(offset 9)".
        let err_dyn = XmlError::new(XmlErrorKind::Parse, "bad token")
            .with_location(SourceLocation::at_offset(9));
        assert!(alloc::format!("{err_dyn}").contains("offset 9"));
        // Verify core::error::Error::source() returns None for leaf XmlError.
        let err_ref: &dyn core::error::Error = &err_dyn;
        assert!(err_ref.source().is_none());
    }
}
