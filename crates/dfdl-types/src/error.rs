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
//! - `DFDLErrorSubtype` attaches grouped Level-2 machine-readable failure reasons
//!   without brittle substring matching on diagnostic prose.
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

/// Level-2 classification for Schema Definition Errors (compile-time and runtime SDEs).
///
/// Fieldless `#[repr(u8)]` enum enabling zero-allocation `const` error construction
/// and exact structural matching without brittle prose checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SdeKind {
    /// A required DFDL property is missing or undefined on the schema component (§8.2, §10).
    MissingRequiredProperty,
    /// A DFDL property value is syntactically valid text but violates allowed enum or range rules.
    InvalidPropertyValue,
    /// A `NonEmptyStringLiteral` or `NonEmptyListOfDFDLStringLiteral` property is empty or contains raw whitespace.
    EmptyOrWhitespaceProperty,
    /// A property is incompatible with the element's XSD type (e.g., `textStandardBase` on `xs:float`/`xs:double`).
    IncompatiblePropertyForType,
    /// Invalid DFDL Section 19 regular expression pattern syntax.
    InvalidRegex,
    /// Invalid `dfdl:textNumberPattern` syntax or semantics (§13.6.1).
    InvalidNumberPattern,
    /// Invalid `dfdl:calendarPattern` syntax or semantics (§13.11.1).
    InvalidCalendarPattern,
    /// Invalid `dfdl:textNumberRep="zoned"` property combination or pattern (§13.6.2).
    InvalidZonedProperty,
    /// Invalid DFDL character entity syntax or disallowed entity in property literal (§6.3.1).
    InvalidEntity,
    /// Invalid XSD `length` / `minLength` / `maxLength` facet restriction or combination.
    InvalidLengthFacetRestriction,
    /// Circular `dfdl:defineFormat` `ref` inheritance chain.
    CircularDefineFormat,
    /// Circular dependency across Infoset elements, length expressions, or variables.
    CircularReference,
    /// Referenced DFDL variable QName is not declared in visible scope (§7.7).
    UndefinedVariable,
    /// Syntactically invalid DFDL/XPath expression or unterminated `{ ...` delimiter (§6.3.2, §18).
    ExpressionSyntax,
    /// Valid XPath 2.0 construct explicitly excluded from the DFDL expression subset (e.g., `//`, `*`, `text()`).
    UnsupportedExpression,
    /// Relative path expression (`..`) attempted to navigate above the Infoset document root.
    PastRootNavigation,
    /// Explicit QName prefix lacks an in-scope XML namespace declaration (§6.1, `XPST0081`).
    UnboundPrefix,
    /// Static or runtime expression type mismatch violating DFDL/XPath typing rules.
    TypeMismatch,
    /// Missing DFDL schema namespace/annotations or disallowed XML construct (e.g., DTD).
    NonDfdlSchema,
    /// Ambiguous choice branch matching (e.g., UPA violation on unparse).
    AmbiguousChoice,
    /// Uncategorized Schema Definition Error pending finer classification.
    Other,
}

