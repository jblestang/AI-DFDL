//! Pre-compiled DFDL format property wrappers (`DfdlProp`) and `ResolvedProperties`.
//!
//! # Architecture Role
//!
//! During schema compilation, DFDL annotations scoped over `<xs:schema>`, `<xs:element>`,
//! `<xs:sequence>`, `<xs:choice>`, and simple/complex types are merged according to DFDL
//! scoping and short/long-form precedence rules into an immutable `ResolvedProperties` record
//! attached to each compiled IR node (`CompiledElement`, `CompiledSequence`, `CompiledChoice`).
//!
//! # Memory Layout & Hot/Cold Split
//!
//! Frequently accessed framing, encoding, length, delimiter, and common numeric/string fields
//! reside inline on `ResolvedProperties`. Infrequently populated property groups are boxed behind
//! `Option<Box<...>>` (`CalendarProperties`, `TextNumberExtras`, `BooleanProperties`,
//! `ColdExtProperties`, and `TextBidiProperties`) so schema terms that do not use those
//! features pay only a pointer overhead while preserving DFDL 1.0 defaults via accessor methods.
//!
//! # Key Invariants
//!
//! - Dynamic XPath expressions (`{ ... }`) are pre-compiled into `DfdlProp::Expression` values at
//!   schema resolution time; constant properties are stored as `DfdlProp::Constant` so hot-path
//!   parse/unparse loops avoid repeated expression parsing.
//! - Companion static fallback fields (such as `byte_order` and `encoding`) remain synchronized
//!   with constant defaults when a `*_prop` wrapper holds a runtime expression.
//! - Provenance flags `encoding_error_policy_defined` and `fill_byte_defined` default to `true`
//!   so hand-built IR instances in tests are not rejected as missing-property Schema Definition
//!   Errors (`SDE`), whereas schema compilation sets them from the resolved property chain.
//! - Runtime `dfdl:property($propertyName)` lookup (`lookup_dfdl_property`) exposes resolved values
//!   and raw `{ ... }` expression strings uniformly without mutating IR state.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property syntax and scoping)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property resolution rules)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Core DFDL properties)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Properties common to content and framing)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, delimiters, and length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type representations)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property()` function)

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::schema::common::*;
use crate::schema::common::CompiledEscapeScheme;
pub use crate::schema::common::SimpleTypeFacets;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::types::QName;

pub use crate::schema::types::DfdlProp;
#[cfg(feature = "frontend-hir")]
pub use crate::schema::types::DfdlPropExpr;

/// Cold calendar-specific DFDL format properties, boxed inside `ResolvedProperties`.
///
/// Boxed on `ResolvedProperties::calendar` because non-calendar terms (numbers, strings,
/// booleans, and structural groups) never consult calendar formatting or epoch settings.
/// When `None` on `ResolvedProperties`, accessor methods return the DFDL 1.0 default values.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties specific to calendar with text or binary representation)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text calendar properties)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary calendar properties)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Calendar pattern and locale properties)
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarProperties {
    /// Pre-compiled `dfdl:calendarPattern` property (ICU date/time pattern string or dynamic expression).
    pub calendar_pattern_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:calendarPattern` IR parsed at schema resolution time to avoid runtime pattern parsing.
    pub compiled_calendar_pattern: Option<super::CompiledCalendarPattern>,
    /// Pre-compiled `dfdl:calendarLanguage` BCP-47 locale tag or dynamic expression.
    pub calendar_language_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:calendarTimeZone` time zone identifier (e.g. `"UTC"` or `"UTC+02:00"`) or dynamic expression.
    pub calendar_time_zone_prop: Option<DfdlProp<String>>,
    /// DFDL `dfdl:calendarCheckPolicy` controlling strict vs. lenient calendar validation; defaults to `Lax`.
    pub calendar_check_policy: CalendarCheckPolicy,
    /// DFDL `dfdl:calendarFirstDayOfWeek` specifying the first weekday (`Sunday` by default).
    pub calendar_first_day_of_week: CalendarFirstDayOfWeek,
    /// DFDL `dfdl:textCalendarJustification` controlling padding direction for text calendars; defaults to `Left`.
    pub text_calendar_justification: TextJustification,
    /// DFDL `dfdl:textCalendarPadCharacter` single-character string used when padding text calendar fields.
    pub text_calendar_pad_character: Option<String>,
    /// DFDL `dfdl:binaryCalendarRep` encoding (`binarySeconds`, `binaryMilliseconds`, `bcd`, `packed`, `ibm4690Packed`).
    pub binary_calendar_rep: BinaryCalendarRep,
    /// DFDL `dfdl:binaryCalendarEpoch` ISO-8601 reference timestamp used with binary seconds/milliseconds representations.
    pub binary_calendar_epoch: Option<String>,
    /// DFDL `dfdl:calendarDaysInFirstWeek` minimum days (`1..=7`, default `1`) required in the first week of a year.
    pub calendar_days_in_first_week: u8,
    /// DFDL `dfdl:calendarCenturyStart` two-digit pivot year (`0..=99`, default `53`) for two-digit year resolution.
    pub calendar_century_start: u8,
    /// DFDL `dfdl:calendarObserveDST` flag (`yes` = `true`, `no` = `false`, default `true`) for daylight saving rules.
    pub calendar_observe_dst: bool,
    /// Whether `dfdl:calendarPatternKind` was explicitly set to `"explicit"` (`false` indicates `"implicit"`).
    pub calendar_pattern_kind_explicit: bool,
}

/// Initializes `CalendarProperties` with DFDL 1.0 specification defaults.
impl Default for CalendarProperties {
    /// Returns a `CalendarProperties` instance configured with standard DFDL 1.0 defaults
    /// (`daysInFirstWeek = 1`, `centuryStart = 53`, `observeDST = true`, `Left` justification).
    fn default() -> Self {
        Self {
            calendar_pattern_prop: None,
            compiled_calendar_pattern: None,
            calendar_language_prop: None,
            calendar_time_zone_prop: None,
            calendar_check_policy: CalendarCheckPolicy::default(),
            calendar_first_day_of_week: CalendarFirstDayOfWeek::default(),
            text_calendar_justification: TextJustification::Left,
            text_calendar_pad_character: None,
            binary_calendar_rep: BinaryCalendarRep::default(),
            binary_calendar_epoch: None,
            // DFDL §13.11 defaults: at least 1 day in first week, century window starting at xx53, DST observed.
            calendar_days_in_first_week: 1,
            calendar_century_start: 53,
            calendar_observe_dst: true,
            calendar_pattern_kind_explicit: false,
        }
    }
}

/// Cold text-number pattern, separator, rounding, special representations, and zoned sign properties,
/// boxed inside `ResolvedProperties`.
///
/// Boxed behind `ResolvedProperties::text_number_extras` so non-numeric and binary-only terms avoid
/// carrying separator expressions and compiled ICU number pattern metadata.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties specific to number with text representation)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (Standard text number properties)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (Zoned text number properties)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Text number pattern and rounding)
#[derive(Debug, Clone, PartialEq)]
pub struct TextNumberExtras {
    /// Optional `dfdl:textNumberPattern` (ICU DecimalFormat pattern string) governing formatting and parsing.
    pub text_number_pattern: Option<String>,
    /// Pre-compiled `dfdl:textNumberPattern` IR parsed at schema resolution time.
    pub compiled_number_pattern: Option<super::CompiledNumberPattern>,
    /// Pre-compiled `dfdl:textStandardDecimalSeparator` property (defaults to constant `"."`).
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    /// Whether `dfdl:textStandardDecimalSeparator` was explicitly specified in the schema.
    pub text_standard_decimal_separator_explicit: bool,
    /// Pre-compiled `dfdl:textStandardGroupingSeparator` property (defaults to constant `","`).
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
    /// Whether `dfdl:textStandardGroupingSeparator` was explicitly specified in the schema.
    pub text_standard_grouping_separator_explicit: bool,
    /// Pre-compiled `dfdl:textStandardExponentRep` string or expression (e.g. `"E"`).
    pub text_standard_exponent_rep_prop: Option<DfdlProp<String>>,
    /// DFDL `dfdl:textNumberPadCharacter` single-character pad value for text numbers.
    pub text_number_pad_character: Option<String>,
    /// DFDL `dfdl:textStandardNaNRep` representation token for floating-point `NaN`.
    pub text_standard_nan_rep: Option<String>,
    /// DFDL `dfdl:textStandardInfinityRep` representation token for floating-point infinity.
    pub text_standard_infinity_rep: Option<String>,
    /// DFDL `dfdl:textStandardZeroRep` whitespace-separated representation tokens for zero.
    pub text_standard_zero_rep: Option<String>,
    /// DFDL `dfdl:textNumberRoundingMode` strategy (defaults to `RoundHalfEven` per §13.7.1).
    pub text_number_rounding_mode: TextNumberRoundingMode,
    /// Whether `dfdl:textNumberRounding` is `explicit` (`true`) rather than derived from `pattern` (`false`).
    pub text_number_rounding_explicit: bool,
    /// DFDL `dfdl:textNumberRoundingIncrement` decimal step string (used only when rounding is `explicit`).
    pub text_number_rounding_increment: Option<String>,
    /// DFDL `dfdl:textZonedSignStyle` sign-overpunch encoding style (defaults to `AsciiStandard`).
    pub text_zoned_sign_style: TextZonedSignStyle,
}

/// Initializes `TextNumberExtras` with DFDL 1.0 text-number defaults.
impl Default for TextNumberExtras {
    /// Returns a `TextNumberExtras` instance with `"."` decimal separator, `","` grouping separator,
    /// `RoundHalfEven` rounding mode, and pattern-driven rounding.
    fn default() -> Self {
        Self {
            text_number_pattern: None,
            compiled_number_pattern: None,
            // DFDL §13.6.1 defaults: standard period decimal and comma grouping separators.
            text_standard_decimal_separator_prop: DfdlProp::constant(String::from(".")),
            text_standard_decimal_separator_explicit: false,
            text_standard_grouping_separator_prop: DfdlProp::constant(String::from(",")),
            text_standard_grouping_separator_explicit: false,
            text_standard_exponent_rep_prop: None,
            text_number_pad_character: None,
            text_standard_nan_rep: None,
            text_standard_infinity_rep: None,
            text_standard_zero_rep: None,
            text_number_rounding_mode: TextNumberRoundingMode::RoundHalfEven,
            text_number_rounding_explicit: false,
            text_number_rounding_increment: None,
            text_zoned_sign_style: TextZonedSignStyle::default(),
        }
    }
}

