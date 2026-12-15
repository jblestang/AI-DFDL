//! Typed DFDL diagnostics and error classification.
//!
//! Implements structured failure classifications defined by DFDL 1.0 §3.2 and Appendix F.
//!
//! Normative reference: [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048), [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106), [DFDL 1.0 §9.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570107), [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273).

extern crate alloc;
use alloc::string::String;
use core::fmt;

use crate::types::SourceLocation;

/// Typed semantic error code attached to a [`DFDLError`] so callers can match failure
/// reasons structurally without brittle string scanning on diagnostic messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DFDLErrorCode {
    /// Target element/node does not exist in the Infoset document.
    MissingNode,
    /// Element or variable currently has no value.
    NodeHasNoValue,
    /// Complex element accessed where a simple value is required.
    NotSimpleValue,
    /// Array occurrence index in path predicate is out of bounds.
    ArrayIndexOutOfRange,
    /// Circular dependency across Infoset elements, lengths, or variables.
    CircularReference,
    /// Relative path navigation attempted to step above the root element.
    PastRootNavigation,
    /// Referenced DFDL variable is not declared in scope.
    UndefinedVariable,
    /// Type conversion / constructor cast failed due to invalid lexical/value form.
    ConversionFailed,
    /// Numeric value overflowed or violated target type bounds.
    ValueOutOfRange,
    /// Integer division or modulo by zero.
    IntegerDivByZero,
    /// Hex constructor string exceeded maximum permitted hex digits.
    MaxHexDigitsExceeded,
    /// Circular `dfdl:defineFormat` `ref` chain in schema compilation.
    CircularDefineFormat,
    /// Data/stream position is not aligned to a required byte boundary (`bitOrder` / charset MTA).
    NotByteAligned,
    /// Negative value supplied to unsigned-only BCD representation.
    BcdNegativeValue,
    /// Byte length was not a multiple of 2 for `twoByteSwap` layer transform.
    TwoByteSwapOddLength,
    /// Configured tunable implementation limit (e.g. year bounds, maxOccursBounds) exceeded.
    TunableLimitExceeded,
}

/// DFDL error classification enumeration matching DFDL 1.0 §3.2 and Appendix F.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DFDLErrorKind {
    /// Schema Definition Error: invalid, malformed, or contradictory DFDL schema.
    SchemaDefinition,
    /// Parse Error: failure during parsing of physical data into DFDL Infoset.
    Parse,
    /// Unparse Error: failure during unparsing of DFDL Infoset into physical data.
    Unparse,
    /// Validation Error: optional XSD validation failure.
    Validation,
    /// Expression Error: evaluation or syntax failure in DFDL expression.
    ExpressionError,
    /// Type Error: runtime type mismatch in expression or property conversion.
    TypeError,
    /// Recoverable Error: non-fatal diagnostic.
    Recoverable,
    /// Implementation Limit Error: resource limit, memory, or recursion budget exceeded.
    ImplementationLimit,
    /// External Callback Error: failure returned by user resolver or trace hook.
    ExternalCallback,
    /// Internal Invariant Error: unexpected state error in engine logic.
    InternalInvariant,
}

/// Message payload abstraction supporting allocated `String` or zero-allocation `&'static str`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorMessage {
    /// Zero-allocation static string slice reference.
    Static(&'static str),
    /// Dynamically allocated string message.
    Allocated(String),
}

impl ErrorMessage {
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

impl fmt::Display for ErrorMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Structured DFDL Diagnostic record.
///
/// Contains error classification, static or allocated context message, and optional location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DFDLError {
    /// Classification category of this error.
    pub kind: DFDLErrorKind,
    /// Optional structured semantic error code identifying specific failure conditions.
    pub code: Option<DFDLErrorCode>,
    /// Detailed diagnostic message payload.
    pub message: ErrorMessage,
    /// Optional source location details.
    pub location: Option<SourceLocation>,
    /// Whether this error reflects an unresolved forward dependency eligible
    /// for unparser suspension retry (§17, §18.6).
    pub is_suspension_retryable: bool,
    /// Bitflags tracking structured diagnostic contexts already attached to this error.
    context_flags: u8,
    /// Explicit missing bit requirement for insufficient-data diagnostics.
    shortage_bits: Option<usize>,
}