/// Level-2 classification for directional Processing Errors (`Parse` and `Unparse`).
///
/// Shared between `DFDLErrorKind::Parse` and `DFDLErrorKind::Unparse` per DFDL 1.0 §3.2
/// so subtype metadata stays intact when reclassifying errors across evaluation boundaries.
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ProcessingKind {
    /// Input or bounded region lacked sufficient bits or bytes to decode/encode the item.
    InsufficientData,
    /// Expected initiator or terminator delimiter did not match the data stream (§12.2).
    DelimiterMismatch,
    /// Expected sequence separator delimiter did not match the data stream (§14.2).
    SeparatorMismatch,
    /// A `dfdl:assert` or `dfdl:discriminator` test failed with processing-error semantics (§7.3, §7.6).
    AssertionFailed,
    /// Parsed or unparsed array occurrence count fell below required `minOccurs` (§16).
    MinOccursNotMet,
    /// Unordered sequence encountered multiple occurrences of a scalar (`maxOccurs="1"`) element (§14.2).
    UnorderedSequenceDuplicateScalar,
    /// Lexical or value type conversion/cast failed (`FORG0001`).
    ConversionFailed,
    /// Numeric value overflowed or violated target XSD/DFDL type bounds.
    ValueOutOfRange,
    /// Integer division (`idiv`) or modulo (`mod`) attempted with a zero divisor (`FOAR0001`).
    IntegerDivByZero,
    /// Invalid digit or sign nibble encountered in packed decimal, BCD, or IBM 4690 data (§13.7.1).
    InvalidPackedNibble,
    /// Negative numeric value supplied to unsigned-only BCD representation (§13.7.1).
    BcdNegativeValue,
    /// Invalid overpunch/sign or digit character encountered while parsing/unparsing zoned text numbers (§13.6.2).
    InvalidZonedData,
    /// Runtime text number failed to match `dfdl:textNumberPattern` or formatting rules (§13.6.1).
    InvalidNumberFormat,
    /// Invalid calendar date, time, datetime, or timezone representation (§13.11).
    InvalidCalendarData,
    /// Invalid lexical `xs:boolean` representation (`true`/`false`/`1`/`0` or custom boolean reps).
    InvalidBooleanLexical,
    /// Referenced Infoset element or node does not exist along the evaluated path.
    MissingNode,
    /// Referenced element or variable currently has no value (e.g., unset forward dependency).
    NodeHasNoValue,
    /// Complex element accessed where a simple scalar value is required.
    NotSimpleValue,
    /// 1-based array occurrence index in a DFDL path predicate is out of bounds.
    ArrayIndexOutOfRange,
    /// Stream position is not aligned to a required byte boundary (`bitOrder` / MTA).
    NotByteAligned,
    /// Explicit XPath `fn:error()` invocation (`err:FOER0000`).
    FnError,
    /// Byte length was not a multiple of 2 for the `twoByteSwap` layer transform.
    TwoByteSwapOddLength,
    /// Uncategorized Processing Error pending finer classification.
    Other,
}

/// Level-2 classification for XSD Validation Errors (`DFDLErrorKind::Validation`).
///
/// # Normative References
///
/// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ValidationKind {
    /// Element occurrence count is below XSD `minOccurs`.
    MinOccurs,
    /// Element occurrence count exceeds XSD `maxOccurs`.
    MaxOccurs,
    /// Value violates XSD `length`, `minLength`, or `maxLength` facet.
    LengthFacet,
    /// Value violates XSD numeric range facets (`minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`).
    NumericRangeFacet,
    /// Value fails XSD `pattern` facet regex matching.
    PatternFacet,
    /// Value is not a member of the XSD `enumeration` facet.
    EnumerationFacet,
    /// Value does not equal the declared XSD `fixed` attribute value.
    FixedValue,
    /// Failure raised by `dfdl:checkConstraints` or recoverable assertion (`failureType="recoverableError"`).
    CheckConstraints,
    /// Uncategorized Validation Error pending finer classification.
    Other,
}

/// Level-2 classification for Implementation Limit Errors (`DFDLErrorKind::ImplementationLimit`).
///
/// # Normative References
///
/// - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LimitKind {
    /// Calendar year violated tunable `minValidYear` / `maxValidYear` bounds.
    YearOutOfRange,
    /// Hex constructor string exceeded maximum permitted hex digit count.
    MaxHexDigits,
    /// Array occurrence count exceeded tunable `maxOccursBounds`.
    MaxOccursBounds,
    /// Evaluation, schema lowering, or parser recursion depth exceeded maximum limit.
    RecursionDepth,
    /// Expression or regex execution work budget exceeded.
    WorkBudget,
    /// Pest PEG parser internal call limit exceeded.
    PestCallLimit,
    /// Fallible heap allocation failed (OOM protection).
    AllocationFailed,
    /// Other configured tunable implementation limit exceeded.
    TunableLimit,
    /// Uncategorized Implementation Limit Error pending finer classification.
    Other,
}

