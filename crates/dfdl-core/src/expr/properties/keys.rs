//! Strongly typed DFDL `PropertyKey`, `PropertyKeyName`, `NsEnvId`, and `PropertyBinding`.
//!
//! # Purpose & Architecture Role
//! Provides zero-allocation matching and compact storage for normative DFDL 1.0
//! and Daffodil extension property keys across `no_std` + `alloc` environments.
//! During XSD/DFDL annotation parsing, raw XML attribute names are normalized via
//! `strip_property_prefix` into `PropertyKeyName`: standard keys map to the
//! 1-byte `#[repr(u8)]` `PropertyKey` enum without heap allocation, while dynamic
//! or non-standard keys (such as `repValue:<value>` enumeration mappings) fall
//! back to `PropertyKeyName::Custom(String)`.
//!
//! # Key Invariants
//! - **Single source of truth**: `define_dfdl_properties!` generates `PropertyKey`
//!   variants alongside their canonical camelCase string names, inheritance
//!   flags (`is_inheritable`), XML namespace memberships (`namespace`), and
//!   DFDL `{ ... }` expression eligibility (`allows_expression`).
//! - **Prefix normalization vs. synthetic keys**: `strip_property_prefix`
//!   removes arbitrary XML namespace prefixes (`dfdl:`, `dfdlx:`, `daf:`,
//!   `daffodil:`) so prefixed and unprefixed references match identically,
//!   while preserving synthetic `repValue:` keys intact.
//! - **Lexical namespace interning**: `PropertyBinding` pairs each key/value
//!   with an `NsEnvId` handle (`NsEnvId::INHERITED` = `0`, or 1-based into
//!   `PropertyStore`'s interned namespace table) and an optional 1-based XML
//!   `source_line` for accurate diagnostic reporting and XPath QName lookup.
//! - **Inheritance boundary**: `PropertyKey::is_inheritable` and
//!   `PropertyKeyName::is_inheritable` enforce DFDL scoping rules by separating
//!   inheritable format defaults from component-local framing/length/occurs/
//!   group/calculation properties and XSD structural/constraining facets.
//!
//! # Normative References
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — Namespaces and QNames
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and property syntax
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — `dfdl:format` and short-form/attribute-form annotations
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Property scoping and combination rules
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) through [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Normative property categories
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Expression language namespace bindings
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Constraining facets (`enumeration`, `pattern`, bounds)

extern crate alloc;
use alloc::string::String;

/// XML namespace and schema-attribute classification for a known `PropertyKey`.
///
/// Used by the schema parser and property validator to verify that a DFDL
/// property attribute was written in a permitted XML namespace (for example,
/// rejecting normative `dfdl:` properties miswritten as `dfdlx:`, or rejecting
/// XSD-only attributes such as `minOccurs` if placed inside `dfdl:` annotations).
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — DFDL namespace (`http://www.ogf.org/dfdl/dfdl-1.0/`)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Short-form and attribute-form property placement
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) — XSD element occurrence attributes and facets
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyNamespace {
    /// Normative OGF DFDL 1.0 (`dfdl:`) property.
    ///
    /// Valid when written in the standard DFDL namespace or unprefixed inside
    /// `<dfdl:format>` / `<dfdl:element>` long-form annotations.
    Dfdl,
    /// Vendor extension (`dfdlx:` or `daf:`) property only.
    ///
    /// Covers Apache Daffodil / DFDL-extension features (such as layers,
    /// `typeCalc`, `alignmentKind`, and `parseUnparsePolicy`) that are not part
    /// of the core OGF DFDL 1.0 specification.
    Extension,
    /// Accepted in both `dfdl:` and `dfdlx:` / `daf:` namespaces.
    ///
    /// Specifically supports `emptyElementParsePolicy`, which originated as a
    /// `dfdlx:` extension in Apache Daffodil before standardization in DFDL 1.0.
    DfdlOrExtension,
    /// Internal XSD facet or structural attribute (`enumeration`, `minOccurs`, `maxOccurs`).
    ///
    /// Tracked in `PropertyKey` so schema resolution can store and merge XSD
    /// structural constraints uniformly, while rejecting any schema that writes
    /// them as `dfdl:` or `dfdlx:` property attributes.
    XsdInternal,
}