impl DFDLError {
    const CTX_SCHEMA: u8 = 1 << 0;
    const CTX_POPULATE: u8 = 1 << 1;
    const CTX_ELEMENT: u8 = 1 << 2;

    /// Constructs a new [`DFDLError`] with allocated message string.
    #[inline]
    pub fn new(kind: DFDLErrorKind, message: &str) -> Self {
        Self {
            kind,
            code: None,
            message: ErrorMessage::Allocated(String::from(message)),
            location: None,
            is_suspension_retryable: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }

    /// Constructs a const-compatible [`DFDLError`] with static string slice.
    #[inline]
    #[must_use]
    pub const fn new_static(kind: DFDLErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            code: None,
            message: ErrorMessage::Static(message),
            location: None,
            is_suspension_retryable: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }

    /// Attaches a structured [`DFDLErrorCode`] to this error.
    #[inline]
    #[must_use]
    pub const fn with_code(mut self, code: DFDLErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Replaces the message text while preserving `kind`, `code`, `location`, and
    /// `is_suspension_retryable`.
    #[inline]
    #[must_use]
    pub fn wrap_message(mut self, message: impl Into<String>) -> Self {
        self.message = ErrorMessage::Allocated(message.into());
        self
    }

    /// Updates both `kind` and diagnostic message while preserving `code`, `location`, and
    /// `is_suspension_retryable`.
    #[inline]
    #[must_use]
    pub fn with_kind_and_message(
        mut self,
        kind: DFDLErrorKind,
        message: impl Into<String>,
    ) -> Self {
        self.kind = kind;
        self.message = ErrorMessage::Allocated(message.into());
        self
    }

    /// Attaches source location details to the error.
    #[inline]
    #[must_use]
    pub const fn with_location(mut self, location: SourceLocation) -> Self {
        self.location = Some(location);
        self
    }

    /// Marks this error as an unresolved forward dependency eligible for
    /// unparser suspension retry (§17, §18.6).
    #[inline]
    #[must_use]
    pub const fn into_suspension_retryable(mut self) -> Self {
        self.is_suspension_retryable = true;
        self
    }

    /// Returns `true` if this error represents an unresolved forward dependency
    /// eligible for unparser suspension retry.
    #[inline]
    #[must_use]
    pub const fn is_suspension_retryable(&self) -> bool {
        self.is_suspension_retryable
    }

    /// Marks that schema-context metadata has already been attached to this error.
    #[inline]
    #[must_use]
    pub const fn with_schema_context(mut self) -> Self {
        self.context_flags |= Self::CTX_SCHEMA;
        self
    }

    /// Returns `true` if schema-context metadata is already attached to this error.
    #[inline]
    #[must_use]
    pub const fn has_schema_context(&self) -> bool {
        (self.context_flags & Self::CTX_SCHEMA) != 0
    }

    /// Marks that element population context has already been attached to this error.
    #[inline]
    #[must_use]
    pub const fn with_populate_context(mut self) -> Self {
        self.context_flags |= Self::CTX_POPULATE;
        self
    }

    /// Returns `true` if element population context is already attached to this error.
    #[inline]
    #[must_use]
    pub const fn has_populate_context(&self) -> bool {
        (self.context_flags & Self::CTX_POPULATE) != 0
    }

    /// Marks that an element name context has already been attached to this error.
    #[inline]
    #[must_use]
    pub const fn with_element_context(mut self) -> Self {
        self.context_flags |= Self::CTX_ELEMENT;
        self
    }

    /// Returns `true` if an element name context is already attached to this error.
    #[inline]
    #[must_use]
    pub const fn has_element_context(&self) -> bool {
        (self.context_flags & Self::CTX_ELEMENT) != 0
    }

    /// Records the explicit bit shortage count associated with this insufficient-data error.
    #[inline]
    #[must_use]
    pub const fn with_shortage_bits(mut self, bits: usize) -> Self {
        self.shortage_bits = Some(bits);
        self
    }

    /// Returns the explicit bit shortage count if recorded on this error.
    #[inline]
    #[must_use]
    pub const fn shortage_bits(&self) -> Option<usize> {
        self.shortage_bits
    }

    /// Constructs an arithmetic overflow error.
    #[inline]
    #[must_use]
    pub const fn arithmetic_overflow(message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::ExpressionError, message)
    }

    /// Returns true if the error represents a fatal, non-recoverable condition
    /// (such as SchemaDefinition, ImplementationLimit, or InternalInvariant)
    /// that must NOT trigger speculative backtracking at Points of Uncertainty.
    #[inline]
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        matches!(
            self.kind,
            DFDLErrorKind::SchemaDefinition
                | DFDLErrorKind::ImplementationLimit
                | DFDLErrorKind::InternalInvariant
                | DFDLErrorKind::TypeError
        )
    }
}

