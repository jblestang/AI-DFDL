//! Core DFDL IR enumeration types, assertions, delimiter entries, and prefix-length descriptors.
//!
//! Re-exports the schema-level DFDL enumeration types from `schema::types` and defines
//! composite intermediate-representation descriptors shared across schema compilation,
//! delimiter-stack management, assertion/discriminator evaluation, and length-prefix decoding.
//!
//! # Architecture & Key Invariants
//! - `InScopeDelimiter` and `CompiledAssert` implement `PartialEq` over their canonical
//!   schema specification fields (`text`/`ignore_case`/`encoding` and
//!   `test_kind`/`test_expr`/`message`/`failure_type`, respectively) rather than derived
//!   pre-compiled caches (`compiled`, `test_ast`, `compiled_regex`).
//! - `PrefixLengthDescriptor` captures both explicit-width and XSD-builtin-derived prefix
//!   metadata, supporting arbitrary chaining via `nested` when a `dfdl:prefixLengthType`
//!   itself has `lengthKind="prefixed"`.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570075) (DFDL Enumerations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Statements: Asserts and Discriminators)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Core DFDL Properties)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Delimiters)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed Length Elements)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Representation Properties)

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;

/// Re-exported DFDL schema enumeration types and component identifier handle (`NodeId`).
pub use crate::types::{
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
///
/// Stored on the runtime delimiter stack while scanning delimited fields, sequences, and
/// enclosing framing boundaries. `PartialEq` compares only `text`, `ignore_case`, and
/// `encoding` so semantically identical delimiters deduplicate regardless of
/// `mirrored_in_delimiters` state or cached `compiled` pointers.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
#[derive(Debug, Clone, Eq, Default)]
pub struct InScopeDelimiter {
    /// Literal delimiter text or whitespace-separated DFDL delimiter alternatives.
    pub text: String,
    /// Case sensitivity flag corresponding to `dfdl:ignoreCase` (`true` ignores ASCII/Unicode case).
    pub ignore_case: bool,
    /// `true` when this terminator entry is also mirrored in `in_scope_delimiters` to avoid duplicate scanning.
    pub mirrored_in_delimiters: bool,
    /// Character encoding under which delimiter characters are encoded on the wire.
    pub encoding: dfdl_core::encoding::EncodingKind,
    /// Pre-compiled alternatives and pre-encoded byte sequences for zero-allocation matching (`None` if empty or invalid syntax).
    pub compiled: Option<alloc::sync::Arc<super::CompiledDelimiter>>,
}

impl PartialEq for InScopeDelimiter {
    /// Compares two in-scope delimiters by semantic specification (`text`, `ignore_case`, `encoding`),
    /// ignoring stack-bookkeeping (`mirrored_in_delimiters`) and the derived `compiled` cache.
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.ignore_case == other.ignore_case
            && self.encoding == other.encoding
    }
}

impl InScopeDelimiter {
    /// Creates an `InScopeDelimiter` and pre-compiles its matching table for `encoding`.
    ///
    /// # Arguments
    /// - `text`: Raw DFDL delimiter specification string.
    /// - `ignore_case`: Whether matching is case-insensitive (`dfdl:ignoreCase`).
    /// - `encoding`: Target character encoding (`EncodingKind`) for pre-encoding literals and `%NL;`.
    ///
    /// # Returns
    /// Initialized `InScopeDelimiter` with `mirrored_in_delimiters = false` and `compiled`
    /// populated whenever `CompiledDelimiter::compile` succeeds.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    #[must_use]
    pub fn new(
        text: String,
        ignore_case: bool,
        encoding: dfdl_core::encoding::EncodingKind,
    ) -> Self {
        // Pre-compile delimiter alternatives once at construction; dynamic/empty delimiters yield `None`.
        let compiled =
            super::CompiledDelimiter::compile(&text, &encoding).map(alloc::sync::Arc::new);
        Self::with_compiled(text, ignore_case, encoding, compiled)
    }