/// Declarative single source of truth defining `PropertyKey` variants, canonical names,
/// inheritance participation, XML namespace membership, and DFDL expression capability.
///
/// # Grammar
/// Each entry has the form:
/// ```text
/// (VariantName, "canonicalCamelCaseName", inh: <bool>, ns: <PropertyNamespaceVariant>, expr: <bool>)
/// ```
///
/// # Design Rationale
/// Centralizing all metadata in one macro table guarantees that `PropertyKey::parse`,
/// `PropertyKey::as_str`, `PropertyKey::is_inheritable`, `PropertyKey::namespace`,
/// and `PropertyKey::allows_expression` can never drift out of sync when a property
/// is added or audited against the DFDL 1.0 specification.
macro_rules! define_dfdl_properties {
    ($(($variant:ident, $name:literal, inh: $inh:literal, ns: $ns:ident, expr: $expr:literal)),* $(,)?) => {
        /// Strongly typed enumeration of standard DFDL, Daffodil extension, and XSD-internal property keys.
        ///
        /// Organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types)
        /// plus Daffodil extensions (`dfdlx:`, `daf:`) and XSD structural keys.
        /// Using a `#[repr(u8)]` enum enables compact 1-byte storage, `Copy` semantics,
        /// `const` predicates, and zero heap allocations during parsing and resolution.
        ///
        /// # Normative References
        /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) through [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        pub enum PropertyKey {
            $(
                #[doc = concat!("DFDL property `", $name, "`.")]
                $variant,
            )*
        }

        impl PropertyKey {
            /// Parses a string into a normative `PropertyKey`, stripping optional namespace prefixes.
            ///
            /// # Arguments
            /// - `s`: Raw attribute or property key string, optionally prefixed with an XML
            ///   namespace prefix such as `dfdl:`, `dfdlx:`, `daf:`, or `daffodil:`.
            ///
            /// # Returns
            /// `Some(PropertyKey)` if the unprefixed local name matches a known canonical
            /// property key (case-sensitive camelCase), or `None` for unknown/custom keys.
            ///
            /// # Normative References
            /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
            #[must_use]
            pub fn parse(s: &str) -> Option<Self> {
                // Strip any XML prefix (except `repValue:`) before matching canonical names.
                match strip_property_prefix(s) {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// Returns the canonical normative camelCase string representation of this property key.
            ///
            /// # Returns
            /// A `'static` unprefixed property name string (e.g., `"byteOrder"`, `"lengthKind"`).
            #[must_use]
            pub const fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// Returns `true` if this property participates in schema-default / lexical format merging.
            ///
            /// Used by `PropertyStore` lexical inheritance (`PropertyMergePolicy::LexicalInheritance`)
            /// to decide whether a parent scope's binding propagates to child components. Component-local
            /// properties (length, framing skips, delimiters, occurs, groups, layers, `representation`,
            /// alignment, nillables, number/calendar patterns, and calculated values) return `false`.
            ///
            /// # Returns
            /// `true` if the property is inheritable across lexical scopes, `false` if local-only.
            ///
            /// # Normative References
            /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Property scoping and combination
            /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple type property inheritance
            #[must_use]
            pub const fn is_inheritable(&self) -> bool {
                match self {
                    $(Self::$variant => $inh,)*
                }
            }

            /// Returns the XML namespace category (`PropertyNamespace`) permitted for this key.
            ///
            /// # Returns
            /// The `PropertyNamespace` variant governing valid XML attribute prefixes during parsing.
            ///
            /// # Normative References
            /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
            #[must_use]
            pub const fn namespace(&self) -> PropertyNamespace {
                match self {
                    $(Self::$variant => PropertyNamespace::$ns,)*
                }
            }

            /// Returns `true` if this property accepts compile-time or runtime DFDL `{ ... }` expressions.
            ///
            /// Properties returning `false` require static literal values (enumerations, integers,
            /// regex patterns, or DFDL string literals without `{ ... }` expression syntax).
            ///
            /// # Returns
            /// `true` when DFDL `{ ... }` expression syntax is allowed for this property's value.
            ///
            /// # Normative References
            /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — DFDL expression syntax in property values
            /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL expression language
            #[must_use]
            pub const fn allows_expression(&self) -> bool {
                match self {
                    $(Self::$variant => $expr,)*
                }
            }

            /// All defined `PropertyKey` variants in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// Total number of `PropertyKey` variants declared in the macro table.
            pub const COUNT: usize = Self::ALL.len();

            /// Returns the stable zero-based bit index (`0..Self::COUNT`) for this key.
            #[inline]
            #[must_use]
            pub const fn bit_index(self) -> usize {
                self as usize
            }
        }
    };
}

/// Fixed-size 192-bit presence bitset tracking which normative [`PropertyKey`]s are actually
/// defined in the effective schema scope (as opposed to synthesized from fallback defaults).
///
/// Uses three `u64` words to cover all `PropertyKey::COUNT` variants with zero heap allocation,
/// `Copy` semantics, and no unchecked indexing or arithmetic.
///
/// # Normative References
/// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) — No built-in defaults for representation properties
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) — `dfdl:property($propertyName)`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DefinedProperties([u64; 3]);

impl DefinedProperties {
    /// Empty bitset indicating that no normative DFDL properties were defined in scope.
    pub const EMPTY: Self = Self([0, 0, 0]);

    /// Full bitset treating all normative DFDL properties as defined (used by `Default` for
    /// hand-built IR so synthetic test fixtures do not fail missing-property checks).
    pub const ALL: Self = Self([u64::MAX, u64::MAX, u64::MAX]);

    /// Returns `true` if `key` is recorded as explicitly defined in this bitset.
    ///
    /// # Arguments
    /// * `key` — Normative DFDL property key to query.
    #[inline]
    #[must_use]
    pub const fn contains(self, key: PropertyKey) -> bool {
        let idx = key.bit_index();
        // Mask the low 6 bits to obtain the bit position within a 64-bit word.
        let mask = 1u64.wrapping_shl((idx & 63) as u32);
        let [w0, w1, w2] = self.0;
        match idx {
            0..=63 => (w0 & mask) != 0,
            64..=127 => (w1 & mask) != 0,
            128..=191 => (w2 & mask) != 0,
            _ => false,
        }
    }

    /// Marks `key` as explicitly defined in this bitset.
    ///
    /// # Arguments
    /// * `key` — Normative DFDL property key to insert.
    #[inline]
    pub fn insert(&mut self, key: PropertyKey) {
        let idx = key.bit_index();
        // Mask the low 6 bits to obtain the bit position within a 64-bit word.
        let mask = 1u64.wrapping_shl((idx & 63) as u32);
        let [mut w0, mut w1, mut w2] = self.0;
        match idx {
            0..=63 => w0 |= mask,
            64..=127 => w1 |= mask,
            128..=191 => w2 |= mask,
            _ => {}
        }
        self.0 = [w0, w1, w2];
    }

    /// Returns `true` when every bit in the bitset is set (`Self::ALL`).
    #[inline]
    #[must_use]
    pub const fn is_all(self) -> bool {
        matches!(self.0, [u64::MAX, u64::MAX, u64::MAX])
    }
}

impl Default for DefinedProperties {
    /// Defaults to [`Self::ALL`] to match `ResolvedProperties::default()` for hand-built IR.
    #[inline]
    fn default() -> Self {
        Self::ALL
    }
}

define_dfdl_properties! {
    // §11 Properties Common to Both Content and Framing (DFDL 1.0 §11)
    // `byteOrder`, `encoding`, and `outputNewLine` accept DFDL `{ ... }` expressions; all §11 properties inherit.
    (ByteOrder, "byteOrder", inh: true, ns: Dfdl, expr: true),
    (BitOrder, "bitOrder", inh: true, ns: Dfdl, expr: false),
    (Encoding, "encoding", inh: true, ns: Dfdl, expr: true),
    (Utf16Width, "utf16Width", inh: true, ns: Dfdl, expr: false),
    (EncodingErrorPolicy, "encodingErrorPolicy", inh: true, ns: Dfdl, expr: false),
    (OutputNewLine, "outputNewLine", inh: true, ns: Dfdl, expr: true),
    (IgnoreCase, "ignoreCase", inh: true, ns: Dfdl, expr: false),
    // §12.1–§12.2 Framing & Delimiters (DFDL 1.0 §12.1, §12.2)
    // Alignment, skips, fillByte, and delimiters (`initiator`/`terminator`) are component-local (`inh: false`),
    // whereas `alignmentKind` (`dfdlx:`), `documentFinalTerminatorCanBeMissing`, `emptyValueDelimiterPolicy`,
    // and `emptyElementParsePolicy` (`dfdl:` or `dfdlx:`) inherit across format scopes.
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
    // §12.3 Length Properties (DFDL 1.0 §12.3)
    // All length properties are component-local (`inh: false`); only `length` itself permits `{ ... }` expressions.
    (LengthKind, "lengthKind", inh: false, ns: Dfdl, expr: false),
    (Length, "length", inh: false, ns: Dfdl, expr: true),
    (LengthUnits, "lengthUnits", inh: false, ns: Dfdl, expr: false),
    (LengthPattern, "lengthPattern", inh: false, ns: Dfdl, expr: false),
    (PrefixLengthType, "prefixLengthType", inh: false, ns: Dfdl, expr: false),
    (PrefixIncludesPrefixLength, "prefixIncludesPrefixLength", inh: false, ns: Dfdl, expr: false),
    (Floating, "floating", inh: false, ns: Dfdl, expr: false),
    // §13.1 Properties Common to All Simple Types (DFDL 1.0 §13.1)
    // `representation` (`"text"` | `"binary"`) is local to the simple type/element (`inh: false`).
    (Representation, "representation", inh: false, ns: Dfdl, expr: false),
    // §13.2 Text Common & §13.2.1 EscapeScheme (DFDL 1.0 §13.2, §13.2.1)
    // Pad/trim rules and escape scheme properties inherit via format defaults; `escapeCharacter` and
    // `escapeEscapeCharacter` support dynamic `{ ... }` expressions.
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
    // §13.3 Properties Specific to Bidi Text (DFDL 1.0 §13.3)
    // Bidirectional text ordering and numeral shaping properties all inherit across text elements.
    (TextBidi, "textBidi", inh: true, ns: Dfdl, expr: false),
    (TextBidiTextOrdering, "textBidiTextOrdering", inh: true, ns: Dfdl, expr: false),
    (TextBidiOrientation, "textBidiOrientation", inh: true, ns: Dfdl, expr: false),
    (TextBidiSymmetric, "textBidiSymmetric", inh: true, ns: Dfdl, expr: false),
    (TextBidiTextShaped, "textBidiTextShaped", inh: true, ns: Dfdl, expr: false),
    (TextBidiNumeralShapes, "textBidiNumeralShapes", inh: true, ns: Dfdl, expr: false),
    // §13.4 Properties Specific to String (DFDL 1.0 §13.4)
    (TextStringJustification, "textStringJustification", inh: true, ns: Dfdl, expr: false),
    (TextStringPadCharacter, "textStringPadCharacter", inh: true, ns: Dfdl, expr: false),
    (TruncateSpecifiedLengthString, "truncateSpecifiedLengthString", inh: true, ns: Dfdl, expr: false),
    // §13.5 Properties Specific to Number (Text/Binary) (DFDL 1.0 §13.5)
    (DecimalSigned, "decimalSigned", inh: true, ns: Dfdl, expr: false),
    // §13.6 Properties Specific to Number with Text Representation (DFDL 1.0 §13.6)
    // Note: `textNumberPattern` is local (`inh: false`) because patterns are type/format-specific,
    // while separator/exponent strings permit `{ ... }` expressions.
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
    // §13.7 Properties Specific to Number with Binary Representation (DFDL 1.0 §13.7)
    (BinaryNumberRep, "binaryNumberRep", inh: true, ns: Dfdl, expr: false),
    (BinaryDecimalVirtualPoint, "binaryDecimalVirtualPoint", inh: true, ns: Dfdl, expr: false),
    (BinaryPackedSignCodes, "binaryPackedSignCodes", inh: true, ns: Dfdl, expr: false),
    (BinaryNumberCheckPolicy, "binaryNumberCheckPolicy", inh: true, ns: Dfdl, expr: false),
    // §13.8 Properties Specific to Float/Double with Binary Representation (DFDL 1.0 §13.8)
    // `binaryFloatRep` allows `{ ... }` expressions per DFDL 1.0 §13.8.
    (BinaryFloatRep, "binaryFloatRep", inh: true, ns: Dfdl, expr: true),
    // §13.9 Properties Specific to Boolean with Text Representation (DFDL 1.0 §13.9)
    // `textBooleanTrueRep` and `textBooleanFalseRep` accept `{ ... }` expressions.
    (TextBooleanTrueRep, "textBooleanTrueRep", inh: true, ns: Dfdl, expr: true),
    (TextBooleanFalseRep, "textBooleanFalseRep", inh: true, ns: Dfdl, expr: true),
    (TextBooleanJustification, "textBooleanJustification", inh: true, ns: Dfdl, expr: false),
    (TextBooleanPadCharacter, "textBooleanPadCharacter", inh: true, ns: Dfdl, expr: false),
    // §13.10 Properties Specific to Boolean with Binary Representation (DFDL 1.0 §13.10)
    (BinaryBooleanTrueRep, "binaryBooleanTrueRep", inh: true, ns: Dfdl, expr: false),
    (BinaryBooleanFalseRep, "binaryBooleanFalseRep", inh: true, ns: Dfdl, expr: false),
    // §13.11–§13.13 Properties Specific to Calendar (DFDL 1.0 §13.11, §13.12, §13.13)
    // `calendarPattern` is local (`inh: false`) while `calendarLanguage` permits `{ ... }` expressions.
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
    // §13.15–§13.16 Properties for Nillable Elements (DFDL 1.0 §13.15, §13.16)
    // Nillable properties apply locally to the element declaration (`inh: false`).
    (NilKind, "nilKind", inh: false, ns: Dfdl, expr: false),
    (NilValue, "nilValue", inh: false, ns: Dfdl, expr: false),
    (NilValueDelimiterPolicy, "nilValueDelimiterPolicy", inh: false, ns: Dfdl, expr: false),
    (UseNilForDefault, "useNilForDefault", inh: false, ns: Dfdl, expr: false),
    // §14 Sequence Groups (DFDL 1.0 §14)
    // All sequence properties are non-inheritable (`inh: false`); `separator` supports `{ ... }` expressions.
    (SequenceKind, "sequenceKind", inh: false, ns: Dfdl, expr: false),
    (Separator, "separator", inh: false, ns: Dfdl, expr: true),
    (SeparatorPosition, "separatorPosition", inh: false, ns: Dfdl, expr: false),
    (SeparatorSuppressionPolicy, "separatorSuppressionPolicy", inh: false, ns: Dfdl, expr: false),
    (InitiatedContent, "initiatedContent", inh: false, ns: Dfdl, expr: false),
    (HiddenGroupRef, "hiddenGroupRef", inh: false, ns: Dfdl, expr: false),
    // §15 Choice Groups (DFDL 1.0 §15)
    // Choice dispatch and branch keys are local (`inh: false`); `choiceDispatchKey` permits `{ ... }` expressions.
    (ChoiceLengthKind, "choiceLengthKind", inh: false, ns: Dfdl, expr: false),
    (ChoiceLength, "choiceLength", inh: false, ns: Dfdl, expr: false),
    (ChoiceDispatchKey, "choiceDispatchKey", inh: false, ns: Dfdl, expr: true),
    (ChoiceBranchKey, "choiceBranchKey", inh: false, ns: Dfdl, expr: false),
    // §16 Arrays and Optional Elements (DFDL 1.0 §16) & XSD occurrence bounds
    // `occursCount` accepts `{ ... }` expressions; `minOccurs`/`maxOccurs` are `XsdInternal`.
    (OccursCountKind, "occursCountKind", inh: false, ns: Dfdl, expr: false),
    (OccursCount, "occursCount", inh: false, ns: Dfdl, expr: true),
    (OccursStopValue, "occursStopValue", inh: false, ns: Dfdl, expr: false),
    (MinOccurs, "minOccurs", inh: false, ns: XsdInternal, expr: false),
    (MaxOccurs, "maxOccurs", inh: false, ns: XsdInternal, expr: false),
    // §17 Calculated Value Properties (DFDL 1.0 §17)
    // Both calculated value properties are local (`inh: false`) and require `{ ... }` expressions.
    (InputValueCalc, "inputValueCalc", inh: false, ns: Dfdl, expr: true),
    (OutputValueCalc, "outputValueCalc", inh: false, ns: Dfdl, expr: true),
    // Extensions (`dfdlx:`, `daf:`) & XSD Facets
    // Covers Daffodil layer transforms (`Layer*`), type calculators (`InputTypeCalc`, `OutputTypeCalc`,
    // `RepType`, `RepValues`, `RepValueRanges`), choice ranges, runtime policies/diagnostics, and XSD `enumeration`.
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

// Compile-time guard ensuring `DefinedProperties` (3 x u64 = 192 bits) covers every `PropertyKey`.
const _: () = assert!(PropertyKey::COUNT <= 192);

/// Strips optional XML namespace prefixes (such as `dfdl:`, `dfdlx:`, `daf:`, `daffodil:`,
/// or any arbitrary `prefix:`) from a property key string, while preserving synthetic
/// enumeration keys prefixed with `repValue:`.
///
/// # Arguments
/// - `s`: Raw property name or XML attribute QName slice.
///
/// # Returns
/// A borrowed sub-slice of `s` with the leading `prefix:` removed, or `s` unchanged if
/// it contains no `:` or starts with `"repValue:"`.
///
/// # Edge Cases
/// - `"repValue:FOO"` is returned verbatim because the colon separates a synthetic key
///   namespace from the enumeration value rather than an XML namespace prefix.
/// - Multiple colons (e.g., `"ns:sub:key"`) strip only up to the first `:` (`"sub:key"`).
/// - Trailing colon (`"dfdl:"`) returns `""`.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — XML namespace prefixes
#[inline]
#[must_use]
pub fn strip_property_prefix(s: &str) -> &str {
    if s.starts_with("repValue:") {
        // Preserve synthetic `repValue:<enum>` bindings used by `dfdlx:repValues` / typeCalc.
        s
    } else if let Some(idx) = s.find(':') {
        // `:` is single-byte ASCII (`0x3A`), so `idx + 1` is always a valid UTF-8 boundary;
        // `saturating_add` + `unwrap_or(s)` guards against overflow without panicking.
        s.get(idx.saturating_add(1)..).unwrap_or(s)
    } else {
        // Already unprefixed; return verbatim.
        s
    }
}



/// Representation of a property key: either a normative `PropertyKey` or a custom dynamic string.
///
/// Enables zero-allocation storage for all standard DFDL and Daffodil extension properties
/// while accommodating dynamic synthetic keys (such as `repValue:<value>`), XSD facets
/// (`pattern`, `minLength`, etc.), and vendor-specific custom properties.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropertyKeyName {
    /// Standard normative DFDL, Daffodil extension, or tracked XSD-internal property.
    Known(PropertyKey),
    /// Custom, non-standard, XSD facet, or dynamic synthetic property name (e.g., `repValue:xxx`).
    Custom(String),
}

impl PropertyKeyName {
    /// Wraps a normative `PropertyKey` as a `PropertyKeyName` without heap allocation.
    ///
    /// # Arguments
    /// - `key`: Known `PropertyKey` variant.
    ///
    /// # Returns
    /// `PropertyKeyName::Known(key)`.
    #[inline]
    #[must_use]
    pub const fn known(key: PropertyKey) -> Self {
        Self::Known(key)
    }

    /// Creates a `PropertyKeyName` from a string slice without allocating if it matches a known key.
    ///
    /// # Arguments
    /// - `s`: Raw property key string, optionally prefixed (e.g., `"dfdl:byteOrder"` or `"repValue:A"`).
    ///
    /// # Returns
    /// `PropertyKeyName::Known` if the prefix-stripped key matches a `PropertyKey` variant;
    /// otherwise `PropertyKeyName::Custom` owning the normalized string.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        // Normalize once before checking `PropertyKey::parse` so `Custom` never stores redundant `dfdl:` prefixes.
        let clean = strip_property_prefix(s);
        if let Some(known) = PropertyKey::parse(clean) {
            Self::Known(known)
        } else {
            Self::Custom(alloc::string::ToString::to_string(clean))
        }
    }

    /// Returns the normative `PropertyKey` if this is a standard DFDL property key.
    ///
    /// # Returns
    /// `Some(PropertyKey)` for `Known`, or `None` for `Custom`.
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
    ///
    /// # Behavior
    /// - Known keys delegate to `PropertyKey::is_inheritable`.
    /// - Custom keys inherit by default EXCEPT DFDL statement elements (`assert`, `discriminator`,
    ///   `setVariable`, `newVariableInstance`, `testKind`), local length regex (`lengthPattern`),
    ///   and XSD structural/constraining facets (`nillable`, `minLength`, `maxLength`, `xsdLength`,
    ///   `facetLength`, `pattern`, `minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`,
    ///   `totalDigits`, `fractionDigits`).
    ///
    /// # Returns
    /// `true` if `PropertyMergePolicy::LexicalInheritance` should propagate this key from a parent scope.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Property scoping rules
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple type inheritance
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Constraining facets
    #[must_use]
    pub fn is_inheritable(&self) -> bool {
        match self {
            Self::Known(pk) => pk.is_inheritable(),
            Self::Custom(name) => !matches!(
                // Strip any residual prefix before testing against statement/facet exclusions.
                strip_property_prefix(name),
                // DFDL statement / test attributes attached to a single component.
                "assert"
                    | "discriminator"
                    | "setVariable"
                    | "newVariableInstance"
                    | "testKind"
                    | "lengthPattern"
                    // XSD element attribute & constraining facets local to a type/element.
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

    /// Returns the unprefixed canonical string slice of this property key name.
    ///
    /// # Returns
    /// Borrowed `&str` naming the property (e.g., `"encoding"` or `"repValue:FOO"`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Known(k) => k.as_str(),
            Self::Custom(s) => s.as_str(),
        }
    }
}

/// Converts a `PropertyKey` by value into `PropertyKeyName::Known` without allocation.
impl From<PropertyKey> for PropertyKeyName {
    #[inline]
    fn from(key: PropertyKey) -> Self {
        Self::Known(key)
    }
}

/// Converts a borrowed `&PropertyKey` into `PropertyKeyName::Known` without allocation.
impl From<&PropertyKey> for PropertyKeyName {
    #[inline]
    fn from(key: &PropertyKey) -> Self {
        Self::Known(*key)
    }
}

/// Parses a borrowed `&str` into `PropertyKeyName`, stripping any XML namespace prefix.
impl From<&str> for PropertyKeyName {
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse(s)
    }
}

