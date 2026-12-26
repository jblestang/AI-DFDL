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

/// Detailed Level-2 subtype for [`ErrorClass::SchemaDefinition`] (`DFDLErrorKind::SchemaDefinition`).
///
/// Classifies compile-time and runtime Schema Definition Errors (SDE/RSDE) structurally so
/// callers and test harnesses never need to scan English diagnostic prose.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SdeKind {
    /// Unclassified Schema Definition Error.
    General,
    /// Malformed XML, disallowed DTD, or namespace violation in a schema document.
    MalformedSchemaXml,
    /// Unresolved component reference (type, element, group, format, escapeScheme, prefixLengthType).
    UnresolvedComponent,
    /// Mandatory DFDL property missing in scope (GFD.240 §10 / Appendix G).
    MissingRequiredProperty,
    /// Non-scoping property placed on `dfdl:format` or `dfdl:defineFormat` (GFD.240 §7.2).
    NonScopingProperty,
    /// DFDL annotation placed on a disallowed XSD component (GFD.240 §7).
    InvalidAnnotationPlacement,
    /// Property incompatible with the element's simple type or representation (e.g. float/double).
    IncompatiblePropertyForType,
    /// Syntactically or semantically invalid property value.
    InvalidPropertyValue,
    /// Numeric property value outside permitted bounds (e.g. `<= 0` when positive required).
    InvalidPropertyRange,
    /// Whitespace-only or empty `NonEmptyStringLiteral` property value.
    EmptyNonEmptyStringLiteral,
    /// Empty `dfdlx:repValues` or `NonEmptyListOfDFDLStringLiteral` value.
    EmptyRepValues,
    /// Invalid DFDL §19 or W3C XSD 1.0 Appendix F regular expression.
    InvalidRegex,
    /// Invalid or contradictory `dfdl:textNumberPattern` syntax or configuration.
    InvalidNumberPattern,
    /// Invalid zoned decimal configuration or unsupported sign/encoding combination.
    InvalidZonedConfig,
    /// Invalid calendar pattern, epoch, timezone, or representation configuration.
    InvalidCalendarConfig,
    /// Invalid escape scheme configuration or delimiter/escape conflict.
    InvalidEscapeScheme,
    /// Contradictory or invalid XSD facet restriction (`length`/`minLength`/`maxLength`, range, enum).
    InvalidFacetRestriction,
    /// Circular `dfdl:defineFormat` `ref` inheritance chain.
    CircularDefineFormat,
    /// Circular dependency across elements, `dfdl:length`, groups, or variables.
    CircularReference,
    /// Stream position not byte-aligned where required by `bitOrder` or charset MTA.
    NotByteAligned,
    /// DFDL XPath expression syntax, grammar, or static analysis error.
    ExpressionSyntax,
    /// Reference to an undeclared or out-of-scope DFDL variable QName.
    UndefinedVariable,
    /// Relative path navigation (`..`) stepping above the document root element.
    PastRootNavigation,
    /// Complex element accessed where a simple scalar value is required (`R3-M03`).
    NotSimpleValue,
    /// Disallowed proprietary `dfdlx:*` / `daf:*` extension when `disallow_extensions` is enabled.
    DisallowedExtension,
    /// Runtime Schema Definition Error (RSDE) promoted under `Compat` policy.
    RuntimeSde,
}

/// Detailed Level-2 subtype for [`ErrorClass::Parse`] (`DFDLErrorKind::Parse`).
///
/// Classifies backtrackable Processing Errors raised while parsing physical data.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ParseKind {
    /// Unclassified Parse Processing Error.
    General,
    /// Unexpected end of input before required bits or bytes were available.
    InsufficientData,
    /// Unconsumed trailing bits or bytes remaining after root element parsing.
    LeftoverData,
    /// Missing or mismatched initiator or terminator delimiter.
    DelimiterMismatch,
    /// Missing or mismatched sequence separator delimiter.
    SeparatorMismatch,
    /// All branches of an `<xs:choice>` failed to match.
    ChoiceExhausted,
    /// Non-recoverable `dfdl:assert` failed (`failureType="processingError"`).
    AssertionFailed,
    /// Explicit runtime error raised via XPath `fn:error()` (`FOER0000`).
    FnError,
    /// Fewer than `minOccurs` element occurrences were parsed.
    MinOccursViolation,
    /// Multiple instances of a scalar element occurred in an unordered sequence.
    UnorderedScalarMultiplicity,
    /// Parsed numeric or length value exceeded target XSD/DFDL type bounds.
    ValueOutOfRange,
    /// Lexical or binary value could not be converted to the target type.
    ConversionFailed,
    /// Text token is not a valid lexical `xs:boolean`.
    InvalidBooleanLexical,
    /// Invalid high/low nibble in packed decimal, IBM 4690 packed, or BCD data.
    InvalidPackedNibble,
    /// Invalid sign/overpunch or digit byte in zoned decimal data.
    InvalidZonedData,
    /// Input text did not match the active `dfdl:textNumberPattern`.
    NumberPatternMismatch,
    /// Invalid calendar field value or unparseable calendar text/binary representation.
    InvalidCalendarValue,
    /// Parsed calendar year fell outside `minValidYear` / `maxValidYear`.
    CalendarYearOutOfRange,
    /// Character decoding failure under `encodingErrorPolicy="error"`.
    EncodingError,
    /// Malformed escape sequence or unterminated escape block during parsing.
    EscapeSchemeError,
    /// Nil value representation mismatch or invalid nilled content.
    NilMismatch,
    /// Input did not match `dfdl:lengthPattern` or pattern discriminator.
    PatternMismatch,
    /// Referenced Infoset node does not exist (strict GFD.240 §23.5.3).
    MissingNode,
    /// 1-based array index in a DFDL path predicate is out of bounds.
    ArrayIndexOutOfRange,
    /// Referenced Infoset node or variable currently has no value.
    NodeHasNoValue,
    /// Integer division (`idiv`) or modulo (`mod`) attempted with a zero divisor.
    IntegerDivByZero,
    /// Error decoding a `dfdlx:layer` transform during parsing.
    LayerError,
    /// Low-level `ByteSource` or XML input parsing error.
    InputSourceError,
}

