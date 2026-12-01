//! Strongly typed DFDL Property Keys, PropertyKeyName, and PropertyBinding.
//!
//! Provides zero-allocation matching for normative DFDL property keys (DFDL 1.0 §6.3, §7, §8.1)
//! while accommodating custom and dynamic vendor properties (`dfdlx:`, `daf:`).

extern crate alloc;
use alloc::string::String;

/// Strongly typed enumeration of standard DFDL property keys.
///
/// Organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types)
/// to avoid dynamic heap allocations when storing and matching normative DFDL property keys (RUST-SCH-04).
#[allow(missing_docs)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum PropertyKey {
    // §11 Properties Common to Both Content and Framing
    ByteOrder,
    BitOrder,
    Encoding,
    Utf16Width,
    EncodingErrorPolicy,
    OutputNewLine,
    IgnoreCase,
    // §12.1–§12.2 Framing & Delimiters
    Alignment,
    AlignmentUnits,
    LeadingSkip,
    TrailingSkip,
    FillByte,
    Initiator,
    Terminator,
    // §12.3 Length Properties
    LengthKind,
    Length,
    LengthUnits,
    PrefixLengthType,
    PrefixIncludesPrefixLength,
    // §13.1 Properties Common to All Simple Types
    Representation,
    // §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
    TextPadKind,
    TextTrimKind,
    TextOutputMinLength,
    EscapeSchemeRef,
    EscapeKind,
    EscapeCharacter,
    EscapeEscapeCharacter,
    EscapeBlockStart,
    EscapeBlockEnd,
    ExtraEscapedCharacters,
    GenerateEscapeBlock,
    // §13.4 Properties Specific to String
    TextStringJustification,
    TextStringPadCharacter,
    TruncateSpecifiedLengthString,
    // §13.6 Properties Specific to Number with Text Representation
    TextNumberRep,
    TextNumberPattern,
    TextNumberCheckPolicy,
    TextNumberBase,
    TextNumberJustification,
    TextNumberPadCharacter,
    TextStandardDecimalSeparator,
    TextStandardGroupingSeparator,
    TextStandardExponentRep,
    TextStandardInfinityRep,
    TextStandardNaNRep,
    TextStandardZeroRep,
    TextNumberRounding,
    TextNumberRoundingMode,
    TextNumberRoundingIncrement,
    // §13.7 Properties Specific to Number with Binary Representation
    BinaryNumberRep,
    BinaryDecimalVirtualPoint,
    BinaryPackedSignCodes,
    // §13.8 Properties Specific to Float/Double with Binary Representation
    BinaryFloatRep,
    // §13.9 Properties Specific to Boolean with Text Representation
    TextBooleanTrueRep,
    TextBooleanFalseRep,
    TextBooleanJustification,
    TextBooleanPadCharacter,
    // §13.10 Properties Specific to Boolean with Binary Representation
    BinaryBooleanTrueRep,
    BinaryBooleanFalseRep,
    // §13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation)
    CalendarPatternKind,
    CalendarPattern,
    CalendarCheckPolicy,
    CalendarTimeZone,
    CalendarObserveDST,
    CalendarFirstDayOfWeek,
    CalendarDaysInFirstWeek,
    CalendarCenturyStart,
    CalendarLanguage,
    BinaryCalendarRep,
    // §13.15–§13.16 Properties for Nillable Elements
    NilKind,
    NilValue,
    NilValueDelimiterPolicy,
    UseNilForDefault,
    // §14 Sequence Groups
    SequenceKind,
    Separator,
    SeparatorPosition,
    SeparatorSuppressionPolicy,
    InitiatedContent,
    HiddenGroupRef,
    // §15 Choice Groups
    ChoiceLengthKind,
    ChoiceLength,
    ChoiceDispatchKey,
    ChoiceBranchKey,
    // §16 Arrays and Optional Elements
    OccursCountKind,
    OccursCount,
    MinOccurs,
    MaxOccurs,
    // §17 Calculated Value Properties
    InputValueCalc,
    OutputValueCalc,
    // Extensions (dfdlx, daf) & Validation/Facets
    CheckConstraints,
    RepType,
    RepValues,
    RepValueRanges,
    Layer,
    LayerTransform,
    LayerLength,
    LayerLengthUnits,
    LayerBoundaryMark,
    SuppressSchemaDefinitionWarnings,
    Enumeration,
}