    /// Creates an `InScopeDelimiter` reusing a precompiled [`super::CompiledDelimiter`] `Arc`
    /// (for example from `SemanticSchema::compiled_delim_by_raw`) without recompiling.
    #[must_use]
    pub const fn with_compiled(
        text: String,
        ignore_case: bool,
        encoding: dfdl_core::encoding::EncodingKind,
        compiled: Option<alloc::sync::Arc<super::CompiledDelimiter>>,
    ) -> Self {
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

/// Compiled DFDL `dfdl:assert` or `dfdl:discriminator` statement descriptor.
///
/// Holds both the original schema specification (`test_kind`, `test_expr`, `message`,
/// `failure_type`) and the pre-compiled evaluator artifact (`test_ast` for
/// `TestKind::Expression` or `compiled_regex` for `TestKind::Pattern`).
///
/// # Normative References
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (dfdl:assert)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (dfdl:discriminator)
#[derive(Debug, Clone)]
pub struct CompiledAssert {
    /// Evaluation mechanism (`TestKind::Expression` for XPath or `TestKind::Pattern` for regex).
    pub test_kind: TestKind,
    /// Raw DFDL expression or regular-expression pattern string from the schema.
    pub test_expr: String,
    /// Pre-compiled expression Abstract Syntax Tree when `test_kind` is `TestKind::Expression`.
    pub test_ast: Option<dfdl_core::expr::ast::ExprAst>,
    /// Pre-compiled DFDL regular expression when `test_kind` is `TestKind::Pattern`.
    pub compiled_regex: Option<dfdl_core::pattern::DfdlRegex>,
    /// Optional diagnostic message expression or literal evaluated when the assertion fails.
    pub message: Option<String>,
    /// Error severity on failure (`FailureType::ProcessingError` or `FailureType::RecoverableError`).
    pub failure_type: FailureType,
}

impl PartialEq for CompiledAssert {
    /// Compares assertions by their schema-authored properties, omitting derived `test_ast` and `compiled_regex` handles.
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
/// Encapsulates the resolved physical representation, width, units, value facets,
/// encoding/byte-order/bit-order overrides, and padding metadata of a prefix length
/// simple type instead of ad-hoc string parsing during element framing.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed Length)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrefixLengthDescriptor {
    /// Type or element QName reference (e.g., `"xs:unsignedShort"`, `"threeByteTextInt"`).
    pub name: String,
    /// Physical representation (`Representation::Binary` or `Representation::Text`).
    pub representation: Representation,
    /// Explicit length in `length_units` if defined on the prefix simpleType or facet; `None` falls back to builtin widths.
    pub length: Option<usize>,
    /// Units of `length` (`LengthUnits::Bits`, `LengthUnits::Bytes`, or `LengthUnits::Characters`).
    pub length_units: LengthUnits,
    /// Optional `xs:minInclusive` facet bound enforced on the decoded prefix integer.
    pub min_inclusive: Option<i64>,
    /// Optional `xs:maxInclusive` facet bound enforced on the decoded prefix integer.
    pub max_inclusive: Option<i64>,
    /// Optional padding character (`dfdl:textNumberPadCharacter`) for text-represented prefix numbers.
    pub pad_char: Option<char>,
    /// `true` when the prefix type is signed (`xs:byte`, `xs:short`, `xs:int`, `xs:long`, `xs:integer`, `xs:decimal`, or subtype thereof).
    pub is_signed: bool,
    /// Optional encoding override resolved from `dfdl:prefixLengthType`'s own simpleType.
    pub encoding: Option<dfdl_core::encoding::EncodingKind>,
    /// Optional byte order override resolved from `dfdl:prefixLengthType`'s own simpleType.
    pub byte_order: Option<dfdl_core::io::traits::ByteOrder>,
    /// Optional bit order override resolved from `dfdl:prefixLengthType`'s own simpleType.
    pub bit_order: Option<dfdl_core::io::traits::BitOrder>,
    /// Optional text padding policy (`dfdl:textPadKind`) resolved from `dfdl:prefixLengthType`.
    pub text_pad_kind: Option<TextPadKind>,
    /// Optional text trimming policy (`dfdl:textTrimKind`) resolved from `dfdl:prefixLengthType`.
    pub text_trim_kind: Option<TextTrimKind>,
    /// Optional text number check policy (`dfdl:textNumberCheckPolicy`) resolved from `dfdl:prefixLengthType`.
    pub text_number_check_policy: Option<TextNumberCheckPolicy>,
    /// Optional decimal separator (`dfdl:textStandardDecimalSeparator`) resolved from `dfdl:prefixLengthType`.
    pub text_standard_decimal_separator: Option<String>,
    /// Optional grouping separator (`dfdl:textStandardGroupingSeparator`) resolved from `dfdl:prefixLengthType`.
    pub text_standard_grouping_separator: Option<String>,
    /// Optional alignment in bits (`dfdl:alignment` scaled by `alignmentUnits`) resolved from `dfdl:prefixLengthType`.
    pub alignment_bits: Option<usize>,
    /// Optional alignment kind (`dfdl:alignmentKind`) resolved from `dfdl:prefixLengthType`.
    pub alignment_kind: Option<AlignmentKind>,
    /// Optional text number justification (`dfdl:textNumberJustification`) resolved from `dfdl:prefixLengthType`.
    pub text_number_justification: Option<TextJustification>,
    /// Optional ICU/DFDL `dfdl:textNumberPattern` resolved from `dfdl:prefixLengthType`.
    pub text_number_pattern: Option<String>,
    /// Optional `dfdl:textStandardBase` (`2`, `8`, `10`, or `16`) resolved from `dfdl:prefixLengthType`.
    pub text_standard_base: Option<u32>,
    /// Binary integer encoding format (`Binary`, `Packed`, `Bcd`, `Ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// Optional packed decimal sign nibbles (`dfdl:binaryPackedSignCodes`, e.g., `"C D F F"`).
    pub binary_packed_sign_codes: Option<String>,
    /// Optional explicit fill byte (`dfdl:fillByte`) for `textPadKind="none"` explicit-length prefixes.
    pub fill_byte: Option<u8>,
    /// Whether this prefix type's decoded count includes its own prefix width when `nested` is `Some` (`dfdl:prefixIncludesPrefixLength`).
    pub prefix_includes_prefix_length: bool,
    /// Chained descriptor when the `dfdl:prefixLengthType` itself uses `dfdl:lengthKind="prefixed"`.
    pub nested: Option<Box<PrefixLengthDescriptor>>,
}

impl PrefixLengthDescriptor {
    /// Returns the prefix field's fixed width in bits for a given character encoding.
    ///
    /// When `self.length` is `None`, derives a fallback width in `self.length_units` from the
    /// XSD integer local name (`1`, `2`, `4`, or `8`, defaulting to `2` for custom names).
    ///
    /// # Arguments
    /// - `encoding`: Character encoding used to resolve `LengthUnits::Characters` width via `encoding_char_width_bits`.
    ///
    /// # Returns
    /// Prefix width in bits, using saturating multiplication to avoid overflow on extreme widths.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    #[inline]
    #[must_use]
    pub fn prefix_bits_for_encoding(&self, encoding: &dfdl_core::encoding::EncodingKind) -> usize {
        // Resolve the raw unit count from explicit `length` or infer default XSD integer byte width.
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
        // Convert the resolved length into bits according to `self.length_units`.
        match self.length_units {
            LengthUnits::Bits => num_len,
            LengthUnits::Bytes => num_len.saturating_mul(8),
            LengthUnits::Characters => {
                num_len.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(encoding))
            }
        }
    }

    /// Returns the prefix width in bits assuming ASCII character width (`8` bits per character)
    /// when `self.length_units` is `LengthUnits::Characters`.
    ///
    /// # Returns
    /// Prefix width in bits.
    #[inline]
    #[must_use]
    pub fn prefix_bits(&self) -> usize {
        self.prefix_bits_for_encoding(&dfdl_core::encoding::EncodingKind::Ascii)
    }

    /// Returns the prefix width in whole bytes, rounding partial-byte bit widths upward.
    ///
    /// # Returns
    /// Ceiling-divided byte count (`prefix_bits().div_ceil(8)`).
    #[inline]
    #[must_use]
    pub fn prefix_bytes(&self) -> usize {
        self.prefix_bits().div_ceil(8)
    }

    /// Returns `true` when the prefix length is represented as text (`Representation::Text`).
    ///
    /// # Returns
    /// `true` for text-represented prefix lengths, `false` for binary representation.
    #[inline]
    #[must_use]
    pub fn is_text(&self) -> bool {
        self.representation == Representation::Text
    }

    /// Returns whether this prefix descriptor (or any nested prefix) is binary
    /// (`BinaryNumberRep::Binary`) without an explicit `byteOrder` override,
    /// meaning it inherits `byteOrder` from the enclosing component.
    ///
    /// # Returns
    /// `true` if `self` or any descendant in `self.nested` uses standard binary representation
    /// with `byte_order == None`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    #[inline]
    #[must_use]
    pub fn inherits_binary_byte_order(&self) -> bool {
        // Check whether this level is binary (`BinaryNumberRep::Binary`) with no explicit `byteOrder`.
        let self_inherits = !self.is_text()
            && self.binary_number_rep == BinaryNumberRep::Binary
            && self.byte_order.is_none();
        // Propagate requirement down any chained `nested` prefix-length descriptors.
        self_inherits
            || self
                .nested
                .as_deref()
                .is_some_and(Self::inherits_binary_byte_order)
    }

    /// Builds a [`PrefixLengthDescriptor`] for a known built-in XSD numeric type.
    ///
    /// Returns `Err(SdeKind::InvalidPropertyValue)` when `type_name` does not match a supported
    /// built-in XSD integer/decimal type (`SF-06`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    pub fn try_for_builtin(type_name: &str) -> dfdl_types::error::DFDLResult<Self> {
        let trimmed = type_name.trim();
        let clean = trimmed.split(':').next_back().unwrap_or(trimmed);
        let byte_len = match clean {
            "byte" | "unsignedByte" => 1,
            "short" | "unsignedShort" => 2,
            "int" | "unsignedInt" => 4,
            "long" | "unsignedLong" | "integer" | "nonNegativeInteger" | "positiveInteger"
            | "negativeInteger" | "nonPositiveInteger" | "decimal" => 8,
            other => {
                return Err(dfdl_types::error::DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Unknown built-in dfdl:prefixLengthType '{}'",
                        other
                    ),
                ));
            }
        };
        let is_signed = matches!(
            clean,
            "byte"
                | "short"
                | "int"
                | "long"
                | "integer"
                | "negativeInteger"
                | "nonPositiveInteger"
                | "decimal"
        );
        Ok(Self {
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
        })
    }

    /// Builds a binary fixed-width `PrefixLengthDescriptor` for a standard XSD built-in
    /// integer type name (e.g., `"xs:unsignedShort"`, `"xs:int"`).
    #[must_use]
    pub fn for_builtin(type_name: &str) -> Self {
        // Normalize whitespace and extract the local type name after any XML namespace prefix.
        let trimmed = type_name.trim();
        let clean = trimmed.split(':').next_back().unwrap_or(trimmed);
        // Map standard XSD integer local names to default binary byte widths (`1`, `2`, `4`, `8`).
        let byte_len = match clean {
            "byte" | "unsignedByte" => 1,
            "short" | "unsignedShort" => 2,
            "int" | "unsignedInt" => 4,
            "long" | "unsignedLong" | "integer" | "nonNegativeInteger" => 8,
            _ => 2,
        };
        // Identify signed XSD numeric types; unsigned variants remain `is_signed = false`.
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

    /// Returns the effective `dfdl:alignmentKind`, falling back to `fallback` when unset.
    #[inline]
    #[must_use]
    pub const fn effective_alignment_kind(&self, fallback: AlignmentKind) -> AlignmentKind {
        match self.alignment_kind {
            Some(kind) => kind,
            None => fallback,
        }
    }

    /// Returns `Some(bits)` when `dfdl:alignment` specifies a non-trivial boundary (`> 1` bit).
    #[inline]
    #[must_use]
    pub const fn effective_alignment_bits(&self) -> Option<usize> {
        match self.alignment_bits {
            Some(bits) if bits > 1 => Some(bits),
            _ => None,
        }
    }

    /// Returns the effective `dfdl:textStandardDecimalSeparator` (defaulting to `"."`).
    #[inline]
    #[must_use]
    pub fn effective_decimal_separator(&self) -> &str {
        self.text_standard_decimal_separator
            .as_deref()
            .unwrap_or(".")
    }

    /// Returns the effective `dfdl:textStandardGroupingSeparator` (defaulting to `","`).
    #[inline]
    #[must_use]
    pub fn effective_grouping_separator(&self) -> &str {
        self.text_standard_grouping_separator
            .as_deref()
            .unwrap_or(",")
    }

    /// Returns the effective `dfdl:textTrimKind` (defaulting to `TextTrimKind::None`).
    #[inline]
    #[must_use]
    pub const fn effective_trim_kind(&self) -> TextTrimKind {
        match self.text_trim_kind {
            Some(kind) => kind,
            None => TextTrimKind::None,
        }
    }

    /// Returns the effective `dfdl:textNumberCheckPolicy`, falling back to `fallback` when unset.
    #[inline]
    #[must_use]
    pub const fn effective_check_policy(
        &self,
        fallback: TextNumberCheckPolicy,
    ) -> TextNumberCheckPolicy {
        match self.text_number_check_policy {
            Some(policy) => policy,
            None => fallback,
        }
    }
}

