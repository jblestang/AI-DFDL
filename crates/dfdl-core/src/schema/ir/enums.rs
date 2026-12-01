//! Core DFDL IR enumeration types, assertions, policies, and prefix descriptors.

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Stable internal identifier for executable schema graph nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NodeId(pub u32);

// =============================================================================
// §12.1–§12.2 Framing, Alignment & Delimiter Properties
// =============================================================================

/// DFDL AlignmentUnits property (§12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AlignmentUnits {
    /// Alignment boundary specified in bytes (8 bits per unit).
    #[default]
    Bytes,
    /// Alignment boundary specified in bits.
    Bits,
}

/// DFDL AlignmentKind property (`dfdlx:alignmentKind` extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AlignmentKind {
    /// Automatic alignment as defined by the DFDL specification.
    #[default]
    Automatic,
    /// Manual alignment disabling automatic alignment skipping.
    Manual,
}

/// DFDL emptyValueDelimiterPolicy property (§12.3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EmptyValueDelimiterPolicy {
    /// Neither initiator nor terminator is present when empty.
    None,
    /// Initiator is present; terminator is not present when empty.
    Initiator,
    /// Terminator is present; initiator is not present when empty.
    Terminator,
    /// Both initiator and terminator are present when empty.
    #[default]
    Both,
}

/// DFDL emptyElementParsePolicy property (§9.4, §13.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EmptyElementParsePolicy {
    /// When empty representation is parsed, element is created with empty value.
    #[default]
    TreatAsEmpty,
    /// When empty representation is parsed, optional element is absent; required element without default is an error.
    TreatAsAbsent,
}

/// An in-scope delimiter paired with its case sensitivity, encoding, and pre-compiled match table.
#[derive(Debug, Clone, Eq, Default)]
pub struct InScopeDelimiter {
    /// Literal delimiter text or expression pattern.
    pub text: String,
    /// Case sensitivity (`dfdl:ignoreCase`).
    pub ignore_case: bool,
    /// Encoding under which delimiter characters are encoded.
    pub encoding: crate::encoding::EncodingKind,
    /// Pre-compiled alternatives and pre-encoded byte sequences for zero-alloc matching.
    pub compiled: Option<super::CompiledDelimiter>,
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
        let compiled = super::CompiledDelimiter::compile(&text, &encoding);
        Self {
            text,
            ignore_case,
            encoding,
            compiled,
        }
    }
}

// =============================================================================
// §12.3 Length Calculation Properties
// =============================================================================

/// DFDL LengthKind property defining length calculation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LengthKind {
    /// Explicit length specified by `dfdl:length` property or constant.
    #[default]
    Explicit,
    /// Implicit length derived from primitive type or element structure.
    Implicit,
    /// Prefixed length read from a preceding prefix element.
    Prefixed,
    /// Expression length evaluated dynamically at runtime.
    Expression,
    /// Delimited length scanned up to initiator/terminator/separator.
    Delimited,
    /// Pattern length specified by matching `dfdl:lengthPattern` regex.
    Pattern,
    /// EndOfParent length scanned up to parent element boundary.
    EndOfParent,
}

/// DFDL LengthUnits property (§12.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LengthUnits {
    /// Length specified in bytes.
    #[default]
    Bytes,
    /// Length specified in bits.
    Bits,
    /// Length specified in characters.
    Characters,
}

// =============================================================================
// §13.1 Properties Common to All Simple Types
// =============================================================================

/// DFDL Representation property (textual vs binary physical representation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Representation {
    /// Text physical representation (ASCII, UTF-8, etc.).
    #[default]
    Text,
    /// Binary physical representation (IEEE float, binary int, BCD).
    Binary,
}

// =============================================================================
// §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
// =============================================================================

/// DFDL TextTrimKind property (§13.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextTrimKind {
    /// No text trimming performed.
    #[default]
    None,
    /// Trim leading pad characters.
    Head,
    /// Trim trailing pad characters.
    Tail,
    /// Trim both leading and trailing pad characters.
    Both,
    /// Trim pad characters according to the type's text justification property.
    PadChar,
}

/// DFDL textPadKind property (§13.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextPadKind {
    /// No padding is performed.
    #[default]
    None,
    /// Pad character is used to pad the representation.
    PadChar,
}