/// Grouped Level-2 semantic subtype attached to a [`DFDLError`].
///
/// Compact 2-byte `Copy` enum wrapping the four domain sub-enums so callers can
/// structurally distinguish error causes without matching prose strings.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DFDLErrorSubtype {
    /// Schema Definition Error subtype (compile-time or runtime SDE).
    Sde(SdeKind),
    /// Directional Processing Error subtype (`Parse` or `Unparse`).
    Processing(ProcessingKind),
    /// XSD / recoverable Validation Error subtype.
    Validation(ValidationKind),
    /// Implementation Limit Error subtype.
    Limit(LimitKind),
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
/// Carries the DFDL error classification, optional Level-2 `DFDLErrorSubtype`,
/// static or allocated diagnostic message, optional 0-based `SourceLocation`,
/// unparser suspension retry eligibility, context-deduplication flags, and
/// optional bit-shortage hint for streaming callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DFDLError {
    /// Classification category of this error per DFDL 1.0 §3.2.
    pub kind: DFDLErrorKind,
    /// Optional grouped Level-2 semantic subtype identifying the specific failure reason.
    pub subtype: Option<DFDLErrorSubtype>,
    /// Detailed diagnostic message payload (static or heap-allocated).
    pub message: ErrorMessage,
    /// Optional source location details (0-based byte offset and optional 1-based line/column).
    pub location: Option<SourceLocation>,
    /// Whether this error reflects an unresolved forward dependency eligible
    /// for unparser suspension retry (§17, §18.6).
    pub is_suspension_retryable: bool,
    /// Whether this Schema Definition Error was raised at parse/unparse runtime (RSDE)
    /// rather than during schema compilation.
    pub is_runtime_sde: bool,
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
    /// A `DFDLError` with `subtype: None`, `location: None`,
    /// `is_suspension_retryable: false`, `is_runtime_sde: false`, zeroed `context_flags`,
    /// and `shortage_bits: None`.
    #[inline]
    pub fn new(kind: DFDLErrorKind, message: &str) -> Self {
        Self {
            kind,
            subtype: None,
            message: ErrorMessage::Allocated(String::from(message)),
            location: None,
            is_suspension_retryable: false,
            is_runtime_sde: false,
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
            subtype: None,
            message: ErrorMessage::Static(message),
            location: None,
            is_suspension_retryable: false,
            is_runtime_sde: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }

    /// Constructs a compile-time Schema Definition Error with a typed [`SdeKind`].
    #[inline]
    pub fn sde(sde_kind: SdeKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::SchemaDefinition, message).with_sde_kind(sde_kind)
    }

    /// Constructs a `const`-compatible compile-time Schema Definition Error with a typed [`SdeKind`].
    #[inline]
    #[must_use]
    pub const fn sde_static(sde_kind: SdeKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::SchemaDefinition, message).with_sde_kind(sde_kind)
    }

    /// Constructs a Runtime Schema Definition Error (RSDE) with a typed [`SdeKind`].
    #[inline]
    pub fn runtime_sde(sde_kind: SdeKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::SchemaDefinition, message)
            .with_sde_kind(sde_kind)
            .with_runtime_sde()
    }

    /// Constructs a `const`-compatible Runtime Schema Definition Error (RSDE) with a typed [`SdeKind`].
    #[inline]
    #[must_use]
    pub const fn runtime_sde_static(sde_kind: SdeKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::SchemaDefinition, message)
            .with_sde_kind(sde_kind)
            .with_runtime_sde()
    }

    /// Constructs a Parse Error with a typed [`ProcessingKind`].
    #[inline]
    pub fn parse(proc_kind: ProcessingKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::Parse, message).with_processing_kind(proc_kind)
    }

    /// Constructs a `const`-compatible Parse Error with a typed [`ProcessingKind`].
    #[inline]
    #[must_use]
    pub const fn parse_static(proc_kind: ProcessingKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::Parse, message).with_processing_kind(proc_kind)
    }

    /// Constructs an Unparse Error with a typed [`ProcessingKind`].
    #[inline]
    pub fn unparse(proc_kind: ProcessingKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::Unparse, message).with_processing_kind(proc_kind)
    }

    /// Constructs a `const`-compatible Unparse Error with a typed [`ProcessingKind`].
    #[inline]
    #[must_use]
    pub const fn unparse_static(proc_kind: ProcessingKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::Unparse, message).with_processing_kind(proc_kind)
    }

    /// Constructs a Validation Error with a typed [`ValidationKind`].
    #[inline]
    pub fn validation(val_kind: ValidationKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::Validation, message).with_validation_kind(val_kind)
    }

    /// Constructs a `const`-compatible Validation Error with a typed [`ValidationKind`].
    #[inline]
    #[must_use]
    pub const fn validation_static(val_kind: ValidationKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::Validation, message).with_validation_kind(val_kind)
    }

    /// Constructs an Implementation Limit Error with a typed [`LimitKind`].
    #[inline]
    pub fn limit(limit_kind: LimitKind, message: &str) -> Self {
        Self::new(DFDLErrorKind::ImplementationLimit, message).with_limit_kind(limit_kind)
    }

    /// Constructs a `const`-compatible Implementation Limit Error with a typed [`LimitKind`].
    #[inline]
    #[must_use]
    pub const fn limit_static(limit_kind: LimitKind, message: &'static str) -> Self {
        Self::new_static(DFDLErrorKind::ImplementationLimit, message).with_limit_kind(limit_kind)
    }

    /// Attaches or overwrites the grouped Level-2 [`DFDLErrorSubtype`].
    #[inline]
    #[must_use]
    pub const fn with_subtype(mut self, subtype: DFDLErrorSubtype) -> Self {
        self.subtype = Some(subtype);
        self
    }

    /// Attaches or overwrites the Level-2 subtype with an [`SdeKind`].
    #[inline]
    #[must_use]
    pub const fn with_sde_kind(self, sde_kind: SdeKind) -> Self {
        self.with_subtype(DFDLErrorSubtype::Sde(sde_kind))
    }

    /// Attaches or overwrites the Level-2 subtype with a [`ProcessingKind`].
    #[inline]
    #[must_use]
    pub const fn with_processing_kind(self, proc_kind: ProcessingKind) -> Self {
        self.with_subtype(DFDLErrorSubtype::Processing(proc_kind))
    }

    /// Attaches or overwrites the Level-2 subtype with a [`ValidationKind`].
    #[inline]
    #[must_use]
    pub const fn with_validation_kind(self, val_kind: ValidationKind) -> Self {
        self.with_subtype(DFDLErrorSubtype::Validation(val_kind))
    }

    /// Attaches or overwrites the Level-2 subtype with a [`LimitKind`].
    #[inline]
    #[must_use]
    pub const fn with_limit_kind(self, limit_kind: LimitKind) -> Self {
        self.with_subtype(DFDLErrorSubtype::Limit(limit_kind))
    }

    /// Marks this error as a Runtime Schema Definition Error (`is_runtime_sde = true`).
    #[inline]
    #[must_use]
    pub const fn with_runtime_sde(mut self) -> Self {
        self.is_runtime_sde = true;
        self
    }

    /// Returns the attached Level-2 [`DFDLErrorSubtype`], if any.
    #[inline]
    #[must_use]
    pub const fn subtype(&self) -> Option<DFDLErrorSubtype> {
        self.subtype
    }

    /// Returns the [`SdeKind`] if this error carries `DFDLErrorSubtype::Sde`.
    #[inline]
    #[must_use]
    pub const fn sde_kind(&self) -> Option<SdeKind> {
        match self.subtype {
            Some(DFDLErrorSubtype::Sde(k)) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`ProcessingKind`] if this error carries `DFDLErrorSubtype::Processing`.
    #[inline]
    #[must_use]
    pub const fn processing_kind(&self) -> Option<ProcessingKind> {
        match self.subtype {
            Some(DFDLErrorSubtype::Processing(k)) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`ValidationKind`] if this error carries `DFDLErrorSubtype::Validation`.
    #[inline]
    #[must_use]
    pub const fn validation_kind(&self) -> Option<ValidationKind> {
        match self.subtype {
            Some(DFDLErrorSubtype::Validation(k)) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`LimitKind`] if this error carries `DFDLErrorSubtype::Limit`.
    #[inline]
    #[must_use]
    pub const fn limit_kind(&self) -> Option<LimitKind> {
        match self.subtype {
            Some(DFDLErrorSubtype::Limit(k)) => Some(k),
            _ => None,
        }
    }

    /// Returns `true` if this error is flagged as a Runtime Schema Definition Error (RSDE).
    #[inline]
    #[must_use]
    pub const fn is_runtime_sde(&self) -> bool {
        self.is_runtime_sde
    }

    /// Returns `true` if this error classifies as a Schema Definition Error (compile-time or runtime).
    ///
    /// Covers both `DFDLErrorKind::SchemaDefinition` and any `DFDLErrorKind::ExpressionError`
    /// carrying a `DFDLErrorSubtype::Sde(_)` subtype.
    #[inline]
    #[must_use]
    pub const fn is_sde(&self) -> bool {
        matches!(self.kind, DFDLErrorKind::SchemaDefinition)
            || matches!(self.subtype, Some(DFDLErrorSubtype::Sde(_)))
    }

    /// Returns `true` if this error classifies as a Parse Error per DFDL 1.0 §3.2.
    ///
    /// Covers `DFDLErrorKind::Parse` and any `DFDLErrorKind::ExpressionError` carrying
    /// a `DFDLErrorSubtype::Processing(_)` subtype.
    #[inline]
    #[must_use]
    pub const fn is_parse_error(&self) -> bool {
        matches!(self.kind, DFDLErrorKind::Parse)
            || (matches!(self.kind, DFDLErrorKind::ExpressionError)
                && matches!(self.subtype, Some(DFDLErrorSubtype::Processing(_))))
    }

    /// Returns `true` if this error classifies as an Unparse Error per DFDL 1.0 §3.2.
    ///
    /// Covers `DFDLErrorKind::Unparse` and `DFDLErrorKind::ExpressionError` carrying
    /// `ProcessingKind::FnError`.
    #[inline]
    #[must_use]
    pub const fn is_unparse_error(&self) -> bool {
        matches!(self.kind, DFDLErrorKind::Unparse)
            || (matches!(self.kind, DFDLErrorKind::ExpressionError)
                && matches!(
                    self.subtype,
                    Some(DFDLErrorSubtype::Processing(ProcessingKind::FnError))
                ))
    }

    /// Returns `true` if this error classifies as a directional Processing Error (`Parse` or `Unparse`).
    #[inline]
    #[must_use]
    pub const fn is_processing_error(&self) -> bool {
        self.is_parse_error() || self.is_unparse_error()
    }

    /// Promotes a `MissingNode` `ExpressionError` to a Runtime Schema Definition Error (RSDE).
    ///
    /// Other errors are returned unchanged, preserving their classification, subtype,
    /// message, location, flags, and bit-shortage metadata.
    ///
    /// # Returns
    ///
    /// Either the promoted `SchemaDefinition` error with `is_runtime_sde = true` or `self`.
    #[inline]
    #[must_use]
    pub fn promote_missing_node_to_rsde(self) -> Self {
        if self.kind == DFDLErrorKind::ExpressionError
            && self.processing_kind() == Some(ProcessingKind::MissingNode)
        {
            let msg = alloc::format!("Runtime Schema Definition Error: {}", self.message.as_str());
            self.with_kind_and_message(DFDLErrorKind::SchemaDefinition, msg)
                .with_runtime_sde()
        } else {
            self
        }
    }

    /// Replaces the message text while preserving `kind`, `subtype`, `location`,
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
    /// If `self.subtype` is currently `None`, also tags it with
    /// `DFDLErrorSubtype::Processing(ProcessingKind::InsufficientData)`.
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
        if self.subtype.is_none() {
            self.subtype = Some(DFDLErrorSubtype::Processing(
                ProcessingKind::InsufficientData,
            ));
        }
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

impl From<dfdl_xml::XmlError> for DFDLError {
    /// Converts a low-level `dfdl_xml::XmlError` into a `DFDLError`, mapping
    /// XML error categories to DFDL classifications while preserving the
    /// message allocation strategy and `SourceLocation`.
    fn from(err: dfdl_xml::XmlError) -> Self {
        // Map XML error categories to their corresponding DFDL failure kinds:
        // namespace and DTD violations are treated as SchemaDefinition errors.
        let (kind, subtype) = match err.kind {
            dfdl_xml::XmlErrorKind::Parse => (DFDLErrorKind::Parse, None),
            dfdl_xml::XmlErrorKind::NamespaceViolation => (
                DFDLErrorKind::SchemaDefinition,
                Some(DFDLErrorSubtype::Sde(SdeKind::UnboundPrefix)),
            ),
            dfdl_xml::XmlErrorKind::DisallowedDtd => (
                DFDLErrorKind::SchemaDefinition,
                Some(DFDLErrorSubtype::Sde(SdeKind::NonDfdlSchema)),
            ),
            dfdl_xml::XmlErrorKind::LimitExceeded => (
                DFDLErrorKind::ImplementationLimit,
                Some(DFDLErrorSubtype::Limit(LimitKind::Other)),
            ),
            dfdl_xml::XmlErrorKind::InternalInvariant => (DFDLErrorKind::InternalInvariant, None),
            _ => (DFDLErrorKind::Parse, None),
        };
        // Preserve static vs heap-allocated message variants across the crate boundary.
        let message = match err.message {
            dfdl_xml::XmlErrorMessage::Static(s) => ErrorMessage::Static(s),
            dfdl_xml::XmlErrorMessage::Allocated(s) => ErrorMessage::Allocated(s),
        };
        Self {
            kind,
            subtype,
            message,
            location: err.location,
            is_suspension_retryable: false,
            is_runtime_sde: false,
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
        // Arrange: build an ExpressionError carrying subtype, location, and suspension-retry flag.
        let loc = SourceLocation::at_offset(99).with_line_col(5, 8);
        let base = DFDLError::new(DFDLErrorKind::ExpressionError, "node missing")
            .with_processing_kind(ProcessingKind::MissingNode)
            .with_location(loc)
            .into_suspension_retryable();

        // Act & Assert: `wrap_message` replaces text while preserving kind, subtype, location, and retry flag.
        let wrapped = base.clone().wrap_message("Unparse Error: outer context");
        assert_eq!(wrapped.kind, DFDLErrorKind::ExpressionError);
        assert_eq!(wrapped.processing_kind(), Some(ProcessingKind::MissingNode));
        assert_eq!(wrapped.location, Some(loc));
        assert!(wrapped.is_suspension_retryable());
        assert_eq!(wrapped.message.as_str(), "Unparse Error: outer context");

        // Act & Assert: `with_kind_and_message` updates kind/text while preserving subtype, location, and retry flag.
        let rekinded = base.with_kind_and_message(DFDLErrorKind::Unparse, "Unparse Error: wrapped");
        assert_eq!(rekinded.kind, DFDLErrorKind::Unparse);
        assert_eq!(
            rekinded.processing_kind(),
            Some(ProcessingKind::MissingNode)
        );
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
            .with_processing_kind(ProcessingKind::MissingNode)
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
        assert_eq!(plain.subtype(), None);
        assert!(!plain.is_runtime_sde());
    }

    /// Verifies the Level-2 `DFDLErrorSubtype` taxonomy, `is_runtime_sde`, code auto-mapping,
    /// `with_shortage_bits` auto-tagging, wrapper preservation, and compact memory layout.
    #[test]
    fn test_two_level_error_subtype_and_runtime_sde() {
        // Typed constructors populate kind, subtype, and `is_runtime_sde` accurately.
        let sde = DFDLError::sde_static(SdeKind::MissingRequiredProperty, "missing prop");
        assert!(sde.is_sde());
        assert!(!sde.is_runtime_sde());
        assert!(!sde.is_parse_error());
        assert_eq!(sde.sde_kind(), Some(SdeKind::MissingRequiredProperty));

        let rsde = DFDLError::runtime_sde(SdeKind::InvalidPropertyValue, "negative length");
        assert!(rsde.is_sde());
        assert!(rsde.is_runtime_sde());
        assert_eq!(rsde.sde_kind(), Some(SdeKind::InvalidPropertyValue));

        let parse_err = DFDLError::parse(ProcessingKind::InsufficientData, "short");
        assert!(parse_err.is_parse_error());
        assert!(parse_err.is_processing_error());
        assert!(!parse_err.is_unparse_error());
        assert_eq!(
            parse_err.processing_kind(),
            Some(ProcessingKind::InsufficientData)
        );

        let unparse_err = DFDLError::unparse_static(ProcessingKind::BcdNegativeValue, "neg bcd");
        assert!(unparse_err.is_unparse_error());
        assert!(unparse_err.is_processing_error());
        assert!(!unparse_err.is_parse_error());

        let val_err = DFDLError::validation_static(ValidationKind::MinOccurs, "too few");
        assert_eq!(val_err.validation_kind(), Some(ValidationKind::MinOccurs));

        let lim_err = DFDLError::limit_static(LimitKind::PestCallLimit, "pest cap");
        assert_eq!(lim_err.limit_kind(), Some(LimitKind::PestCallLimit));

        // `with_limit_kind` overwrites an existing limit subtype cleanly.
        let from_limit = DFDLError::new_static(DFDLErrorKind::ImplementationLimit, "year oob")
            .with_limit_kind(LimitKind::TunableLimit);
        assert_eq!(from_limit.limit_kind(), Some(LimitKind::TunableLimit));

        let overridden = from_limit.with_limit_kind(LimitKind::YearOutOfRange);
        assert_eq!(overridden.limit_kind(), Some(LimitKind::YearOutOfRange));

        // `promote_missing_node_to_rsde` converts only `ExpressionError` + `MissingNode`.
        let missing = DFDLError::new(DFDLErrorKind::ExpressionError, "missing x")
            .with_processing_kind(ProcessingKind::MissingNode)
            .promote_missing_node_to_rsde();
        assert_eq!(missing.kind, DFDLErrorKind::SchemaDefinition);
        assert!(missing.is_runtime_sde());
        assert_eq!(
            missing.processing_kind(),
            Some(ProcessingKind::MissingNode)
        );
        assert!(missing
            .message
            .as_str()
            .starts_with("Runtime Schema Definition Error: "));

        let unrelated = DFDLError::new(DFDLErrorKind::ExpressionError, "div zero")
            .with_processing_kind(ProcessingKind::IntegerDivByZero)
            .promote_missing_node_to_rsde();
        assert_eq!(unrelated.kind, DFDLErrorKind::ExpressionError);
        assert!(!unrelated.is_runtime_sde());

        // `with_shortage_bits` auto-populates `ProcessingKind::InsufficientData`.
        let short = DFDLError::new_static(DFDLErrorKind::Parse, "eof").with_shortage_bits(8);
        assert_eq!(
            short.processing_kind(),
            Some(ProcessingKind::InsufficientData)
        );

        // `wrap_message` and `with_kind_and_message` preserve both `subtype` and `is_runtime_sde`.
        let wrapped = rsde.clone().wrap_message("wrapped rsde");
        assert!(wrapped.is_runtime_sde());
        assert_eq!(wrapped.sde_kind(), Some(SdeKind::InvalidPropertyValue));
        let rekinded = rsde.with_kind_and_message(DFDLErrorKind::Parse, "rekinded");
        assert!(rekinded.is_runtime_sde());
        assert_eq!(rekinded.sde_kind(), Some(SdeKind::InvalidPropertyValue));

        // Semantic classification for `ExpressionError` uses subtype, not message prose.
        let expr_sde = DFDLError::new_static(DFDLErrorKind::ExpressionError, "generic text")
            .with_sde_kind(SdeKind::ExpressionSyntax);
        assert!(expr_sde.is_sde());
        assert!(!expr_sde.is_parse_error());
        assert!(!expr_sde.is_unparse_error());

        let expr_parse = DFDLError::new_static(DFDLErrorKind::ExpressionError, "generic text")
            .with_processing_kind(ProcessingKind::IntegerDivByZero);
        assert!(!expr_parse.is_sde());
        assert!(expr_parse.is_parse_error());
        assert!(!expr_parse.is_unparse_error());

        let expr_fn_err = DFDLError::new_static(DFDLErrorKind::ExpressionError, "generic text")
            .with_processing_kind(ProcessingKind::FnError);
        assert!(expr_fn_err.is_parse_error());
        assert!(expr_fn_err.is_unparse_error());

        // Compact memory footprint: Level-2 subtype fits in 2 bytes.
        assert_eq!(core::mem::size_of::<DFDLErrorSubtype>(), 2);
        assert!(core::mem::size_of::<Option<DFDLErrorSubtype>>() <= 4);
    }
}