/// Detailed Level-2 subtype for [`ErrorClass::Unparse`] (`DFDLErrorKind::Unparse`).
///
/// Classifies Processing Errors raised while serializing a DFDL Infoset to physical data.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UnparseKind {
    /// Unclassified Unparse Processing Error.
    General,
    /// Value overflowed target type range, explicit bit/byte length, or facet bound.
    ValueOutOfRange,
    /// Infoset value could not be coerced or formatted for the target type.
    ConversionFailed,
    /// Value is not a valid lexical `xs:boolean`.
    InvalidBooleanLexical,
    /// Negative numeric value supplied to unsigned-only BCD representation.
    BcdNegativeValue,
    /// Invalid zoned decimal value or unmappable overpunch sign during unparsing.
    InvalidZonedData,
    /// Value could not be formatted under the active `dfdl:textNumberPattern`.
    NumberPatternMismatch,
    /// Invalid calendar value or formatting failure during unparsing.
    InvalidCalendarValue,
    /// Calendar year fell outside `minValidYear` / `maxValidYear`.
    CalendarYearOutOfRange,
    /// Character encoding failure under `encodingErrorPolicy="error"`.
    EncodingError,
    /// Escape scheme conflict or un-escapable character during unparsing.
    EscapeSchemeError,
    /// Element is nilled without a valid nil representation or not nillable.
    NilMismatch,
    /// Fewer than `minOccurs` element occurrences supplied to unparser.
    MinOccursViolation,
    /// Required Infoset element missing or unexpected child element encountered.
    MissingInfosetElement,
    /// Explicit runtime error raised via XPath `fn:error()` (`FOER0000`).
    FnError,
    /// Forward-referencing `outputValueCalc` or length suspension deadlocked.
    DeadlockedSuspension,
    /// Malformed, non-`file:`, or oversized `dfdlx:objectKind="bytes"` blob URI.
    BlobUriInvalid,
    /// Blob file could not be opened or read during unparsing (incl. `#![no_std]`).
    BlobReadFailed,
    /// Error encoding a `dfdlx:layer` transform during unparsing.
    LayerError,
    /// Underlying `ByteSink` write failure.
    OutputSinkError,
    /// Delimiter conflicts with escape character or content during unparsing.
    DelimiterConflict,
    /// Assertion failed during unparsing.
    AssertionFailed,
}

/// Detailed Level-2 subtype for [`ErrorClass::Validation`] (`DFDLErrorKind::Validation`).
///
/// Classifies non-fatal XSD validation and recoverable assertion failures.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ValidationKind {
    /// Unclassified Validation Error.
    General,
    /// Value violated `minInclusive`, `maxInclusive`, `minExclusive`, or `maxExclusive`.
    FacetRange,
    /// Value violated `length`, `minLength`, or `maxLength` (or `totalDigits`/`fractionDigits`).
    FacetLength,
    /// Value failed an `xs:pattern` facet (or the facet regex itself was invalid).
    FacetPattern,
    /// Value did not match any permitted `xs:enumeration` entry.
    FacetEnumeration,
    /// Value differed from the element's `fixed` attribute.
    FixedValue,
    /// Occurrence count violated `minOccurs` or `maxOccurs`.
    MinOccurs,
    /// `dfdl:checkConstraints(.)` reported one or more constraint violations.
    CheckConstraints,
    /// Recoverable `dfdl:assert` (`failureType="recoverableError"`) failed.
    RecoverableAssert,
}

/// Detailed Level-2 subtype for [`ErrorClass::Expression`] (`DFDLErrorKind::ExpressionError`).
///
/// Used by standalone `dfdl-expression` and path evaluation helpers; converted structurally
/// into `SchemaDefinition`, `Parse`, or `Unparse` at engine boundaries without string scanning.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ExprKind {
    /// Unclassified expression evaluation error.
    General,
    /// Lexical or grammar syntax error in an expression string.
    Syntax,
    /// Target Infoset node does not exist along the evaluated path.
    MissingNode,
    /// Target Infoset node or variable currently has no value.
    NodeHasNoValue,
    /// Complex element accessed where a simple scalar value is required.
    NotSimpleValue,
    /// 1-based array occurrence index is out of bounds.
    ArrayIndexOutOfRange,
    /// Circular dependency across Infoset nodes or variables.
    CircularReference,
    /// Relative path navigation (`..`) stepped above the Infoset root.
    PastRootNavigation,
    /// Reference to an undeclared DFDL variable QName.
    UndefinedVariable,
    /// Value conversion or constructor cast failed.
    ConversionFailed,
    /// Numeric value overflowed or violated target type bounds.
    ValueOutOfRange,
    /// Integer division (`idiv`) or modulo (`mod`) attempted with a zero divisor.
    IntegerDivByZero,
    /// Exact decimal/integer arithmetic exceeded supported precision (38 digits).
    ArithmeticOverflow,
    /// Hex constructor string (`xs:hexBinary`) exceeded the maximum hex digit limit.
    MaxHexDigitsExceeded,
    /// Explicit runtime error raised via XPath `fn:error()` (`FOER0000`).
    FnError,
    /// Unsupported expression construct, function, or axis.
    UnsupportedOperation,
}