/// DFDL text justification property (§13.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextJustification {
    /// Default or no justification specified.
    #[default]
    None,
    /// Left justified (pad on right, truncate from right).
    Left,
    /// Right justified (pad on left, truncate from left).
    Right,
    /// Center justified (pad evenly, truncate evenly).
    Center,
}


/// DFDL textNumberCheckPolicy property (§13.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextNumberCheckPolicy {
    /// Lax number parsing tolerates loose formatting, hex prefixes, loose commas.
    #[default]
    Lax,
    /// Strict number parsing requires exact ICU DecimalFormat pattern matching.
    Strict,
}

/// DFDL textNumberRep property defining text representation kind (§13.7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextNumberRep {
    /// Standard numbers formatted with textNumberPattern (§13.7.1).
    #[default]
    Standard,
    /// Zoned decimal numbers with overpunched signs (§13.7.2).
    Zoned,
}

/// DFDL textNumberRoundingMode property (§13.7.1.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextNumberRoundingMode {
    /// Round towards positive infinity.
    RoundCeiling,
    /// Round towards negative infinity.
    RoundFloor,
    /// Round towards zero (truncation).
    RoundDown,
    /// Round away from zero.
    RoundUp,
    /// Round to nearest neighbour, or even if equidistant (default).
    #[default]
    RoundHalfEven,
    /// Round to nearest neighbour, or down if equidistant.
    RoundHalfDown,
    /// Round to nearest neighbour, or up if equidistant.
    RoundHalfUp,
    /// Error if rounding is required.
    RoundUnnecessary,
}

/// DFDL textZonedSignStyle property defining overpunch code style (§13.7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextZonedSignStyle {
    /// Standard ASCII overpunch characters ('p'..='y').
    #[default]
    AsciiStandard,
    /// Translated EBCDIC overpunch characters ('}'/'{' and 'J'..'R'/'A'..'I').
    AsciiTranslatedEbcdic,
    /// CA Realia modified overpunch characters (' ', '!'..=')').
    AsciiCaRealiaModified,
    /// Tandem modified overpunch characters (0x80..=0x89).
    AsciiTandemModified,
}

// =============================================================================
// §13.7 Properties Specific to Number with Binary Representation
// =============================================================================

/// DFDL binaryNumberRep property (binary, packed, bcd, ibm4690Packed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BinaryNumberRep {
    /// Standard binary integer/float.
    #[default]
    Binary,
    /// IBM Comp-3 Packed decimal.
    Packed,
    /// Binary Coded Decimal.
    Bcd,
    /// IBM 4690 Packed decimal.
    Ibm4690Packed,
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

/// DFDL calendarCheckPolicy property controlling calendar date/time rollover (§13.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CalendarCheckPolicy {
    /// Strict verification of days, months, and hours.
    Strict,
    /// Lax calendar parsing with date/time rollover normalization.
    #[default]
    Lax,
}

/// DFDL calendarFirstDayOfWeek property defining the first day of the week (§13.14.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CalendarFirstDayOfWeek {
    /// Sunday is the first day of the week (default in DFDL).
    #[default]
    Sunday,
    /// Monday is the first day of the week.
    Monday,
    /// Tuesday is the first day of the week.
    Tuesday,
    /// Wednesday is the first day of the week.
    Wednesday,
    /// Thursday is the first day of the week.
    Thursday,
    /// Friday is the first day of the week.
    Friday,
    /// Saturday is the first day of the week.
    Saturday,
}

/// DFDL binaryCalendarRep property defining binary date/time serialization (§13.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BinaryCalendarRep {
    /// 32-bit signed integer count of seconds since binaryCalendarEpoch (§13.11).
    #[default]
    BinarySeconds,
    /// 64-bit signed integer count of milliseconds since binaryCalendarEpoch (§13.11).
    BinaryMilliseconds,
    /// Binary Coded Decimal format.
    Bcd,
    /// Packed decimal format.
    Packed,
    /// IBM 4690 packed decimal format.
    Ibm4690Packed,
}

// =============================================================================
// §13.15–§13.16 Properties for Nillable Elements
// =============================================================================

/// DFDL NilKind property defining nil representation strategy (§13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NilKind {
    /// Nil value represented by literal value or character.
    #[default]
    LiteralValue,
    /// Nil value represented by literal character.
    LiteralCharacter,
    /// Nil value represented by logical scalar value.
    LogicalValue,
}