/// Strips optional XML namespace prefixes (e.g. `dfdl:`, `dfdlx:`, `daf:`, `daffodil:`, or any arbitrary `prefix:`)
/// from a property key string, while preserving internal synthetic keys such as `repValue:xxx`.
#[inline]
#[must_use]
pub fn strip_property_prefix(s: &str) -> &str {
    if s.starts_with("repValue:") {
        s
    } else if let Some(idx) = s.find(':') {
        s.get(idx.saturating_add(1)..).unwrap_or(s)
    } else {
        s
    }
}

impl PropertyKey {
    /// Parses a string into a normative [`PropertyKey`], stripping optional namespace prefixes.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let clean = strip_property_prefix(s);
        match clean {
            // §11 Content & Framing Common
            "byteOrder" => Some(Self::ByteOrder),
            "bitOrder" => Some(Self::BitOrder),
            "encoding" => Some(Self::Encoding),
            "utf16Width" => Some(Self::Utf16Width),
            "encodingErrorPolicy" => Some(Self::EncodingErrorPolicy),
            "outputNewLine" => Some(Self::OutputNewLine),
            "ignoreCase" => Some(Self::IgnoreCase),
            // §12.1–§12.2 Framing & Delimiters
            "alignment" => Some(Self::Alignment),
            "alignmentUnits" => Some(Self::AlignmentUnits),
            "leadingSkip" => Some(Self::LeadingSkip),
            "trailingSkip" => Some(Self::TrailingSkip),
            "fillByte" => Some(Self::FillByte),
            "initiator" => Some(Self::Initiator),
            "terminator" => Some(Self::Terminator),
            // §12.3 Length Properties
            "lengthKind" => Some(Self::LengthKind),
            "length" => Some(Self::Length),
            "lengthUnits" => Some(Self::LengthUnits),
            "prefixLengthType" => Some(Self::PrefixLengthType),
            "prefixIncludesPrefixLength" => Some(Self::PrefixIncludesPrefixLength),
            // §13.1 Properties Common to All Simple Types
            "representation" => Some(Self::Representation),
            // §13.2 Text Common & §13.2.1 EscapeScheme
            "textPadKind" => Some(Self::TextPadKind),
            "textTrimKind" => Some(Self::TextTrimKind),
            "textOutputMinLength" => Some(Self::TextOutputMinLength),
            "escapeSchemeRef" => Some(Self::EscapeSchemeRef),
            "escapeKind" => Some(Self::EscapeKind),
            "escapeCharacter" => Some(Self::EscapeCharacter),
            "escapeEscapeCharacter" => Some(Self::EscapeEscapeCharacter),
            "escapeBlockStart" => Some(Self::EscapeBlockStart),
            "escapeBlockEnd" => Some(Self::EscapeBlockEnd),
            "extraEscapedCharacters" => Some(Self::ExtraEscapedCharacters),
            "generateEscapeBlock" => Some(Self::GenerateEscapeBlock),
            // §13.4 Properties Specific to String
            "textStringJustification" => Some(Self::TextStringJustification),
            "textStringPadCharacter" => Some(Self::TextStringPadCharacter),
            "truncateSpecifiedLengthString" => Some(Self::TruncateSpecifiedLengthString),
            // §13.6 Properties Specific to Number with Text Representation
            "textNumberRep" => Some(Self::TextNumberRep),
            "textNumberPattern" => Some(Self::TextNumberPattern),
            "textNumberCheckPolicy" => Some(Self::TextNumberCheckPolicy),
            "textNumberBase" => Some(Self::TextNumberBase),
            "textNumberJustification" => Some(Self::TextNumberJustification),
            "textNumberPadCharacter" => Some(Self::TextNumberPadCharacter),
            "textStandardDecimalSeparator" => Some(Self::TextStandardDecimalSeparator),
            "textStandardGroupingSeparator" => Some(Self::TextStandardGroupingSeparator),
            "textStandardExponentRep" => Some(Self::TextStandardExponentRep),
            "textStandardInfinityRep" => Some(Self::TextStandardInfinityRep),
            "textStandardNaNRep" => Some(Self::TextStandardNaNRep),
            "textStandardZeroRep" => Some(Self::TextStandardZeroRep),
            "textNumberRounding" => Some(Self::TextNumberRounding),
            "textNumberRoundingMode" => Some(Self::TextNumberRoundingMode),
            "textNumberRoundingIncrement" => Some(Self::TextNumberRoundingIncrement),
            // §13.7 Properties Specific to Number with Binary Representation
            "binaryNumberRep" => Some(Self::BinaryNumberRep),
            "binaryDecimalVirtualPoint" => Some(Self::BinaryDecimalVirtualPoint),
            "binaryPackedSignCodes" => Some(Self::BinaryPackedSignCodes),
            // §13.8 Properties Specific to Float/Double with Binary Representation
            "binaryFloatRep" => Some(Self::BinaryFloatRep),
            // §13.9 Properties Specific to Boolean with Text Representation
            "textBooleanTrueRep" => Some(Self::TextBooleanTrueRep),
            "textBooleanFalseRep" => Some(Self::TextBooleanFalseRep),
            "textBooleanJustification" => Some(Self::TextBooleanJustification),
            "textBooleanPadCharacter" => Some(Self::TextBooleanPadCharacter),
            // §13.10 Properties Specific to Boolean with Binary Representation
            "binaryBooleanTrueRep" => Some(Self::BinaryBooleanTrueRep),
            "binaryBooleanFalseRep" => Some(Self::BinaryBooleanFalseRep),
            // §13.11–§13.13 Properties Specific to Calendar
            "calendarPatternKind" => Some(Self::CalendarPatternKind),
            "calendarPattern" => Some(Self::CalendarPattern),
            "calendarCheckPolicy" => Some(Self::CalendarCheckPolicy),
            "calendarTimeZone" => Some(Self::CalendarTimeZone),
            "calendarObserveDST" => Some(Self::CalendarObserveDST),
            "calendarFirstDayOfWeek" => Some(Self::CalendarFirstDayOfWeek),
            "calendarDaysInFirstWeek" => Some(Self::CalendarDaysInFirstWeek),
            "calendarCenturyStart" => Some(Self::CalendarCenturyStart),
            "calendarLanguage" => Some(Self::CalendarLanguage),
            "binaryCalendarRep" => Some(Self::BinaryCalendarRep),
            // §13.15–§13.16 Properties for Nillable Elements
            "nilKind" => Some(Self::NilKind),
            "nilValue" => Some(Self::NilValue),
            "nilValueDelimiterPolicy" => Some(Self::NilValueDelimiterPolicy),
            "useNilForDefault" => Some(Self::UseNilForDefault),
            // §14 Sequence Groups
            "sequenceKind" => Some(Self::SequenceKind),
            "separator" => Some(Self::Separator),
            "separatorPosition" => Some(Self::SeparatorPosition),
            "separatorSuppressionPolicy" => Some(Self::SeparatorSuppressionPolicy),
            "initiatedContent" => Some(Self::InitiatedContent),
            "hiddenGroupRef" => Some(Self::HiddenGroupRef),
            // §15 Choice Groups
            "choiceLengthKind" => Some(Self::ChoiceLengthKind),
            "choiceLength" => Some(Self::ChoiceLength),
            "choiceDispatchKey" => Some(Self::ChoiceDispatchKey),
            "choiceBranchKey" => Some(Self::ChoiceBranchKey),
            // §16 Arrays and Optional Elements
            "occursCountKind" => Some(Self::OccursCountKind),
            "occursCount" => Some(Self::OccursCount),
            "minOccurs" => Some(Self::MinOccurs),
            "maxOccurs" => Some(Self::MaxOccurs),
            // §17 Calculated Value Properties
            "inputValueCalc" => Some(Self::InputValueCalc),
            "outputValueCalc" => Some(Self::OutputValueCalc),
            // Extensions & Facets
            "checkConstraints" => Some(Self::CheckConstraints),
            "repType" => Some(Self::RepType),
            "repValues" => Some(Self::RepValues),
            "repValueRanges" => Some(Self::RepValueRanges),
            "layer" => Some(Self::Layer),
            "layerTransform" => Some(Self::LayerTransform),
            "layerLength" => Some(Self::LayerLength),
            "layerLengthUnits" => Some(Self::LayerLengthUnits),
            "layerBoundaryMark" => Some(Self::LayerBoundaryMark),
            "suppressSchemaDefinitionWarnings" => Some(Self::SuppressSchemaDefinitionWarnings),
            "enumeration" => Some(Self::Enumeration),
            _ => None,
        }
    }

    /// Returns the canonical normative string representation of the property key.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            // §11 Content & Framing Common
            Self::ByteOrder => "byteOrder",
            Self::BitOrder => "bitOrder",
            Self::Encoding => "encoding",
            Self::Utf16Width => "utf16Width",
            Self::EncodingErrorPolicy => "encodingErrorPolicy",
            Self::OutputNewLine => "outputNewLine",
            Self::IgnoreCase => "ignoreCase",
            // §12.1–§12.2 Framing & Delimiters
            Self::Alignment => "alignment",
            Self::AlignmentUnits => "alignmentUnits",
            Self::LeadingSkip => "leadingSkip",
            Self::TrailingSkip => "trailingSkip",
            Self::FillByte => "fillByte",
            Self::Initiator => "initiator",
            Self::Terminator => "terminator",
            // §12.3 Length Properties
            Self::LengthKind => "lengthKind",
            Self::Length => "length",
            Self::LengthUnits => "lengthUnits",
            Self::PrefixLengthType => "prefixLengthType",
            Self::PrefixIncludesPrefixLength => "prefixIncludesPrefixLength",
            // §13.1 Properties Common to All Simple Types
            Self::Representation => "representation",
            // §13.2 Text Common & §13.2.1 EscapeScheme
            Self::TextPadKind => "textPadKind",
            Self::TextTrimKind => "textTrimKind",
            Self::TextOutputMinLength => "textOutputMinLength",
            Self::EscapeSchemeRef => "escapeSchemeRef",
            Self::EscapeKind => "escapeKind",
            Self::EscapeCharacter => "escapeCharacter",
            Self::EscapeEscapeCharacter => "escapeEscapeCharacter",
            Self::EscapeBlockStart => "escapeBlockStart",
            Self::EscapeBlockEnd => "escapeBlockEnd",
            Self::ExtraEscapedCharacters => "extraEscapedCharacters",
            Self::GenerateEscapeBlock => "generateEscapeBlock",
            // §13.4 Properties Specific to String
            Self::TextStringJustification => "textStringJustification",
            Self::TextStringPadCharacter => "textStringPadCharacter",
            Self::TruncateSpecifiedLengthString => "truncateSpecifiedLengthString",
            // §13.6 Properties Specific to Number with Text Representation
            Self::TextNumberRep => "textNumberRep",
            Self::TextNumberPattern => "textNumberPattern",
            Self::TextNumberCheckPolicy => "textNumberCheckPolicy",
            Self::TextNumberBase => "textNumberBase",
            Self::TextNumberJustification => "textNumberJustification",
            Self::TextNumberPadCharacter => "textNumberPadCharacter",
            Self::TextStandardDecimalSeparator => "textStandardDecimalSeparator",
            Self::TextStandardGroupingSeparator => "textStandardGroupingSeparator",
            Self::TextStandardExponentRep => "textStandardExponentRep",
            Self::TextStandardInfinityRep => "textStandardInfinityRep",
            Self::TextStandardNaNRep => "textStandardNaNRep",
            Self::TextStandardZeroRep => "textStandardZeroRep",
            Self::TextNumberRounding => "textNumberRounding",
            Self::TextNumberRoundingMode => "textNumberRoundingMode",
            Self::TextNumberRoundingIncrement => "textNumberRoundingIncrement",
            // §13.7 Properties Specific to Number with Binary Representation
            Self::BinaryNumberRep => "binaryNumberRep",
            Self::BinaryDecimalVirtualPoint => "binaryDecimalVirtualPoint",
            Self::BinaryPackedSignCodes => "binaryPackedSignCodes",
            // §13.8 Properties Specific to Float/Double with Binary Representation
            Self::BinaryFloatRep => "binaryFloatRep",
            // §13.9 Properties Specific to Boolean with Text Representation
            Self::TextBooleanTrueRep => "textBooleanTrueRep",
            Self::TextBooleanFalseRep => "textBooleanFalseRep",
            Self::TextBooleanJustification => "textBooleanJustification",
            Self::TextBooleanPadCharacter => "textBooleanPadCharacter",
            // §13.10 Properties Specific to Boolean with Binary Representation
            Self::BinaryBooleanTrueRep => "binaryBooleanTrueRep",
            Self::BinaryBooleanFalseRep => "binaryBooleanFalseRep",
            // §13.11–§13.13 Properties Specific to Calendar
            Self::CalendarPatternKind => "calendarPatternKind",
            Self::CalendarPattern => "calendarPattern",
            Self::CalendarCheckPolicy => "calendarCheckPolicy",
            Self::CalendarTimeZone => "calendarTimeZone",
            Self::CalendarObserveDST => "calendarObserveDST",
            Self::CalendarFirstDayOfWeek => "calendarFirstDayOfWeek",
            Self::CalendarDaysInFirstWeek => "calendarDaysInFirstWeek",
            Self::CalendarCenturyStart => "calendarCenturyStart",
            Self::CalendarLanguage => "calendarLanguage",
            Self::BinaryCalendarRep => "binaryCalendarRep",
            // §13.15–§13.16 Properties for Nillable Elements
            Self::NilKind => "nilKind",
            Self::NilValue => "nilValue",
            Self::NilValueDelimiterPolicy => "nilValueDelimiterPolicy",
            Self::UseNilForDefault => "useNilForDefault",
            // §14 Sequence Groups
            Self::SequenceKind => "sequenceKind",
            Self::Separator => "separator",
            Self::SeparatorPosition => "separatorPosition",
            Self::SeparatorSuppressionPolicy => "separatorSuppressionPolicy",
            Self::InitiatedContent => "initiatedContent",
            Self::HiddenGroupRef => "hiddenGroupRef",
            // §15 Choice Groups
            Self::ChoiceLengthKind => "choiceLengthKind",
            Self::ChoiceLength => "choiceLength",
            Self::ChoiceDispatchKey => "choiceDispatchKey",
            Self::ChoiceBranchKey => "choiceBranchKey",
            // §16 Arrays and Optional Elements
            Self::OccursCountKind => "occursCountKind",
            Self::OccursCount => "occursCount",
            Self::MinOccurs => "minOccurs",
            Self::MaxOccurs => "maxOccurs",
            // §17 Calculated Value Properties
            Self::InputValueCalc => "inputValueCalc",
            Self::OutputValueCalc => "outputValueCalc",
            // Extensions & Facets
            Self::CheckConstraints => "checkConstraints",
            Self::RepType => "repType",
            Self::RepValues => "repValues",
            Self::RepValueRanges => "repValueRanges",
            Self::Layer => "layer",
            Self::LayerTransform => "layerTransform",
            Self::LayerLength => "layerLength",
            Self::LayerLengthUnits => "layerLengthUnits",
            Self::LayerBoundaryMark => "layerBoundaryMark",
            Self::SuppressSchemaDefinitionWarnings => "suppressSchemaDefinitionWarnings",
            Self::Enumeration => "enumeration",
        }
    }

    /// Returns `true` if this property is inheritable from parent to child components per DFDL §13.
    #[must_use]
    pub const fn is_inheritable(&self) -> bool {
        !matches!(
            self,
            Self::InputValueCalc
                | Self::OutputValueCalc
                | Self::Initiator
                | Self::Terminator
                | Self::Separator
                | Self::SeparatorPosition
                | Self::SeparatorSuppressionPolicy
                | Self::SequenceKind
                | Self::InitiatedContent
                | Self::HiddenGroupRef
                | Self::ChoiceDispatchKey
                | Self::ChoiceBranchKey
                | Self::ChoiceLengthKind
                | Self::ChoiceLength
                | Self::LayerTransform
                | Self::LayerLength
                | Self::LayerLengthUnits
                | Self::LayerBoundaryMark
                | Self::RepType
                | Self::RepValues
                | Self::RepValueRanges
        )
    }
}