/// Cold boolean-only text and binary representation properties, boxed inside `ResolvedProperties`.
///
/// Boxed behind `ResolvedProperties::boolean` so non-boolean schema terms avoid allocating
/// boolean token lists and binary bit-pattern fields.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Properties specific to boolean with text representation)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Properties specific to boolean with binary representation)
#[derive(Debug, Clone, PartialEq)]
pub struct BooleanProperties {
    /// Pre-compiled `dfdl:textBooleanTrueRep` whitespace-separated tokens or dynamic expression.
    pub text_boolean_true_rep_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:textBooleanFalseRep` whitespace-separated tokens or dynamic expression.
    pub text_boolean_false_rep_prop: Option<DfdlProp<String>>,
    /// DFDL `dfdl:textBooleanJustification` controlling padding direction; defaults to `Left`.
    pub text_boolean_justification: TextJustification,
    /// DFDL `dfdl:textBooleanPadCharacter` single-character pad string for text booleans.
    pub text_boolean_pad_character: Option<String>,
    /// DFDL `dfdl:binaryBooleanTrueRep` integer bit pattern representing `true` (`NotSpecified` if omitted).
    pub binary_boolean_true_rep: BinaryBooleanRep,
    /// DFDL `dfdl:binaryBooleanFalseRep` integer bit pattern representing `false` (`NotSpecified` if omitted).
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

/// Initializes `BooleanProperties` with DFDL 1.0 boolean defaults.
impl Default for BooleanProperties {
    /// Returns a `BooleanProperties` instance with `Left` justification and `NotSpecified` binary reps.
    fn default() -> Self {
        Self {
            text_boolean_true_rep_prop: None,
            text_boolean_false_rep_prop: None,
            text_boolean_justification: TextJustification::Left,
            text_boolean_pad_character: None,
            binary_boolean_true_rep: BinaryBooleanRep::NotSpecified,
            binary_boolean_false_rep: BinaryBooleanRep::NotSpecified,
        }
    }
}

/// Cold bidirectional text properties stored in `ColdExtProperties::text_bidi`.
///
/// Captures raw DFDL bidirectional attributes for `dfdl:property(...)` introspection and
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

/// Cold extension and rare framing properties, boxed inside `ResolvedProperties`.
///
/// Consolidates DFDL extension attributes (`dfdlx:*`), uncommon framing/alignment overrides,
/// regex-based lengths, and XML provenance metadata so common elements keep `ext == None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:utf16Width`)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberCheckPolicy`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:useNilForDefault`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` / `dfdlx:layerTransform`)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColdExtProperties {
    /// DFDL `dfdl:binaryPackedSignCodes` four-token nibble sign string (`"C D F C"` style).
    pub binary_packed_sign_codes: Option<String>,
    /// DFDL extension layer transform identifier (`dfdlx:layer` or `dfdlx:layerTransform`).
    pub layer: Option<String>,
    /// Optional hidden group reference QName string (`dfdl:hiddenGroupRef`) on a sequence.
    pub hidden_group_ref: Option<String>,
    /// Optional escape scheme reference QName string (`dfdl:escapeSchemeRef`).
    pub escape_scheme_ref: Option<String>,
    /// Optional §13.3 bidirectional text properties for introspection.
    pub text_bidi: Option<Box<TextBidiProperties>>,
    /// DFDL extension representation type QName (`dfdlx:repType`) for enum/type-value mapping.
    pub rep_type: Option<String>,
    /// Resolved representation `DfdlSimpleType` corresponding to `dfdlx:repType`.
    pub rep_simple_type: Option<DfdlSimpleType>,
    /// Raw unparsed `dfdl:fillByte` attribute text retained for validation against dynamic encodings and `dfdl:property()`.
    pub fill_byte_raw: Option<String>,
    /// Optional `dfdl:lengthPattern` regular expression string when `lengthKind="pattern"`.
    pub length_pattern: Option<String>,
    /// Pre-compiled regular expression for `dfdl:lengthPattern` to eliminate hot-path recompilation.
    pub length_pattern_regex: Option<Arc<crate::pattern::DfdlRegex>>,
    /// Pre-compiled `dfdl:outputNewLine` property (e.g. `"%LF;"`, `"%CR;%LF;"`, or dynamic expression).
    pub output_new_line_prop: Option<DfdlProp<String>>,
    /// Whether this element models an out-of-band binary blob (`dfdlx:objectKind="bytes"`).
    pub is_blob: bool,
    /// Optional 1-based XML source line numbers aligned by index with `ResolvedProperties::set_variables_compiled`.
    pub set_variable_lines: Vec<Option<usize>>,
    /// Optional 1-based XML source line numbers aligned by index with `ResolvedProperties::new_variable_instances_compiled`.
    pub new_variable_instance_lines: Vec<Option<usize>>,
    /// DFDL §13.16 `dfdl:useNilForDefault`: empty or defaulted nillable elements become `xsi:nil="true"`.
    pub use_nil_for_default: bool,
    /// DFDL §16.1 `dfdl:occursStopValue`: whitespace-separated stop values for `occursCountKind="stopValue"`.
    pub occurs_stop_value: Option<String>,
    /// DFDL §11.1 `dfdl:utf16Width`: fixed 16-bit code units vs. variable surrogate pairs.
    pub utf16_width: crate::schema::common::Utf16Width,
    /// DFDL §13.8 `dfdl:binaryFloatRep`: IEEE-754 vs. IBM System/390 hexadecimal float representation.
    pub binary_float_rep: crate::schema::common::BinaryFloatRep,
    /// Optional dynamic expression wrapper for `dfdl:binaryFloatRep` (§13.8).
    pub binary_float_rep_prop: Option<DfdlProp<crate::schema::common::BinaryFloatRep>>,
    /// DFDL §13.7 `dfdl:binaryNumberCheckPolicy`: strict vs. lax packed/BCD sign nibble validation.
    pub binary_number_check_policy: crate::schema::common::BinaryNumberCheckPolicy,
    /// XSD `xs:element/@fixed` canonical value enforced during validation and `dfdl:checkConstraints`.
    pub fixed_value: Option<DfdlValue>,
    /// Whether `dfdl:alignment` was specified as `"implicit"` (§12.1).
    pub alignment_is_implicit: bool,
    /// DFDL §12.1 Table 14 implicit alignment in bits when `alignment_is_implicit` is `true` (`0` = resolve from term).
    pub implicit_alignment_bits: usize,
    /// Unsignaled UTF bit width (`16` or `32`) when `dfdl:encoding` is `"UTF-16"` or `"UTF-32"` and `byteOrder` is dynamic.
    pub unsignaled_utf_bits: u8,
    /// Per-property lexical namespace bindings `(prefix, uri)` when a merged/imported property originates from another scope.
    pub binding_ns_envs: Vec<(crate::expr::PropertyKeyName, Vec<(String, String)>)>,
    /// Per-property 1-based XML source line provenance recorded during schema parsing.
    pub binding_source_lines: Vec<(crate::expr::PropertyKeyName, u32)>,
}

