//! Core DFDL IR enumeration types, assertions, policies, and prefix descriptors.
//!
//! Normative reference: [DFDL 1.0 §6.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570075), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;

/// Stable internal identifier for executable schema graph nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NodeId(pub u32);

// =============================================================================
// §12.1–§12.2 Framing, Alignment & Delimiter Properties
// =============================================================================

macro_rules! define_dfdl_enum {
    (
        $(#[$enum_meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$var_meta:meta])*
                $variant:ident => $str:literal,
            )*
        }
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub enum $name {
            $(
                $(#[$var_meta])*
                $variant,
            )*
        }

        impl $name {
            /// Returns the canonical normative DFDL string value for this variant.
            #[inline]
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str,)*
                }
            }
        }
    };
}

define_dfdl_enum! {
    /// DFDL AlignmentUnits property (§12.1).
    pub enum AlignmentUnits {
        /// Alignment boundary specified in bytes (8 bits per unit).
        #[default]
        Bytes => "bytes",
        /// Alignment boundary specified in bits.
        Bits => "bits",
    }
}

define_dfdl_enum! {
    /// DFDL AlignmentKind property (`dfdlx:alignmentKind` extension).
    pub enum AlignmentKind {
        /// Automatic alignment as defined by the DFDL specification.
        #[default]
        Automatic => "automatic",
        /// Manual alignment disabling automatic alignment skipping.
        Manual => "manual",
    }
}

define_dfdl_enum! {
    /// DFDL emptyValueDelimiterPolicy property (§12.3.4).
    pub enum EmptyValueDelimiterPolicy {
        /// Neither initiator nor terminator is present when empty.
        None => "none",
        /// Initiator is present; terminator is not present when empty.
        Initiator => "initiator",
        /// Terminator is present; initiator is not present when empty.
        Terminator => "terminator",
        /// Both initiator and terminator are present when empty.
        #[default]
        Both => "both",
    }
}

define_dfdl_enum! {
    /// DFDL utf16Width property controlling UTF-16 character length counting (§11.1).
    pub enum Utf16Width {
        /// Fixed 16-bit code-unit counting.
        #[default]
        Fixed => "fixed",
        /// Variable-width UTF-16 surrogate pair character counting.
        Variable => "variable",
    }
}

define_dfdl_enum! {
    /// DFDL binaryFloatRep property defining binary floating-point wire format (§13.8).
    pub enum BinaryFloatRep {
        /// IEEE 754 binary32 / binary64 representation.
        #[default]
        Ieee => "ieee",
        /// IBM System/390 hexadecimal floating-point representation.
        Ibm390Hex => "ibm390Hex",
    }
}

define_dfdl_enum! {
    /// DFDL binaryNumberCheckPolicy property controlling packed/BCD sign validation (§13.7).
    pub enum BinaryNumberCheckPolicy {
        /// Lax sign nibble acceptance.
        #[default]
        Lax => "lax",
        /// Strict enforcement of configured packed sign codes and unsigned/zero rules.
        Strict => "strict",
    }
}

define_dfdl_enum! {
    /// DFDL emptyElementParsePolicy property (§9.4, §13.2.1).
    pub enum EmptyElementParsePolicy {
        /// When empty representation is parsed, element is created with empty value.
        #[default]
        TreatAsEmpty => "treatAsEmpty",
        /// When empty representation is parsed, optional element is absent; required element without default is an error.
        TreatAsAbsent => "treatAsAbsent",
    }
}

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
// §12.3 Length Calculation Properties
// =============================================================================

define_dfdl_enum! {
    /// DFDL LengthKind property defining length calculation strategy.
    pub enum LengthKind {
        /// Explicit length specified by `dfdl:length` property or constant.
        #[default]
        Explicit => "explicit",
        /// Implicit length derived from primitive type or element structure.
        Implicit => "implicit",
        /// Prefixed length read from a preceding prefix element.
        Prefixed => "prefixed",
        /// Expression length evaluated dynamically at runtime.
        Expression => "expression",
        /// Delimited length scanned up to initiator/terminator/separator.
        Delimited => "delimited",
        /// Pattern length specified by matching `dfdl:lengthPattern` regex.
        Pattern => "pattern",
        /// EndOfParent length scanned up to parent element boundary.
        EndOfParent => "endOfParent",
    }
}

define_dfdl_enum! {
    /// DFDL LengthUnits property (§12.3).
    pub enum LengthUnits {
        /// Length specified in bytes.
        #[default]
        Bytes => "bytes",
        /// Length specified in bits.
        Bits => "bits",
        /// Length specified in characters.
        Characters => "characters",
    }
}

// =============================================================================
// §13.1 Properties Common to All Simple Types
// =============================================================================

define_dfdl_enum! {
    /// DFDL Representation property (textual vs binary physical representation).
    pub enum Representation {
        /// Text physical representation (ASCII, UTF-8, etc.).
        #[default]
        Text => "text",
        /// Binary physical representation (IEEE float, binary int, BCD).
        Binary => "binary",
    }
}

// =============================================================================
// §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
// =============================================================================