/// Parses a double-referenced `&&str` (common in iterator adapters) into `PropertyKeyName`.
impl From<&&str> for PropertyKeyName {
    #[inline]
    fn from(s: &&str) -> Self {
        Self::parse(s)
    }
}

/// Parses a borrowed `&String` into `PropertyKeyName`, allocating only for custom keys.
impl From<&String> for PropertyKeyName {
    #[inline]
    fn from(s: &String) -> Self {
        Self::parse(s.as_str())
    }
}

/// Converts an owned `String` into `PropertyKeyName`, reusing the buffer when an unprefixed key is `Custom`.
impl From<String> for PropertyKeyName {
    #[inline]
    fn from(s: String) -> Self {
        let clean = strip_property_prefix(&s);
        if let Some(known) = PropertyKey::parse(clean) {
            // Known key: drop the owned `String` and store the 1-byte enum variant.
            Self::Known(known)
        } else if clean.len() == s.len() {
            // No prefix was stripped: move `s` directly into `Custom` with zero reallocation.
            Self::Custom(s)
        } else {
            // Prefix was stripped: allocate only the unprefixed suffix.
            Self::Custom(alloc::string::ToString::to_string(clean))
        }
    }
}

/// Clones a borrowed `&PropertyKeyName` into an owned `PropertyKeyName`.
impl From<&PropertyKeyName> for PropertyKeyName {
    #[inline]
    fn from(key: &PropertyKeyName) -> Self {
        key.clone()
    }
}

