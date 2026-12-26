//! Typed DFDL diagnostics and error classification.
//!
//! Implements `#![no_std]` + `alloc` structured failure classifications defined
//! by DFDL 1.0 §3.2 and Appendix F, supporting compile-time static diagnostics,
//! runtime backtracking control, unparser suspension retries, and programmatic
//! error codes.
//!
//! # Architecture & Key Invariants
//!
//! - `DFDLErrorKind` separates fatal, non-backtrackable failures
//!   (`SchemaDefinition`, `ImplementationLimit`, `InternalInvariant`, `TypeError`)
//!   from speculative Processing Errors (`Parse`, `Unparse`, `ExpressionError`)
//!   that may trigger backtracking at Points of Uncertainty (`is_fatal()`).
//! - `DFDLErrorCode` attaches machine-readable failure reasons without brittle
//!   substring matching on diagnostic prose.
//! - `ErrorMessage` allows `const` zero-allocation static errors alongside
//!   heap-allocated contextual messages.
//! - Bitflags (`CTX_SCHEMA`, `CTX_POPULATE`, `CTX_ELEMENT`) ensure outer error
//!   wrappers do not duplicate diagnostic context already attached inner-side,
//!   while `shortage_bits` preserves exact bit shortfalls for streaming resumption.
//! - `is_suspension_retryable` identifies unresolved forward-reference errors
//!   eligible for DFDL unparser suspension retry (§17, §18.6).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
//! - [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106)
//! - [DFDL 1.0 §9.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570107)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
//! - [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273)

extern crate alloc;
use alloc::string::String;
use core::fmt;

use crate::types::SourceLocation;

/// Typed semantic error code attached to a `DFDLError` so callers can match
/// failure reasons structurally without brittle string scanning on diagnostic messages.
///
/// Represented as `u8` for compact storage inside diagnostic structs and fast
/// equality matching in expression, schema-compiler, and codec error handlers.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DFDLErrorCode {
    /// Target element or node does not exist in the Infoset document along the evaluated XPath/DFDL path.
    MissingNode,
    /// Element or variable currently has no value (for example, unpopulated forward dependency or unset variable).
    NodeHasNoValue,
    /// Complex element accessed where a simple scalar value is required by an expression or function.
    NotSimpleValue,
    /// 1-based array occurrence index in a DFDL path predicate is out of bounds for the element's occurrences.
    ArrayIndexOutOfRange,
    /// Circular dependency across Infoset elements, `dfdl:length` expressions, or DFDL variables.
    CircularReference,
    /// Relative path navigation (`..`) attempted to step above the Infoset document root element.
    PastRootNavigation,
    /// Referenced DFDL variable QName is not declared via `dfdl:defineVariable` in visible scope.
    UndefinedVariable,
    /// Type conversion or constructor cast failed due to invalid lexical or value form.
    ConversionFailed,
    /// Numeric value overflowed or violated target XSD/DFDL type bounds.
    ValueOutOfRange,
    /// Integer division (`idiv`) or modulo (`mod`) attempted with a zero divisor.
    IntegerDivByZero,
    /// Hex constructor string (`xs:hexBinary`) exceeded the maximum permitted hex digit limit.
    MaxHexDigitsExceeded,
    /// Circular `dfdl:defineFormat` `ref` inheritance chain detected during schema compilation.
    CircularDefineFormat,
    /// Data/stream position is not aligned to a required byte boundary (`bitOrder` or charset mandatory text alignment).
    NotByteAligned,
    /// Negative numeric value supplied to an unsigned-only BCD (Binary Coded Decimal) representation.
    BcdNegativeValue,
    /// Byte length was not a multiple of 2 for the `twoByteSwap` layer transform.
    TwoByteSwapOddLength,
    /// Configured tunable implementation limit (e.g., year bounds or `maxOccursBounds`) exceeded.
    TunableLimitExceeded,
}