impl fmt::Display for DFDLError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            Some(loc) => write!(
                f,
                "[{:?}] at offset {}: {}",
                self.kind, loc.byte_offset, self.message
            ),
            None => write!(f, "[{:?}]: {}", self.kind, self.message),
        }
    }
}

impl core::error::Error for DFDLError {}

impl From<dfdl_xml::XmlError> for DFDLError {
    fn from(err: dfdl_xml::XmlError) -> Self {
        let kind = match err.kind {
            dfdl_xml::XmlErrorKind::Parse => DFDLErrorKind::Parse,
            dfdl_xml::XmlErrorKind::NamespaceViolation
            | dfdl_xml::XmlErrorKind::DisallowedDtd => DFDLErrorKind::SchemaDefinition,
            dfdl_xml::XmlErrorKind::LimitExceeded => DFDLErrorKind::ImplementationLimit,
            dfdl_xml::XmlErrorKind::InternalInvariant => DFDLErrorKind::InternalInvariant,
        };
        let message = match err.message {
            dfdl_xml::XmlErrorMessage::Static(s) => ErrorMessage::Static(s),
            dfdl_xml::XmlErrorMessage::Allocated(s) => ErrorMessage::Allocated(s),
        };
        Self {
            kind,
            code: None,
            message,
            location: err.location,
            is_suspension_retryable: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }
}

/// Specialized Result alias for DFDL engine operations.
pub type DFDLResult<T> = Result<T, DFDLError>;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn test_error_creation_and_display() {
        let err = DFDLError::new(DFDLErrorKind::SchemaDefinition, "Invalid property value")
            .with_location(SourceLocation::at_offset(42));

        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert_eq!(err.location, Some(SourceLocation::at_offset(42)));
        assert_eq!(
            err.to_string(),
            "[SchemaDefinition] at offset 42: Invalid property value"
        );
    }

    #[test]
    fn test_static_error_creation() {
        const ERR: DFDLError = DFDLError::new_static(DFDLErrorKind::Parse, "Static end of input");
        assert_eq!(ERR.kind, DFDLErrorKind::Parse);
        assert_eq!(ERR.message.as_str(), "Static end of input");
    }