/// Detailed Level-2 subtype for [`ErrorClass::TypeError`] (`DFDLErrorKind::TypeError`).
///
/// Classifies fatal static or runtime XPath/DFDL type mismatches.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TypeErrorKind {
    /// Unclassified type error.
    General,
    /// Operator invoked with incompatible operand types.
    IncompatibleOperands,
    /// Cast or constructor between incompatible type families.
    InvalidCast,
    /// Function invoked with wrong argument count or parameter type.
    ArityMismatch,
}

/// Detailed Level-2 subtype for [`ErrorClass::ImplementationLimit`] (`DFDLErrorKind::ImplementationLimit`).
///
/// Classifies fatal, non-backtrackable resource, recursion, buffer, and tunable ceilings.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LimitKind {
    /// Unclassified implementation limit error.
    General,
    /// Exceeded `max_nesting_depth` (schema, infoset, parser, or unparser recursion).
    NestingDepth,
    /// Exceeded `max_array_occurrences` or `maxOccursBounds`.
    ArrayOccurrences,
    /// Exceeded `max_backtrack_bytes` speculative lookahead/backtracking window.
    BacktrackBytes,
    /// Exceeded `max_expression_work` budget.
    ExpressionWork,
    /// Exceeded `max_regex_steps`, undo entries, or pattern lookahead window.
    RegexSteps,
    /// Exceeded `max_infoset_nodes` document node cap.
    InfosetNodes,
    /// Exceeded `max_schema_bytes` schema input cap.
    SchemaBytes,
    /// Exceeded `max_skip_length_in_bytes` cap for `leadingSkip`/`trailingSkip`.
    SkipLength,
    /// Exceeded `max_suspension_replays` ceiling.
    SuspensionReplays,
    /// Exceeded `MAX_LAYER_BUFFER_LEN` (or gzip decompressed/input cap).
    LayerBufferLen,
    /// Calendar year exceeded implementation min/max valid year bounds.
    CalendarYearBounds,
    /// Blob file exceeded `DEFAULT_MAX_BLOB_READ_BYTES` read cap.
    BlobSize,
    /// Output sink exceeded caller-configured `VecByteSink` byte cap.
    OutputBufferBytes,
    /// XML parser limit exceeded (attributes, entities, depth, or input size).
    XmlLimit,
    /// Fallible memory allocation (`try_reserve` / `try_push`) failed.
    OutOfMemory,
    /// Schema compiler graph/iteration/binding cap exceeded.
    CompileGraphCap,
    /// Generic configured tunable limit exceeded.
    TunableLimit,
}

/// Detailed Level-2 subtype for [`ErrorClass::Recoverable`] (`DFDLErrorKind::Recoverable`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RecoverableKind {
    /// Unclassified recoverable error.
    General,
    /// Recoverable assertion failure.
    Assert,
    /// Warning escalated or captured as a recoverable diagnostic.
    Warning,
}

/// Coupled Level-1 + Level-2 error taxonomy (`#no_std`, `Copy`, 2 bytes).
///
/// Couples each normative GFD.240 §3.2 [`DFDLErrorKind`] with its domain-specific subtype
/// so illegal `(kind, subtype)` combinations are unrepresentable by construction.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorClass {
    /// Schema Definition Error (SDE/RSDE); always fatal.
    SchemaDefinition(SdeKind),
    /// Parse Processing Error (PE); backtrackable at Points of Uncertainty.
    Parse(ParseKind),
    /// Unparse Processing Error (UE).
    Unparse(UnparseKind),
    /// XSD / constraint Validation Error; non-fatal to backtracking.
    Validation(ValidationKind),
    /// Standalone expression evaluation error (projected at engine boundaries).
    Expression(ExprKind),
    /// Static or runtime type mismatch; always fatal.
    TypeError(TypeErrorKind),
    /// Recoverable non-fatal diagnostic.
    Recoverable(RecoverableKind),
    /// Configured resource, buffer, or tunable ceiling exceeded; always fatal.
    ImplementationLimit(LimitKind),
    /// Failure returned by a user-supplied callback, layer, or resolver.
    ExternalCallback,
    /// Unexpected internal engine invariant violation; always fatal.
    InternalInvariant,
}

impl ErrorClass {
    /// Returns the Level-1 [`DFDLErrorKind`] corresponding to this [`ErrorClass`].
    #[inline]
    #[must_use]
    pub const fn kind(self) -> DFDLErrorKind {
        match self {
            Self::SchemaDefinition(_) => DFDLErrorKind::SchemaDefinition,
            Self::Parse(_) => DFDLErrorKind::Parse,
            Self::Unparse(_) => DFDLErrorKind::Unparse,
            Self::Validation(_) => DFDLErrorKind::Validation,
            Self::Expression(_) => DFDLErrorKind::ExpressionError,
            Self::TypeError(_) => DFDLErrorKind::TypeError,
            Self::Recoverable(_) => DFDLErrorKind::Recoverable,
            Self::ImplementationLimit(_) => DFDLErrorKind::ImplementationLimit,
            Self::ExternalCallback => DFDLErrorKind::ExternalCallback,
            Self::InternalInvariant => DFDLErrorKind::InternalInvariant,
        }
    }

    /// Returns the default `General` [`ErrorClass`] for a legacy Level-1 [`DFDLErrorKind`].
    #[inline]
    #[must_use]
    pub const fn default_for(kind: DFDLErrorKind) -> Self {
        match kind {
            DFDLErrorKind::SchemaDefinition => Self::SchemaDefinition(SdeKind::General),
            DFDLErrorKind::Parse => Self::Parse(ParseKind::General),
            DFDLErrorKind::Unparse => Self::Unparse(UnparseKind::General),
            DFDLErrorKind::Validation => Self::Validation(ValidationKind::General),
            DFDLErrorKind::ExpressionError => Self::Expression(ExprKind::General),
            DFDLErrorKind::TypeError => Self::TypeError(TypeErrorKind::General),
            DFDLErrorKind::Recoverable => Self::Recoverable(RecoverableKind::General),
            DFDLErrorKind::ImplementationLimit => Self::ImplementationLimit(LimitKind::General),
            DFDLErrorKind::ExternalCallback => Self::ExternalCallback,
            DFDLErrorKind::InternalInvariant => Self::InternalInvariant,
        }
    }