/// DFDL NilValueDelimiterPolicy property defining delimiters for nil values (§13.15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NilValueDelimiterPolicy {
    /// Both initiator and terminator must be present for nil representation.
    #[default]
    Both,
    /// Initiator must be present; terminator is omitted for nil representation.
    Initiator,
    /// Terminator must be present; initiator is omitted for nil representation.
    Terminator,
    /// Neither initiator nor terminator is present for nil representation.
    None,
}

// =============================================================================
// §14 Sequence Group & §16 Array Occurrence Properties
// =============================================================================

/// Position of sequence member separator (§14.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SeparatorPosition {
    /// Infix separator between elements.
    #[default]
    Infix,
    /// Prefix separator before each element.
    Prefix,
    /// Postfix separator after each element.
    Postfix,
}

/// Separator suppression policy for empty elements (§14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SeparatorSuppressionPolicy {
    /// Never suppress separators.
    #[default]
    Never,
    /// Suppress trailing empty element separators.
    TrailingEmpty,
    /// Suppress trailing empty element separators strictly.
    TrailingEmptyStrict,
    /// Suppress any empty element separators.
    AnyEmpty,
}

/// DFDL SequenceKind property defining member ordering strategy (§14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SequenceKind {
    /// Ordered sequence where members must appear in schema definition order.
    #[default]
    Ordered,
    /// Unordered sequence where members may appear in data in arbitrary order.
    Unordered,
}

/// DFDL OccursCountKind property defining array repetition strategy (§16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OccursCountKind {
    /// Fixed occurrences given by `maxOccurs` / `minOccurs`.
    Fixed,
    /// Implicit occurrences up to maxOccurs or unbounded (§16.1).
    #[default]
    Implicit,
    /// Parsed occurrences up to stream failure, EOF, or delimiter.
    Parsed,
    /// Expression-driven occurrences evaluated dynamically via `dfdl:occursCount`.
    Expression,
    /// Occurrences parse until a stop value is encountered.
    StopValue,
}

// =============================================================================
// §7 Statements, Assertions & Extensions
// =============================================================================

/// Kind of DFDL assertion or discriminator test (§15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TestKind {
    /// Test expression in DFDL XPath syntax `{ ... }` (default).
    #[default]
    Expression,
    /// Test pattern in regular expression syntax.
    Pattern,
}

/// DFDL failureType property for assertions (§7.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailureType {
    /// Assertion failure is a fatal processing error.
    #[default]
    ProcessingError,
    /// Assertion failure is a recoverable error (diagnostic/validation).
    RecoverableError,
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

/// DFDL parse/unparse policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ParseUnparsePolicy {
    /// Element supports both parsing and unparsing.
    #[default]
    Both,
    /// Element supports parsing only.
    ParseOnly,
    /// Element supports unparsing only.
    UnparseOnly,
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
    /// Nested prefix length descriptor for chained prefix lengths (§12.3.4).
    pub nested: Option<Box<PrefixLengthDescriptor>>,
}