    #[test]
    fn test_from_xml_error_preserves_kinds_messages_and_location() {
        let loc = SourceLocation::at_offset(17).with_line_col(2, 4);
        for (xml_kind, dfdl_kind) in [
            (dfdl_xml::XmlErrorKind::Parse, DFDLErrorKind::Parse),
            (
                dfdl_xml::XmlErrorKind::NamespaceViolation,
                DFDLErrorKind::SchemaDefinition,
            ),
            (
                dfdl_xml::XmlErrorKind::DisallowedDtd,
                DFDLErrorKind::SchemaDefinition,
            ),
            (
                dfdl_xml::XmlErrorKind::LimitExceeded,
                DFDLErrorKind::ImplementationLimit,
            ),
            (
                dfdl_xml::XmlErrorKind::InternalInvariant,
                DFDLErrorKind::InternalInvariant,
            ),
        ] {
            let xml_static =
                dfdl_xml::XmlError::new_static(xml_kind, "static msg").with_location(loc);
            let mapped_static = DFDLError::from(xml_static);
            assert_eq!(mapped_static.kind, dfdl_kind);
            assert_eq!(mapped_static.message, ErrorMessage::Static("static msg"));
            assert_eq!(mapped_static.location, Some(loc));
            assert!(!mapped_static.is_suspension_retryable);

            let xml_dyn = dfdl_xml::XmlError::new(xml_kind, "dyn msg").with_location(loc);
            let mapped_dyn = DFDLError::from(xml_dyn);
            assert_eq!(mapped_dyn.kind, dfdl_kind);
            assert_eq!(
                mapped_dyn.message,
                ErrorMessage::Allocated(String::from("dyn msg"))
            );
            assert_eq!(mapped_dyn.location, Some(loc));
        }
    }

    #[test]
    fn test_error_code_wrappers_and_core_error_trait() {
        let loc = SourceLocation::at_offset(99).with_line_col(5, 8);
        let base = DFDLError::new(DFDLErrorKind::ExpressionError, "node missing")
            .with_code(DFDLErrorCode::MissingNode)
            .with_location(loc)
            .into_suspension_retryable();

        let wrapped = base.clone().wrap_message("Unparse Error: outer context");
        assert_eq!(wrapped.kind, DFDLErrorKind::ExpressionError);
        assert_eq!(wrapped.code, Some(DFDLErrorCode::MissingNode));
        assert_eq!(wrapped.location, Some(loc));
        assert!(wrapped.is_suspension_retryable());
        assert_eq!(wrapped.message.as_str(), "Unparse Error: outer context");

        let rekinded = base.with_kind_and_message(DFDLErrorKind::Unparse, "Unparse Error: wrapped");
        assert_eq!(rekinded.kind, DFDLErrorKind::Unparse);
        assert_eq!(rekinded.code, Some(DFDLErrorCode::MissingNode));
        assert_eq!(rekinded.location, Some(loc));
        assert!(rekinded.is_suspension_retryable());

        fn assert_error<E: core::error::Error>(_: &E) {}
        assert_error(&rekinded);
    }

    #[test]
    fn test_context_flags_and_shortage_bits_preserved_across_wrappers() {
        let loc = SourceLocation::at_offset(12);
        let err = DFDLError::new(DFDLErrorKind::Parse, "insufficient bits")
            .with_code(DFDLErrorCode::MissingNode)
            .with_location(loc)
            .into_suspension_retryable()
            .with_schema_context()
            .with_populate_context()
            .with_element_context()
            .with_shortage_bits(32);

        assert!(err.has_schema_context());
        assert!(err.has_populate_context());
        assert!(err.has_element_context());
        assert_eq!(err.shortage_bits(), Some(32));

        let wrapped = err.clone().wrap_message("wrapped message");
        assert!(wrapped.has_schema_context());
        assert!(wrapped.has_populate_context());
        assert!(wrapped.has_element_context());
        assert_eq!(wrapped.shortage_bits(), Some(32));
        assert!(wrapped.is_suspension_retryable());
        assert_eq!(wrapped.location, Some(loc));

        let rekinded = err.with_kind_and_message(DFDLErrorKind::SchemaDefinition, "rekinded");
        assert_eq!(rekinded.kind, DFDLErrorKind::SchemaDefinition);
        assert!(rekinded.has_schema_context());
        assert!(rekinded.has_populate_context());
        assert!(rekinded.has_element_context());
        assert_eq!(rekinded.shortage_bits(), Some(32));
        assert!(rekinded.is_suspension_retryable());
        assert_eq!(rekinded.location, Some(loc));

        let plain = DFDLError::new_static(DFDLErrorKind::Parse, "plain");
        assert!(!plain.has_schema_context());
        assert!(!plain.has_populate_context());
        assert!(!plain.has_element_context());
        assert_eq!(plain.shortage_bits(), None);
    }
}