    /// Maps a legacy `(DFDLErrorKind, DFDLErrorCode)` pair into the most specific [`ErrorClass`].
    #[inline]
    #[must_use]
    pub const fn from_kind_and_code(kind: DFDLErrorKind, code: DFDLErrorCode) -> Self {
        match (kind, code) {
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::CircularDefineFormat) => {
                Self::SchemaDefinition(SdeKind::CircularDefineFormat)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::CircularReference) => {
                Self::SchemaDefinition(SdeKind::CircularReference)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::NotByteAligned) => {
                Self::SchemaDefinition(SdeKind::NotByteAligned)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::UndefinedVariable) => {
                Self::SchemaDefinition(SdeKind::UndefinedVariable)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::PastRootNavigation) => {
                Self::SchemaDefinition(SdeKind::PastRootNavigation)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::NotSimpleValue) => {
                Self::SchemaDefinition(SdeKind::NotSimpleValue)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::ValueOutOfRange) => {
                Self::SchemaDefinition(SdeKind::InvalidPropertyRange)
            }
            (DFDLErrorKind::SchemaDefinition, DFDLErrorCode::ConversionFailed) => {
                Self::SchemaDefinition(SdeKind::InvalidPropertyValue)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::MissingNode) => {
                Self::Parse(ParseKind::MissingNode)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::NodeHasNoValue) => {
                Self::Parse(ParseKind::NodeHasNoValue)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::ArrayIndexOutOfRange) => {
                Self::Parse(ParseKind::ArrayIndexOutOfRange)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::ConversionFailed) => {
                Self::Parse(ParseKind::ConversionFailed)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::ValueOutOfRange) => {
                Self::Parse(ParseKind::ValueOutOfRange)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::IntegerDivByZero) => {
                Self::Parse(ParseKind::IntegerDivByZero)
            }
            (DFDLErrorKind::Parse, DFDLErrorCode::TwoByteSwapOddLength) => {
                Self::Parse(ParseKind::LayerError)
            }
            (DFDLErrorKind::Unparse, DFDLErrorCode::BcdNegativeValue) => {
                Self::Unparse(UnparseKind::BcdNegativeValue)
            }
            (DFDLErrorKind::Unparse, DFDLErrorCode::ValueOutOfRange) => {
                Self::Unparse(UnparseKind::ValueOutOfRange)
            }
            (DFDLErrorKind::Unparse, DFDLErrorCode::ConversionFailed) => {
                Self::Unparse(UnparseKind::ConversionFailed)
            }
            (DFDLErrorKind::Unparse, DFDLErrorCode::TwoByteSwapOddLength) => {
                Self::Unparse(UnparseKind::LayerError)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::MissingNode) => {
                Self::Expression(ExprKind::MissingNode)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::NodeHasNoValue) => {
                Self::Expression(ExprKind::NodeHasNoValue)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::NotSimpleValue) => {
                Self::Expression(ExprKind::NotSimpleValue)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::ArrayIndexOutOfRange) => {
                Self::Expression(ExprKind::ArrayIndexOutOfRange)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::CircularReference) => {
                Self::Expression(ExprKind::CircularReference)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::PastRootNavigation) => {
                Self::Expression(ExprKind::PastRootNavigation)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::UndefinedVariable) => {
                Self::Expression(ExprKind::UndefinedVariable)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::ConversionFailed) => {
                Self::Expression(ExprKind::ConversionFailed)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::ValueOutOfRange) => {
                Self::Expression(ExprKind::ValueOutOfRange)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::IntegerDivByZero) => {
                Self::Expression(ExprKind::IntegerDivByZero)
            }
            (DFDLErrorKind::ExpressionError, DFDLErrorCode::MaxHexDigitsExceeded) => {
                Self::Expression(ExprKind::MaxHexDigitsExceeded)
            }
            (DFDLErrorKind::ImplementationLimit, DFDLErrorCode::TunableLimitExceeded) => {
                Self::ImplementationLimit(LimitKind::TunableLimit)
            }
            (k, _) => Self::default_for(k),
        }
    }

    /// Returns the matching legacy [`DFDLErrorCode`], if any, to keep `DFDLError::code`
    /// synchronized for existing callers during transition.
    #[inline]
    #[must_use]
    pub const fn legacy_code(self) -> Option<DFDLErrorCode> {
        match self {
            Self::SchemaDefinition(SdeKind::CircularDefineFormat) => {
                Some(DFDLErrorCode::CircularDefineFormat)
            }
            Self::SchemaDefinition(SdeKind::CircularReference)
            | Self::Expression(ExprKind::CircularReference) => {
                Some(DFDLErrorCode::CircularReference)
            }
            Self::SchemaDefinition(SdeKind::NotByteAligned) => Some(DFDLErrorCode::NotByteAligned),
            Self::SchemaDefinition(SdeKind::UndefinedVariable)
            | Self::Expression(ExprKind::UndefinedVariable) => {
                Some(DFDLErrorCode::UndefinedVariable)
            }
            Self::SchemaDefinition(SdeKind::PastRootNavigation)
            | Self::Expression(ExprKind::PastRootNavigation) => {
                Some(DFDLErrorCode::PastRootNavigation)
            }
            Self::SchemaDefinition(SdeKind::NotSimpleValue)
            | Self::Expression(ExprKind::NotSimpleValue) => Some(DFDLErrorCode::NotSimpleValue),
            Self::Parse(ParseKind::MissingNode) | Self::Expression(ExprKind::MissingNode) => {
                Some(DFDLErrorCode::MissingNode)
            }
            Self::Parse(ParseKind::NodeHasNoValue) | Self::Expression(ExprKind::NodeHasNoValue) => {
                Some(DFDLErrorCode::NodeHasNoValue)
            }
            Self::Parse(ParseKind::ArrayIndexOutOfRange)
            | Self::Expression(ExprKind::ArrayIndexOutOfRange) => {
                Some(DFDLErrorCode::ArrayIndexOutOfRange)
            }
            Self::Parse(ParseKind::ConversionFailed)
            | Self::Unparse(UnparseKind::ConversionFailed)
            | Self::Expression(ExprKind::ConversionFailed) => Some(DFDLErrorCode::ConversionFailed),
            Self::Parse(ParseKind::ValueOutOfRange)
            | Self::Unparse(UnparseKind::ValueOutOfRange)
            | Self::Expression(ExprKind::ValueOutOfRange) => Some(DFDLErrorCode::ValueOutOfRange),
            Self::Parse(ParseKind::IntegerDivByZero)
            | Self::Expression(ExprKind::IntegerDivByZero) => Some(DFDLErrorCode::IntegerDivByZero),
            Self::Expression(ExprKind::MaxHexDigitsExceeded) => {
                Some(DFDLErrorCode::MaxHexDigitsExceeded)
            }
            Self::Unparse(UnparseKind::BcdNegativeValue) => Some(DFDLErrorCode::BcdNegativeValue),
            Self::ImplementationLimit(LimitKind::TunableLimit) => {
                Some(DFDLErrorCode::TunableLimitExceeded)
            }
            _ => None,
        }
    }

    /// Projects this [`ErrorClass`] onto a target Level-1 [`DFDLErrorKind`] while preserving
    /// equivalent semantic Level-2 subtypes across boundary promotions (e.g., `Expression` ->
    /// `SchemaDefinition` / `Parse` / `Unparse`, or `Parse` -> `Unparse`).
    #[inline]
    #[must_use]
    pub const fn project_to_kind(self, target: DFDLErrorKind) -> Self {
        if self.kind() as u8 == target as u8 {
            return self;
        }
        match (self, target) {
            // Expression -> SchemaDefinition
            (Self::Expression(ExprKind::Syntax), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::ExpressionSyntax)
            }
            (Self::Expression(ExprKind::CircularReference), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::CircularReference)
            }
            (Self::Expression(ExprKind::PastRootNavigation), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::PastRootNavigation)
            }
            (Self::Expression(ExprKind::UndefinedVariable), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::UndefinedVariable)
            }
            (Self::Expression(ExprKind::NotSimpleValue), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::NotSimpleValue)
            }
            (Self::Expression(ExprKind::UnsupportedOperation), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::ExpressionSyntax)
            }
            (Self::Expression(ExprKind::MissingNode), DFDLErrorKind::SchemaDefinition)
            | (Self::Expression(ExprKind::NodeHasNoValue), DFDLErrorKind::SchemaDefinition)
            | (Self::Expression(ExprKind::ArrayIndexOutOfRange), DFDLErrorKind::SchemaDefinition) => {
                Self::SchemaDefinition(SdeKind::RuntimeSde)
            }
            // Expression -> Parse
            (Self::Expression(ExprKind::FnError), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::FnError)
            }
            (Self::Expression(ExprKind::MissingNode), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::MissingNode)
            }
            (Self::Expression(ExprKind::NodeHasNoValue), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::NodeHasNoValue)
            }
            (Self::Expression(ExprKind::ArrayIndexOutOfRange), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::ArrayIndexOutOfRange)
            }
            (Self::Expression(ExprKind::IntegerDivByZero), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::IntegerDivByZero)
            }
            (Self::Expression(ExprKind::ConversionFailed), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::ConversionFailed)
            }
            (Self::Expression(ExprKind::ValueOutOfRange), DFDLErrorKind::Parse)
            | (Self::Expression(ExprKind::ArithmeticOverflow), DFDLErrorKind::Parse) => {
                Self::Parse(ParseKind::ValueOutOfRange)
            }
            // Expression -> Unparse
            (Self::Expression(ExprKind::FnError), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::FnError)
            }
            (Self::Expression(ExprKind::ConversionFailed), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::ConversionFailed)
            }
            (Self::Expression(ExprKind::ValueOutOfRange), DFDLErrorKind::Unparse)
            | (Self::Expression(ExprKind::ArithmeticOverflow), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::ValueOutOfRange)
            }
            // Parse -> Unparse
            (Self::Parse(ParseKind::ValueOutOfRange), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::ValueOutOfRange)
            }
            (Self::Parse(ParseKind::ConversionFailed), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::ConversionFailed)
            }
            (Self::Parse(ParseKind::InvalidBooleanLexical), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::InvalidBooleanLexical)
            }
            (Self::Parse(ParseKind::InvalidZonedData), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::InvalidZonedData)
            }
            (Self::Parse(ParseKind::NumberPatternMismatch), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::NumberPatternMismatch)
            }
            (Self::Parse(ParseKind::InvalidCalendarValue), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::InvalidCalendarValue)
            }
            (Self::Parse(ParseKind::CalendarYearOutOfRange), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::CalendarYearOutOfRange)
            }
            (Self::Parse(ParseKind::EncodingError), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::EncodingError)
            }
            (Self::Parse(ParseKind::EscapeSchemeError), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::EscapeSchemeError)
            }
            (Self::Parse(ParseKind::NilMismatch), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::NilMismatch)
            }
            (Self::Parse(ParseKind::FnError), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::FnError)
            }
            (Self::Parse(ParseKind::LayerError), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::LayerError)
            }
            (Self::Parse(ParseKind::MinOccursViolation), DFDLErrorKind::Unparse) => {
                Self::Unparse(UnparseKind::MinOccursViolation)
            }
            // Parse / Unparse -> Validation
            (Self::Parse(ParseKind::MinOccursViolation), DFDLErrorKind::Validation)
            | (Self::Unparse(UnparseKind::MinOccursViolation), DFDLErrorKind::Validation) => {
                Self::Validation(ValidationKind::MinOccurs)
            }
            (Self::Parse(ParseKind::AssertionFailed), DFDLErrorKind::Validation)
            | (Self::Unparse(UnparseKind::AssertionFailed), DFDLErrorKind::Validation) => {
                Self::Validation(ValidationKind::RecoverableAssert)
            }
            (_, t) => Self::default_for(t),
        }
    }
}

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
/// Carries the Level-1 DFDL error classification (`kind`), synchronized Level-1+2
/// [`ErrorClass`] (`class()`), optional legacy [`DFDLErrorCode`], static or allocated
/// diagnostic message, optional 0-based `SourceLocation`, unparser suspension retry
/// eligibility, context-deduplication flags, and optional bit-shortage hint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DFDLError {
    /// Classification category of this error per DFDL 1.0 §3.2.
    pub kind: DFDLErrorKind,
    /// Optional structured semantic error code identifying specific failure conditions.
    pub code: Option<DFDLErrorCode>,
    /// Coupled Level-1 + Level-2 classification synchronized with `kind`.
    class: ErrorClass,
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

    /// Constructs a new `DFDLError` from a coupled [`ErrorClass`] and dynamic message.
    #[inline]
    pub fn from_class(class: ErrorClass, message: &str) -> Self {
        Self {
            kind: class.kind(),
            code: class.legacy_code(),
            class,
            message: ErrorMessage::Allocated(String::from(message)),
            location: None,
            is_suspension_retryable: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }

    /// Constructs a `const`-compatible `DFDLError` from a coupled [`ErrorClass`] and static message.
    #[inline]
    #[must_use]
    pub const fn from_class_static(class: ErrorClass, message: &'static str) -> Self {
        Self {
            kind: class.kind(),
            code: class.legacy_code(),
            class,
            message: ErrorMessage::Static(message),
            location: None,
            is_suspension_retryable: false,
            context_flags: 0,
            shortage_bits: None,
        }
    }

    /// Constructs a Schema Definition Error with a typed [`SdeKind`].
    #[inline]
    pub fn sde(sub: SdeKind, message: &str) -> Self {
        Self::from_class(ErrorClass::SchemaDefinition(sub), message)
    }

    /// Constructs a `const` Schema Definition Error with a typed [`SdeKind`].
    #[inline]
    #[must_use]
    pub const fn sde_static(sub: SdeKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::SchemaDefinition(sub), message)
    }

    /// Constructs a Parse Processing Error with a typed [`ParseKind`].
    #[inline]
    pub fn parse(sub: ParseKind, message: &str) -> Self {
        Self::from_class(ErrorClass::Parse(sub), message)
    }

    /// Constructs a `const` Parse Processing Error with a typed [`ParseKind`].
    #[inline]
    #[must_use]
    pub const fn parse_static(sub: ParseKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::Parse(sub), message)
    }

    /// Constructs an Unparse Processing Error with a typed [`UnparseKind`].
    #[inline]
    pub fn unparse(sub: UnparseKind, message: &str) -> Self {
        Self::from_class(ErrorClass::Unparse(sub), message)
    }

    /// Constructs a `const` Unparse Processing Error with a typed [`UnparseKind`].
    #[inline]
    #[must_use]
    pub const fn unparse_static(sub: UnparseKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::Unparse(sub), message)
    }

    /// Constructs a Validation Error with a typed [`ValidationKind`].
    #[inline]
    pub fn validation(sub: ValidationKind, message: &str) -> Self {
        Self::from_class(ErrorClass::Validation(sub), message)
    }

    /// Constructs a `const` Validation Error with a typed [`ValidationKind`].
    #[inline]
    #[must_use]
    pub const fn validation_static(sub: ValidationKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::Validation(sub), message)
    }

    /// Constructs an Expression Error with a typed [`ExprKind`].
    #[inline]
    pub fn expr(sub: ExprKind, message: &str) -> Self {
        Self::from_class(ErrorClass::Expression(sub), message)
    }

    /// Constructs a `const` Expression Error with a typed [`ExprKind`].
    #[inline]
    #[must_use]
    pub const fn expr_static(sub: ExprKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::Expression(sub), message)
    }

    /// Constructs a fatal Type Error with a typed [`TypeErrorKind`].
    #[inline]
    pub fn type_error(sub: TypeErrorKind, message: &str) -> Self {
        Self::from_class(ErrorClass::TypeError(sub), message)
    }

    /// Constructs a `const` fatal Type Error with a typed [`TypeErrorKind`].
    #[inline]
    #[must_use]
    pub const fn type_error_static(sub: TypeErrorKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::TypeError(sub), message)
    }

    /// Constructs a fatal Implementation Limit Error with a typed [`LimitKind`].
    #[inline]
    pub fn limit(sub: LimitKind, message: &str) -> Self {
        Self::from_class(ErrorClass::ImplementationLimit(sub), message)
    }

    /// Constructs a `const` fatal Implementation Limit Error with a typed [`LimitKind`].
    #[inline]
    #[must_use]
    pub const fn limit_static(sub: LimitKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::ImplementationLimit(sub), message)
    }

    /// Constructs a Recoverable Error with a typed [`RecoverableKind`].
    #[inline]
    pub fn recoverable(sub: RecoverableKind, message: &str) -> Self {
        Self::from_class(ErrorClass::Recoverable(sub), message)
    }

    /// Constructs a `const` Recoverable Error with a typed [`RecoverableKind`].
    #[inline]
    #[must_use]
    pub const fn recoverable_static(sub: RecoverableKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::Recoverable(sub), message)
    }

    /// Constructs a fatal Internal Invariant Error.
    #[inline]
    pub fn internal_invariant(message: &str) -> Self {
        Self::from_class(ErrorClass::InternalInvariant, message)
    }

    /// Constructs a `const` fatal Internal Invariant Error.
    #[inline]
    #[must_use]
    pub const fn internal_invariant_static(message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::InternalInvariant, message)
    }

    /// Returns the coupled Level-1 + Level-2 [`ErrorClass`] for this diagnostic.
    #[inline]
    #[must_use]
    pub const fn class(&self) -> ErrorClass {
        self.class
    }

    /// Returns the [`SdeKind`] if this error is a Schema Definition Error.
    #[inline]
    #[must_use]
    pub const fn sde_kind(&self) -> Option<SdeKind> {
        match self.class {
            ErrorClass::SchemaDefinition(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`ParseKind`] if this error is a Parse Processing Error.
    #[inline]
    #[must_use]
    pub const fn parse_kind(&self) -> Option<ParseKind> {
        match self.class {
            ErrorClass::Parse(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`UnparseKind`] if this error is an Unparse Processing Error.
    #[inline]
    #[must_use]
    pub const fn unparse_kind(&self) -> Option<UnparseKind> {
        match self.class {
            ErrorClass::Unparse(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`ValidationKind`] if this error is a Validation Error.
    #[inline]
    #[must_use]
    pub const fn validation_kind(&self) -> Option<ValidationKind> {
        match self.class {
            ErrorClass::Validation(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`ExprKind`] if this error is an Expression Error.
    #[inline]
    #[must_use]
    pub const fn expr_kind(&self) -> Option<ExprKind> {
        match self.class {
            ErrorClass::Expression(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`TypeErrorKind`] if this error is a Type Error.
    #[inline]
    #[must_use]
    pub const fn type_error_kind(&self) -> Option<TypeErrorKind> {
        match self.class {
            ErrorClass::TypeError(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`LimitKind`] if this error is an Implementation Limit Error.
    #[inline]
    #[must_use]
    pub const fn limit_kind(&self) -> Option<LimitKind> {
        match self.class {
            ErrorClass::ImplementationLimit(k) => Some(k),
            _ => None,
        }
    }

    /// Returns the [`RecoverableKind`] if this error is a Recoverable Error.
    #[inline]
    #[must_use]
    pub const fn recoverable_kind(&self) -> Option<RecoverableKind> {
        match self.class {
            ErrorClass::Recoverable(k) => Some(k),
            _ => None,
        }
    }

    /// Constructs a new `DFDLError` with a heap-allocated message string.
    ///
    /// Prefer typed constructors ([`Self::sde`], [`Self::parse`], [`Self::unparse`], etc.)
    /// when a Level-2 subtype is known.
    #[inline]
    pub fn new(kind: DFDLErrorKind, message: &str) -> Self {
        Self::from_class(ErrorClass::default_for(kind), message)
    }

    /// Constructs a `const`-compatible `DFDLError` backed by a `'static` string slice.
    ///
    /// Prefer typed `*_static` constructors when a Level-2 subtype is known.
    #[inline]
    #[must_use]
    pub const fn new_static(kind: DFDLErrorKind, message: &'static str) -> Self {
        Self::from_class_static(ErrorClass::default_for(kind), message)
    }

    /// Attaches a structured `DFDLErrorCode` to this error, refining `self.class` if it is
    /// currently a `General` variant.
    #[inline]
    #[must_use]
    pub const fn with_code(mut self, code: DFDLErrorCode) -> Self {
        self.code = Some(code);
        let refined = ErrorClass::from_kind_and_code(self.kind, code);
        if !matches!(
            refined,
            ErrorClass::SchemaDefinition(SdeKind::General)
                | ErrorClass::Parse(ParseKind::General)
                | ErrorClass::Unparse(UnparseKind::General)
                | ErrorClass::Validation(ValidationKind::General)
                | ErrorClass::Expression(ExprKind::General)
                | ErrorClass::TypeError(TypeErrorKind::General)
                | ErrorClass::Recoverable(RecoverableKind::General)
                | ErrorClass::ImplementationLimit(LimitKind::General)
        ) {
            self.class = refined;
        }
        self
    }

    /// Replaces the message text while preserving `kind`, `class`, `code`, `location`,
    /// `is_suspension_retryable`, `context_flags`, and `shortage_bits`.
    #[inline]
    #[must_use]
    pub fn wrap_message(mut self, message: impl Into<String>) -> Self {
        self.message = ErrorMessage::Allocated(message.into());
        self
    }

    /// Reclassifies this error to an explicit [`ErrorClass`] and message while preserving
    /// `location`, `is_suspension_retryable`, `context_flags`, and `shortage_bits`.
    #[inline]
    #[must_use]
    pub fn reclassify(mut self, class: ErrorClass, message: impl Into<String>) -> Self {
        self.kind = class.kind();
        self.class = class;
        if let Some(c) = class.legacy_code() {
            self.code = Some(c);
        }
        self.message = ErrorMessage::Allocated(message.into());
        self
    }

    /// Updates both `kind` and diagnostic message, projecting `self.class` to preserve
    /// compatible Level-2 subtypes while preserving `code`, `location`,
    /// `is_suspension_retryable`, `context_flags`, and `shortage_bits`.
    #[inline]
    #[must_use]
    pub fn with_kind_and_message(
        mut self,
        kind: DFDLErrorKind,
        message: impl Into<String>,
    ) -> Self {
        self.class = self.class.project_to_kind(kind);
        self.kind = kind;
        if self.code.is_none() {
            self.code = self.class.legacy_code();
        }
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
        if matches!(self.class, ErrorClass::Parse(ParseKind::General)) {
            self.class = ErrorClass::Parse(ParseKind::InsufficientData);
        }
        self
    }

    /// Returns the explicit bit shortage count (in bits) if recorded on this error.
    #[inline]
    #[must_use]
    pub const fn shortage_bits(&self) -> Option<usize> {
        self.shortage_bits
    }

    /// Constructs a static `DFDLErrorKind::ExpressionError` (`ExprKind::ArithmeticOverflow`)
    /// for arithmetic overflow.
    #[inline]
    #[must_use]
    pub const fn arithmetic_overflow(message: &'static str) -> Self {
        Self::expr_static(ExprKind::ArithmeticOverflow, message)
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
        let class = match err.kind {
            dfdl_xml::XmlErrorKind::LimitExceeded => {
                ErrorClass::ImplementationLimit(LimitKind::XmlLimit)
            }
            dfdl_xml::XmlErrorKind::InternalInvariant => ErrorClass::InternalInvariant,
            _ => ErrorClass::SchemaDefinition(SdeKind::MalformedSchemaXml),
        };
        let message = match err.message {
            dfdl_xml::XmlErrorMessage::Static(s) => ErrorMessage::Static(s),
            dfdl_xml::XmlErrorMessage::Allocated(s) => ErrorMessage::Allocated(s),
        };
        Self {
            kind: class.kind(),
            code: class.legacy_code(),
            class,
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
        let class = match err.kind {
            dfdl_xml::XmlErrorKind::Parse => ErrorClass::Parse(ParseKind::InputSourceError),
            dfdl_xml::XmlErrorKind::NamespaceViolation | dfdl_xml::XmlErrorKind::DisallowedDtd => {
                ErrorClass::SchemaDefinition(SdeKind::MalformedSchemaXml)
            }
            dfdl_xml::XmlErrorKind::LimitExceeded => {
                ErrorClass::ImplementationLimit(LimitKind::XmlLimit)
            }
            dfdl_xml::XmlErrorKind::InternalInvariant => ErrorClass::InternalInvariant,
            _ => ErrorClass::Parse(ParseKind::InputSourceError),
        };
        // Preserve static vs heap-allocated message variants across the crate boundary.
        let message = match err.message {
            dfdl_xml::XmlErrorMessage::Static(s) => ErrorMessage::Static(s),
            dfdl_xml::XmlErrorMessage::Allocated(s) => ErrorMessage::Allocated(s),
        };
        Self {
            kind: class.kind(),
            code: class.legacy_code(),
            class,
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

    /// Verifies coupled two-level `ErrorClass` invariants, subtype projection across
    /// `with_kind_and_message`/`reclassify`, `DFDLErrorCode` sync, `with_shortage_bits`
    /// refinement, and zero `size_of::<DFDLError>()` bloat.
    #[test]
    fn test_two_level_error_class_invariants_and_projections() {
        let sde = DFDLError::sde_static(SdeKind::InvalidRegex, "bad regex");
        assert_eq!(sde.kind, DFDLErrorKind::SchemaDefinition);
        assert_eq!(sde.sde_kind(), Some(SdeKind::InvalidRegex));
        assert_eq!(sde.parse_kind(), None);

        let expr_ns = DFDLError::expr(ExprKind::NotSimpleValue, "complex element");
        assert_eq!(expr_ns.code, Some(DFDLErrorCode::NotSimpleValue));
        let promoted = expr_ns.with_kind_and_message(DFDLErrorKind::SchemaDefinition, "SDE");
        assert_eq!(
            promoted.class(),
            ErrorClass::SchemaDefinition(SdeKind::NotSimpleValue)
        );
        assert_eq!(promoted.kind, DFDLErrorKind::SchemaDefinition);

        let fn_err = DFDLError::expr_static(ExprKind::FnError, "boom")
            .with_kind_and_message(DFDLErrorKind::Parse, "boom");
        assert_eq!(fn_err.class(), ErrorClass::Parse(ParseKind::FnError));

        let unp_fn = DFDLError::expr_static(ExprKind::FnError, "boom")
            .with_kind_and_message(DFDLErrorKind::Unparse, "boom");
        assert_eq!(unp_fn.class(), ErrorClass::Unparse(UnparseKind::FnError));

        let shortage = DFDLError::new_static(DFDLErrorKind::Parse, "eof").with_shortage_bits(8);
        assert_eq!(
            shortage.class(),
            ErrorClass::Parse(ParseKind::InsufficientData)
        );

        let reclass = shortage.reclassify(
            ErrorClass::Unparse(UnparseKind::BlobReadFailed),
            "cannot open",
        );
        assert_eq!(reclass.kind, DFDLErrorKind::Unparse);
        assert_eq!(reclass.unparse_kind(), Some(UnparseKind::BlobReadFailed));

        let xml_lim = DFDLError::from(dfdl_xml::XmlError::new_static(
            dfdl_xml::XmlErrorKind::LimitExceeded,
            "too many attrs",
        ));
        assert_eq!(xml_lim.limit_kind(), Some(LimitKind::XmlLimit));

        // Verify ErrorClass is 2 bytes and fits within DFDLError's existing 8-byte tag slot
        // (zero size growth over Option<SourceLocation> + ErrorMessage + Option<usize>).
        assert!(core::mem::size_of::<ErrorClass>() <= 2);
        assert!(core::mem::size_of::<DFDLError>() <= 88);
    }
}