impl PrefixLengthDescriptor {
    /// Returns the prefix length in bits.
    #[inline]
    #[must_use]
    pub fn prefix_bits(&self) -> usize {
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
        if self.length_units == LengthUnits::Bits {
            num_len
        } else {
            num_len.saturating_mul(8)
        }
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

    /// Deserializes a descriptor string into a strongly-typed [`PrefixLengthDescriptor`].
    ///
    /// Accepts both legacy colon-delimited string representations (e.g.
    /// `name:rep:len:units:min:max:pad` or `@nested@`) and simple primitive type names.
    #[must_use]
    pub fn from_legacy_desc(desc: &str) -> Self {
        if desc.starts_with('@') && desc.ends_with('@') && desc.len() >= 2 {
            let inner = &desc[1..desc.len().saturating_sub(1)];
            let nparts: Vec<&str> = inner.split(',').collect();
            let name = nparts.first().copied().unwrap_or("").to_string();
            let rep = if nparts.get(1).copied().unwrap_or("binary").eq_ignore_ascii_case("text") {
                Representation::Text
            } else {
                Representation::Binary
            };
            let length = nparts.get(2).and_then(|s| s.parse::<usize>().ok());
            let units = if nparts.get(3).copied().unwrap_or("bytes").eq_ignore_ascii_case("bits") {
                LengthUnits::Bits
            } else {
                LengthUnits::Bytes
            };
            let min_inc = nparts.get(4).and_then(|s| s.parse::<i64>().ok());
            let max_inc = nparts.get(5).and_then(|s| s.parse::<i64>().ok());
            return Self {
                name,
                representation: rep,
                length,
                length_units: units,
                min_inclusive: min_inc,
                max_inclusive: max_inc,
                pad_char: None,
                nested: None,
            };
        }

        let parts: Vec<&str> = desc.split(':').collect();
        if parts.len() >= 4 {
            let name = parts.first().copied().unwrap_or("").to_string();
            let rep = if parts.get(1).copied().unwrap_or("binary").eq_ignore_ascii_case("text") {
                Representation::Text
            } else {
                Representation::Binary
            };
            let len_part = parts.get(2).copied().unwrap_or("");
            let (length, nested) = if len_part.starts_with('@') && len_part.ends_with('@') && len_part.len() >= 2 {
                (None, Some(Box::new(Self::from_legacy_desc(len_part))))
            } else {
                (len_part.parse::<usize>().ok(), None)
            };
            let units = if parts.get(3).copied().unwrap_or("bytes").eq_ignore_ascii_case("bits") {
                LengthUnits::Bits
            } else {
                LengthUnits::Bytes
            };
            let min_inc = parts.get(4).and_then(|s| s.parse::<i64>().ok());
            let max_inc = parts.get(5).and_then(|s| s.parse::<i64>().ok());
            let pad_char = parts.get(6).and_then(|s| s.chars().next());
            Self {
                name,
                representation: rep,
                length,
                length_units: units,
                min_inclusive: min_inc,
                max_inclusive: max_inc,
                pad_char,
                nested,
            }
        } else {
            let clean = parts.last().copied().unwrap_or(desc);
            let byte_len = match clean {
                "byte" | "unsignedByte" => 1,
                "short" | "unsignedShort" => 2,
                "int" | "unsignedInt" => 4,
                "long" | "unsignedLong" | "integer" | "nonNegativeInteger" => 8,
                _ => 2,
            };
            Self {
                name: desc.to_string(),
                representation: Representation::Binary,
                length: Some(byte_len),
                length_units: LengthUnits::Bytes,
                min_inclusive: None,
                max_inclusive: None,
                pad_char: None,
                nested: None,
            }
        }
    }

    /// Serializes this descriptor to the legacy colon-delimited string format.
    #[must_use]
    pub fn to_legacy_desc(&self) -> String {
        let rep_str = if self.is_text() { "text" } else { "binary" };
        let units_str = match self.length_units {
            LengthUnits::Bits => "bits",
            LengthUnits::Bytes => "bytes",
            LengthUnits::Characters => "characters",
        };
        let len_str = if let Some(ref n) = self.nested {
            let n_rep = if n.is_text() { "text" } else { "binary" };
            let n_units = match n.length_units {
                LengthUnits::Bits => "bits",
                LengthUnits::Bytes => "bytes",
                LengthUnits::Characters => "characters",
            };
            let n_len = n.length.map(|l| alloc::format!("{l}")).unwrap_or_else(|| "1".to_string());
            let n_min = n.min_inclusive.map(|v| alloc::format!("{v}")).unwrap_or_default();
            let n_max = n.max_inclusive.map(|v| alloc::format!("{v}")).unwrap_or_default();
            alloc::format!("@{},{},{},{},{},{}@", n.name, n_rep, n_len, n_units, n_min, n_max)
        } else if let Some(l) = self.length {
            alloc::format!("{l}")
        } else {
            String::new()
        };
        let min_str = self.min_inclusive.map(|v| alloc::format!("{v}")).unwrap_or_default();
        let max_str = self.max_inclusive.map(|v| alloc::format!("{v}")).unwrap_or_default();
        let pad_str = self.pad_char.map(|c| alloc::format!("{c}")).unwrap_or_default();
        alloc::format!("{}:{}:{}:{}:{}:{}:{}", self.name, rep_str, len_str, units_str, min_str, max_str, pad_str)
    }
}