/// DFDL error classification enumeration matching DFDL 1.0 §3.2 and Appendix F.
///
/// Determines both diagnostic reporting categories and backtracking eligibility
/// at Points of Uncertainty (`DFDLError::is_fatal`).
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
/// - [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DFDLErrorKind {
    /// Schema Definition Error (SDE): invalid, malformed, or contradictory DFDL schema; always fatal.
    SchemaDefinition,
    /// Parse Error (PE): failure during parsing of physical data into a DFDL Infoset; backtrackable at PoUs.
    Parse,
    /// Unparse Error (UE): failure during unparsing of a DFDL Infoset into physical data.
    Unparse,
    /// Validation Error: optional XSD facet or structural validation failure; non-fatal to parse backtracking.
    Validation,
    /// Expression Error: evaluation or syntax failure in a DFDL XPath expression.
    ExpressionError,
    /// Type Error: static or runtime type mismatch in an expression or property conversion; treated as fatal.
    TypeError,
    /// Recoverable Error: non-fatal diagnostic emitted during schema or runtime processing.
    Recoverable,
    /// Implementation Limit Error: configured resource limit, memory cap, or recursion budget exceeded; fatal.
    ImplementationLimit,
    /// External Callback Error: failure returned by a user-supplied resolver, layer, or trace hook.
    ExternalCallback,
    /// Internal Invariant Error: unexpected engine state violation indicating a bug; always fatal.
    InternalInvariant,
}

/// Message payload abstraction supporting heap-allocated `String` or zero-allocation `&'static str`.
///
/// Enables `const fn` static error construction in `#![no_std]` contexts while
/// allowing formatted contextual diagnostics when errors propagate up the stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorMessage {
    /// Zero-allocation static string slice reference, usable in `const` contexts.
    Static(&'static str),
    /// Dynamically allocated string message carrying runtime diagnostic context.
    Allocated(String),
}

impl ErrorMessage {
    /// Returns a string slice reference to the message payload.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` view over either the static slice or owned `String`.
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
    /// Formats the inner error message slice verbatim to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Structured DFDL Diagnostic record.
///
/// Carries the DFDL error classification, optional structured `DFDLErrorCode`,
/// static or allocated diagnostic message, optional 0-based `SourceLocation`,
/// unparser suspension retry eligibility, context-deduplication flags, and
/// optional bit-shortage hint for streaming callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DFDLError {
    /// Classification category of this error per DFDL 1.0 §3.2.
    pub kind: DFDLErrorKind,
    /// Optional structured semantic error code identifying specific failure conditions.
    pub code: Option<DFDLErrorCode>,
    /// Detailed diagnostic message payload (static or heap-allocated).
    pub message: ErrorMessage,
    /// Optional source location details (0-based byte offset and optional 1-based line/column).
    pub location: Option<SourceLocation>,
    /// Whether this error reflects an unresolved forward dependency eligible
    /// for unparser suspension retry (§17, §18.6).
    pub is_suspension_retryable: bool,
    /// Bitflags tracking structured diagnostic contexts already attached to this error
    /// (`CTX_SCHEMA`, `CTX_POPULATE`, `CTX_ELEMENT`) to avoid redundant message wrapping.
    context_flags: u8,
    /// Explicit missing bit requirement for insufficient-data diagnostics (in bits, `>= 0`).
    shortage_bits: Option<usize>,
}

impl DFDLError {
    /// Context bitflag indicating schema-level location/context has been attached.
    const CTX_SCHEMA: u8 = 1 << 0;
    /// Context bitflag indicating element-population context has been attached.
    const CTX_POPULATE: u8 = 1 << 1;
    /// Context bitflag indicating enclosing element QName/path context has been attached.
    const CTX_ELEMENT: u8 = 1 << 2;

    /// Constructs a new `DFDLError` with a heap-allocated message string.
    ///
    /// # Arguments
    ///
    /// * `kind` - DFDL error classification category.
    /// * `message` - Human-readable diagnostic text copied into an owned `String`.
    ///
    /// # Returns
    ///
    /// A `DFDLError` with `code: None`, `location: None`, `is_suspension_retryable: false`,
    /// zeroed `context_flags`, and `shortage_bits: None`.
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

    /// Constructs a `const`-compatible `DFDLError` backed by a `'static` string slice.
    ///
    /// # Arguments
    ///
    /// * `kind` - DFDL error classification category.
    /// * `message` - Static diagnostic string requiring no heap allocation.
    ///
    /// # Returns
    ///
    /// A `DFDLError` usable in `const` items and zero-allocation error paths.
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

