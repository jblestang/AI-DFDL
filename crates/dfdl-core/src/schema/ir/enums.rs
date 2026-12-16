//! Core DFDL IR enumeration types, assertions, policies, and prefix descriptors.
//!
//! Normative reference: [DFDL 1.0 §6.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570075), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;

pub use crate::schema::types::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep,
    BinaryNumberCheckPolicy, BinaryNumberRep, CalendarCheckPolicy, CalendarFirstDayOfWeek,
    EmptyElementParsePolicy, EmptyValueDelimiterPolicy, FailureType, LengthKind, LengthUnits,
    NilKind, NilValueDelimiterPolicy, NodeId, OccursCountKind, ParseUnparsePolicy, Representation,
    SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind, TextJustification,
    TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode, TextPadKind, TextTrimKind,
    TextZonedSignStyle, Utf16Width,
};

// =============================================================================
// §12.2 Delimiter Table & §13.15–§15.4 Composite Descriptors
// =============================================================================

/// An in-scope delimiter paired with its case sensitivity, encoding, and pre-compiled match table.
#[derive(Debug, Clone, Eq, Default)]
pub struct InScopeDelimiter {
    /// Literal delimiter text or expression pattern.
    pub text: String,
    /// Case sensitivity (`dfdl:ignoreCase`).
    pub ignore_case: bool,
    /// True when this terminator entry is also mirrored in `in_scope_delimiters`.
    pub mirrored_in_delimiters: bool,
    /// Encoding under which delimiter characters are encoded.
    pub encoding: crate::encoding::EncodingKind,
    /// Pre-compiled alternatives and pre-encoded byte sequences for zero-alloc matching.
    pub compiled: Option<alloc::sync::Arc<super::CompiledDelimiter>>,
}

impl PartialEq for InScopeDelimiter {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.ignore_case == other.ignore_case
            && self.encoding == other.encoding
    }
}

impl InScopeDelimiter {
    /// Creates an [`InScopeDelimiter`] and compiles its matching table for `encoding`.
    #[must_use]
    pub fn new(text: String, ignore_case: bool, encoding: crate::encoding::EncodingKind) -> Self {
        let compiled = super::CompiledDelimiter::compile(&text, &encoding).map(alloc::sync::Arc::new);
        Self {
            text,
            ignore_case,
            mirrored_in_delimiters: false,
            encoding,
            compiled,
        }
    }
}

// =============================================================================
// §7 Statements, Assertions & Extensions
// =============================================================================

/// Compiled DFDL assertion declaration (§15).
#[derive(Debug, Clone)]
pub struct CompiledAssert {
    /// Kind of test (`Expression` or `Pattern`).
    pub test_kind: TestKind,
    /// Test expression or pattern string.
    pub test_expr: String,
    /// Pre-compiled expression Abstract Syntax Tree if `test_kind` is Expression.
    pub test_ast: Option<crate::expr::ast::ExprAst>,
    /// Pre-compiled DFDL regular expression if `test_kind` is Pattern.
    pub compiled_regex: Option<crate::pattern::DfdlRegex>,
    /// Optional failure diagnostic message string.
    pub message: Option<String>,
    /// Failure type (`ProcessingError` or `RecoverableError`).
    pub failure_type: FailureType,
}

impl PartialEq for CompiledAssert {
    fn eq(&self, other: &Self) -> bool {
        self.test_kind == other.test_kind
            && self.test_expr == other.test_expr
            && self.message == other.message
            && self.failure_type == other.failure_type
    }
}

impl Eq for CompiledAssert {}