/// Resolved DFDL physical format properties bound to a schema term,
/// organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types).
///
/// Each compiled term (`CompiledElement`, `CompiledSequence`, `CompiledChoice`) owns an instance
/// whose properties have already undergone DFDL scoping resolution (default format, ref chain,
/// simple-type restrictions, and local element annotations). Hot-path properties sit inline,
/// while type-specific or rarely used properties live in boxed cold structs (`text_number_extras`,
/// `boolean`, `calendar`, `ext`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property syntax)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping and resolution)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) – [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Format properties by category)
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProperties {
    // -------------------------------------------------------------------------
    // §11 Properties Common to Both Content and Framing
    // -------------------------------------------------------------------------
    /// Static fallback byte ordering mode (`dfdl:byteOrder`, default `BigEndian`).
    pub byte_order: ByteOrder,
    /// Pre-compiled `dfdl:byteOrder` property (`DfdlProp::Constant(ByteOrder)` or `DfdlProp::Expression`).
    pub byte_order_prop: DfdlProp<ByteOrder>,
    /// Bit ordering mode (`dfdl:bitOrder`, `MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    pub bit_order: BitOrder,
    /// Static fallback character encoding for textual content and delimiters (`dfdl:encoding`).
    pub encoding: crate::encoding::EncodingKind,
    /// Pre-compiled `dfdl:encoding` property (`DfdlProp::Constant(EncodingKind)` or `DfdlProp::Expression`).
    pub encoding_prop: DfdlProp<crate::encoding::EncodingKind>,
    /// Pre-computed character width in bits for sub-byte encodings (e.g. `1..=7` bits), or `None` if byte-aligned.
    pub encoding_char_bits: Option<usize>,
    /// Pre-computed mandatory character alignment in bits (e.g. `8` for UTF-8, `16` for UTF-16, `1` for sub-byte).
    pub encoding_unit_bits: usize,
    /// Whether `dfdl:encodingErrorPolicy` is `"error"` (`true`) vs. `"replace"` (`false`, default).
    pub encoding_error_policy_error: bool,
    /// Whether `dfdl:encodingErrorPolicy` is defined in the property chain (`true` by default for hand-built IR).
    pub encoding_error_policy_defined: bool,
    /// DFDL `dfdl:ignoreCase` flag controlling case-insensitive delimiter and literal matching.
    pub ignore_case: bool,

    // -------------------------------------------------------------------------
    // §12.1–§12.2 Framing & Delimiter Properties
    // -------------------------------------------------------------------------
    /// Alignment boundary value in `alignment_units` required before parsing/unparsing (`dfdl:alignment`, default `1`).
    pub alignment: usize,
    /// Alignment units (`Bytes` or `Bits`) applied to `alignment`, `leading_skip`, and `trailing_skip` (`dfdl:alignmentUnits`).
    pub alignment_units: AlignmentUnits,
    /// Alignment kind (`Automatic` or `Manual`) (`dfdlx:alignmentKind`).
    pub alignment_kind: AlignmentKind,
    /// Count in `alignment_units` to skip before alignment and initiator (`dfdl:leadingSkip`, default `0`).
    pub leading_skip: usize,
    /// Count in `alignment_units` to skip after terminator (`dfdl:trailingSkip`, default `0`).
    pub trailing_skip: usize,
    /// Fill byte value written when inserting alignment or padding bytes (`dfdl:fillByte`, default `0x00`).
    pub fill_byte: u8,
    /// Whether `dfdl:fillByte` was defined in the resolved property chain (default `true` for hand-built IR);
    /// unparsing that requires fill bytes when `false` raises a Schema Definition Error (`SDE`).
    pub fill_byte_defined: bool,
    /// Pre-compiled initiator delimiter list if specified (`dfdl:initiator`).
    pub initiator_prop: Option<DfdlProp<String>>,
    /// Pre-compiled terminator delimiter list if specified (`dfdl:terminator`).
    pub terminator_prop: Option<DfdlProp<String>>,
    /// DFDL `dfdl:documentFinalTerminatorCanBeMissing` flag allowing EOF to satisfy the final terminator.
    pub document_final_terminator_can_be_missing: bool,
    /// DFDL `dfdl:emptyValueDelimiterPolicy` (`initiator`, `terminator`, `both`, or `none`, default `both` per §12.3.4).
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    /// DFDL `dfdl:emptyElementParsePolicy` (`treatAsEmpty` or `treatAsAbsent` per §9.4).
    pub empty_element_parse_policy: EmptyElementParsePolicy,

    // -------------------------------------------------------------------------
    // §12.3 Length Calculation Properties
    // -------------------------------------------------------------------------
    /// Length determination strategy (`dfdl:lengthKind`: `Explicit`, `Delimited`, `Implicit`, `Prefixed`, `Pattern`, `EndOfParent`).
    pub length_kind: LengthKind,
    /// Compile-time constant length in `length_units` when known statically (`dfdl:length`).
    pub length: Option<usize>,
    /// Pre-compiled `dfdl:length` property (`DfdlProp::Constant(usize)` or `DfdlProp::Expression`).
    pub length_prop: Option<DfdlProp<usize>>,
    /// Units (`Bytes`, `Bits`, or `Characters`) used to interpret `length` (`dfdl:lengthUnits`).
    pub length_units: LengthUnits,
    /// Optional prefix length simple-type descriptor when `lengthKind="prefixed"` (`dfdl:prefixLengthType`).
    pub prefix_length_type: Option<Box<PrefixLengthDescriptor>>,
    /// Whether the prefixed length value includes the byte/bit length of the prefix itself (`dfdl:prefixIncludesPrefixLength`).
    pub prefix_includes_prefix_length: bool,

    // -------------------------------------------------------------------------
    // §13.1 Properties Common to All Simple Types
    // -------------------------------------------------------------------------
    /// Physical representation mode (`dfdl:representation`: `Text` or `Binary`).
    pub representation: Representation,

    // -------------------------------------------------------------------------
    // §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textPadKind` controlling padding insertion during unparse (`none` or `padChar`, default `none`).
    pub text_pad_kind: TextPadKind,
    /// Text trimming strategy (`None`, `PadChar`, `Head`, `Tail`, `Both`) applied during parse (`dfdl:textTrimKind`).
    pub text_trim_kind: TextTrimKind,
    /// DFDL `dfdl:textOutputMinLength` minimum character count enforced when padding on unparse (default `0`).
    pub text_output_min_length: usize,
    /// Compiled `dfdl:escapeScheme` definition if bound to this term (§13.2.1).
    pub escape_scheme: Option<Box<CompiledEscapeScheme>>,

    // -------------------------------------------------------------------------
    // §13.4 Properties Specific to String
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textStringJustification` controlling string padding/trimming direction (default `Left`).
    pub text_string_justification: TextJustification,
    /// Single-character text padding string (`dfdl:textStringPadCharacter`, default `" "`).
    pub text_pad_char: String,
    /// DFDL `dfdl:truncateSpecifiedLengthString` flag allowing truncation when unparsing fixed-length strings (default `false`).
    pub truncate_specified_length_string: bool,

    // -------------------------------------------------------------------------
    // §13.5 Properties Specific to Number with Text or Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:decimalSigned` flag indicating whether packed/text decimals carry a sign (default `true`).
    pub decimal_signed: bool,

    // -------------------------------------------------------------------------
    // §13.6 Properties Specific to Number with Text Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textNumberRep` representation (`standard` or `zoned`, default `standard`).
    pub text_number_rep: TextNumberRep,
    /// Text number check policy (`Lax` or `Strict`) governing pattern conformance (`dfdl:textNumberCheckPolicy`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// DFDL `dfdl:textNumberJustification` controlling numeric padding/trimming direction (default `Right`).
    pub text_number_justification: TextJustification,
    /// Radix for textual integer representation (`2`, `8`, `10`, or `16`; default `10`) (`dfdl:textStandardBase`).
    pub text_standard_base: u32,
    /// Boxed cold text-number pattern, separators, rounding, pad character, NaN/Inf/Zero rep, and zoned sign properties (§13.6).
    pub text_number_extras: Option<Box<TextNumberExtras>>,

    // -------------------------------------------------------------------------
    // §13.7 Properties Specific to Number with Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:binaryNumberRep` format (`binary`, `packed`, `bcd`, or `ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// DFDL `dfdl:binaryDecimalVirtualPoint` base-10 exponent shift applied to binary decimal integers (default `0`).
    pub binary_decimal_virtual_point: i32,

    // -------------------------------------------------------------------------
    // §13.9–§13.10 Properties Specific to Boolean Representation
    // -------------------------------------------------------------------------
    /// Boxed cold boolean text/binary representation properties (§13.9–§13.10).
    pub boolean: Option<Box<BooleanProperties>>,

    // -------------------------------------------------------------------------
    // §13.11–§13.13 Properties Specific to Calendar Representation
    // -------------------------------------------------------------------------
    /// Boxed cold calendar format properties (§13.11–§13.13).
    pub calendar: Option<Box<CalendarProperties>>,

    // -------------------------------------------------------------------------
    // §13.15–§13.16 Properties for Nillable Elements
    // -------------------------------------------------------------------------
    /// Nil value representation strategy (`LiteralValue`, `LiteralCharacter`, `LogicalValue`) (`dfdl:nilKind`).
    pub nil_kind: NilKind,
    /// Pre-compiled whitespace-separated `dfdl:nilValue` token list or dynamic expression.
    pub nil_value_prop: Option<DfdlProp<String>>,
    /// Delimiter policy (`Initiator`, `Terminator`, `Both`, `None`) for nil elements (`dfdl:nilValueDelimiterPolicy`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,

    // -------------------------------------------------------------------------
    // §14 Sequence Group Properties
    // -------------------------------------------------------------------------
    /// Sequence ordering strategy (`Ordered` or `Unordered`) (`dfdl:sequenceKind`, §14.3).
    pub sequence_kind: SequenceKind,
    /// Pre-compiled sequence separator delimiter list if specified (`dfdl:separator`).
    pub separator_prop: Option<DfdlProp<String>>,
    /// Separator placement relative to sequence children (`Infix`, `Prefix`, `Postfix`) (`dfdl:separatorPosition`).
    pub separator_position: SeparatorPosition,
    /// Separator suppression policy for empty or trailing elements (`dfdl:separatorSuppressionPolicy`).
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Initiated content policy for sequence/choice branches (`dfdl:initiatedContent`).
    pub initiated_content: bool,
    /// Whether this term resides inside a hidden group and must be omitted from the public infoset (§14.2).
    pub is_hidden: bool,

    // -------------------------------------------------------------------------
    // §15 Choice Group Properties
    // -------------------------------------------------------------------------
    /// Choice length strategy (`Implicit` or `Explicit`) (`dfdl:choiceLengthKind`).
    pub choice_length_kind: LengthKind,
    /// Explicit choice branch container length in bytes when `choiceLengthKind="explicit"` (`dfdl:choiceLength`, §15.1.2).
    pub choice_length: Option<usize>,
    /// Optional raw `dfdl:choiceDispatchKey` expression string for direct-dispatch choices (§15).
    pub choice_dispatch_key: Option<String>,
    /// Pre-compiled `dfdl:choiceDispatchKey` expression AST evaluated against the parser/unparser context.
    pub choice_dispatch_key_ast: Option<Box<crate::expr::ast::ExprAst>>,
    /// Optional space-separated `dfdl:choiceBranchKey` match keys on a choice branch (§15).
    pub choice_branch_key: Option<String>,
    /// Optional integer range list (`dfdlx:choiceBranchKeyRanges`, e.g. `"1 10 20 25"`) on a choice branch.
    pub choice_branch_key_ranges: Option<String>,

    // -------------------------------------------------------------------------
    // §16 Arrays and Optional Elements
    // -------------------------------------------------------------------------
    /// Occurrence count strategy (`Fixed`, `Implicit`, `Parsed`, `Expression`, `StopValue`) (`dfdl:occursCountKind`).
    pub occurs_count_kind: OccursCountKind,
    /// Pre-compiled `dfdl:occursCount` property (`DfdlProp::Constant(usize)` or `DfdlProp::Expression`).
    pub occurs_count_prop: Option<DfdlProp<usize>>,

    // -------------------------------------------------------------------------
    // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
    // -------------------------------------------------------------------------
    /// Pre-compiled `dfdl:inputValueCalc` expression evaluated during parsing instead of reading bitstream content.
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:outputValueCalc` expression evaluated during unparsing to synthesize wire values.
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    /// Compiled `dfdl:assert` statements evaluated at this term's point of uncertainty (§7.3).
    pub asserts: Vec<CompiledAssert>,
    /// Optional raw `dfdl:discriminator` expression or pattern string (§7.4).
    pub discriminator: Option<String>,
    /// Pre-compiled `dfdl:discriminator` expression AST when `discriminator_test_kind` is `Expression`.
    pub discriminator_ast: Option<Box<crate::expr::ast::ExprAst>>,
    /// Pre-compiled `dfdl:discriminator` regular expression when `discriminator_test_kind` is `Pattern`.
    pub discriminator_regex: Option<Box<crate::pattern::DfdlRegex>>,
    /// Discriminator evaluation kind (`Expression` or `Pattern`).
    pub discriminator_test_kind: TestKind,
    /// Optional diagnostic message emitted when the discriminator evaluates to `false`.
    pub discriminator_message: Option<String>,
    /// Pre-compiled `dfdl:setVariable` annotations stored as `(var_qname, Option<ExprAst>, raw_value_or_expr)` (§7.7).
    pub set_variables_compiled: Vec<(QName, Option<crate::expr::ExprAst>, String)>,
    /// Pre-compiled `dfdl:newVariableInstance` annotations stored as `(var_qname, Option<ExprAst>, Option<raw_default>)` (§7.7).
    pub new_variable_instances_compiled: Vec<(QName, Option<crate::expr::ExprAst>, Option<String>)>,

    // -------------------------------------------------------------------------
    // Extensions (`dfdlx:`, `daf:`) & XSD Facets
    // -------------------------------------------------------------------------
    /// DFDL parse/unparse capability policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
    pub parse_unparse_policy: ParseUnparsePolicy,
    /// XSD Simple Type Restriction Facets (`minLength`, `maxLength`, `pattern`, `enumeration`, bounds, digits).
    pub facets: SimpleTypeFacets,
    /// Boxed cold extension and rare framing properties (`dfdlx:layer`, `dfdlx:repType`, `hiddenGroupRef`, provenance).
    pub ext: Option<Box<ColdExtProperties>>,
    /// Active XML namespace `(prefix, uri)` bindings in lexical scope at this term (§6.1, §18.4).
    pub in_scope_namespaces: Vec<(String, String)>,
    /// Whether this string element carries serialized XML infoset fragments (`dfdlx:runtimeProperties="stringAsXml=true"`).
    pub string_as_xml: bool,
}

impl ResolvedProperties {
    /// Returns the raw or constant `dfdl:initiator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant delimiter list or the raw `{ ... }` expression
    /// string when `dfdl:initiator` is set; `None` when no initiator is declared.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn initiator_str(&self) -> Option<&str> {
        self.initiator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:terminator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant delimiter list or the raw `{ ... }` expression
    /// string when `dfdl:terminator` is set; `None` when no terminator is declared.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn terminator_str(&self) -> Option<&str> {
        self.terminator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:separator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant separator list or the raw `{ ... }` expression
    /// string for a sequence group; `None` when the sequence is unseparated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators)
    #[inline]
    #[must_use]
    pub fn separator_str(&self) -> Option<&str> {
        self.separator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:nilValue` token string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the whitespace-separated nil representation list or raw `{ ... }`
    /// expression; `None` when `dfdl:nilValue` is unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
    #[inline]
    #[must_use]
    pub fn nil_value_str(&self) -> Option<&str> {
        self.nil_value_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:outputNewLine` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the constant newline sequence (or raw `{ ... }` expression) stored in
    /// `ColdExtProperties::output_new_line_prop`; `None` if `ext` is `None` or unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:outputNewLine`)
    #[inline]
    #[must_use]
    pub fn output_new_line_str(&self) -> Option<&str> {
        self.output_new_line_prop().map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:outputNewLine` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `ext` carries a compiled `outputNewLine` property; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn output_new_line_prop(&self) -> Option<&DfdlProp<String>> {
        self.ext.as_deref().and_then(|e| e.output_new_line_prop.as_ref())
    }

    /// Returns the configured `dfdl:binaryPackedSignCodes` string if present.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the four whitespace-separated hex nibble sign codes (positive, negative,
    /// unsigned, zero); `None` when default packed sign codes apply.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Packed decimal sign codes)
    #[inline]
    #[must_use]
    pub fn binary_packed_sign_codes(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.binary_packed_sign_codes.as_deref())
    }

    /// Returns the `dfdlx:layer` / `dfdlx:layerTransform` identifier if bound to this term.
    ///
    /// # Returns
    ///
    /// `Some(&str)` naming the layer transform (e.g. `"base64_MIME"` or `"gzip"`), or `None` if no
    /// layer wraps this sequence or element.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    #[must_use]
    pub fn layer(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.layer.as_deref())
    }

    /// Returns the `dfdl:hiddenGroupRef` QName string if this sequence references a hidden group.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the target global group QName when `dfdl:hiddenGroupRef` is set;
    /// `None` for normal groups and elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
    #[inline]
    #[must_use]
    pub fn hidden_group_ref(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.hidden_group_ref.as_deref())
    }

    /// Returns the `dfdlx:repType` QName string if this simple type uses representation-type mapping.
    ///
    /// # Returns
    ///
    /// `Some(&str)` naming the underlying representation simple type, or `None` when not specified.
    #[inline]
    #[must_use]
    pub fn rep_type(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.rep_type.as_deref())
    }

    /// Returns the resolved `DfdlSimpleType` for `dfdlx:repType`, if compiled.
    ///
    /// # Returns
    ///
    /// `Some(DfdlSimpleType)` representing the physical primitive type parsed before logical
    /// enumeration/type-value translation, or `None` when `dfdlx:repType` is unused.
    #[inline]
    #[must_use]
    pub fn rep_simple_type(&self) -> Option<DfdlSimpleType> {
        self.ext.as_deref().and_then(|e| e.rep_simple_type)
    }

    /// Returns the raw unparsed `dfdl:fillByte` attribute string if preserved in `ColdExtProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the exact schema string (for example `"%#r00;"` or `" "`) used for
    /// encoding compatibility checks and `dfdl:property('fillByte')`; `None` if not recorded.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`dfdl:fillByte`)
    #[inline]
    #[must_use]
    pub fn fill_byte_raw(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.fill_byte_raw.as_deref())
    }

    /// Returns the `dfdl:lengthPattern` regular expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the pattern string used when `lengthKind="pattern"`; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    #[inline]
    #[must_use]
    pub fn length_pattern(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.length_pattern.as_deref())
    }

    /// Returns the pre-compiled `DfdlRegex` for `dfdl:lengthPattern`, if present.
    ///
    /// # Returns
    ///
    /// `Some(&Arc<DfdlRegex>)` pre-compiled during schema resolution to avoid compiling regexes on
    /// every element occurrence; `None` if `lengthKind` is not `Pattern` or pattern was not compiled.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    #[inline]
    #[must_use]
    pub fn length_pattern_regex(&self) -> Option<&Arc<crate::pattern::DfdlRegex>> {
        self.ext.as_deref().and_then(|e| e.length_pattern_regex.as_ref())
    }

    /// Returns whether `dfdl:useNilForDefault` is enabled (`false` when `ext` is `None`).
    ///
    /// # Returns
    ///
    /// `true` if empty or defaulted nillable elements should produce `xsi:nil="true"` in the infoset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:useNilForDefault`)
    #[inline]
    #[must_use]
    pub fn use_nil_for_default(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.use_nil_for_default)
    }

    /// Returns the `dfdl:occursStopValue` token list if specified.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing whitespace-separated stop values for `occursCountKind="stopValue"`;
    /// `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
    #[inline]
    #[must_use]
    pub fn occurs_stop_value(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.occurs_stop_value.as_deref())
    }

    /// Returns `dfdl:utf16Width`, defaulting to `Utf16Width::Fixed` when `ext` is `None`.
    ///
    /// # Returns
    ///
    /// `Utf16Width::Fixed` (2-byte UCS-2 code units) or `Utf16Width::Variable` (surrogate pairs).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:utf16Width`)
    #[inline]
    #[must_use]
    pub fn utf16_width(&self) -> crate::schema::common::Utf16Width {
        self.ext.as_deref().map_or_else(Default::default, |e| e.utf16_width)
    }

    /// Returns the static fallback `dfdl:binaryFloatRep`, defaulting to `BinaryFloatRep::Ieee`.
    ///
    /// # Returns
    ///
    /// `BinaryFloatRep::Ieee` or `BinaryFloatRep::Ibm` (IBM System/390 hexadecimal float).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    #[inline]
    #[must_use]
    pub fn binary_float_rep(&self) -> crate::schema::common::BinaryFloatRep {
        self.ext.as_deref().map_or_else(Default::default, |e| e.binary_float_rep)
    }

    /// Returns the optional pre-compiled property wrapper for `dfdl:binaryFloatRep`.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<BinaryFloatRep>)` when `dfdl:binaryFloatRep` was compiled as a constant or
    /// dynamic expression in `ColdExtProperties`; `None` when using the static default.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    #[inline]
    #[must_use]
    pub fn binary_float_rep_prop(&self) -> Option<&DfdlProp<crate::schema::common::BinaryFloatRep>> {
        self.ext.as_deref().and_then(|e| e.binary_float_rep_prop.as_ref())
    }

    /// Returns `dfdl:binaryNumberCheckPolicy`, defaulting to `BinaryNumberCheckPolicy::Lax`.
    ///
    /// # Returns
    ///
    /// `Strict` or `Lax`, governing sign-nibble and digit validation for packed/BCD numbers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberCheckPolicy`)
    #[inline]
    #[must_use]
    pub fn binary_number_check_policy(&self) -> crate::schema::common::BinaryNumberCheckPolicy {
        self.ext
            .as_deref()
            .map_or_else(Default::default, |e| e.binary_number_check_policy)
    }

    /// Returns the element's compiled XSD `xs:element/@fixed` constraint value, if declared.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` holding the canonical typed fixed value checked during validation and
    /// `dfdl:checkConstraints`; `None` if no `@fixed` attribute was declared.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`fixed` value constraint)
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&DfdlValue> {
        self.ext.as_deref().and_then(|e| e.fixed_value.as_ref())
    }

    /// Returns whether `dfdl:alignment` was specified as `"implicit"`.
    ///
    /// # Returns
    ///
    /// `true` when `ColdExtProperties::alignment_is_implicit` is set, indicating that
    /// `alignment_in_bits` resolves via DFDL Table 14 implicit rules instead of `alignmentUnits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit alignment)
    #[inline]
    #[must_use]
    pub fn is_alignment_implicit(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.alignment_is_implicit)
    }

    /// Returns the unsignaled UTF bit width (`16` or `32`) when `dfdl:encoding` is unsignaled
    /// `"UTF-16"` or `"UTF-32"` paired with a dynamic `dfdl:byteOrder` expression, or `0` otherwise.
    ///
    /// # Returns
    ///
    /// `16`, `32`, or `0` when the encoding does not require runtime `byteOrder` disambiguation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding and byte order)
    #[inline]
    #[must_use]
    pub fn unsignaled_utf_bits(&self) -> u8 {
        self.ext.as_deref().map_or(0, |e| e.unsignaled_utf_bits)
    }

    /// Returns the lexical XML namespace bindings `(prefix, uri)` active for property `key`.
    ///
    /// When a DFDL property is inherited from an imported schema, `defineFormat`, or simple type in
    /// a different lexical scope, QNames or XPath expressions inside that property must resolve
    /// prefixes against the declaring scope rather than the target element's `in_scope_namespaces`.
    ///
    /// # Arguments
    ///
    /// * `key` - Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` pairs from `ColdExtProperties::binding_ns_envs` if an override
    /// was recorded for `key`; otherwise falls back to `self.in_scope_namespaces`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QName resolution)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Expression namespace context)
    #[inline]
    #[must_use]
    pub fn binding_namespaces(
        &self,
        key: impl Into<crate::expr::PropertyKeyName>,
    ) -> &[(String, String)] {
        // Fast path: without cold extensions or overrides, every property shares the term's scope.
        let Some(ref ext) = self.ext else {
            return &self.in_scope_namespaces;
        };
        if ext.binding_ns_envs.is_empty() {
            return &self.in_scope_namespaces;
        }
        let prop_name = key.into();
        // Match the specific property's originating namespace table when available.
        if let Some((_, ns)) = ext.binding_ns_envs.iter().find(|(k, _)| k == &prop_name) {
            return ns.as_slice();
        }
        &self.in_scope_namespaces
    }

    /// Returns the recorded 1-based XML source line number where property `key` was bound.
    ///
    /// # Arguments
    ///
    /// * `key` - Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// `Some(line)` (1-based XML line number) if provenance was captured during schema parsing;
    /// `None` if `ext` is absent or no line number was recorded for `key`.
    #[inline]
    #[must_use]
    pub fn binding_source_line(&self, key: impl Into<crate::expr::PropertyKeyName>) -> Option<u32> {
        let ext = self.ext.as_deref()?;
        if ext.binding_source_lines.is_empty() {
            return None;
        }
        // Linear scan over small provenance vector avoids hashing overhead in cold diagnostics.
        let prop_name = key.into();
        ext.binding_source_lines
            .iter()
            .find(|(k, _)| k == &prop_name)
            .map(|(_, line)| *line)
    }

    /// Returns the effective required alignment in bits before this term.
    ///
    /// When `dfdl:alignment="implicit"`, uses the term/type's Table 14 implicit alignment bits
    /// directly without consulting `alignmentUnits` (so `leadingSkip`/`trailingSkip` retain their
    /// declared `alignmentUnits`). Otherwise converts `self.alignment` according to
    /// `self.alignment_units` using saturating multiplication to prevent integer overflow.
    ///
    /// # Returns
    ///
    /// Required alignment boundary in bits (`>= 1` for valid DFDL schemas).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Table 14 implicit alignment)
    #[inline]
    #[must_use]
    pub fn alignment_in_bits(&self) -> usize {
        // Implicit alignment overrides explicit alignmentUnits for the alignment step only.
        if let Some(ref ext) = self.ext {
            if ext.alignment_is_implicit && ext.implicit_alignment_bits > 0 {
                return ext.implicit_alignment_bits;
            }
        }
        // Convert byte-denominated alignment into bits, saturating on extreme values.
        match self.alignment_units {
            crate::schema::common::AlignmentUnits::Bytes => self.alignment.saturating_mul(8),
            crate::schema::common::AlignmentUnits::Bits => self.alignment,
        }
    }

    /// Returns whether a `lengthKind="prefixed"` element has a binary prefix (`prefixLengthType`)
    /// that inherits `dfdl:byteOrder` from this component.
    ///
    /// # Returns
    ///
    /// `true` when `length_kind == LengthKind::Prefixed` and either no `prefix_length_type`
    /// descriptor is attached or the descriptor indicates binary byte-order inheritance.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed length kind)
    #[inline]
    #[must_use]
    pub fn prefixed_inherits_byte_order(&self) -> bool {
        self.length_kind == crate::schema::common::LengthKind::Prefixed
            && self
                .prefix_length_type
                .as_deref()
                .is_none_or(crate::schema::common::PrefixLengthDescriptor::inherits_binary_byte_order)
    }

    /// Returns the effective fixed string character/byte length under `dfdl:lengthKind="implicit"`.
    ///
    /// Per DFDL §12.3.3, an `xs:string` with implicit length derives its fixed length from
    /// `xs:maxLength` first, falling back to `xs:length` if `xs:maxLength` is absent.
    ///
    /// # Returns
    ///
    /// `Some(len)` when `length_kind == LengthKind::Implicit` and either `facets.max_length` or
    /// `facets.length` is defined; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Implicit length for strings)
    #[inline]
    #[must_use]
    pub fn implicit_string_length(&self) -> Option<usize> {
        if self.length_kind == crate::schema::common::LengthKind::Implicit {
            // `xs:maxLength` takes precedence over `xs:length` when both facets appear.
            self.facets.max_length.or(self.facets.length)
        } else {
            None
        }
    }

    /// Returns a mutable reference to `ColdExtProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `ColdExtProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn ext_mut(&mut self) -> &mut ColdExtProperties {
        self.ext.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:calendarPattern` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the ICU calendar pattern or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarPattern`)
    #[inline]
    #[must_use]
    pub fn calendar_pattern_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_pattern_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarLanguage` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the BCP-47 locale tag or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarLanguage`)
    #[inline]
    #[must_use]
    pub fn calendar_language_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_language_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarTimeZone` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the time zone identifier or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`)
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_time_zone_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:calendarPattern` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_pattern_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_pattern_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_pattern_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarPattern` IR built at schema resolution time.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledCalendarPattern)` when a constant pattern was pre-compiled, avoiding
    /// repeated pattern tokenization during parse/unparse; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn compiled_calendar_pattern(&self) -> Option<&super::CompiledCalendarPattern> {
        self.calendar
            .as_deref()
            .and_then(|c| c.compiled_calendar_pattern.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarLanguage` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_language_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_language_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_language_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarTimeZone` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_time_zone_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_time_zone_prop.as_ref())
    }

    /// Returns `dfdl:calendarCheckPolicy`, defaulting to `CalendarCheckPolicy::Lax`.
    ///
    /// # Returns
    ///
    /// `Lax` (allows out-of-range lenient normalization) or `Strict` (rejects invalid calendar fields).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarCheckPolicy`)
    #[inline]
    #[must_use]
    pub fn calendar_check_policy(&self) -> CalendarCheckPolicy {
        self.calendar
            .as_deref()
            .map_or_else(CalendarCheckPolicy::default, |c| c.calendar_check_policy)
    }

    /// Returns `dfdl:calendarFirstDayOfWeek`, defaulting to `CalendarFirstDayOfWeek::Sunday`.
    ///
    /// # Returns
    ///
    /// Weekday defining the start of calendar weeks for week-in-year/month pattern symbols.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarFirstDayOfWeek`)
    #[inline]
    #[must_use]
    pub fn calendar_first_day_of_week(&self) -> CalendarFirstDayOfWeek {
        self.calendar
            .as_deref()
            .map_or_else(CalendarFirstDayOfWeek::default, |c| c.calendar_first_day_of_week)
    }

    /// Returns `dfdl:textCalendarJustification`, defaulting to `TextJustification::Left`.
    ///
    /// # Returns
    ///
    /// Text alignment mode used when padding or trimming text calendar representations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:textCalendarJustification`)
    #[inline]
    #[must_use]
    pub fn text_calendar_justification(&self) -> TextJustification {
        self.calendar
            .as_deref()
            .map_or(TextJustification::Left, |c| c.text_calendar_justification)
    }

    /// Returns `dfdl:textCalendarPadCharacter` if configured on `CalendarProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:textCalendarPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_calendar_pad_character(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.text_calendar_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryCalendarRep`, defaulting to `BinaryCalendarRep::default()`.
    ///
    /// # Returns
    ///
    /// Binary calendar encoding (`BinarySeconds`, `BinaryMilliseconds`, `Bcd`, `Packed`, or `Ibm4690Packed`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`dfdl:binaryCalendarRep`)
    #[inline]
    #[must_use]
    pub fn binary_calendar_rep(&self) -> BinaryCalendarRep {
        self.calendar
            .as_deref()
            .map_or_else(BinaryCalendarRep::default, |c| c.binary_calendar_rep)
    }

    /// Returns `dfdl:binaryCalendarEpoch` if defined on `CalendarProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` holding the ISO-8601 epoch reference string for `binarySeconds`/`binaryMilliseconds`;
    /// `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`dfdl:binaryCalendarEpoch`)
    #[inline]
    #[must_use]
    pub fn binary_calendar_epoch(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.binary_calendar_epoch.as_deref())
    }

    /// Returns `dfdl:calendarDaysInFirstWeek` (`1..=7`, defaulting to `1`).
    ///
    /// # Returns
    ///
    /// Minimum number of days required in the first week of a year (`1..=7`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarDaysInFirstWeek`)
    #[inline]
    #[must_use]
    pub fn calendar_days_in_first_week(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(1, |c| c.calendar_days_in_first_week)
    }

    /// Returns `dfdl:calendarCenturyStart` (`0..=99`, defaulting to `53`).
    ///
    /// # Returns
    ///
    /// Two-digit year threshold (`0..=99`) defining the 100-year window for two-digit year parsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarCenturyStart`)
    #[inline]
    #[must_use]
    pub fn calendar_century_start(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(53, |c| c.calendar_century_start)
    }

    /// Returns `dfdl:calendarObserveDST` (defaults to `true` when `calendar` is `None`).
    ///
    /// # Returns
    ///
    /// `true` if daylight saving time offsets should be applied for the configured `calendarTimeZone`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarObserveDST`)
    #[inline]
    #[must_use]
    pub fn calendar_observe_dst(&self) -> bool {
        self.calendar
            .as_deref()
            .is_none_or(|c| c.calendar_observe_dst)
    }

    /// Returns whether `dfdl:calendarPatternKind` is `"explicit"` (defaults to `false`, i.e. `"implicit"`).
    ///
    /// # Returns
    ///
    /// `true` when `dfdl:calendarPattern` is required and used verbatim; `false` when implicit XSD
    /// ISO-8601 calendar patterns apply.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarPatternKind`)
    #[inline]
    #[must_use]
    pub fn calendar_pattern_kind_explicit(&self) -> bool {
        self.calendar
            .as_deref()
            .is_some_and(|c| c.calendar_pattern_kind_explicit)
    }

    /// Returns a mutable reference to `CalendarProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `CalendarProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn calendar_mut(&mut self) -> &mut CalendarProperties {
        self.calendar.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPadCharacter` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string for text numbers; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_number_pad_character(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pad_character.as_deref())
    }

    /// Returns `dfdl:textStandardNaNRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` giving the textual token representing IEEE `NaN`; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardNaNRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_nan_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_nan_rep.as_deref())
    }

    /// Returns `dfdl:textStandardInfinityRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` giving the textual token representing positive/negative infinity; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardInfinityRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_infinity_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_infinity_rep.as_deref())
    }

    /// Returns `dfdl:textStandardZeroRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing whitespace-separated literal zero representations; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardZeroRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_zero_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_zero_rep.as_deref())
    }

    /// Returns `dfdl:textNumberRoundingMode`, defaulting to `TextNumberRoundingMode::RoundHalfEven`.
    ///
    /// # Returns
    ///
    /// Rounding mode applied when `textNumberRounding` is `explicit` during unparsing/formatting.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRoundingMode`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_mode(&self) -> TextNumberRoundingMode {
        self.text_number_extras
            .as_deref()
            .map_or(TextNumberRoundingMode::RoundHalfEven, |t| t.text_number_rounding_mode)
    }

    /// Returns `true` when `dfdl:textNumberRounding` is `"explicit"` (`false` for `"pattern"`).
    ///
    /// # Returns
    ///
    /// `true` if rounding uses `textNumberRoundingMode` and `textNumberRoundingIncrement`; `false`
    /// if rounding follows the precision implied by `textNumberPattern`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRounding`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_number_rounding_explicit)
    }

    /// Returns `dfdl:textNumberRoundingIncrement` if defined in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the decimal increment string (used when rounding is explicit);
    /// `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRoundingIncrement`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_increment(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_rounding_increment.as_deref())
    }

    /// Returns `dfdl:textZonedSignStyle`, defaulting to `TextZonedSignStyle::default()`.
    ///
    /// # Returns
    ///
    /// Sign-overpunch nibble convention (`AsciiStandard`, `AsciiTranslatedEBCDIC`, etc.) for zoned decimals.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:textZonedSignStyle`)
    #[inline]
    #[must_use]
    pub fn text_zoned_sign_style(&self) -> TextZonedSignStyle {
        self.text_number_extras
            .as_deref()
            .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
    }

    /// Returns a mutable reference to `TextNumberExtras`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `TextNumberExtras` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn text_number_extras_mut(&mut self) -> &mut TextNumberExtras {
        self.text_number_extras.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPattern` if defined in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the raw ICU DecimalFormat pattern string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
    #[inline]
    #[must_use]
    pub fn text_number_pattern(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pattern.as_deref())
    }

    /// Returns the pre-compiled `dfdl:textNumberPattern` IR, if compiled at schema resolution time.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledNumberPattern)` containing pre-parsed positive/negative subpatterns, digit
    /// counts, and rounding metadata; `None` if no pattern was specified.
    #[inline]
    #[must_use]
    pub fn compiled_number_pattern(&self) -> Option<&super::CompiledNumberPattern> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.compiled_number_pattern.as_ref())
    }

    /// Returns the `dfdl:textStandardDecimalSeparator` property wrapper if `text_number_extras` is allocated.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `text_number_extras` is `Some`; `None` when the default `"."`
    /// applies without a boxed `TextNumberExtras`.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_decimal_separator_prop)
    }

    /// Returns whether `dfdl:textStandardDecimalSeparator` was explicitly specified in the schema.
    ///
    /// # Returns
    ///
    /// `true` if explicitly declared on the element or an inherited format scope; `false` if defaulted.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_decimal_separator_explicit)
    }

    /// Returns the `dfdl:textStandardGroupingSeparator` property wrapper if `text_number_extras` is allocated.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `text_number_extras` is `Some`; `None` when the default `","`
    /// applies without a boxed `TextNumberExtras`.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_grouping_separator_prop)
    }

    /// Returns whether `dfdl:textStandardGroupingSeparator` was explicitly specified in the schema.
    ///
    /// # Returns
    ///
    /// `true` if explicitly declared on the element or an inherited format scope; `false` if defaulted.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_grouping_separator_explicit)
    }

    /// Returns the `dfdl:textStandardExponentRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the constant exponent marker (e.g. `"E"`) or dynamic
    /// expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_exponent_rep_prop.as_ref())
    }

    /// Returns the raw or constant `dfdl:textStandardExponentRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the exponent marker or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardExponentRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_str(&self) -> Option<&str> {
        self.text_standard_exponent_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:textBooleanTrueRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the true token list or dynamic expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanTrueRep`)
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_true_rep_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:textBooleanFalseRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the false token list or dynamic expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanFalseRep`)
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_false_rep_prop.as_ref())
    }

    /// Returns `dfdl:textBooleanJustification`, defaulting to `TextJustification::Left`.
    ///
    /// # Returns
    ///
    /// Justification applied when padding or trimming text boolean tokens.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanJustification`)
    #[inline]
    #[must_use]
    pub fn text_boolean_justification(&self) -> TextJustification {
        self.boolean
            .as_deref()
            .map_or(TextJustification::Left, |b| b.text_boolean_justification)
    }

    /// Returns `dfdl:textBooleanPadCharacter` if configured on `BooleanProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_boolean_pad_character(&self) -> Option<&str> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryBooleanTrueRep`, defaulting to `BinaryBooleanRep::NotSpecified`.
    ///
    /// # Returns
    ///
    /// Integer bit representation for binary `true`, `Empty`, or `NotSpecified` when omitted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanTrueRep`)
    #[inline]
    #[must_use]
    pub fn binary_boolean_true_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_true_rep)
    }

    /// Returns `dfdl:binaryBooleanFalseRep`, defaulting to `BinaryBooleanRep::NotSpecified`.
    ///
    /// # Returns
    ///
    /// Integer bit representation for binary `false`, `Empty`, or `NotSpecified` when omitted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanFalseRep`)
    #[inline]
    #[must_use]
    pub fn binary_boolean_false_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_false_rep)
    }

    /// Returns a mutable reference to `BooleanProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `BooleanProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn boolean_mut(&mut self) -> &mut BooleanProperties {
        self.boolean.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:textBooleanTrueRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the true token list or raw `{ ... }` expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_str(&self) -> Option<&str> {
        self.text_boolean_true_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:textBooleanFalseRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the false token list or raw `{ ... }` expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_str(&self) -> Option<&str> {
        self.text_boolean_false_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:inputValueCalc` expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` calculation expression for computed elements; `None`
    /// for elements backed by bitstream data.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    #[inline]
    #[must_use]
    pub fn input_value_calc_str(&self) -> Option<&str> {
        self.input_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:outputValueCalc` expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression evaluated when unparsing derived fields
    /// (such as length headers or checksums); `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[inline]
    #[must_use]
    pub fn output_value_calc_str(&self) -> Option<&str> {
        self.output_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw dynamic `dfdl:length` expression string if `length_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:length` is an expression;
    /// `None` if `length_prop` is absent or holds a static constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length`)
    #[inline]
    #[must_use]
    pub fn length_expr_str(&self) -> Option<&str> {
        self.length_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:occursCount` expression string if `occurs_count_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:occursCount` is an expression;
    /// `None` if `occurs_count_prop` is absent or constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount`)
    #[inline]
    #[must_use]
    pub fn occurs_count_expr_str(&self) -> Option<&str> {
        self.occurs_count_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:byteOrder` expression string if `byte_order_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:byteOrder` is evaluated at
    /// runtime; `None` when `byteOrder` is a static constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:byteOrder`)
    #[inline]
    #[must_use]
    pub fn byte_order_expr_str(&self) -> Option<&str> {
        self.byte_order_prop.raw_expr()
    }

    /// Returns the raw or constant `dfdl:textStandardDecimalSeparator` string (default `"."`).
    ///
    /// # Returns
    ///
    /// Configured decimal separator string or raw `{ ... }` expression, or `"."` when
    /// `text_number_extras` is `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardDecimalSeparator`)
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(".", |t| t.text_standard_decimal_separator_prop.as_str())
    }

    /// Returns the raw or constant `dfdl:textStandardGroupingSeparator` string (default `","`).
    ///
    /// # Returns
    ///
    /// Configured grouping separator string or raw `{ ... }` expression, or `","` when
    /// `text_number_extras` is `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardGroupingSeparator`)
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(",", |t| t.text_standard_grouping_separator_prop.as_str())
    }

    /// Returns the active `TextJustification` property matching the runtime `DfdlValue` category.
    ///
    /// DFDL selects distinct justification properties depending on the simple type family:
    /// numeric values use `dfdl:textNumberJustification`, booleans use
    /// `dfdl:textBooleanJustification`, calendars use `dfdl:textCalendarJustification`, and strings
    /// (plus any remaining non-scalar variants) use `dfdl:textStringJustification`.
    ///
    /// # Arguments
    ///
    /// * `val` - Infoset value whose simple-type family selects the justification property.
    ///
    /// # Returns
    ///
    /// The resolved `TextJustification` (`Left`, `Right`, `Center`, or `None`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and justification)
    #[inline]
    #[must_use]
    pub fn text_justification_for_value(&self, val: &crate::infoset::value::DfdlValue) -> TextJustification {
        match val {
            // Numeric variants follow `dfdl:textNumberJustification` (default Right).
            crate::infoset::value::DfdlValue::Int(_)
            | crate::infoset::value::DfdlValue::Long(_)
            | crate::infoset::value::DfdlValue::Short(_)
            | crate::infoset::value::DfdlValue::Byte(_)
            | crate::infoset::value::DfdlValue::UnsignedInt(_)
            | crate::infoset::value::DfdlValue::UnsignedLong(_)
            | crate::infoset::value::DfdlValue::UnsignedShort(_)
            | crate::infoset::value::DfdlValue::UnsignedByte(_)
            | crate::infoset::value::DfdlValue::Float(_)
            | crate::infoset::value::DfdlValue::Double(_)
            | crate::infoset::value::DfdlValue::Decimal(_) => self.text_number_justification,
            // Booleans use `dfdl:textBooleanJustification` from cold BooleanProperties.
            crate::infoset::value::DfdlValue::Boolean(_) => self.text_boolean_justification(),
            // Calendars use `dfdl:textCalendarJustification` from cold CalendarProperties.
            crate::infoset::value::DfdlValue::DateTime(_)
            | crate::infoset::value::DfdlValue::Date(_)
            | crate::infoset::value::DfdlValue::Time(_) => self.text_calendar_justification(),
            // Strings and fallback types use `dfdl:textStringJustification`.
            _ => self.text_string_justification,
        }
    }

    /// Resolves the effective `TextTrimKind` for `simple_type`, mapping `TextTrimKind::PadChar`
    /// to `Tail`, `Head`, `Both`, or `None` based on the type's text justification property.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Simple type determining which `text*Justification` property applies when
    ///   `self.text_trim_kind` is `TextTrimKind::PadChar`.
    ///
    /// # Returns
    ///
    /// Concrete trim direction (`Head`, `Tail`, `Both`, or `None`). Note that `Left` justification
    /// pads on the right, so trimming `PadChar` removes `Tail` padding; `Right` justification
    /// pads on the left, so trimming removes `Head` padding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind` and justification)
    #[inline]
    #[must_use]
    pub fn effective_trim_kind(&self, simple_type: crate::infoset::DfdlSimpleType) -> TextTrimKind {
        match self.text_trim_kind {
            TextTrimKind::PadChar => {
                // Select the justification property matching the element's simple type category.
                let just = if simple_type.is_numeric() {
                    self.text_number_justification
                } else if matches!(
                    simple_type,
                    crate::infoset::DfdlSimpleType::Date
                        | crate::infoset::DfdlSimpleType::Time
                        | crate::infoset::DfdlSimpleType::DateTime
                ) {
                    self.text_calendar_justification()
                } else if simple_type == crate::infoset::DfdlSimpleType::Boolean {
                    self.text_boolean_justification()
                } else {
                    self.text_string_justification
                };
                // Invert justification into the end(s) where pad characters appear.
                match just {
                    TextJustification::Left => TextTrimKind::Tail,
                    TextJustification::Right => TextTrimKind::Head,
                    TextJustification::Center => TextTrimKind::Both,
                    TextJustification::None => TextTrimKind::None,
                }
            }
            // Explicit non-PadChar modes (`None`, `Head`, `Tail`, `Both`) pass through unchanged.
            other => other,
        }
    }

    /// Returns whether this element models a binary blob (`dfdlx:objectKind="bytes"`).
    ///
    /// # Returns
    ///
    /// `true` when `ColdExtProperties::is_blob` is set; `false` otherwise.
    #[must_use]
    pub fn is_blob(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.is_blob)
    }

    /// Formats an element `QName` using its explicit prefix or a matching prefix from `in_scope_namespaces`.
    ///
    /// Used in validation diagnostics and error reporting so element names appear with a human-readable
    /// lexical prefix whenever one is bound in scope, falling back to `name.local_name`.
    ///
    /// # Arguments
    ///
    /// * `name` - Element `QName` containing `local_name`, optional `prefix`, and optional `namespace`.
    ///
    /// # Returns
    ///
    /// Prefixed `"prefix:local"` string if an explicit non-empty prefix or matching namespace
    /// binding exists; otherwise `name.local_name` cloned.
    #[must_use]
    pub fn format_element_qname(&self, name: &QName) -> String {
        // Prefer an explicit non-empty prefix stored directly on the QName.
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
        // Otherwise look up a non-empty prefix bound to the element's target namespace URI.
        if let Some(ref ns) = name.namespace {
            if let Some((pfx, _)) = self
                .in_scope_namespaces
                .iter()
                .find(|(p, u)| !p.is_empty() && u.as_str() == ns.as_str())
            {
                return alloc::format!("{}:{}", pfx, name.local_name);
            }
        }
        name.local_name.clone()
    }

    /// Evaluates XSD simple-type facets (or `stringAsXml` well-formedness) against `val` and appends
    /// formatted validation diagnostics into `out`.
    ///
    /// # Arguments
    ///
    /// * `val` - Parsed or unparsed infoset value to validate.
    /// * `name` - Element `QName` formatted via `format_element_qname` for error messages.
    /// * `byte_pos` - Optional 0-based byte offset in the input stream for diagnostic location context.
    /// * `out` - Destination diagnostic accumulator vector.
    ///
    /// # Returns
    ///
    /// Number of validation diagnostics dropped if `out` failed to allocate/grow (`0` on normal
    /// success, whether or not validation errors were produced).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (XSD facets in DFDL)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets)
    pub fn push_facet_validation_errors(
        &self,
        val: &DfdlValue,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> usize {
        let qname = self.format_element_qname(name);
        crate::schema::semantic::validation::push_facet_validation_errors_with(
            &qname,
            self.string_as_xml,
            Some(&self.facets),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against `xs:element/@fixed` when present and appends a `Validation` error
    /// into `out` on mismatch.
    ///
    /// # Arguments
    ///
    /// * `val` - Parsed or unparsed infoset value to check against the fixed constraint.
    /// * `st` - Element's `DfdlSimpleType` used for typed value comparison.
    /// * `name` - Element `QName` formatted via `format_element_qname` for diagnostic messages.
    /// * `byte_pos` - Optional 0-based byte offset in the input stream for diagnostic context.
    /// * `out` - Destination diagnostic accumulator vector.
    ///
    /// # Returns
    ///
    /// `true` if no fixed-value mismatch occurred or the diagnostic was appended cleanly; `false`
    /// if the diagnostic could not be appended to `out`.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`fixed` attribute semantics)
    pub fn push_fixed_value_validation_error(
        &self,
        val: &DfdlValue,
        st: crate::infoset::DfdlSimpleType,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        let qname = self.format_element_qname(name);
        crate::schema::semantic::validation::push_fixed_value_validation_error_with(
            &qname,
            self.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }

    /// Resolves a DFDL property value by unqualified name for `dfdl:property($propertyName)`.
    ///
    /// Returns raw `{ ... }` expression text when the property is dynamic so the expression
    /// evaluator can interpret it in scope without losing its dynamic syntax. Boolean flags are
    /// formatted as `"yes"`/`"no"`, and optional/unbounded properties absent on this schema
    /// component yield `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Arguments
    ///
    /// * `prop_name` - Unqualified DFDL property name (e.g. `"byteOrder"`, `"length"`,
    ///   `"textStandardDecimalSeparator"`). Names containing `':'` are rejected as unknown.
    ///
    /// # Returns
    ///
    /// `Ok(Cow<str>)` borrowing static/stored strings directly or owning formatted numeric/char
    /// values.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `prop_name` is prefixed, unrecognized by
    /// `PropertyKey::parse`, explicitly marked undefined (`encoding_error_policy_defined == false`
    /// or `fill_byte_defined == false`), or unset on this component.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property($propertyName)`)
    pub fn lookup_dfdl_property(&self, prop_name: &str) -> DFDLResult<alloc::borrow::Cow<'_, str>> {
        use alloc::borrow::Cow;
        use crate::expr::properties::keys::PropertyKey;

        // Shared Schema Definition Error constructor for missing or unsupported property keys.
        let sde = || {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is not defined on this schema component",
                prop_name
            );
            DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
        };
        let yes_no = |b: bool| Cow::Borrowed(if b { "yes" } else { "no" });
        // DFDL §18.5.3 accepts unprefixed property names; reject prefixed names upfront.
        let key = (!prop_name.contains(':'))
            .then(|| PropertyKey::parse(prop_name))
            .flatten()
            .ok_or_else(sde)?;

        match key {
            // §11 Common
            PropertyKey::ByteOrder => Ok(match &self.byte_order_prop {
                DfdlProp::Constant(bo) => Cow::Borrowed(bo.as_str()),
                DfdlProp::Expression(e) => Cow::Borrowed(e.raw.as_str()),
            }),
            PropertyKey::BitOrder => Ok(Cow::Borrowed(self.bit_order.as_str())),
            PropertyKey::Encoding => Ok(match &self.encoding_prop {
                DfdlProp::Constant(enc) => Cow::Borrowed(enc.as_str()),
                DfdlProp::Expression(e) => Cow::Borrowed(e.raw.as_str()),
            }),
            PropertyKey::EncodingErrorPolicy => {
                // Distinguish schema components where `encodingErrorPolicy` was never in scope.
                if !self.encoding_error_policy_defined {
                    Err(sde())
                } else {
                    Ok(Cow::Borrowed(if self.encoding_error_policy_error {
                        "error"
                    } else {
                        "replace"
                    }))
                }
            }
            PropertyKey::Utf16Width => Ok(Cow::Borrowed(self.utf16_width().as_str())),
            PropertyKey::IgnoreCase => Ok(yes_no(self.ignore_case)),

            // §12.1–§12.2 Framing & Delimiters
            PropertyKey::Alignment => Ok(if self.is_alignment_implicit() || self.alignment == 0 {
                Cow::Borrowed("implicit")
            } else {
                Cow::Owned(alloc::format!("{}", self.alignment))
            }),
            PropertyKey::AlignmentUnits => Ok(Cow::Borrowed(self.alignment_units.as_str())),
            PropertyKey::AlignmentKind => Ok(Cow::Borrowed(self.alignment_kind.as_str())),
            PropertyKey::LeadingSkip => Ok(Cow::Owned(alloc::format!("{}", self.leading_skip))),
            PropertyKey::TrailingSkip => Ok(Cow::Owned(alloc::format!("{}", self.trailing_skip))),
            PropertyKey::FillByte => {
                // Prefer preserved raw DFDL entity text; otherwise format ASCII printable or %#rXX;.
                if let Some(raw) = self.fill_byte_raw() {
                    Ok(Cow::Borrowed(raw))
                } else if !self.fill_byte_defined {
                    Err(sde())
                } else if self.fill_byte.is_ascii_graphic() || self.fill_byte == b' ' {
                    Ok(Cow::Owned(alloc::format!("{}", self.fill_byte as char)))
                } else {
                    Ok(Cow::Owned(alloc::format!("%#r{:02X};", self.fill_byte)))
                }
            }
            PropertyKey::Initiator => self.initiator_str().map(Cow::Borrowed).ok_or_else(sde),
            PropertyKey::Terminator => self.terminator_str().map(Cow::Borrowed).ok_or_else(sde),
            PropertyKey::DocumentFinalTerminatorCanBeMissing => {
                Ok(yes_no(self.document_final_terminator_can_be_missing))
            }
            PropertyKey::EmptyValueDelimiterPolicy => {
                Ok(Cow::Borrowed(self.empty_value_delimiter_policy.as_str()))
            }
            PropertyKey::EmptyElementParsePolicy => {
                Ok(Cow::Borrowed(self.empty_element_parse_policy.as_str()))
            }
            PropertyKey::OutputNewLine => {
                self.output_new_line_str().map(Cow::Borrowed).ok_or_else(sde)
            }

            // §12.3 Length
            PropertyKey::LengthKind => Ok(Cow::Borrowed(self.length_kind.as_str())),
            PropertyKey::Length => match self.length_prop.as_ref() {
                Some(DfdlProp::Constant(n)) => Ok(Cow::Owned(alloc::format!("{}", n))),
                Some(DfdlProp::Expression(e)) => Ok(Cow::Borrowed(e.raw.as_str())),
                // Fall back to static `self.length` when `length_prop` was omitted in hand-built IR.
                None => self.length.map(|n| Cow::Owned(alloc::format!("{}", n))).ok_or_else(sde),
            },
            PropertyKey::LengthUnits => Ok(Cow::Borrowed(self.length_units.as_str())),
            PropertyKey::LengthPattern => self.length_pattern().map(Cow::Borrowed).ok_or_else(sde),
            PropertyKey::PrefixLengthType => self
                .prefix_length_type
                .as_deref()
                .map(|d| Cow::Borrowed(d.name.as_str()))
                .ok_or_else(sde),
            PropertyKey::PrefixIncludesPrefixLength => {
                Ok(yes_no(self.prefix_includes_prefix_length))
            }
            PropertyKey::HiddenGroupRef => {
                self.hidden_group_ref().map(Cow::Borrowed).ok_or_else(sde)
            }

            // §13.1–§13.4 Representation, Text Common & String
            PropertyKey::Representation => Ok(Cow::Borrowed(self.representation.as_str())),
            PropertyKey::TextBidi => Ok(Cow::Borrowed("no")),
            PropertyKey::TextBidiTextOrdering => self
                .ext
                .as_deref()
                .and_then(|e| e.text_bidi.as_deref())
                .and_then(|b| b.text_ordering.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiOrientation => self
                .ext
                .as_deref()
                .and_then(|e| e.text_bidi.as_deref())
                .and_then(|b| b.orientation.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiSymmetric => self
                .ext
                .as_deref()
                .and_then(|e| e.text_bidi.as_deref())
                .and_then(|b| b.symmetric.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiTextShaped => self
                .ext
                .as_deref()
                .and_then(|e| e.text_bidi.as_deref())
                .and_then(|b| b.text_shaped.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBidiNumeralShapes => self
                .ext
                .as_deref()
                .and_then(|e| e.text_bidi.as_deref())
                .and_then(|b| b.numeral_shapes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextPadKind => Ok(Cow::Borrowed(self.text_pad_kind.as_str())),
            PropertyKey::TextTrimKind => Ok(Cow::Borrowed(self.text_trim_kind.as_str())),
            PropertyKey::TextOutputMinLength => {
                Ok(Cow::Owned(alloc::format!("{}", self.text_output_min_length)))
            }
            PropertyKey::TextStringJustification => {
                Ok(Cow::Borrowed(self.text_string_justification.as_str()))
            }
            PropertyKey::TextStringPadCharacter => {
                Ok(Cow::Borrowed(self.text_pad_char.as_str()))
            }
            PropertyKey::TruncateSpecifiedLengthString => {
                Ok(yes_no(self.truncate_specified_length_string))
            }

            // §13.2.1 EscapeScheme
            PropertyKey::EscapeSchemeRef => self
                .ext
                .as_deref()
                .and_then(|e| e.escape_scheme_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeKind => Ok(Cow::Borrowed(
                self.escape_scheme.as_deref().ok_or_else(sde)?.escape_kind.as_str(),
            )),
            PropertyKey::EscapeCharacter => self
                .escape_scheme
                .as_deref()
                .ok_or_else(sde)?
                .escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeEscapeCharacter => self
                .escape_scheme
                .as_deref()
                .ok_or_else(sde)?
                .escape_escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeBlockStart => self
                .escape_scheme
                .as_deref()
                .ok_or_else(sde)?
                .escape_block_start
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::EscapeBlockEnd => self
                .escape_scheme
                .as_deref()
                .ok_or_else(sde)?
                .escape_block_end
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::ExtraEscapedCharacters => {
                let esc = self.escape_scheme.as_deref().ok_or_else(sde)?;
                // Reconstruct DFDL's whitespace-separated character list from compiled chars.
                if esc.extra_escaped_characters.is_empty() {
                    Ok(Cow::Borrowed(""))
                } else {
                    let mut out = String::new();
                    for (idx, ch) in esc.extra_escaped_characters.iter().enumerate() {
                        if idx > 0 {
                            out.push(' ');
                        }
                        out.push(*ch);
                    }
                    Ok(Cow::Owned(out))
                }
            }
            PropertyKey::EscapeCharacterPolicy => Ok(Cow::Borrowed(
                self.escape_scheme
                    .as_deref()
                    .ok_or_else(sde)?
                    .escape_character_policy
                    .as_str(),
            )),
            PropertyKey::GenerateEscapeBlock => Ok(Cow::Borrowed(
                self.escape_scheme
                    .as_deref()
                    .ok_or_else(sde)?
                    .generate_escape_block
                    .as_str(),
            )),

            // §13.5–§13.7 Text & Binary Numbers
            PropertyKey::DecimalSigned => Ok(yes_no(self.decimal_signed)),
            PropertyKey::TextNumberRep => Ok(Cow::Borrowed(self.text_number_rep.as_str())),
            PropertyKey::TextNumberCheckPolicy => {
                Ok(Cow::Borrowed(self.text_number_check_policy.as_str()))
            }
            PropertyKey::TextNumberJustification => {
                Ok(Cow::Borrowed(self.text_number_justification.as_str()))
            }
            PropertyKey::TextStandardBase => {
                Ok(Cow::Owned(alloc::format!("{}", self.text_standard_base)))
            }
            PropertyKey::TextNumberPattern => {
                self.text_number_pattern().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::TextStandardDecimalSeparator => {
                Ok(Cow::Borrowed(self.text_standard_decimal_separator_str()))
            }
            PropertyKey::TextStandardGroupingSeparator => {
                Ok(Cow::Borrowed(self.text_standard_grouping_separator_str()))
            }
            PropertyKey::TextStandardExponentRep => self
                .text_standard_exponent_rep_str()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextNumberPadCharacter => self
                .text_number_pad_character()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardNaNRep => {
                self.text_standard_nan_rep().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::TextStandardInfinityRep => self
                .text_standard_infinity_rep()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextStandardZeroRep => {
                self.text_standard_zero_rep().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::TextNumberRounding => Ok(Cow::Borrowed(
                if self.text_number_rounding_explicit() {
                    "explicit"
                } else {
                    "pattern"
                },
            )),
            PropertyKey::TextNumberRoundingMode => {
                Ok(Cow::Borrowed(self.text_number_rounding_mode().as_str()))
            }
            PropertyKey::TextNumberRoundingIncrement => self
                .text_number_rounding_increment()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextZonedSignStyle => {
                Ok(Cow::Borrowed(self.text_zoned_sign_style().as_str()))
            }
            PropertyKey::BinaryNumberRep => Ok(Cow::Borrowed(self.binary_number_rep.as_str())),
            PropertyKey::BinaryDecimalVirtualPoint => Ok(Cow::Owned(alloc::format!(
                "{}",
                self.binary_decimal_virtual_point
            ))),
            PropertyKey::BinaryFloatRep => match self.binary_float_rep_prop() {
                Some(DfdlProp::Expression(e)) => Ok(Cow::Borrowed(e.raw.as_str())),
                _ => Ok(Cow::Borrowed(self.binary_float_rep().as_str())),
            },
            PropertyKey::BinaryNumberCheckPolicy => {
                Ok(Cow::Borrowed(self.binary_number_check_policy().as_str()))
            }
            PropertyKey::BinaryPackedSignCodes => self
                .binary_packed_sign_codes()
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §13.9–§13.16 Booleans, Calendars, Nillable
            PropertyKey::TextBooleanTrueRep => self
                .text_boolean_true_rep_str()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBooleanFalseRep => self
                .text_boolean_false_rep_str()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::TextBooleanJustification => {
                Ok(Cow::Borrowed(self.text_boolean_justification().as_str()))
            }
            PropertyKey::TextBooleanPadCharacter => self
                .text_boolean_pad_character()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::BinaryBooleanTrueRep => match self.binary_boolean_true_rep() {
                BinaryBooleanRep::NotSpecified => Err(sde()),
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            PropertyKey::BinaryBooleanFalseRep => match self.binary_boolean_false_rep() {
                BinaryBooleanRep::NotSpecified => Err(sde()),
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            PropertyKey::CalendarPattern => {
                self.calendar_pattern_str().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::CalendarPatternKind => Ok(Cow::Borrowed(
                if self.calendar_pattern_kind_explicit() {
                    "explicit"
                } else {
                    "implicit"
                },
            )),
            PropertyKey::CalendarCheckPolicy => {
                Ok(Cow::Borrowed(self.calendar_check_policy().as_str()))
            }
            PropertyKey::CalendarTimeZone => {
                self.calendar_time_zone_str().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::CalendarObserveDST => Ok(yes_no(self.calendar_observe_dst())),
            PropertyKey::CalendarFirstDayOfWeek => {
                Ok(Cow::Borrowed(self.calendar_first_day_of_week().as_str()))
            }
            PropertyKey::CalendarDaysInFirstWeek => Ok(Cow::Owned(alloc::format!(
                "{}",
                self.calendar_days_in_first_week()
            ))),
            PropertyKey::CalendarCenturyStart => Ok(Cow::Owned(alloc::format!(
                "{}",
                self.calendar_century_start()
            ))),
            PropertyKey::CalendarLanguage => {
                self.calendar_language_str().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::BinaryCalendarRep => Ok(Cow::Borrowed(self.binary_calendar_rep().as_str())),
            PropertyKey::BinaryCalendarEpoch => {
                self.binary_calendar_epoch().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::TextCalendarJustification => {
                Ok(Cow::Borrowed(self.text_calendar_justification().as_str()))
            }
            PropertyKey::TextCalendarPadCharacter => self
                .text_calendar_pad_character()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::NilKind => Ok(Cow::Borrowed(self.nil_kind.as_str())),
            PropertyKey::NilValue => self.nil_value_str().map(Cow::Borrowed).ok_or_else(sde),
            PropertyKey::NilValueDelimiterPolicy => {
                Ok(Cow::Borrowed(self.nil_value_delimiter_policy.as_str()))
            }
            PropertyKey::UseNilForDefault => Ok(yes_no(self.use_nil_for_default())),

            // §14–§17 Groups, Arrays, Calculations
            PropertyKey::SequenceKind => Ok(Cow::Borrowed(self.sequence_kind.as_str())),
            PropertyKey::Separator => self.separator_str().map(Cow::Borrowed).ok_or_else(sde),
            PropertyKey::SeparatorPosition => Ok(Cow::Borrowed(self.separator_position.as_str())),
            PropertyKey::SeparatorSuppressionPolicy => {
                Ok(Cow::Borrowed(self.separator_suppression_policy.as_str()))
            }
            PropertyKey::InitiatedContent => Ok(yes_no(self.initiated_content)),
            PropertyKey::Floating => Ok(Cow::Borrowed("no")),
            PropertyKey::ChoiceLengthKind => Ok(Cow::Borrowed(self.choice_length_kind.as_str())),
            PropertyKey::ChoiceLength => self
                .choice_length
                .map(|n| Cow::Owned(alloc::format!("{}", n)))
                .ok_or_else(sde),
            PropertyKey::ChoiceDispatchKey => self
                .choice_dispatch_key
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::ChoiceBranchKey => self
                .choice_branch_key
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            PropertyKey::OccursCountKind => Ok(Cow::Borrowed(self.occurs_count_kind.as_str())),
            PropertyKey::OccursCount => match self.occurs_count_prop.as_ref() {
                Some(DfdlProp::Constant(n)) => Ok(Cow::Owned(alloc::format!("{}", n))),
                Some(DfdlProp::Expression(e)) => Ok(Cow::Borrowed(e.raw.as_str())),
                None => Err(sde()),
            },
            PropertyKey::OccursStopValue => {
                self.occurs_stop_value().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::InputValueCalc => {
                self.input_value_calc_str().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::OutputValueCalc => {
                self.output_value_calc_str().map(Cow::Borrowed).ok_or_else(sde)
            }
            PropertyKey::ParseUnparsePolicy => Ok(Cow::Borrowed(self.parse_unparse_policy.as_str())),

            _ => Err(sde()),
        }
    }

    /// Returns the pre-compiled expression AST for `prop_name` when stored in a `DfdlProp`
    /// as `DfdlProp::Expression`, avoiding re-parsing already-unescaped `{{` constants.
    ///
    /// # Arguments
    ///
    /// * `prop_name` - Unqualified DFDL property name (names with `':'` return `None`).
    ///
    /// # Returns
    ///
    /// `Some(&ExprAst)` if the named property supports dynamic expressions and currently holds a
    /// compiled expression AST; `None` for constants, unsupported properties, or unset fields.
    #[cfg(test)]
    pub(crate) fn lookup_dfdl_property_ast(
        &self,
        prop_name: &str,
    ) -> Option<&crate::expr::ast::ExprAst> {
        use crate::expr::properties::keys::PropertyKey;
        // Reject prefixed property names and map known unprefixed keys to their compiled ASTs.
        let key = (!prop_name.contains(':')).then(|| PropertyKey::parse(prop_name)).flatten()?;
        match key {
            PropertyKey::ByteOrder => self.byte_order_prop.expr_ast(),
            PropertyKey::Encoding => self.encoding_prop.expr_ast(),
            PropertyKey::OutputNewLine => self.output_new_line_prop().and_then(DfdlProp::expr_ast),
            PropertyKey::Length => self.length_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::OccursCount => self.occurs_count_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::Initiator => self.initiator_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::Terminator => self.terminator_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::Separator => self.separator_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::TextStandardDecimalSeparator => self
                .text_standard_decimal_separator_prop()
                .and_then(DfdlProp::expr_ast),
            PropertyKey::TextStandardGroupingSeparator => self
                .text_standard_grouping_separator_prop()
                .and_then(DfdlProp::expr_ast),
            PropertyKey::TextStandardExponentRep => self
                .text_standard_exponent_rep_prop()
                .and_then(DfdlProp::expr_ast),
            PropertyKey::TextBooleanTrueRep => {
                self.text_boolean_true_rep_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::TextBooleanFalseRep => {
                self.text_boolean_false_rep_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::CalendarLanguage => {
                self.calendar_language_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::CalendarTimeZone => {
                self.calendar_time_zone_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::CalendarPattern => {
                self.calendar_pattern_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::NilValue => self.nil_value_prop.as_ref().and_then(DfdlProp::expr_ast),
            PropertyKey::BinaryFloatRep => {
                self.binary_float_rep_prop().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::InputValueCalc => {
                self.input_value_calc_prop.as_ref().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::OutputValueCalc => {
                self.output_value_calc_prop.as_ref().and_then(DfdlProp::expr_ast)
            }
            PropertyKey::ChoiceDispatchKey => self.choice_dispatch_key_ast.as_deref(),
            PropertyKey::EscapeCharacter => self
                .escape_scheme
                .as_ref()
                .and_then(|s| s.escape_character_ast.as_deref()),
            PropertyKey::EscapeEscapeCharacter => self
                .escape_scheme
                .as_ref()
                .and_then(|s| s.escape_escape_character_ast.as_deref()),
            _ => None,
        }
    }
}

/// Initializes `ResolvedProperties` with safe baseline DFDL 1.0 defaults and empty cold boxes.
impl Default for ResolvedProperties {
    /// Returns a `ResolvedProperties` configured with UTF-8 encoding, `alignment = 1`, `fill_byte = 0`,
    /// `decimal_signed = true`, `text_standard_base = 10`, and `None` for all boxed cold structs.
    ///
    /// Note that `encoding_error_policy_defined` and `fill_byte_defined` are initialized to `true`
    /// so hand-built test IR does not trigger missing-property Schema Definition Errors.
    fn default() -> Self {
        Self {
            // §11 Content & Framing Common: UTF-8 (8-bit unit alignment), replace error policy.
            byte_order: ByteOrder::default(),
            byte_order_prop: DfdlProp::constant(ByteOrder::default()),
            bit_order: BitOrder::default(),
            encoding: crate::encoding::EncodingKind::Utf8,
            encoding_prop: DfdlProp::constant(crate::encoding::EncodingKind::Utf8),
            encoding_char_bits: None,
            encoding_unit_bits: 8,
            encoding_error_policy_error: false,
            encoding_error_policy_defined: true,
            ignore_case: false,
            // §12.1–§12.2 Framing & Delimiters: 1-unit alignment, zero skip, 0x00 fill byte.
            alignment: 1,
            alignment_units: AlignmentUnits::default(),
            alignment_kind: AlignmentKind::default(),
            leading_skip: 0,
            trailing_skip: 0,
            fill_byte: 0,
            fill_byte_defined: true,
            initiator_prop: None,
            terminator_prop: None,
            document_final_terminator_can_be_missing: false,
            empty_value_delimiter_policy: EmptyValueDelimiterPolicy::default(),
            empty_element_parse_policy: EmptyElementParsePolicy::default(),
            // §12.3 Length Properties
            length_kind: LengthKind::default(),
            length: None,
            length_prop: None,
            length_units: LengthUnits::default(),
            prefix_length_type: None,
            prefix_includes_prefix_length: false,
            // §13.1 Properties Common to All Simple Types
            representation: Representation::default(),
            // §13.2 Text Common & §13.2.1 EscapeScheme
            text_pad_kind: TextPadKind::default(),
            text_trim_kind: TextTrimKind::default(),
            text_output_min_length: 0,
            escape_scheme: None,
            // §13.4 Properties Specific to String: left-justified, space-padded.
            text_string_justification: TextJustification::Left,
            text_pad_char: String::from(" "),
            truncate_specified_length_string: false,
            // §13.5 Properties Specific to Number with Text or Binary Representation
            decimal_signed: true,
            // §13.6 Properties Specific to Number with Text Representation: base-10, right-justified, lax.
            text_number_rep: TextNumberRep::default(),
            text_number_check_policy: TextNumberCheckPolicy::Lax,
            text_number_justification: TextJustification::Right,
            text_standard_base: 10,
            text_number_extras: None,
            // §13.7 Properties Specific to Number with Binary Representation
            binary_number_rep: BinaryNumberRep::default(),
            binary_decimal_virtual_point: 0,
            // §13.9–§13.10 Properties Specific to Boolean Representation
            boolean: None,
            // §13.11–§13.13 Properties Specific to Calendar Representation
            calendar: None,
            // §13.15–§13.16 Properties for Nillable Elements
            nil_kind: NilKind::default(),
            nil_value_prop: None,
            nil_value_delimiter_policy: NilValueDelimiterPolicy::default(),
            // §14 Sequence Groups
            sequence_kind: SequenceKind::default(),
            separator_prop: None,
            separator_position: SeparatorPosition::default(),
            separator_suppression_policy: SeparatorSuppressionPolicy::default(),
            initiated_content: false,
            is_hidden: false,
            // §15 Choice Groups
            choice_length_kind: LengthKind::Implicit,
            choice_length: None,
            choice_dispatch_key: None,
            choice_dispatch_key_ast: None,
            choice_branch_key: None,
            choice_branch_key_ranges: None,
            // §16 Arrays and Optional Elements
            occurs_count_kind: OccursCountKind::default(),
            occurs_count_prop: None,
            // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
            input_value_calc_prop: None,
            output_value_calc_prop: None,
            asserts: Vec::new(),
            discriminator: None,
            discriminator_ast: None,
            discriminator_regex: None,
            discriminator_test_kind: TestKind::default(),
            discriminator_message: None,
            set_variables_compiled: Vec::new(),
            new_variable_instances_compiled: Vec::new(),
            // Extensions & XSD Facets
            parse_unparse_policy: ParseUnparsePolicy::default(),
            facets: SimpleTypeFacets::default(),
            ext: None,
            in_scope_namespaces: Vec::new(),
            string_as_xml: false,
        }
    }
}