/// Representation of a property key: either a normative [`PropertyKey`] or a custom dynamic string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropertyKeyName {
    /// Standard normative DFDL property.
    Known(PropertyKey),
    /// Custom, non-standard, or dynamic property name (e.g. `repValue:xxx`, `__dfdl_element_ref`).
    Custom(String),
}

impl PropertyKeyName {
    /// Creates a property key from a string slice without allocating if it matches a known key.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        let clean = strip_property_prefix(s);
        if let Some(known) = PropertyKey::parse(clean) {
            Self::Known(known)
        } else {
            Self::Custom(alloc::string::ToString::to_string(clean))
        }
    }

    /// Returns the string slice of this property key name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Known(k) => k.as_str(),
            Self::Custom(s) => s.as_str(),
        }
    }
}

impl core::ops::Deref for PropertyKeyName {
    type Target = str;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl AsRef<str> for PropertyKeyName {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<str> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        let clean = strip_property_prefix(other);
        self.as_str() == clean
    }
}

impl PartialEq<&str> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<PropertyKey> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &PropertyKey) -> bool {
        match self {
            Self::Known(k) => k == other,
            Self::Custom(_) => false,
        }
    }
}

impl PartialEq<PropertyKeyName> for PropertyKey {
    #[inline]
    fn eq(&self, other: &PropertyKeyName) -> bool {
        other == self
    }
}

impl core::fmt::Display for PropertyKeyName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Individual key-value property binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyBinding {
    /// Property name representation (normative enum or dynamic custom string).
    pub key: PropertyKeyName,
    /// Raw string value assigned to property.
    pub value: String,
}