define_dfdl_enum! {
    /// DFDL TextTrimKind property (§13.2).
    pub enum TextTrimKind {
        /// No text trimming performed.
        #[default]
        None => "none",
        /// Trim leading pad characters.
        Head => "head",
        /// Trim trailing pad characters.
        Tail => "tail",
        /// Trim both leading and trailing pad characters.
        Both => "both",
        /// Trim pad characters according to the type's text justification property.
        PadChar => "padChar",
    }
}

define_dfdl_enum! {
    /// DFDL textPadKind property (§13.2).
    pub enum TextPadKind {
        /// No padding is performed.
        #[default]
        None => "none",
        /// Pad character is used to pad the representation.
        PadChar => "padChar",
    }
}

define_dfdl_enum! {
    /// DFDL text justification property (§13.2).
    pub enum TextJustification {
        /// Default or no justification specified.
        #[default]
        None => "none",
        /// Left justified (pad on right, truncate from right).
        Left => "left",
        /// Right justified (pad on left, truncate from left).
        Right => "right",
        /// Center justified (pad evenly, truncate evenly).
        Center => "center",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberCheckPolicy property (§13.7).
    pub enum TextNumberCheckPolicy {
        /// Lax number parsing tolerates loose formatting, hex prefixes, loose commas.
        #[default]
        Lax => "lax",
        /// Strict number parsing requires exact ICU DecimalFormat pattern matching.
        Strict => "strict",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberRep property defining text representation kind (§13.6).
    pub enum TextNumberRep {
        /// Standard numbers formatted with textNumberPattern (§13.6.1).
        #[default]
        Standard => "standard",
        /// Zoned decimal numbers with overpunched signs (§13.6.2).
        Zoned => "zoned",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberRoundingMode property (§13.7.1.4).
    pub enum TextNumberRoundingMode {
        /// Round towards positive infinity.
        RoundCeiling => "roundCeiling",
        /// Round towards negative infinity.
        RoundFloor => "roundFloor",
        /// Round towards zero (truncation).
        RoundDown => "roundDown",
        /// Round away from zero.
        RoundUp => "roundUp",
        /// Round to nearest neighbour, or even if equidistant (default).
        #[default]
        RoundHalfEven => "roundHalfEven",
        /// Round to nearest neighbour, or down if equidistant.
        RoundHalfDown => "roundHalfDown",
        /// Round to nearest neighbour, or up if equidistant.
        RoundHalfUp => "roundHalfUp",
        /// Error if rounding is required.
        RoundUnnecessary => "roundUnnecessary",
    }
}

define_dfdl_enum! {
    /// DFDL textZonedSignStyle property defining overpunch code style (§13.6.2).
    pub enum TextZonedSignStyle {
        /// Standard ASCII overpunch characters ('p'..='y').
        #[default]
        AsciiStandard => "asciiStandard",
        /// Translated EBCDIC overpunch characters ('}'/'{' and 'J'..'R'/'A'..'I').
        AsciiTranslatedEbcdic => "asciiTranslatedEBCDIC",
        /// CA Realia modified overpunch characters (' ', '!'..=')').
        AsciiCaRealiaModified => "asciiCARealiaModified",
        /// Tandem modified overpunch characters (0x80..=0x89).
        AsciiTandemModified => "asciiTandemModified",
    }
}

// =============================================================================
// §13.7 Properties Specific to Number with Binary Representation
// =============================================================================

define_dfdl_enum! {
    /// DFDL binaryNumberRep property (binary, packed, bcd, ibm4690Packed).
    pub enum BinaryNumberRep {
        /// Standard binary integer/float.
        #[default]
        Binary => "binary",
        /// IBM Comp-3 Packed decimal.
        Packed => "packed",
        /// Binary Coded Decimal.
        Bcd => "bcd",
        /// IBM 4690 Packed decimal.
        Ibm4690Packed => "ibm4690Packed",
    }
}

// =============================================================================
// §13.10 Properties Specific to Boolean with Binary Representation
// =============================================================================

/// DFDL binaryBooleanTrueRep and binaryBooleanFalseRep representations (§13.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BinaryBooleanRep {
    /// Property is not specified.
    #[default]
    NotSpecified,
    /// Property is specified as empty string `""` (meaning any other value).
    Empty,
    /// Property is specified with an explicit integer value.
    Value(i64),
}

// =============================================================================
// §13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation)
// =============================================================================

define_dfdl_enum! {
    /// DFDL calendarCheckPolicy property controlling calendar date/time rollover (§13.11).
    pub enum CalendarCheckPolicy {
        /// Strict verification of days, months, and hours.
        Strict => "strict",
        /// Lax calendar parsing with date/time rollover normalization.
        #[default]
        Lax => "lax",
    }
}

define_dfdl_enum! {
    /// DFDL calendarFirstDayOfWeek property defining the first day of the week (§13.14.2).
    pub enum CalendarFirstDayOfWeek {
        /// Sunday is the first day of the week (default in DFDL).
        #[default]
        Sunday => "Sunday",
        /// Monday is the first day of the week.
        Monday => "Monday",
        /// Tuesday is the first day of the week.
        Tuesday => "Tuesday",
        /// Wednesday is the first day of the week.
        Wednesday => "Wednesday",
        /// Thursday is the first day of the week.
        Thursday => "Thursday",
        /// Friday is the first day of the week.
        Friday => "Friday",
        /// Saturday is the first day of the week.
        Saturday => "Saturday",
    }
}

define_dfdl_enum! {
    /// DFDL binaryCalendarRep property defining binary date/time serialization (§13.11).
    pub enum BinaryCalendarRep {
        /// 32-bit signed integer count of seconds since binaryCalendarEpoch (§13.11).
        #[default]
        BinarySeconds => "binarySeconds",
        /// 64-bit signed integer count of milliseconds since binaryCalendarEpoch (§13.11).
        BinaryMilliseconds => "binaryMilliseconds",
        /// Binary Coded Decimal format.
        Bcd => "bcd",
        /// Packed decimal format.
        Packed => "packed",
        /// IBM 4690 packed decimal format.
        Ibm4690Packed => "ibm4690Packed",
    }
}

// =============================================================================
// §13.15–§13.16 Properties for Nillable Elements
// =============================================================================

define_dfdl_enum! {
    /// DFDL NilKind property defining nil representation strategy (§13.1).
    pub enum NilKind {
        /// Nil value represented by literal value or character.
        #[default]
        LiteralValue => "literalValue",
        /// Nil value represented by literal character.
        LiteralCharacter => "literalCharacter",
        /// Nil value represented by logical scalar value.
        LogicalValue => "logicalValue",
    }
}

define_dfdl_enum! {
    /// DFDL NilValueDelimiterPolicy property defining delimiters for nil values (§13.15).
    pub enum NilValueDelimiterPolicy {
        /// Both initiator and terminator must be present for nil representation.
        #[default]
        Both => "both",
        /// Initiator must be present; terminator is omitted for nil representation.
        Initiator => "initiator",
        /// Terminator must be present; initiator is omitted for nil representation.
        Terminator => "terminator",
        /// Neither initiator nor terminator is present for nil representation.
        None => "none",
    }
}

// =============================================================================
// §14 Sequence Group & §16 Array Occurrence Properties
// =============================================================================

define_dfdl_enum! {
    /// Position of sequence member separator (§14.2).
    pub enum SeparatorPosition {
        /// Infix separator between elements.
        #[default]
        Infix => "infix",
        /// Prefix separator before each element.
        Prefix => "prefix",
        /// Postfix separator after each element.
        Postfix => "postfix",
    }
}

define_dfdl_enum! {
    /// Separator suppression policy for empty elements (§14.3).
    pub enum SeparatorSuppressionPolicy {
        /// Never suppress separators.
        #[default]
        Never => "never",
        /// Suppress trailing empty element separators.
        TrailingEmpty => "trailingEmpty",
        /// Suppress trailing empty element separators strictly.
        TrailingEmptyStrict => "trailingEmptyStrict",
        /// Suppress any empty element separators.
        AnyEmpty => "anyEmpty",
    }
}

define_dfdl_enum! {
    /// DFDL SequenceKind property defining member ordering strategy (§14.3).
    pub enum SequenceKind {
        /// Ordered sequence where members must appear in schema definition order.
        #[default]
        Ordered => "ordered",
        /// Unordered sequence where members may appear in data in arbitrary order.
        Unordered => "unordered",
    }
}

define_dfdl_enum! {
    /// DFDL OccursCountKind property defining array repetition strategy (§16).
    pub enum OccursCountKind {
        /// Fixed occurrences given by `maxOccurs` / `minOccurs`.
        Fixed => "fixed",
        /// Implicit occurrences up to maxOccurs or unbounded (§16.1).
        #[default]
        Implicit => "implicit",
        /// Parsed occurrences up to stream failure, EOF, or delimiter.
        Parsed => "parsed",
        /// Expression-driven occurrences evaluated dynamically via `dfdl:occursCount`.
        Expression => "expression",
        /// Occurrences parse until a stop value is encountered.
        StopValue => "stopValue",
    }
}

// =============================================================================
// §7 Statements, Assertions & Extensions
// =============================================================================

define_dfdl_enum! {
    /// Kind of DFDL assertion or discriminator test (§15).
    pub enum TestKind {
        /// Test expression in DFDL XPath syntax `{ ... }` (default).
        #[default]
        Expression => "expression",
        /// Test pattern in regular expression syntax.
        Pattern => "pattern",
    }
}

define_dfdl_enum! {
    /// DFDL failureType property for assertions (§7.4.1).
    pub enum FailureType {
        /// Assertion failure is a fatal processing error.
        #[default]
        ProcessingError => "processingError",
        /// Assertion failure is a recoverable error (diagnostic/validation).
        RecoverableError => "recoverableError",
    }
}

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

define_dfdl_enum! {
    /// DFDL parse/unparse policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
    pub enum ParseUnparsePolicy {
        /// Element supports both parsing and unparsing.
        #[default]
        Both => "both",
        /// Element supports parsing only.
        ParseOnly => "parseOnly",
        /// Element supports unparsing only.
        UnparseOnly => "unparseOnly",
    }
}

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