/// Strongly-typed descriptor for `dfdl:prefixLengthType` (§12.3.4).
///
/// Encapsulates the resolved physical representation, width, units, facets,
/// and padding character of a prefix length element instead of ad-hoc string formatting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrefixLengthDescriptor {
    /// Type or element name reference (e.g. "xs:unsignedShort", "threeByteTextInt").
    pub name: String,
    /// Physical representation (Binary or Text).
    pub representation: Representation,
    /// Explicit length if defined on simple type or facet.
    pub length: Option<usize>,
    /// Units of length (Bits, Bytes, Characters).
    pub length_units: LengthUnits,
    /// Optional minInclusive facet constraint.
    pub min_inclusive: Option<i64>,
    /// Optional maxInclusive facet constraint.
    pub max_inclusive: Option<i64>,
    /// Optional padding character for text numbers.
    pub pad_char: Option<char>,
    /// Whether the prefix type is signed (`xs:byte`, `xs:short`, `xs:int`, `xs:long`, `xs:integer`, `xs:decimal`, or subtype thereof).
    pub is_signed: bool,
    /// Optional encoding resolved from `dfdl:prefixLengthType`'s own simpleType (§12.3.4).
    pub encoding: Option<crate::encoding::EncodingKind>,
    /// Optional byte order resolved from `dfdl:prefixLengthType`'s own simpleType (§12.3.4).
    pub byte_order: Option<crate::io::traits::ByteOrder>,
    /// Optional bit order resolved from `dfdl:prefixLengthType`'s own simpleType (§12.3.4).
    pub bit_order: Option<crate::io::traits::BitOrder>,
    /// Optional text padding kind resolved from `dfdl:prefixLengthType` (§12.3.4).
    pub text_pad_kind: Option<TextPadKind>,
    /// Optional text number justification resolved from `dfdl:prefixLengthType` (§12.3.4).
    pub text_number_justification: Option<TextJustification>,
    /// Optional text number pattern resolved from `dfdl:prefixLengthType` (§12.3.4).
    pub text_number_pattern: Option<String>,
    /// Optional text standard base (2, 8, 10, 16) resolved from `dfdl:prefixLengthType` (§12.3.4).
    pub text_standard_base: Option<u32>,
    /// Binary number representation (binary, packed, bcd, ibm4690Packed) (§12.3.4).
    pub binary_number_rep: BinaryNumberRep,
    /// Optional packed decimal sign codes (`"C D F F"`) (§12.3.4).
    pub binary_packed_sign_codes: Option<String>,
    /// Optional explicit fill byte for `textPadKind="none"` explicit-length prefixes (§12.3.4).
    pub fill_byte: Option<u8>,
    /// Whether this prefix type itself includes its own prefix length when `nested` is `Some` (§12.3.4).
    pub prefix_includes_prefix_length: bool,
    /// Nested prefix length descriptor for chained prefix lengths (§12.3.4).
    pub nested: Option<Box<PrefixLengthDescriptor>>,
}

impl PrefixLengthDescriptor {
    /// Returns the prefix length in bits for a known character encoding unit width (§12.3.4).
    #[inline]
    #[must_use]
    pub fn prefix_bits_for_encoding(&self, encoding: &crate::encoding::EncodingKind) -> usize {
        let num_len = self.length.unwrap_or_else(|| {
            let clean = self.name.split(':').next_back().unwrap_or(&self.name);
            match clean {
                "byte" | "unsignedByte" => 1,
                "short" | "unsignedShort" => 2,
                "int" | "unsignedInt" => 4,
                "long" | "unsignedLong" | "integer" | "nonNegativeInteger" => 8,
                _ => 2,
            }
        });
        match self.length_units {
            LengthUnits::Bits => num_len,
            LengthUnits::Bytes => num_len.saturating_mul(8),
            LengthUnits::Characters => {
                num_len.saturating_mul(crate::encoding::encoding_char_width_bits(encoding))
            }
        }
    }

    /// Returns the prefix length in bits.
    #[inline]
    #[must_use]
    pub fn prefix_bits(&self) -> usize {
        self.prefix_bits_for_encoding(&crate::encoding::EncodingKind::Ascii)
    }

    /// Returns the prefix length in whole bytes (rounded up).
    #[inline]
    #[must_use]
    pub fn prefix_bytes(&self) -> usize {
        self.prefix_bits().div_ceil(8)
    }

    /// Returns whether the prefix length is text-represented.
    #[inline]
    #[must_use]
    pub fn is_text(&self) -> bool {
        self.representation == Representation::Text
    }

    /// Returns whether this prefix descriptor (or any nested prefix) is binary
    /// (`BinaryNumberRep::Binary`) without an explicit `byteOrder` override,
    /// meaning it inherits `byteOrder` from the enclosing component (§11.3, §12.3.4).
    #[inline]
    #[must_use]
    pub fn inherits_binary_byte_order(&self) -> bool {
        let self_inherits = !self.is_text()
            && self.binary_number_rep == BinaryNumberRep::Binary
            && self.byte_order.is_none();
        self_inherits || self.nested.as_deref().is_some_and(Self::inherits_binary_byte_order)
    }

    /// Builds a binary fixed-width [`PrefixLengthDescriptor`] for a standard XSD built-in
    /// integer type name (e.g. `"xs:unsignedShort"`, `"xs:int"`).
    #[must_use]
    pub fn for_builtin(type_name: &str) -> Self {
        let trimmed = type_name.trim();
        let clean = trimmed.split(':').next_back().unwrap_or(trimmed);
        let byte_len = match clean {
            "byte" | "unsignedByte" => 1,
            "short" | "unsignedShort" => 2,
            "int" | "unsignedInt" => 4,
            "long" | "unsignedLong" | "integer" | "nonNegativeInteger" => 8,
            _ => 2,
        };
        let is_signed = matches!(
            clean,
            "byte" | "short" | "int" | "long" | "integer" | "decimal"
        );
        Self {
            name: String::from(trimmed),
            representation: Representation::Binary,
            length: Some(byte_len),
            length_units: LengthUnits::Bytes,
            min_inclusive: None,
            max_inclusive: None,
            pad_char: None,
            is_signed,
            encoding: None,
            byte_order: None,
            bit_order: None,
            nested: None,
            ..Default::default()
        }
    }
}