/// Enables transparent `&str` method calls (e.g., `starts_with`, `eq_ignore_ascii_case`) on `PropertyKeyName`.
impl core::ops::Deref for PropertyKeyName {
    type Target = str;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

/// Allows passing `&PropertyKeyName` to generic APIs expecting `AsRef<str>`.
impl AsRef<str> for PropertyKeyName {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// Compares a `PropertyKeyName` against a `str` after stripping any optional XML prefix from `other`.
impl PartialEq<str> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        // Normalize the RHS so `key == "dfdl:byteOrder"` and `key == "byteOrder"` both hold.
        let clean = strip_property_prefix(other);
        self.as_str() == clean
    }
}

/// Compares a `PropertyKeyName` against a `&str` by delegating to `PartialEq<str>`.
impl PartialEq<&str> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

/// Compares a `PropertyKeyName` against a `PropertyKey` without string conversion (`Custom` never equals `Known`).
impl PartialEq<PropertyKey> for PropertyKeyName {
    #[inline]
    fn eq(&self, other: &PropertyKey) -> bool {
        match self {
            Self::Known(k) => k == other,
            Self::Custom(_) => false,
        }
    }
}

/// Symmetric comparison of `PropertyKey` against `PropertyKeyName`.
impl PartialEq<PropertyKeyName> for PropertyKey {
    #[inline]
    fn eq(&self, other: &PropertyKeyName) -> bool {
        other == self
    }
}

