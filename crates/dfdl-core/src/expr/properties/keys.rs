//! Strongly typed DFDL Property Keys, PropertyKeyName, and PropertyBinding.
//!
//! Provides zero-allocation matching for normative DFDL property keys (DFDL 1.0 §6.3, §7, §8.1)
//! while accommodating custom and dynamic vendor properties (`dfdlx:`, `daf:`).
//!
//! Normative reference: [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

extern crate alloc;
use alloc::string::String;

/// Namespace classification for a known [`PropertyKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyNamespace {
    /// Normative OGF DFDL 1.0 (`dfdl:`) property.
    Dfdl,
    /// Vendor extension (`dfdlx:` / `daf:`) property only.
    Extension,
    /// Accepted in both `dfdl:` and `dfdlx:`/`daf:` (`emptyElementParsePolicy`).
    DfdlOrExtension,
    /// Internal XSD facet or structural attribute (`enumeration`, `minOccurs`, `maxOccurs`) —
    /// rejected if written as a `dfdl:` or `dfdlx:` property attribute.
    XsdInternal,
}

/// Declarative single source of truth defining [`PropertyKey`] variants, canonical names,
/// inheritance participation, XML namespace membership, and DFDL expression capability.
macro_rules! define_dfdl_properties {
    ($(($variant:ident, $name:literal, inh: $inh:literal, ns: $ns:ident, expr: $expr:literal)),* $(,)?) => {
        /// Strongly typed enumeration of standard DFDL property keys.
        ///
        /// Organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types)
        /// to avoid dynamic heap allocations when storing and matching normative DFDL property keys (RUST-SCH-04).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        pub enum PropertyKey {
            $(
                #[doc = concat!("DFDL property `", $name, "`.")]
                $variant,
            )*
        }

        impl PropertyKey {
            /// Parses a string into a normative [`PropertyKey`], stripping optional namespace prefixes.
            #[must_use]
            pub fn parse(s: &str) -> Option<Self> {
                match strip_property_prefix(s) {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// Returns the canonical normative string representation of the property key.
            #[must_use]
            pub const fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// Returns `true` if this property participates in schema-default / ref format merging
            /// (`PropertyStore::merge_parent`), excluding local component properties (length, framing skips,
            /// delimiters, occurs, groups, layers, repr, alignment, nillables, number/calendar patterns, etc.).
            #[must_use]
            pub const fn is_inheritable(&self) -> bool {
                match self {
                    $(Self::$variant => $inh,)*
                }
            }

            /// Returns the XML namespace category for this property key.
            #[must_use]
            pub const fn namespace(&self) -> PropertyNamespace {
                match self {
                    $(Self::$variant => PropertyNamespace::$ns,)*
                }
            }

            /// Returns `true` if this property accepts runtime/compile-time DFDL `{ ... }` expressions.
            #[must_use]
            pub const fn allows_expression(&self) -> bool {
                match self {
                    $(Self::$variant => $expr,)*
                }
            }
        }
    };
}

define_dfdl_properties! {
    // §11 Properties Common to Both Content and Framing
    (ByteOrder, "byteOrder", inh: true, ns: Dfdl, expr: true),
    (BitOrder, "bitOrder", inh: true, ns: Dfdl, expr: false),
    (Encoding, "encoding", inh: true, ns: Dfdl, expr: true),
    (Utf16Width, "utf16Width", inh: true, ns: Dfdl, expr: false),
    (EncodingErrorPolicy, "encodingErrorPolicy", inh: true, ns: Dfdl, expr: false),
    (OutputNewLine, "outputNewLine", inh: true, ns: Dfdl, expr: true),
    (IgnoreCase, "ignoreCase", inh: true, ns: Dfdl, expr: false),
    // §12.1–§12.2 Framing & Delimiters
    (Alignment, "alignment", inh: false, ns: Dfdl, expr: false),
    (AlignmentUnits, "alignmentUnits", inh: false, ns: Dfdl, expr: false),
    (AlignmentKind, "alignmentKind", inh: true, ns: Extension, expr: false),
    (LeadingSkip, "leadingSkip", inh: false, ns: Dfdl, expr: false),
    (TrailingSkip, "trailingSkip", inh: false, ns: Dfdl, expr: false),
    (FillByte, "fillByte", inh: false, ns: Dfdl, expr: false),
    (Initiator, "initiator", inh: false, ns: Dfdl, expr: true),
    (Terminator, "terminator", inh: false, ns: Dfdl, expr: true),
    (DocumentFinalTerminatorCanBeMissing, "documentFinalTerminatorCanBeMissing", inh: true, ns: Dfdl, expr: false),
    (EmptyValueDelimiterPolicy, "emptyValueDelimiterPolicy", inh: true, ns: Dfdl, expr: false),
    (EmptyElementParsePolicy, "emptyElementParsePolicy", inh: true, ns: DfdlOrExtension, expr: false),
    // §12.3 Length Properties
    (LengthKind, "lengthKind", inh: false, ns: Dfdl, expr: false),
    (Length, "length", inh: false, ns: Dfdl, expr: true),
    (LengthUnits, "lengthUnits", inh: false, ns: Dfdl, expr: false),
    (LengthPattern, "lengthPattern", inh: false, ns: Dfdl, expr: false),
    (PrefixLengthType, "prefixLengthType", inh: false, ns: Dfdl, expr: false),
    (PrefixIncludesPrefixLength, "prefixIncludesPrefixLength", inh: false, ns: Dfdl, expr: false),
    (Floating, "floating", inh: false, ns: Dfdl, expr: false),
    // §13.1 Properties Common to All Simple Types
    (Representation, "representation", inh: false, ns: Dfdl, expr: false),
    // §13.2 Text Common & §13.2.1 EscapeScheme
    (TextPadKind, "textPadKind", inh: true, ns: Dfdl, expr: false),
    (TextTrimKind, "textTrimKind", inh: true, ns: Dfdl, expr: false),
    (TextOutputMinLength, "textOutputMinLength", inh: true, ns: Dfdl, expr: false),
    (EscapeSchemeRef, "escapeSchemeRef", inh: true, ns: Dfdl, expr: false),
    (EscapeKind, "escapeKind", inh: true, ns: Dfdl, expr: false),
    (EscapeCharacter, "escapeCharacter", inh: true, ns: Dfdl, expr: true),
    (EscapeEscapeCharacter, "escapeEscapeCharacter", inh: true, ns: Dfdl, expr: true),
    (EscapeBlockStart, "escapeBlockStart", inh: true, ns: Dfdl, expr: false),
    (EscapeBlockEnd, "escapeBlockEnd", inh: true, ns: Dfdl, expr: false),
    (ExtraEscapedCharacters, "extraEscapedCharacters", inh: true, ns: Dfdl, expr: false),
    (EscapeCharacterPolicy, "escapeCharacterPolicy", inh: true, ns: Dfdl, expr: false),
    (GenerateEscapeBlock, "generateEscapeBlock", inh: true, ns: Dfdl, expr: false),
    // §13.3 Properties Specific to Bidi Text
    (TextBidi, "textBidi", inh: true, ns: Dfdl, expr: false),
    (TextBidiTextOrdering, "textBidiTextOrdering", inh: true, ns: Dfdl, expr: false),
    (TextBidiOrientation, "textBidiOrientation", inh: true, ns: Dfdl, expr: false),
    (TextBidiSymmetric, "textBidiSymmetric", inh: true, ns: Dfdl, expr: false),
    (TextBidiTextShaped, "textBidiTextShaped", inh: true, ns: Dfdl, expr: false),
    (TextBidiNumeralShapes, "textBidiNumeralShapes", inh: true, ns: Dfdl, expr: false),
    // §13.4 Properties Specific to String
    (TextStringJustification, "textStringJustification", inh: true, ns: Dfdl, expr: false),
    (TextStringPadCharacter, "textStringPadCharacter", inh: true, ns: Dfdl, expr: false),
    (TruncateSpecifiedLengthString, "truncateSpecifiedLengthString", inh: true, ns: Dfdl, expr: false),
    // §13.5 Properties Specific to Number (Text/Binary)
    (DecimalSigned, "decimalSigned", inh: true, ns: Dfdl, expr: false),
    // §13.6 Properties Specific to Number with Text Representation
    (TextNumberRep, "textNumberRep", inh: true, ns: Dfdl, expr: false),
    (TextNumberPattern, "textNumberPattern", inh: false, ns: Dfdl, expr: false),
    (TextNumberCheckPolicy, "textNumberCheckPolicy", inh: true, ns: Dfdl, expr: false),
    (TextStandardBase, "textStandardBase", inh: true, ns: Dfdl, expr: false),
    (TextNumberJustification, "textNumberJustification", inh: true, ns: Dfdl, expr: false),
    (TextNumberPadCharacter, "textNumberPadCharacter", inh: true, ns: Dfdl, expr: false),
    (TextZonedSignStyle, "textZonedSignStyle", inh: true, ns: Dfdl, expr: false),
    (TextStandardDecimalSeparator, "textStandardDecimalSeparator", inh: true, ns: Dfdl, expr: true),
    (TextStandardGroupingSeparator, "textStandardGroupingSeparator", inh: true, ns: Dfdl, expr: true),
    (TextStandardExponentRep, "textStandardExponentRep", inh: true, ns: Dfdl, expr: true),
    (TextStandardInfinityRep, "textStandardInfinityRep", inh: true, ns: Dfdl, expr: false),
    (TextStandardNaNRep, "textStandardNaNRep", inh: true, ns: Dfdl, expr: false),
    (TextStandardZeroRep, "textStandardZeroRep", inh: true, ns: Dfdl, expr: false),
    (TextNumberRounding, "textNumberRounding", inh: true, ns: Dfdl, expr: false),
    (TextNumberRoundingMode, "textNumberRoundingMode", inh: true, ns: Dfdl, expr: false),
    (TextNumberRoundingIncrement, "textNumberRoundingIncrement", inh: true, ns: Dfdl, expr: false),
    // §13.7 Properties Specific to Number with Binary Representation
    (BinaryNumberRep, "binaryNumberRep", inh: true, ns: Dfdl, expr: false),
    (BinaryDecimalVirtualPoint, "binaryDecimalVirtualPoint", inh: true, ns: Dfdl, expr: false),
    (BinaryPackedSignCodes, "binaryPackedSignCodes", inh: true, ns: Dfdl, expr: false),
    (BinaryNumberCheckPolicy, "binaryNumberCheckPolicy", inh: true, ns: Dfdl, expr: false),
    // §13.8 Properties Specific to Float/Double with Binary Representation
    (BinaryFloatRep, "binaryFloatRep", inh: true, ns: Dfdl, expr: true),
    // §13.9 Properties Specific to Boolean with Text Representation
    (TextBooleanTrueRep, "textBooleanTrueRep", inh: true, ns: Dfdl, expr: true),
    (TextBooleanFalseRep, "textBooleanFalseRep", inh: true, ns: Dfdl, expr: true),
    (TextBooleanJustification, "textBooleanJustification", inh: true, ns: Dfdl, expr: false),
    (TextBooleanPadCharacter, "textBooleanPadCharacter", inh: true, ns: Dfdl, expr: false),
    // §13.10 Properties Specific to Boolean with Binary Representation
    (BinaryBooleanTrueRep, "binaryBooleanTrueRep", inh: true, ns: Dfdl, expr: false),
    (BinaryBooleanFalseRep, "binaryBooleanFalseRep", inh: true, ns: Dfdl, expr: false),
    // §13.11–§13.13 Properties Specific to Calendar
    (CalendarPatternKind, "calendarPatternKind", inh: true, ns: Dfdl, expr: false),
    (CalendarPattern, "calendarPattern", inh: false, ns: Dfdl, expr: false),
    (CalendarCheckPolicy, "calendarCheckPolicy", inh: true, ns: Dfdl, expr: false),
    (CalendarTimeZone, "calendarTimeZone", inh: true, ns: Dfdl, expr: false),
    (CalendarObserveDST, "calendarObserveDST", inh: true, ns: Dfdl, expr: false),
    (CalendarFirstDayOfWeek, "calendarFirstDayOfWeek", inh: true, ns: Dfdl, expr: false),
    (CalendarDaysInFirstWeek, "calendarDaysInFirstWeek", inh: true, ns: Dfdl, expr: false),
    (CalendarCenturyStart, "calendarCenturyStart", inh: true, ns: Dfdl, expr: false),
    (CalendarLanguage, "calendarLanguage", inh: true, ns: Dfdl, expr: true),
    (BinaryCalendarRep, "binaryCalendarRep", inh: true, ns: Dfdl, expr: false),
    (BinaryCalendarEpoch, "binaryCalendarEpoch", inh: true, ns: Dfdl, expr: false),
    (TextCalendarJustification, "textCalendarJustification", inh: true, ns: Dfdl, expr: false),
    (TextCalendarPadCharacter, "textCalendarPadCharacter", inh: true, ns: Dfdl, expr: false),
    // §13.15–§13.16 Properties for Nillable Elements
    (NilKind, "nilKind", inh: false, ns: Dfdl, expr: false),
    (NilValue, "nilValue", inh: false, ns: Dfdl, expr: false),
    (NilValueDelimiterPolicy, "nilValueDelimiterPolicy", inh: false, ns: Dfdl, expr: false),
    (UseNilForDefault, "useNilForDefault", inh: false, ns: Dfdl, expr: false),
    // §14 Sequence Groups
    (SequenceKind, "sequenceKind", inh: false, ns: Dfdl, expr: false),
    (Separator, "separator", inh: false, ns: Dfdl, expr: true),
    (SeparatorPosition, "separatorPosition", inh: false, ns: Dfdl, expr: false),
    (SeparatorSuppressionPolicy, "separatorSuppressionPolicy", inh: false, ns: Dfdl, expr: false),
    (InitiatedContent, "initiatedContent", inh: false, ns: Dfdl, expr: false),
    (HiddenGroupRef, "hiddenGroupRef", inh: false, ns: Dfdl, expr: false),
    // §15 Choice Groups
    (ChoiceLengthKind, "choiceLengthKind", inh: false, ns: Dfdl, expr: false),
    (ChoiceLength, "choiceLength", inh: false, ns: Dfdl, expr: false),
    (ChoiceDispatchKey, "choiceDispatchKey", inh: false, ns: Dfdl, expr: true),
    (ChoiceBranchKey, "choiceBranchKey", inh: false, ns: Dfdl, expr: false),
    // §16 Arrays and Optional Elements
    (OccursCountKind, "occursCountKind", inh: false, ns: Dfdl, expr: false),
    (OccursCount, "occursCount", inh: false, ns: Dfdl, expr: true),
    (OccursStopValue, "occursStopValue", inh: false, ns: Dfdl, expr: false),
    (MinOccurs, "minOccurs", inh: false, ns: XsdInternal, expr: false),
    (MaxOccurs, "maxOccurs", inh: false, ns: XsdInternal, expr: false),
    // §17 Calculated Value Properties
    (InputValueCalc, "inputValueCalc", inh: false, ns: Dfdl, expr: true),
    (OutputValueCalc, "outputValueCalc", inh: false, ns: Dfdl, expr: true),
    // Extensions (dfdlx, daf) & Facets
    (AllowExpressionResultCoercion, "allowExpressionResultCoercion", inh: true, ns: Extension, expr: false),
    (CheckConstraints, "checkConstraints", inh: true, ns: Extension, expr: false),
    (ChoiceBranchKeyRanges, "choiceBranchKeyRanges", inh: false, ns: Extension, expr: false),
    (Direction, "direction", inh: true, ns: Extension, expr: false),
    (EscalateWarningsToErrors, "escalateWarningsToErrors", inh: true, ns: Extension, expr: false),
    (InputTypeCalc, "inputTypeCalc", inh: false, ns: Extension, expr: false),
    (InvalidRestrictionPolicy, "invalidRestrictionPolicy", inh: true, ns: Extension, expr: false),
    (Layer, "layer", inh: false, ns: Extension, expr: false),
    (LayerTransform, "layerTransform", inh: false, ns: Extension, expr: false),
    (LayerLength, "layerLength", inh: false, ns: Extension, expr: false),
    (LayerLengthKind, "layerLengthKind", inh: false, ns: Extension, expr: false),
    (LayerLengthUnits, "layerLengthUnits", inh: false, ns: Extension, expr: false),
    (LayerBoundaryMark, "layerBoundaryMark", inh: false, ns: Extension, expr: false),
    (LayerEncoding, "layerEncoding", inh: false, ns: Extension, expr: false),
    (ObjectKind, "objectKind", inh: true, ns: Extension, expr: false),
    (OutputTypeCalc, "outputTypeCalc", inh: false, ns: Extension, expr: false),
    (ParseUnparsePolicy, "parseUnparsePolicy", inh: true, ns: Extension, expr: false),
    (RepType, "repType", inh: false, ns: Extension, expr: false),
    (RepValues, "repValues", inh: false, ns: Extension, expr: false),
    (RepValueRanges, "repValueRanges", inh: false, ns: Extension, expr: false),
    (RuntimeProperties, "runtimeProperties", inh: true, ns: Extension, expr: false),
    (RuntimeProperty, "runtimeProperty", inh: true, ns: Extension, expr: false),
    (SuppressSchemaDefinitionWarnings, "suppressSchemaDefinitionWarnings", inh: true, ns: Extension, expr: false),
    (Trace, "trace", inh: true, ns: Extension, expr: false),
    (Tunable, "tunable", inh: true, ns: Extension, expr: false),
    (UnqualifiedPathStepPolicy, "unqualifiedPathStepPolicy", inh: true, ns: Extension, expr: false),
    (Enumeration, "enumeration", inh: false, ns: XsdInternal, expr: false),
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



/// Representation of a property key: either a normative [`PropertyKey`] or a custom dynamic string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropertyKeyName {
    /// Standard normative DFDL property.
    Known(PropertyKey),
    /// Custom, non-standard, or dynamic property name (e.g. `repValue:xxx`).
    Custom(String),
}

impl PropertyKeyName {
    /// Wraps a normative [`PropertyKey`] as a [`PropertyKeyName`] without allocation.
    #[inline]
    #[must_use]
    pub const fn known(key: PropertyKey) -> Self {
        Self::Known(key)
    }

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

    /// Returns the normative [`PropertyKey`] if this is a standard DFDL property key.
    #[inline]
    #[must_use]
    pub const fn as_known(&self) -> Option<PropertyKey> {
        match self {
            Self::Known(k) => Some(*k),
            Self::Custom(_) => None,
        }
    }

    /// Returns `true` if this key participates in DFDL lexical/format property inheritance (§13),
    /// consolidating known-key inheritance and statement/facet/internal exclusions in one place.
    #[must_use]
    pub fn is_inheritable(&self) -> bool {
        match self {
            Self::Known(pk) => pk.is_inheritable(),
            Self::Custom(name) => !matches!(
                strip_property_prefix(name),
                "assert"
                    | "discriminator"
                    | "setVariable"
                    | "newVariableInstance"
                    | "testKind"
                    | "lengthPattern"
                    | "nillable"
                    | "minLength"
                    | "maxLength"
                    | "xsdLength"
                    | "facetLength"
                    | "pattern"
                    | "minInclusive"
                    | "maxInclusive"
                    | "minExclusive"
                    | "maxExclusive"
                    | "totalDigits"
                    | "fractionDigits"
            ),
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

impl From<PropertyKey> for PropertyKeyName {
    #[inline]
    fn from(key: PropertyKey) -> Self {
        Self::Known(key)
    }
}

impl From<&PropertyKey> for PropertyKeyName {
    #[inline]
    fn from(key: &PropertyKey) -> Self {
        Self::Known(*key)
    }
}

impl From<&str> for PropertyKeyName {
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse(s)
    }
}

impl From<&&str> for PropertyKeyName {
    #[inline]
    fn from(s: &&str) -> Self {
        Self::parse(s)
    }
}

impl From<&String> for PropertyKeyName {
    #[inline]
    fn from(s: &String) -> Self {
        Self::parse(s.as_str())
    }
}

impl From<String> for PropertyKeyName {
    #[inline]
    fn from(s: String) -> Self {
        let clean = strip_property_prefix(&s);
        if let Some(known) = PropertyKey::parse(clean) {
            Self::Known(known)
        } else if clean.len() == s.len() {
            Self::Custom(s)
        } else {
            Self::Custom(alloc::string::ToString::to_string(clean))
        }
    }
}

impl From<&PropertyKeyName> for PropertyKeyName {
    #[inline]
    fn from(key: &PropertyKeyName) -> Self {
        key.clone()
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

/// Compact handle into [`super::store::PropertyStore`]'s interned lexical namespace environment table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NsEnvId(pub u32);

impl NsEnvId {
    /// Sentinel indicating the binding inherits its owning store's `in_scope_namespaces`.
    pub const INHERITED: Self = Self(0);
}

/// Individual key-value property binding with optional lexical provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyBinding {
    /// Property name representation (normative enum or dynamic custom string).
    pub key: PropertyKeyName,
    /// Raw string value assigned to property.
    pub value: String,
    /// Interned lexical namespace environment for expression-bearing properties (§6.1, §18.4).
    pub ns_env: NsEnvId,
    /// Optional 1-based XML source line where this property binding was declared.
    pub source_line: Option<u32>,
}

impl PropertyBinding {
    /// Constructs a property binding inheriting its store's in-scope namespaces with no source line.
    #[inline]
    #[must_use]
    pub const fn new(key: PropertyKeyName, value: String) -> Self {
        Self {
            key,
            value,
            ns_env: NsEnvId::INHERITED,
            source_line: None,
        }
    }
}