#[cfg(test)]
mod prefix_descriptor_resolver_tests {
    use super::*;

    /// Verifies default fallbacks and explicit overrides for `PrefixLengthDescriptor` resolvers.
    #[test]
    fn test_prefix_length_descriptor_effective_resolvers() {
        let def = PrefixLengthDescriptor::for_builtin("xs:unsignedShort");
        assert_eq!(
            def.effective_alignment_kind(AlignmentKind::Automatic),
            AlignmentKind::Automatic
        );
        assert_eq!(def.effective_alignment_bits(), None);
        assert_eq!(def.effective_decimal_separator(), ".");
        assert_eq!(def.effective_grouping_separator(), ",");
        assert_eq!(def.effective_trim_kind(), TextTrimKind::None);
        assert_eq!(
            def.effective_check_policy(TextNumberCheckPolicy::Lax),
            TextNumberCheckPolicy::Lax
        );

        let custom = PrefixLengthDescriptor {
            alignment_kind: Some(AlignmentKind::Manual),
            alignment_bits: Some(16),
            text_standard_decimal_separator: Some(String::from(",")),
            text_standard_grouping_separator: Some(String::from(".")),
            text_trim_kind: Some(TextTrimKind::PadChar),
            text_number_check_policy: Some(TextNumberCheckPolicy::Strict),
            ..def
        };
        assert_eq!(
            custom.effective_alignment_kind(AlignmentKind::Automatic),
            AlignmentKind::Manual
        );
        assert_eq!(custom.effective_alignment_bits(), Some(16));
        assert_eq!(custom.effective_decimal_separator(), ",");
        assert_eq!(custom.effective_grouping_separator(), ".");
        assert_eq!(custom.effective_trim_kind(), TextTrimKind::PadChar);
        assert_eq!(
            custom.effective_check_policy(TextNumberCheckPolicy::Lax),
            TextNumberCheckPolicy::Strict
        );
        let trivial = PrefixLengthDescriptor {
            alignment_bits: Some(1),
            ..PrefixLengthDescriptor::for_builtin("xs:unsignedByte")
        };
        assert_eq!(trivial.effective_alignment_bits(), None);
    }
}

/// Cold bidirectional text properties preserved for `dfdl:property(...)` introspection and
/// schema-validation metadata without inflating `ResolvedProperties`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Properties specific to bidirectional text)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextBidiProperties {
    /// Bidirectional ordering mode (`dfdl:textBidiTextOrdering`: `"logical"` or `"visual"`).
    pub text_ordering: Option<String>,
    /// Bidirectional base orientation (`dfdl:textBidiOrientation`: `"LTR"` or `"RTL"`).
    pub orientation: Option<String>,
    /// Bidirectional symmetric character swapping flag (`dfdl:textBidiSymmetric`: `"yes"` or `"no"`).
    pub symmetric: Option<String>,
    /// Bidirectional Arabic text shaping flag (`dfdl:textBidiTextShaped`: `"yes"` or `"no"`).
    pub text_shaped: Option<String>,
    /// Bidirectional numeral shaping mode (`dfdl:textBidiNumeralShapes`).
    pub numeral_shapes: Option<String>,
}