    /// Attaches a structured `DFDLErrorCode` to this error.
    ///
    /// # Arguments
    ///
    /// * `code` - Semantic error code identifying the specific failure condition.
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `self.code = Some(code)`.
    #[inline]
    #[must_use]
    pub const fn with_code(mut self, code: DFDLErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Replaces the message text while preserving `kind`, `code`, `location`,
    /// `is_suspension_retryable`, `context_flags`, and `shortage_bits`.
    ///
    /// # Arguments
    ///
    /// * `message` - New diagnostic message (typically wrapping an inner message with outer context).
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with an allocated `ErrorMessage`.
    #[inline]
    #[must_use]
    pub fn wrap_message(mut self, message: impl Into<String>) -> Self {
        self.message = ErrorMessage::Allocated(message.into());
        self
    }

    /// Updates both `kind` and diagnostic message while preserving `code`, `location`,
    /// `is_suspension_retryable`, `context_flags`, and `shortage_bits`.
    ///
    /// # Arguments
    ///
    /// * `kind` - New DFDL error classification (for example, promoting an expression error to `Unparse`).
    /// * `message` - Replacement diagnostic message.
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with the new classification and allocated message.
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
    ///
    /// # Arguments
    ///
    /// * `location` - Source location (0-based byte offset and optional 1-based line/column).
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `self.location = Some(location)`.
    #[inline]
    #[must_use]
    pub const fn with_location(mut self, location: SourceLocation) -> Self {
        self.location = Some(location);
        self
    }

    /// Marks this error as an unresolved forward dependency eligible for
    /// unparser suspension retry (§17, §18.6).
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `is_suspension_retryable = true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    #[inline]
    #[must_use]
    pub const fn into_suspension_retryable(mut self) -> Self {
        self.is_suspension_retryable = true;
        self
    }

    /// Returns `true` if this error represents an unresolved forward dependency
    /// eligible for unparser suspension retry.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    #[inline]
    #[must_use]
    pub const fn is_suspension_retryable(&self) -> bool {
        self.is_suspension_retryable
    }

    /// Marks that schema-context metadata has already been attached to this error.
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `CTX_SCHEMA` set.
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
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `CTX_POPULATE` set.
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
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `CTX_ELEMENT` set.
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
    ///
    /// # Arguments
    ///
    /// * `bits` - Number of additional bits required by the parser to continue.
    ///
    /// # Returns
    ///
    /// Updated `DFDLError` with `shortage_bits = Some(bits)`.
    #[inline]
    #[must_use]
    pub const fn with_shortage_bits(mut self, bits: usize) -> Self {
        self.shortage_bits = Some(bits);
        self
    }

    /// Returns the explicit bit shortage count (in bits) if recorded on this error.
    #[inline]
    #[must_use]
    pub const fn shortage_bits(&self) -> Option<usize> {
        self.shortage_bits
    }

    /// Constructs a static `DFDLErrorKind::ExpressionError` for arithmetic overflow.
    ///
    /// # Arguments
    ///
    /// * `message` - Static diagnostic message describing the overflowed operation.
    ///
    /// # Returns
    ///
    /// A `const`-compatible `DFDLError` classified as `ExpressionError`.
    #[inline]
    #[must_use]
    pub const fn arithmetic_overflow(message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::ExpressionError, message)
    }

    /// Returns `true` if the error represents a fatal, non-recoverable condition
    /// (`SchemaDefinition`, `ImplementationLimit`, `InternalInvariant`, or `TypeError`)
    /// that must NOT trigger speculative backtracking at Points of Uncertainty.
    ///
    /// # Returns
    ///
    /// `true` for fatal errors that abort PoU backtracking immediately; `false`
    /// for backtrackable processing errors (`Parse`, `Unparse`, `ExpressionError`,
    /// `Validation`, `Recoverable`, `ExternalCallback`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
    #[inline]
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        // Schema definition, resource limit, internal invariant, and type errors are
        // structural/static failures rather than data mismatches, so PoUs must re-raise them.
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
    /// Formats the diagnostic as `[Kind] at offset N: message` when a location
    /// is present, or `[Kind]: message` otherwise.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            // Include the 0-based byte offset when a source location is attached.
            Some(loc) => write!(
                f,
                "[{:?}] at offset {}: {}",
                self.kind, loc.byte_offset, self.message
            ),
            // Omit offset clause when no stream/source location was recorded.
            None => write!(f, "[{:?}]: {}", self.kind, self.message),
        }
    }
}

impl core::error::Error for DFDLError {}

impl DFDLError {
    /// Converts a `dfdl_xml::XmlError` encountered during XSD/DFDL schema parsing into a
    /// [`DFDLError`], classifying `XmlErrorKind::Parse` as `SchemaDefinition` rather than
    /// backtrackable runtime `Parse` (`AUD-L01`).
    #[must_use]
    pub fn from_xml_schema_error(err: dfdl_xml::XmlError) -> Self {
        let kind = match err.kind {
            dfdl_xml::XmlErrorKind::LimitExceeded => DFDLErrorKind::ImplementationLimit,
            dfdl_xml::XmlErrorKind::InternalInvariant => DFDLErrorKind::InternalInvariant,
            _ => DFDLErrorKind::SchemaDefinition,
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

impl From<dfdl_xml::XmlError> for DFDLError {
    /// Converts a low-level `dfdl_xml::XmlError` into a `DFDLError`, mapping
    /// XML error categories to DFDL classifications while preserving the
    /// message allocation strategy and `SourceLocation`.
    fn from(err: dfdl_xml::XmlError) -> Self {
        // Map XML error categories to their corresponding DFDL failure kinds:
        // namespace and DTD violations are treated as SchemaDefinition errors.
        let kind = match err.kind {
            dfdl_xml::XmlErrorKind::Parse => DFDLErrorKind::Parse,
            dfdl_xml::XmlErrorKind::NamespaceViolation | dfdl_xml::XmlErrorKind::DisallowedDtd => {
                DFDLErrorKind::SchemaDefinition
            }
            dfdl_xml::XmlErrorKind::LimitExceeded => DFDLErrorKind::ImplementationLimit,
            dfdl_xml::XmlErrorKind::InternalInvariant => DFDLErrorKind::InternalInvariant,
            _ => DFDLErrorKind::Parse,
        };
        // Preserve static vs heap-allocated message variants across the crate boundary.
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

/// Specialized `Result` alias for DFDL engine operations returning `DFDLError`.
pub type DFDLResult<T> = Result<T, DFDLError>;

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// Verifies `DFDLError::new`, `with_location`, and `Display` formatting with byte offset.
    #[test]
    fn test_error_creation_and_display() {
        // Arrange: create a SchemaDefinition error anchored at byte offset 42.
        let err = DFDLError::new(DFDLErrorKind::SchemaDefinition, "Invalid property value")
            .with_location(SourceLocation::at_offset(42));

        // Assert: verify kind, location, and formatted Display output.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert_eq!(err.location, Some(SourceLocation::at_offset(42)));
        assert_eq!(
            err.to_string(),
            "[SchemaDefinition] at offset 42: Invalid property value"
        );
    }

    /// Verifies `const` construction of `DFDLError::new_static` without heap allocation.
    #[test]
    fn test_static_error_creation() {
        // Arrange: evaluate static error construction in a `const` context.
        const ERR: DFDLError = DFDLError::new_static(DFDLErrorKind::Parse, "Static end of input");
        // Assert: verify preserved kind and static message slice.
        assert_eq!(ERR.kind, DFDLErrorKind::Parse);
        assert_eq!(ERR.message.as_str(), "Static end of input");
    }

    /// Verifies `From<dfdl_xml::XmlError>` maps every `XmlErrorKind`, message variant, and location accurately.
    #[test]
    fn test_from_xml_error_preserves_kinds_messages_and_location() {
        // Arrange: attach both byte offset and line/column coordinates to test location forwarding.
        let loc = SourceLocation::at_offset(17).with_line_col(2, 4);
        // Act & Assert: check each XmlErrorKind mapping with both static and allocated messages.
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
            // Verify static XML error conversion keeps `ErrorMessage::Static` and clears retry flag.
            let xml_static =
                dfdl_xml::XmlError::new_static(xml_kind, "static msg").with_location(loc);
            let mapped_static = DFDLError::from(xml_static);
            assert_eq!(mapped_static.kind, dfdl_kind);
            assert_eq!(mapped_static.message, ErrorMessage::Static("static msg"));
            assert_eq!(mapped_static.location, Some(loc));
            assert!(!mapped_static.is_suspension_retryable);

            // Verify heap-allocated XML error conversion keeps `ErrorMessage::Allocated`.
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

    /// Verifies `wrap_message`, `with_kind_and_message`, and `core::error::Error` conformance.
    #[test]
    fn test_error_code_wrappers_and_core_error_trait() {
        // Arrange: build an ExpressionError carrying code, location, and suspension-retry flag.
        let loc = SourceLocation::at_offset(99).with_line_col(5, 8);
        let base = DFDLError::new(DFDLErrorKind::ExpressionError, "node missing")
            .with_code(DFDLErrorCode::MissingNode)
            .with_location(loc)
            .into_suspension_retryable();

        // Act & Assert: `wrap_message` replaces text while preserving kind, code, location, and retry flag.
        let wrapped = base.clone().wrap_message("Unparse Error: outer context");
        assert_eq!(wrapped.kind, DFDLErrorKind::ExpressionError);
        assert_eq!(wrapped.code, Some(DFDLErrorCode::MissingNode));
        assert_eq!(wrapped.location, Some(loc));
        assert!(wrapped.is_suspension_retryable());
        assert_eq!(wrapped.message.as_str(), "Unparse Error: outer context");

        // Act & Assert: `with_kind_and_message` updates kind/text while preserving code, location, and retry flag.
        let rekinded = base.with_kind_and_message(DFDLErrorKind::Unparse, "Unparse Error: wrapped");
        assert_eq!(rekinded.kind, DFDLErrorKind::Unparse);
        assert_eq!(rekinded.code, Some(DFDLErrorCode::MissingNode));
        assert_eq!(rekinded.location, Some(loc));
        assert!(rekinded.is_suspension_retryable());

        // Compile-time check that DFDLError implements `core::error::Error`.
        fn assert_error<E: core::error::Error>(_: &E) {}
        assert_error(&rekinded);
    }

    /// Verifies `context_flags` and `shortage_bits` survive `wrap_message` and `with_kind_and_message`, and default to unset.
    #[test]
    fn test_context_flags_and_shortage_bits_preserved_across_wrappers() {
        // Arrange: populate all three context flags and a 32-bit shortage annotation.
        let loc = SourceLocation::at_offset(12);
        let err = DFDLError::new(DFDLErrorKind::Parse, "insufficient bits")
            .with_code(DFDLErrorCode::MissingNode)
            .with_location(loc)
            .into_suspension_retryable()
            .with_schema_context()
            .with_populate_context()
            .with_element_context()
            .with_shortage_bits(32);

        // Assert: all flags and shortage bits are set on the original error.
        assert!(err.has_schema_context());
        assert!(err.has_populate_context());
        assert!(err.has_element_context());
        assert_eq!(err.shortage_bits(), Some(32));

        // Act & Assert: `wrap_message` preserves all context flags and shortage bits.
        let wrapped = err.clone().wrap_message("wrapped message");
        assert!(wrapped.has_schema_context());
        assert!(wrapped.has_populate_context());
        assert!(wrapped.has_element_context());
        assert_eq!(wrapped.shortage_bits(), Some(32));
        assert!(wrapped.is_suspension_retryable());
        assert_eq!(wrapped.location, Some(loc));

        // Act & Assert: `with_kind_and_message` preserves all context flags and shortage bits.
        let rekinded = err.with_kind_and_message(DFDLErrorKind::SchemaDefinition, "rekinded");
        assert_eq!(rekinded.kind, DFDLErrorKind::SchemaDefinition);
        assert!(rekinded.has_schema_context());
        assert!(rekinded.has_populate_context());
        assert!(rekinded.has_element_context());
        assert_eq!(rekinded.shortage_bits(), Some(32));
        assert!(rekinded.is_suspension_retryable());
        assert_eq!(rekinded.location, Some(loc));

        // Assert: a freshly constructed static error starts with empty flags and `None` shortage.
        let plain = DFDLError::new_static(DFDLErrorKind::Parse, "plain");
        assert!(!plain.has_schema_context());
        assert!(!plain.has_populate_context());
        assert!(!plain.has_element_context());
        assert_eq!(plain.shortage_bits(), None);
    }
}
