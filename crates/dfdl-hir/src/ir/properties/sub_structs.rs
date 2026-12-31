//! Cold/specialized DFDL property sub-structs boxed off [`ResolvedProperties`].

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_sir::common::*;

pub use dfdl_sir::types::DfdlProp;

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

pub use dfdl_sir::common::TextBidiProperties;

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
    pub length_pattern_regex: Option<Arc<dfdl_core::pattern::DfdlRegex>>,
    /// Pre-compiled `dfdl:outputNewLine` property (e.g. `"%LF;"`, `"%CR;%LF;"`, or dynamic expression).
    pub output_new_line_prop: Option<DfdlProp<String>>,
    /// Whether this element models an out-of-band binary blob (`dfdlx:objectKind="bytes"`).
    pub is_blob: bool,
    /// DFDL §14.4 `dfdl:floating`: whether this element may appear out of order within its
    /// enclosing ordered sequence.
    pub is_floating: bool,
    /// Optional 1-based XML source line numbers aligned by index with `ResolvedProperties::set_variables_compiled`.
    pub set_variable_lines: Vec<Option<usize>>,
    /// Optional 1-based XML source line numbers aligned by index with `ResolvedProperties::new_variable_instances_compiled`.
    pub new_variable_instance_lines: Vec<Option<usize>>,
    /// DFDL §13.16 `dfdl:useNilForDefault`: empty or defaulted nillable elements become `xsi:nil="true"`.
    pub use_nil_for_default: bool,
    /// DFDL §16.1 `dfdl:occursStopValue`: whitespace-separated stop values for `occursCountKind="stopValue"`.
    pub occurs_stop_value: Option<String>,
    /// DFDL §11.1 `dfdl:utf16Width`: fixed 16-bit code units vs. variable surrogate pairs.
    pub utf16_width: dfdl_sir::common::Utf16Width,
    /// DFDL §13.8 `dfdl:binaryFloatRep`: IEEE-754 vs. IBM System/390 hexadecimal float representation.
    pub binary_float_rep: dfdl_sir::common::BinaryFloatRep,
    /// Optional dynamic expression wrapper for `dfdl:binaryFloatRep` (§13.8).
    pub binary_float_rep_prop: Option<DfdlProp<dfdl_sir::common::BinaryFloatRep>>,
    /// DFDL §13.7 `dfdl:binaryNumberCheckPolicy`: strict vs. lax packed/BCD sign nibble validation.
    pub binary_number_check_policy: dfdl_sir::common::BinaryNumberCheckPolicy,
    /// XSD `xs:element/@fixed` canonical value enforced during validation and `dfdl:checkConstraints`.
    pub fixed_value: Option<DfdlValue>,
    /// Whether `dfdl:alignment` was specified as `"implicit"` (§12.1).
    pub alignment_is_implicit: bool,
    /// DFDL §12.1 Table 14 implicit alignment in bits when `alignment_is_implicit` is `true` (`0` = resolve from term).
    pub implicit_alignment_bits: usize,
    /// Per-property lexical namespace bindings `(prefix, uri)` when a merged/imported property originates from another scope.
    pub binding_ns_envs: Vec<(dfdl_core::expr::PropertyKeyName, Vec<(String, String)>)>,
    /// Per-property 1-based XML source line provenance recorded during schema parsing.
    pub binding_source_lines: Vec<(dfdl_core::expr::PropertyKeyName, u32)>,
}