/// Formats `PropertyKeyName` as its canonical unprefixed property name.
impl core::fmt::Display for PropertyKeyName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Compact handle into `super::store::PropertyStore`'s interned lexical namespace environment table.
///
/// Value `0` (`NsEnvId::INHERITED`) instructs expression and QName resolution to use the
/// owning `PropertyStore`'s `in_scope_namespaces` directly. Non-zero values `id` (`>= 1`)
/// index into `PropertyMeta::ns_envs` at `id - 1` so bindings imported from another schema
/// document (`dfdl:ref`, `xs:include`, or parent inheritance) retain their original XML
/// prefix-to-URI mappings.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — Namespace prefix resolution
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Expressions and in-scope namespaces
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NsEnvId(pub u32);

impl NsEnvId {
    /// Sentinel (`0`) indicating the binding inherits its owning store's `in_scope_namespaces`.
    pub const INHERITED: Self = Self(0);
}

/// Individual key-value property binding with optional lexical namespace and source-line provenance.
///
/// Stored in insertion order inside `PropertyStore::bindings`. Carries both the normalized
/// property key/value pair and provenance metadata required for QName/XPath resolution across
/// imported schema files and accurate line-numbered diagnostics.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyBinding {
    /// Property name representation (normative `PropertyKey` enum or dynamic `Custom` string).
    pub key: PropertyKeyName,
    /// Raw string value assigned to the property (may contain DFDL entities or `{ ... }` expressions).
    pub value: String,
    /// Interned lexical namespace environment for expression-bearing or QName-valued properties (§6.1, §18.4).
    pub ns_env: NsEnvId,
    /// Optional 1-based XML source line where this property binding was declared (`None` for synthetic bindings).
    pub source_line: Option<u32>,
}

impl PropertyBinding {
    /// Constructs a property binding inheriting its store's in-scope namespaces with no source line.
    ///
    /// # Arguments
    /// - `key`: Normalized `PropertyKeyName` for the binding.
    /// - `value`: Raw property value string.
    ///
    /// # Returns
    /// A `PropertyBinding` with `ns_env = NsEnvId::INHERITED` and `source_line = None`.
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
