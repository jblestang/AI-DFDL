//! Pre-compiled property wrappers (`DfdlProp`) and `ResolvedProperties`.
//!
//! Normative reference: [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::enums::*;
use super::escape::CompiledEscapeScheme;
pub use super::facets::SimpleTypeFacets;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::types::QName;

/// Boxed expression payload for dynamic [`DfdlProp::Expression`] variants.
#[derive(Debug, Clone, PartialEq)]
pub struct DfdlPropExpr {
    /// Original raw expression string (including curly braces).
    pub raw: String,
    /// Pre-compiled Abstract Syntax Tree.
    pub ast: crate::expr::ast::ExprAst,
}

/// DFDL property value that is either a static constant known at schema compile time,
/// or a pre-compiled dynamic XPath expression (`{ expr }`) evaluated against the infoset at runtime.
///
/// Pre-parsing expressions into [`crate::expr::ast::ExprAst`] at schema compilation time eliminates
/// runtime string scanning, `starts_with('{')` pattern matching, and runtime Pest parsing in hot paths.
#[derive(Debug, Clone, PartialEq)]
pub enum DfdlProp<T> {
    /// Static constant property value.
    Constant(T),
    /// Pre-compiled dynamic expression evaluated with runtime infoset context.
    Expression(Box<DfdlPropExpr>),
}

impl<T> DfdlProp<T> {
    /// Creates a static constant property.
    #[inline]
    pub const fn constant(val: T) -> Self {
        Self::Constant(val)
    }

    /// Creates a pre-compiled dynamic expression property.
    #[inline]
    pub fn expression(raw: impl Into<String>, ast: crate::expr::ast::ExprAst) -> Self {
        Self::Expression(Box::new(DfdlPropExpr {
            raw: raw.into(),
            ast,
        }))
    }

    /// Returns `true` if the property is a static constant.
    #[inline]
    pub const fn is_constant(&self) -> bool {
        matches!(self, Self::Constant(_))
    }

    /// Returns `true` if the property is a dynamic expression.
    #[inline]
    pub const fn is_expression(&self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns a reference to the constant value, or `None` if dynamic.
    #[inline]
    pub const fn as_constant(&self) -> Option<&T> {
        match self {
            Self::Constant(ref val) => Some(val),
            Self::Expression(_) => None,
        }
    }

    /// Returns a mutable reference to the constant value, or `None` if dynamic.
    #[inline]
    pub fn as_constant_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Constant(ref mut val) => Some(val),
            Self::Expression(_) => None,
        }
    }

    /// Returns the pre-compiled AST if this property is dynamic.
    #[inline]
    pub fn expr_ast(&self) -> Option<&crate::expr::ast::ExprAst> {
        match self {
            Self::Constant(_) => None,
            Self::Expression(expr) => Some(&expr.ast),
        }
    }

    /// Returns the raw expression string if this property is dynamic.
    #[inline]
    pub fn raw_expr(&self) -> Option<&str> {
        match self {
            Self::Constant(_) => None,
            Self::Expression(expr) => Some(expr.raw.as_str()),
        }
    }

    /// Parses a raw property string at schema compile time into either a constant or a pre-compiled expression.
    ///
    /// - If `raw` matches `{ expr }` (and is not an escaped `{{`), the expression body is parsed
    ///   into an [`crate::expr::ast::ExprAst`] immediately using [`crate::expr::parse_expr`].
    /// - If `raw` starts with `{{`, the leading escape is collapsed to `{` without allocating and
    ///   passed to `convert_const`.
    /// - If `raw` starts with an unescaped `{` without a closing `}`, a Schema Definition Error is returned.
    /// - Otherwise, `convert_const` converts the static string into `T`.
    pub fn parse_with<F>(raw: &str, convert_const: F) -> DFDLResult<Self>
    where
        F: FnOnce(&str) -> DFDLResult<T>,
    {
        match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(expr_body) => {
                let ast = crate::expr::parse_expr(expr_body)?;
                Ok(Self::Expression(Box::new(DfdlPropExpr {
                    raw: String::from(raw),
                    ast,
                })))
            }
            crate::expr::PropertySyntax::Literal(lit) => {
                let val = convert_const(lit)?;
                Ok(Self::Constant(val))
            }
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
            }
        }
    }

    /// Maps the constant value using function `f`, preserving expressions unchanged.
    pub fn map_constant<U, F>(self, f: F) -> DfdlProp<U>
    where
        F: FnOnce(T) -> U,
    {
        match self {
            Self::Constant(val) => DfdlProp::Constant(f(val)),
            Self::Expression(expr) => DfdlProp::Expression(expr),
        }
    }
}

impl<T: Default> Default for DfdlProp<T> {
    #[inline]
    fn default() -> Self {
        Self::Constant(T::default())
    }
}

impl<T> From<T> for DfdlProp<T> {
    #[inline]
    fn from(val: T) -> Self {
        Self::Constant(val)
    }
}

impl From<&str> for DfdlProp<String> {
    #[inline]
    fn from(val: &str) -> Self {
        Self::Constant(String::from(val))
    }
}

impl DfdlProp<String> {
    /// Parses a string property into either a constant string or a pre-compiled expression.
    pub fn parse_str(raw: &str) -> DFDLResult<Self> {
        Self::parse_with(raw, |s| Ok(String::from(s)))
    }

    /// Returns the constant string or raw expression representation.
    #[inline]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Constant(s) => s.as_str(),
            Self::Expression(expr) => expr.raw.as_str(),
        }
    }
}

/// Cold calendar-specific DFDL format properties (§13.11–§13.13), boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarProperties {
    /// Pre-compiled calendar pattern property (`dfdl:calendarPattern`).
    pub calendar_pattern_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:calendarPattern` IR parsed at schema resolution time.
    pub compiled_calendar_pattern: Option<super::CompiledCalendarPattern>,
    /// Pre-compiled calendar language property (`dfdl:calendarLanguage`).
    pub calendar_language_prop: Option<DfdlProp<String>>,
    /// Pre-compiled calendar time zone property (`dfdl:calendarTimeZone`).
    pub calendar_time_zone_prop: Option<DfdlProp<String>>,
    /// DFDL calendarCheckPolicy property (`dfdl:calendarCheckPolicy`), default lax (§13.11).
    pub calendar_check_policy: CalendarCheckPolicy,
    /// DFDL calendarFirstDayOfWeek property (`dfdl:calendarFirstDayOfWeek`), default Sunday (§13.14.2).
    pub calendar_first_day_of_week: CalendarFirstDayOfWeek,
    /// DFDL textCalendarJustification property (§13.2, default `Left`).
    pub text_calendar_justification: TextJustification,
    /// DFDL textCalendarPadCharacter property (`dfdl:textCalendarPadCharacter`).
    pub text_calendar_pad_character: Option<String>,
    /// DFDL binaryCalendarRep property (binarySeconds, binaryMilliseconds, bcd, packed, ibm4690Packed).
    pub binary_calendar_rep: BinaryCalendarRep,
    /// DFDL binaryCalendarEpoch property (`dfdl:binaryCalendarEpoch`) (§13.11).
    pub binary_calendar_epoch: Option<String>,
    /// DFDL calendarDaysInFirstWeek property (`1..=7`, default `1`).
    pub calendar_days_in_first_week: u8,
    /// DFDL calendarCenturyStart property (`0..=99`, default `53`).
    pub calendar_century_start: u8,
    /// DFDL calendarObserveDST property (`yes` = `true`, `no` = `false`, default `true`).
    pub calendar_observe_dst: bool,
    /// Whether `dfdl:calendarPatternKind` was explicitly set to `"explicit"`.
    pub calendar_pattern_kind_explicit: bool,
}

impl Default for CalendarProperties {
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
            calendar_days_in_first_week: 1,
            calendar_century_start: 53,
            calendar_observe_dst: true,
            calendar_pattern_kind_explicit: false,
        }
    }
}

/// Cold text-number pattern, separator, rounding, special representations, and zoned sign properties (§13.6),
/// boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextNumberExtras {
    /// Optional text number pattern (ICU DecimalFormat pattern string) (`dfdl:textNumberPattern`).
    pub text_number_pattern: Option<String>,
    /// Pre-compiled `dfdl:textNumberPattern` IR parsed at schema resolution time.
    pub compiled_number_pattern: Option<super::CompiledNumberPattern>,
    /// Pre-compiled decimal separator property (default `"."`).
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    /// Whether `dfdl:textStandardDecimalSeparator` was explicitly specified in schema.
    pub text_standard_decimal_separator_explicit: bool,
    /// Pre-compiled grouping separator property (default `","`).
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
    /// Whether `dfdl:textStandardGroupingSeparator` was explicitly specified in schema.
    pub text_standard_grouping_separator_explicit: bool,
    /// Pre-compiled exponent rep property (`dfdl:textStandardExponentRep`).
    pub text_standard_exponent_rep_prop: Option<DfdlProp<String>>,
    /// DFDL textNumberPadCharacter property (`dfdl:textNumberPadCharacter`).
    pub text_number_pad_character: Option<String>,
    /// DFDL textStandardNaNRep property (`dfdl:textStandardNaNRep`).
    pub text_standard_nan_rep: Option<String>,
    /// DFDL textStandardInfinityRep property (`dfdl:textStandardInfinityRep`).
    pub text_standard_infinity_rep: Option<String>,
    /// DFDL textStandardZeroRep property (`dfdl:textStandardZeroRep`).
    pub text_standard_zero_rep: Option<String>,
    /// DFDL textNumberRoundingMode property (§13.7.1.4, default `RoundHalfEven`).
    pub text_number_rounding_mode: TextNumberRoundingMode,
    /// DFDL textNumberRounding is `explicit` (§13.7.1.4): mode and increment come from properties
    /// rather than from the pattern. Default `false` (`pattern`).
    pub text_number_rounding_explicit: bool,
    /// DFDL textNumberRoundingIncrement as a decimal string (only used when rounding is explicit).
    pub text_number_rounding_increment: Option<String>,
    /// DFDL textZonedSignStyle property (`dfdl:textZonedSignStyle`), default asciiStandard (§13.6.2).
    pub text_zoned_sign_style: TextZonedSignStyle,
}

impl Default for TextNumberExtras {
    fn default() -> Self {
        Self {
            text_number_pattern: None,
            compiled_number_pattern: None,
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

/// Cold boolean-only text/binary properties (§13.9–§13.10), boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq)]
pub struct BooleanProperties {
    /// Pre-compiled boolean true rep property (`dfdl:textBooleanTrueRep`).
    pub text_boolean_true_rep_prop: Option<DfdlProp<String>>,
    /// Pre-compiled boolean false rep property (`dfdl:textBooleanFalseRep`).
    pub text_boolean_false_rep_prop: Option<DfdlProp<String>>,
    /// DFDL textBooleanJustification property (§13.2, default `Left`).
    pub text_boolean_justification: TextJustification,
    /// DFDL textBooleanPadCharacter property (`dfdl:textBooleanPadCharacter`).
    pub text_boolean_pad_character: Option<String>,
    /// DFDL binaryBooleanTrueRep property (`dfdl:binaryBooleanTrueRep`).
    pub binary_boolean_true_rep: BinaryBooleanRep,
    /// DFDL binaryBooleanFalseRep property (`dfdl:binaryBooleanFalseRep`).
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

impl Default for BooleanProperties {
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

/// Cold bidirectional text properties (§13.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextBidiProperties {
    /// Bidirectional ordering mode (`dfdl:textBidiTextOrdering`).
    pub text_ordering: Option<String>,
    /// Bidirectional orientation (`dfdl:textBidiOrientation`).
    pub orientation: Option<String>,
    /// Bidirectional symmetric swapping (`dfdl:textBidiSymmetric`).
    pub symmetric: Option<String>,
    /// Bidirectional shaped text flag (`dfdl:textBidiTextShaped`).
    pub text_shaped: Option<String>,
    /// Bidirectional numeral shapes (`dfdl:textBidiNumeralShapes`).
    pub numeral_shapes: Option<String>,
}

/// Cold extension and rare framing properties, boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColdExtProperties {
    /// DFDL binaryPackedSignCodes property (`dfdl:binaryPackedSignCodes`).
    pub binary_packed_sign_codes: Option<String>,
    /// DFDL extension layer transform name (`dfdlx:layer` or `dfdlx:layerTransform`).
    pub layer: Option<String>,
    /// Optional hidden group reference string (`dfdl:hiddenGroupRef`).
    pub hidden_group_ref: Option<String>,
    /// Optional escape scheme reference string (`dfdl:escapeSchemeRef`).
    pub escape_scheme_ref: Option<String>,
    /// Optional §13.3 bidirectional text properties.
    pub text_bidi: Option<Box<TextBidiProperties>>,
    /// DFDL extension repType (`dfdlx:repType`).
    pub rep_type: Option<String>,
    /// Resolved representation simple type for `dfdlx:repType`.
    pub rep_simple_type: Option<DfdlSimpleType>,
    /// Raw unparsed `dfdl:fillByte` string for validation against dynamic encoding.
    pub fill_byte_raw: Option<String>,
    /// Optional length pattern regex string if lengthKind="pattern" (`dfdl:lengthPattern`).
    pub length_pattern: Option<String>,
    /// Pre-compiled regular expression for `dfdl:lengthPattern` (eliminates hot-path recompilation).
    pub length_pattern_regex: Option<Arc<crate::pattern::DfdlRegex>>,
    /// Pre-compiled output newline property (`dfdl:outputNewLine`).
    pub output_new_line_prop: Option<DfdlProp<String>>,
    /// Whether this element represents a blob (`dfdlx:objectKind="bytes"`).
    pub is_blob: bool,
    /// Optional 1-based XML source line numbers aligned by index with `set_variables_compiled`.
    pub set_variable_lines: Vec<Option<usize>>,
    /// Optional 1-based XML source line numbers aligned by index with `new_variable_instances_compiled`.
    pub new_variable_instance_lines: Vec<Option<usize>>,
    /// DFDL §13.16 `dfdl:useNilForDefault`: empty/defaulted nillable elements become `xsi:nil="true"`.
    pub use_nil_for_default: bool,
    /// DFDL §16.1.5 `dfdl:occursStopValue`: whitespace-separated stop values for `occursCountKind="stopValue"`.
    pub occurs_stop_value: Option<String>,
    /// DFDL §11.1 `dfdl:utf16Width`: fixed 16-bit code units vs variable surrogate pairs.
    pub utf16_width: super::enums::Utf16Width,
    /// DFDL §13.8 `dfdl:binaryFloatRep`: IEEE vs IBM System/390 hex float representation.
    pub binary_float_rep: super::enums::BinaryFloatRep,
    /// Optional dynamic expression for `dfdl:binaryFloatRep` (§13.8).
    pub binary_float_rep_prop: Option<DfdlProp<super::enums::BinaryFloatRep>>,
    /// DFDL §13.7 `dfdl:binaryNumberCheckPolicy`: strict vs lax packed/BCD sign validation.
    pub binary_number_check_policy: super::enums::BinaryNumberCheckPolicy,
    /// XSD `xs:element/@fixed` canonical value enforced during validation and `dfdl:checkConstraints`.
    pub fixed_value: Option<DfdlValue>,
    /// Whether `dfdl:alignment` was specified as `"implicit"` (§12.1.1).
    pub alignment_is_implicit: bool,
    /// DFDL §12.1.1 Table 14 implicit alignment in bits when `alignment_is_implicit` is true (`0` = resolve from term).
    pub implicit_alignment_bits: usize,
    /// Unsignaled UTF bit width (`16` or `32`) when `dfdl:encoding` is `"UTF-16"`/`"UTF-32"` and `byteOrder` is dynamic.
    pub unsignaled_utf_bits: u8,
    /// Per-property lexical namespace bindings when a merged/imported property originates from a differing scope.
    pub binding_ns_envs: Vec<(crate::expr::PropertyKeyName, Vec<(String, String)>)>,
    /// Per-property 1-based XML source line provenance recorded during parsing.
    pub binding_source_lines: Vec<(crate::expr::PropertyKeyName, u32)>,
}

/// Resolved DFDL physical format properties bound to a schema term,
/// organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedProperties {
    // -------------------------------------------------------------------------
    // §11 Properties Common to Both Content and Framing
    // -------------------------------------------------------------------------
    /// Static fallback byte ordering mode (`dfdl:byteOrder`).
    pub byte_order: ByteOrder,
    /// Pre-compiled byte order property (`Constant(ByteOrder)` or pre-compiled `Expression`).
    pub byte_order_prop: DfdlProp<ByteOrder>,
    /// Bit ordering mode (`dfdl:bitOrder`).
    pub bit_order: BitOrder,
    /// Static fallback character encoding for textual scalars (`dfdl:encoding`).
    pub encoding: crate::encoding::EncodingKind,
    /// Pre-compiled character encoding property (`Constant(EncodingKind)` or pre-compiled `Expression`).
    pub encoding_prop: DfdlProp<crate::encoding::EncodingKind>,
    /// Pre-computed character bits for sub-byte encodings (e.g. 1-7 bits), or None if standard/byte-aligned.
    pub encoding_char_bits: Option<usize>,
    /// Pre-computed mandatory character alignment in bits.
    pub encoding_unit_bits: usize,
    /// DFDL encodingErrorPolicy is `error` (default `false`, i.e. `replace`).
    pub encoding_error_policy_error: bool,
    /// Whether `encodingErrorPolicy` is explicitly defined in the property chain (default `true`
    /// so hand-built properties are never reported as missing).
    pub encoding_error_policy_defined: bool,
    /// DFDL ignoreCase property (`dfdl:ignoreCase`).
    pub ignore_case: bool,

    // -------------------------------------------------------------------------
    // §12.1–§12.2 Framing & Delimiter Properties
    // -------------------------------------------------------------------------
    /// Byte or bit alignment required before parsing term (`dfdl:alignment`).
    pub alignment: usize,
    /// Alignment units (Bytes or Bits) (`dfdl:alignmentUnits`).
    pub alignment_units: AlignmentUnits,
    /// Alignment kind (Automatic or Manual) (`dfdlx:alignmentKind`).
    pub alignment_kind: AlignmentKind,
    /// Number of bytes or bits to skip before alignment and initiator (`dfdl:leadingSkip`).
    pub leading_skip: usize,
    /// Number of bytes or bits to skip after terminator (`dfdl:trailingSkip`).
    pub trailing_skip: usize,
    /// Fill byte value for binary bitstream padding (`dfdl:fillByte`, default `0x00`).
    pub fill_byte: u8,
    /// Whether `dfdl:fillByte` was explicitly defined (default `true` for hand-built IR);
    /// unparsing that needs fill with an undefined property is a Schema Definition Error.
    pub fill_byte_defined: bool,
    /// Pre-compiled initiator property if specified (`dfdl:initiator`).
    pub initiator_prop: Option<DfdlProp<String>>,
    /// Pre-compiled terminator property if specified (`dfdl:terminator`).
    pub terminator_prop: Option<DfdlProp<String>>,
    /// DFDL documentFinalTerminatorCanBeMissing property (`dfdl:documentFinalTerminatorCanBeMissing`).
    pub document_final_terminator_can_be_missing: bool,
    /// DFDL emptyValueDelimiterPolicy property (`dfdl:emptyValueDelimiterPolicy`), default `both` (§12.3.4).
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    /// DFDL emptyElementParsePolicy property (treatAsEmpty or treatAsAbsent) (§9.4).
    pub empty_element_parse_policy: EmptyElementParsePolicy,

    // -------------------------------------------------------------------------
    // §12.3 Length Calculation Properties
    // -------------------------------------------------------------------------
    /// Length strategy (`dfdl:lengthKind`).
    pub length_kind: LengthKind,
    /// Explicit length in length units if known at compile time (`dfdl:length`).
    pub length: Option<usize>,
    /// Pre-compiled length property (`Constant(usize)` or pre-compiled `Expression`).
    pub length_prop: Option<DfdlProp<usize>>,
    /// Length units (Bytes, Bits, or Characters) (`dfdl:lengthUnits`).
    pub length_units: LengthUnits,
    /// Optional prefix length type descriptor if lengthKind="prefixed" (`dfdl:prefixLengthType`).
    pub prefix_length_type: Option<Box<PrefixLengthDescriptor>>,
    /// Whether prefix length includes prefix length itself (`dfdl:prefixIncludesPrefixLength`).
    pub prefix_includes_prefix_length: bool,

    // -------------------------------------------------------------------------
    // §13.1 Properties Common to All Simple Types
    // -------------------------------------------------------------------------
    /// Physical representation mode (`dfdl:representation`).
    pub representation: Representation,

    // -------------------------------------------------------------------------
    // §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
    // -------------------------------------------------------------------------
    /// DFDL textPadKind property (`dfdl:textPadKind`), default none (§13.2).
    pub text_pad_kind: TextPadKind,
    /// Text trimming strategy (None, Head, Tail, Both) (`dfdl:textTrimKind`).
    pub text_trim_kind: TextTrimKind,
    /// DFDL textOutputMinLength property (`dfdl:textOutputMinLength`), default 0 (§13.7.1.3).
    pub text_output_min_length: usize,
    /// Compiled DFDL escapeScheme definition if bound to this term (§13.2.1).
    pub escape_scheme: Option<Box<CompiledEscapeScheme>>,

    // -------------------------------------------------------------------------
    // §13.4 Properties Specific to String
    // -------------------------------------------------------------------------
    /// DFDL textStringJustification property (§13.2, default `Left`).
    pub text_string_justification: TextJustification,
    /// Single-character text padding character string (`dfdl:textStringPadCharacter`, default space `" "`).
    pub text_pad_char: String,
    /// DFDL truncateSpecifiedLengthString property (default `false`).
    pub truncate_specified_length_string: bool,

    // -------------------------------------------------------------------------
    // §13.5 Properties Specific to Number with Text or Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL decimalSigned property (`dfdl:decimalSigned`), default true (§13.5).
    pub decimal_signed: bool,

    // -------------------------------------------------------------------------
    // §13.6 Properties Specific to Number with Text Representation
    // -------------------------------------------------------------------------
    /// DFDL textNumberRep property (`dfdl:textNumberRep`), default standard (§13.6).
    pub text_number_rep: TextNumberRep,
    /// Text number check policy (Lax or Strict) (`dfdl:textNumberCheckPolicy`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// DFDL textNumberJustification property (§13.2, default `Right`).
    pub text_number_justification: TextJustification,
    /// Number base for textual integer representation (2, 8, 10, 16; default 10) (`dfdl:textStandardBase`).
    pub text_standard_base: u32,
    /// Boxed cold text-number pattern, separators, rounding, pad character, NaN/Inf/Zero rep, and zoned sign properties (§13.6).
    pub text_number_extras: Option<Box<TextNumberExtras>>,

    // -------------------------------------------------------------------------
    // §13.7 Properties Specific to Number with Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL binaryNumberRep property (binary, packed, bcd, ibm4690Packed).
    pub binary_number_rep: BinaryNumberRep,
    /// DFDL binaryDecimalVirtualPoint property (default 0).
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
    /// Nil value representation strategy (LiteralValue, LiteralCharacter, LogicalValue) (`dfdl:nilKind`).
    pub nil_kind: NilKind,
    /// Pre-compiled nil value property (`dfdl:nilValue`).
    pub nil_value_prop: Option<DfdlProp<String>>,
    /// Delimiter policy for nil representation (`dfdl:nilValueDelimiterPolicy`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,

    // -------------------------------------------------------------------------
    // §14 Sequence Group Properties
    // -------------------------------------------------------------------------
    /// Sequence ordering strategy (Ordered or Unordered) (`dfdl:sequenceKind`, §14.3).
    pub sequence_kind: SequenceKind,
    /// Pre-compiled sequence separator property if specified (`dfdl:separator`).
    pub separator_prop: Option<DfdlProp<String>>,
    /// Separator position strategy (Infix, Prefix, Postfix) (`dfdl:separatorPosition`).
    pub separator_position: SeparatorPosition,
    /// Separator suppression policy for empty elements (`dfdl:separatorSuppressionPolicy`).
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Initiated content policy for sequence/choice (`dfdl:initiatedContent`).
    pub initiated_content: bool,
    /// Indicates if term is inside a hidden group and suppressed from public infoset (§14.2).
    pub is_hidden: bool,

    // -------------------------------------------------------------------------
    // §15 Choice Group Properties
    // -------------------------------------------------------------------------
    /// Choice length strategy (Implicit or Explicit) (`dfdl:choiceLengthKind`).
    pub choice_length_kind: LengthKind,
    /// Choice explicit length in bytes (DFDL §15.1.2: `dfdl:choiceLength`).
    pub choice_length: Option<usize>,
    /// Optional choice dispatch key expression string (`dfdl:choiceDispatchKey`) (§15).
    pub choice_dispatch_key: Option<String>,
    /// Pre-compiled choice dispatch key expression AST.
    pub choice_dispatch_key_ast: Option<Box<crate::expr::ast::ExprAst>>,
    /// Optional choice branch key string (`dfdl:choiceBranchKey`) (§15).
    pub choice_branch_key: Option<String>,
    /// Optional choice branch key ranges string (`dfdlx:choiceBranchKeyRanges`).
    pub choice_branch_key_ranges: Option<String>,

    // -------------------------------------------------------------------------
    // §16 Arrays and Optional Elements
    // -------------------------------------------------------------------------
    /// Occurs count strategy (Fixed, Parsed, Expression, StopValue) (`dfdl:occursCountKind`).
    pub occurs_count_kind: OccursCountKind,
    /// Pre-compiled occurs count property (`Constant(usize)` or pre-compiled `Expression`).
    pub occurs_count_prop: Option<DfdlProp<usize>>,

    // -------------------------------------------------------------------------
    // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
    // -------------------------------------------------------------------------
    /// Pre-compiled input value calculation property (`dfdl:inputValueCalc`).
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    /// Pre-compiled output value calculation property (`dfdl:outputValueCalc`).
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    /// Assertions attached to this term.
    pub asserts: Vec<CompiledAssert>,
    /// Optional choice branch discriminator expression string if specified.
    pub discriminator: Option<String>,
    /// Pre-compiled choice branch discriminator expression AST.
    pub discriminator_ast: Option<Box<crate::expr::ast::ExprAst>>,
    /// Pre-compiled choice branch discriminator regular expression (if `discriminator_test_kind` is Pattern).
    pub discriminator_regex: Option<Box<crate::pattern::DfdlRegex>>,
    /// Test kind for discriminator (Expression or Pattern).
    pub discriminator_test_kind: TestKind,
    /// Optional failure message for discriminator.
    pub discriminator_message: Option<String>,
    /// Pre-compiled DFDL setVariable statements (`(var_name, Option<ExprAst>, raw_string)`).
    pub set_variables_compiled: Vec<(QName, Option<crate::expr::ExprAst>, String)>,
    /// Pre-compiled DFDL newVariableInstance statements (`(var_name, Option<ExprAst>, raw_string_opt)`).
    pub new_variable_instances_compiled: Vec<(QName, Option<crate::expr::ExprAst>, Option<String>)>,

    // -------------------------------------------------------------------------
    // Extensions (`dfdlx:`, `daf:`) & XSD Facets
    // -------------------------------------------------------------------------
    /// DFDL parse/unparse policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
    pub parse_unparse_policy: ParseUnparsePolicy,
    /// XSD Simple Type Restriction Facets.
    pub facets: SimpleTypeFacets,
    /// Boxed cold extension and rare framing properties (`dfdlx:layer`, `dfdlx:repType`, `hiddenGroupRef`, etc.).
    pub ext: Option<Box<ColdExtProperties>>,
    /// In-scope XML namespace prefix-to-URI bindings active for this term (§6.1, §18.4).
    pub in_scope_namespaces: Vec<(String, String)>,
    /// Whether this string element represents XML content (`dfdlx:runtimeProperties="stringAsXml=true"`).
    pub string_as_xml: bool,
}

impl ResolvedProperties {
    /// Returns the raw or constant `dfdl:initiator` string if defined.
    #[inline]
    #[must_use]
    pub fn initiator_str(&self) -> Option<&str> {
        self.initiator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:terminator` string if defined.
    #[inline]
    #[must_use]
    pub fn terminator_str(&self) -> Option<&str> {
        self.terminator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:separator` string if defined.
    #[inline]
    #[must_use]
    pub fn separator_str(&self) -> Option<&str> {
        self.separator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:nilValue` string if defined.
    #[inline]
    #[must_use]
    pub fn nil_value_str(&self) -> Option<&str> {
        self.nil_value_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:outputNewLine` string if defined.
    #[inline]
    #[must_use]
    pub fn output_new_line_str(&self) -> Option<&str> {
        self.output_new_line_prop().map(DfdlProp::as_str)
    }

    /// Returns pre-compiled `dfdl:outputNewLine` property if defined.
    #[inline]
    #[must_use]
    pub fn output_new_line_prop(&self) -> Option<&DfdlProp<String>> {
        self.ext.as_deref().and_then(|e| e.output_new_line_prop.as_ref())
    }

    /// Returns `dfdl:binaryPackedSignCodes`.
    #[inline]
    #[must_use]
    pub fn binary_packed_sign_codes(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.binary_packed_sign_codes.as_deref())
    }

    /// Returns `dfdlx:layer`.
    #[inline]
    #[must_use]
    pub fn layer(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.layer.as_deref())
    }

    /// Returns `dfdl:hiddenGroupRef`.
    #[inline]
    #[must_use]
    pub fn hidden_group_ref(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.hidden_group_ref.as_deref())
    }

    /// Returns `dfdlx:repType`.
    #[inline]
    #[must_use]
    pub fn rep_type(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.rep_type.as_deref())
    }

    /// Returns resolved `rep_simple_type` for `dfdlx:repType`.
    #[inline]
    #[must_use]
    pub fn rep_simple_type(&self) -> Option<DfdlSimpleType> {
        self.ext.as_deref().and_then(|e| e.rep_simple_type)
    }

    /// Returns raw unparsed `dfdl:fillByte` string if stored.
    #[inline]
    #[must_use]
    pub fn fill_byte_raw(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.fill_byte_raw.as_deref())
    }

    /// Returns `dfdl:lengthPattern` string if defined.
    #[inline]
    #[must_use]
    pub fn length_pattern(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.length_pattern.as_deref())
    }

    /// Returns pre-compiled regex for `dfdl:lengthPattern`.
    #[inline]
    #[must_use]
    pub fn length_pattern_regex(&self) -> Option<&Arc<crate::pattern::DfdlRegex>> {
        self.ext.as_deref().and_then(|e| e.length_pattern_regex.as_ref())
    }

    /// Returns `dfdl:useNilForDefault` (§13.16).
    #[inline]
    #[must_use]
    pub fn use_nil_for_default(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.use_nil_for_default)
    }

    /// Returns `dfdl:occursStopValue` (§16.1.5).
    #[inline]
    #[must_use]
    pub fn occurs_stop_value(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.occurs_stop_value.as_deref())
    }

    /// Returns `dfdl:utf16Width` (§11.1, default `Fixed`).
    #[inline]
    #[must_use]
    pub fn utf16_width(&self) -> super::enums::Utf16Width {
        self.ext.as_deref().map_or_else(Default::default, |e| e.utf16_width)
    }

    /// Returns `dfdl:binaryFloatRep` (§13.8, default `Ieee`).
    #[inline]
    #[must_use]
    pub fn binary_float_rep(&self) -> super::enums::BinaryFloatRep {
        self.ext.as_deref().map_or_else(Default::default, |e| e.binary_float_rep)
    }

    /// Returns the optional expression property for `dfdl:binaryFloatRep` (§13.8).
    #[inline]
    #[must_use]
    pub fn binary_float_rep_prop(&self) -> Option<&DfdlProp<super::enums::BinaryFloatRep>> {
        self.ext.as_deref().and_then(|e| e.binary_float_rep_prop.as_ref())
    }

    /// Returns `dfdl:binaryNumberCheckPolicy` (§13.7, default `Lax`).
    #[inline]
    #[must_use]
    pub fn binary_number_check_policy(&self) -> super::enums::BinaryNumberCheckPolicy {
        self.ext
            .as_deref()
            .map_or_else(Default::default, |e| e.binary_number_check_policy)
    }

    /// Returns the element's compiled XSD `fixed` constraint value if declared.
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&DfdlValue> {
        self.ext.as_deref().and_then(|e| e.fixed_value.as_ref())
    }

    /// Returns whether `dfdl:alignment` was specified as `"implicit"` (§12.1.1).
    #[inline]
    #[must_use]
    pub fn is_alignment_implicit(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.alignment_is_implicit)
    }

    /// Returns the unsignaled UTF width (`16` or `32`) if `encoding` is unsignaled `"UTF-16"`/`"UTF-32"` with dynamic `byteOrder`.
    #[inline]
    #[must_use]
    pub fn unsignaled_utf_bits(&self) -> u8 {
        self.ext.as_deref().map_or(0, |e| e.unsignaled_utf_bits)
    }

    /// Returns per-property lexical namespace bindings if the property originated in a different scope.
    #[inline]
    #[must_use]
    pub fn binding_namespaces(
        &self,
        key: impl Into<crate::expr::PropertyKeyName>,
    ) -> &[(String, String)] {
        let Some(ref ext) = self.ext else {
            return &self.in_scope_namespaces;
        };
        if ext.binding_ns_envs.is_empty() {
            return &self.in_scope_namespaces;
        }
        let prop_name = key.into();
        if let Some((_, ns)) = ext.binding_ns_envs.iter().find(|(k, _)| k == &prop_name) {
            return ns.as_slice();
        }
        &self.in_scope_namespaces
    }

    /// Returns the recorded 1-based XML source line for `key` if available.
    #[inline]
    #[must_use]
    pub fn binding_source_line(&self, key: impl Into<crate::expr::PropertyKeyName>) -> Option<u32> {
        let ext = self.ext.as_deref()?;
        if ext.binding_source_lines.is_empty() {
            return None;
        }
        let prop_name = key.into();
        ext.binding_source_lines
            .iter()
            .find(|(k, _)| k == &prop_name)
            .map(|(_, line)| *line)
    }

    /// Returns effective required alignment in bits (§12.1 / §12.1.1).
    ///
    /// When `alignment="implicit"`, uses the term/type's Table 14 implicit alignment bits
    /// directly without consulting `alignmentUnits` (so `leadingSkip`/`trailingSkip` retain
    /// their declared `alignmentUnits`).
    #[inline]
    #[must_use]
    pub fn alignment_in_bits(&self) -> usize {
        if let Some(ref ext) = self.ext {
            if ext.alignment_is_implicit && ext.implicit_alignment_bits > 0 {
                return ext.implicit_alignment_bits;
            }
        }
        match self.alignment_units {
            super::enums::AlignmentUnits::Bytes => self.alignment.saturating_mul(8),
            super::enums::AlignmentUnits::Bits => self.alignment,
        }
    }

    /// Returns whether a `lengthKind="prefixed"` element has any binary prefix
    /// (`prefixLengthType`) that inherits `byteOrder` from this component.
    #[inline]
    #[must_use]
    pub fn prefixed_inherits_byte_order(&self) -> bool {
        self.length_kind == super::enums::LengthKind::Prefixed
            && self
                .prefix_length_type
                .as_deref()
                .is_none_or(super::enums::PrefixLengthDescriptor::inherits_binary_byte_order)
    }

    /// Returns effective fixed string length under `dfdl:lengthKind="implicit"` (§12.3.3),
    /// preferring `xs:maxLength`, then `xs:length`.
    #[inline]
    #[must_use]
    pub fn implicit_string_length(&self) -> Option<usize> {
        if self.length_kind == super::enums::LengthKind::Implicit {
            self.facets.max_length.or(self.facets.length)
        } else {
            None
        }
    }

    /// Mutable accessor initializing boxed [`ColdExtProperties`] on demand.
    #[inline]
    pub fn ext_mut(&mut self) -> &mut ColdExtProperties {
        self.ext.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:calendarPattern` string if defined.
    #[inline]
    #[must_use]
    pub fn calendar_pattern_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_pattern_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarLanguage` string if defined.
    #[inline]
    #[must_use]
    pub fn calendar_language_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_language_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarTimeZone` string if defined.
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_time_zone_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns pre-compiled `dfdl:calendarPattern` property if set.
    #[inline]
    #[must_use]
    pub fn calendar_pattern_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_pattern_prop.as_ref())
    }

    /// Returns pre-compiled `dfdl:calendarPattern` IR if compiled at schema resolution time.
    #[inline]
    #[must_use]
    pub fn compiled_calendar_pattern(&self) -> Option<&super::CompiledCalendarPattern> {
        self.calendar
            .as_deref()
            .and_then(|c| c.compiled_calendar_pattern.as_ref())
    }

    /// Returns pre-compiled `dfdl:calendarLanguage` property if set.
    #[inline]
    #[must_use]
    pub fn calendar_language_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_language_prop.as_ref())
    }

    /// Returns pre-compiled `dfdl:calendarTimeZone` property if set.
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar.as_deref().and_then(|c| c.calendar_time_zone_prop.as_ref())
    }

    /// Returns `dfdl:calendarCheckPolicy` (defaults to `Lax`).
    #[inline]
    #[must_use]
    pub fn calendar_check_policy(&self) -> CalendarCheckPolicy {
        self.calendar
            .as_deref()
            .map_or_else(CalendarCheckPolicy::default, |c| c.calendar_check_policy)
    }

    /// Returns `dfdl:calendarFirstDayOfWeek`.
    #[inline]
    #[must_use]
    pub fn calendar_first_day_of_week(&self) -> CalendarFirstDayOfWeek {
        self.calendar
            .as_deref()
            .map_or_else(CalendarFirstDayOfWeek::default, |c| c.calendar_first_day_of_week)
    }

    /// Returns `dfdl:textCalendarJustification` (defaults to `Left`).
    #[inline]
    #[must_use]
    pub fn text_calendar_justification(&self) -> TextJustification {
        self.calendar
            .as_deref()
            .map_or(TextJustification::Left, |c| c.text_calendar_justification)
    }

    /// Returns `dfdl:textCalendarPadCharacter`.
    #[inline]
    #[must_use]
    pub fn text_calendar_pad_character(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.text_calendar_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryCalendarRep`.
    #[inline]
    #[must_use]
    pub fn binary_calendar_rep(&self) -> BinaryCalendarRep {
        self.calendar
            .as_deref()
            .map_or_else(BinaryCalendarRep::default, |c| c.binary_calendar_rep)
    }

    /// Returns `dfdl:binaryCalendarEpoch`.
    #[inline]
    #[must_use]
    pub fn binary_calendar_epoch(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.binary_calendar_epoch.as_deref())
    }

    /// Returns `dfdl:calendarDaysInFirstWeek` (`1..=7`, default `1`).
    #[inline]
    #[must_use]
    pub fn calendar_days_in_first_week(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(1, |c| c.calendar_days_in_first_week)
    }

    /// Returns `dfdl:calendarCenturyStart` (`0..=99`, default `53`).
    #[inline]
    #[must_use]
    pub fn calendar_century_start(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(53, |c| c.calendar_century_start)
    }

    /// Returns `dfdl:calendarObserveDST` (default `true`).
    #[inline]
    #[must_use]
    pub fn calendar_observe_dst(&self) -> bool {
        self.calendar
            .as_deref()
            .is_none_or(|c| c.calendar_observe_dst)
    }

    /// Returns whether `dfdl:calendarPatternKind` is `"explicit"` (default `false`).
    #[inline]
    #[must_use]
    pub fn calendar_pattern_kind_explicit(&self) -> bool {
        self.calendar
            .as_deref()
            .is_some_and(|c| c.calendar_pattern_kind_explicit)
    }

    /// Mutable accessor initializing boxed [`CalendarProperties`] on demand.
    #[inline]
    pub fn calendar_mut(&mut self) -> &mut CalendarProperties {
        self.calendar.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPadCharacter`.
    #[inline]
    #[must_use]
    pub fn text_number_pad_character(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pad_character.as_deref())
    }

    /// Returns `dfdl:textStandardNaNRep`.
    #[inline]
    #[must_use]
    pub fn text_standard_nan_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_nan_rep.as_deref())
    }

    /// Returns `dfdl:textStandardInfinityRep`.
    #[inline]
    #[must_use]
    pub fn text_standard_infinity_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_infinity_rep.as_deref())
    }

    /// Returns `dfdl:textStandardZeroRep`.
    #[inline]
    #[must_use]
    pub fn text_standard_zero_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_zero_rep.as_deref())
    }

    /// Returns `dfdl:textNumberRoundingMode` (defaults to `RoundHalfEven`).
    #[inline]
    #[must_use]
    pub fn text_number_rounding_mode(&self) -> TextNumberRoundingMode {
        self.text_number_extras
            .as_deref()
            .map_or(TextNumberRoundingMode::RoundHalfEven, |t| t.text_number_rounding_mode)
    }

    /// Returns `true` if `dfdl:textNumberRounding` is `explicit`.
    #[inline]
    #[must_use]
    pub fn text_number_rounding_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_number_rounding_explicit)
    }

    /// Returns `dfdl:textNumberRoundingIncrement`.
    #[inline]
    #[must_use]
    pub fn text_number_rounding_increment(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_rounding_increment.as_deref())
    }

    /// Returns `dfdl:textZonedSignStyle`.
    #[inline]
    #[must_use]
    pub fn text_zoned_sign_style(&self) -> TextZonedSignStyle {
        self.text_number_extras
            .as_deref()
            .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
    }

    /// Mutable accessor initializing boxed [`TextNumberExtras`] on demand.
    #[inline]
    pub fn text_number_extras_mut(&mut self) -> &mut TextNumberExtras {
        self.text_number_extras.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPattern`.
    #[inline]
    #[must_use]
    pub fn text_number_pattern(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pattern.as_deref())
    }

    /// Returns pre-compiled `dfdl:textNumberPattern` IR, if present.
    #[inline]
    #[must_use]
    pub fn compiled_number_pattern(&self) -> Option<&super::CompiledNumberPattern> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.compiled_number_pattern.as_ref())
    }

    /// Returns `dfdl:textStandardDecimalSeparator` property if `text_number_extras` is present.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_decimal_separator_prop)
    }

    /// Returns whether `dfdl:textStandardDecimalSeparator` was explicitly specified in schema.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_decimal_separator_explicit)
    }

    /// Returns `dfdl:textStandardGroupingSeparator` property if `text_number_extras` is present.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_grouping_separator_prop)
    }

    /// Returns whether `dfdl:textStandardGroupingSeparator` was explicitly specified in schema.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_grouping_separator_explicit)
    }

    /// Returns `dfdl:textStandardExponentRep` property if defined.
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_exponent_rep_prop.as_ref())
    }

    /// Returns the raw or constant `dfdl:textStandardExponentRep` string if defined.
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_str(&self) -> Option<&str> {
        self.text_standard_exponent_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns pre-compiled `dfdl:textBooleanTrueRep` property if defined.
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_true_rep_prop.as_ref())
    }

    /// Returns pre-compiled `dfdl:textBooleanFalseRep` property if defined.
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_false_rep_prop.as_ref())
    }

    /// Returns `dfdl:textBooleanJustification` (defaults to `Left`).
    #[inline]
    #[must_use]
    pub fn text_boolean_justification(&self) -> TextJustification {
        self.boolean
            .as_deref()
            .map_or(TextJustification::Left, |b| b.text_boolean_justification)
    }

    /// Returns `dfdl:textBooleanPadCharacter`.
    #[inline]
    #[must_use]
    pub fn text_boolean_pad_character(&self) -> Option<&str> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryBooleanTrueRep` (defaults to `NotSpecified`).
    #[inline]
    #[must_use]
    pub fn binary_boolean_true_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_true_rep)
    }

    /// Returns `dfdl:binaryBooleanFalseRep` (defaults to `NotSpecified`).
    #[inline]
    #[must_use]
    pub fn binary_boolean_false_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| b.binary_boolean_false_rep)
    }

    /// Mutable accessor initializing boxed [`BooleanProperties`] on demand.
    #[inline]
    pub fn boolean_mut(&mut self) -> &mut BooleanProperties {
        self.boolean.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:textBooleanTrueRep` string if defined.
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_str(&self) -> Option<&str> {
        self.text_boolean_true_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:textBooleanFalseRep` string if defined.
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_str(&self) -> Option<&str> {
        self.text_boolean_false_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:inputValueCalc` expression string if defined.
    #[inline]
    #[must_use]
    pub fn input_value_calc_str(&self) -> Option<&str> {
        self.input_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:outputValueCalc` expression string if defined.
    #[inline]
    #[must_use]
    pub fn output_value_calc_str(&self) -> Option<&str> {
        self.output_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw dynamic `dfdl:length` expression string if defined.
    #[inline]
    #[must_use]
    pub fn length_expr_str(&self) -> Option<&str> {
        self.length_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:occursCount` expression string if defined.
    #[inline]
    #[must_use]
    pub fn occurs_count_expr_str(&self) -> Option<&str> {
        self.occurs_count_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:byteOrder` expression string if defined.
    #[inline]
    #[must_use]
    pub fn byte_order_expr_str(&self) -> Option<&str> {
        self.byte_order_prop.raw_expr()
    }

    /// Returns the raw or constant `dfdl:textStandardDecimalSeparator` string.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(".", |t| t.text_standard_decimal_separator_prop.as_str())
    }

    /// Returns the raw or constant `dfdl:textStandardGroupingSeparator` string.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(",", |t| t.text_standard_grouping_separator_prop.as_str())
    }

    /// Returns the active text justification for the given DFDL value (§13.2).
    #[inline]
    #[must_use]
    pub fn text_justification_for_value(&self, val: &crate::infoset::value::DfdlValue) -> TextJustification {
        match val {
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
            crate::infoset::value::DfdlValue::Boolean(_) => self.text_boolean_justification(),
            crate::infoset::value::DfdlValue::DateTime(_)
            | crate::infoset::value::DfdlValue::Date(_)
            | crate::infoset::value::DfdlValue::Time(_) => self.text_calendar_justification(),
            _ => self.text_string_justification,
        }
    }

    /// Resolves the effective [`TextTrimKind`] for `simple_type`, mapping [`TextTrimKind::PadChar`]
    /// to `Tail`, `Head`, or `Both` from the corresponding text justification property (DFDL §13.2).
    #[inline]
    #[must_use]
    pub fn effective_trim_kind(&self, simple_type: crate::infoset::DfdlSimpleType) -> TextTrimKind {
        match self.text_trim_kind {
            TextTrimKind::PadChar => {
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
                match just {
                    TextJustification::Left => TextTrimKind::Tail,
                    TextJustification::Right => TextTrimKind::Head,
                    TextJustification::Center => TextTrimKind::Both,
                    TextJustification::None => TextTrimKind::None,
                }
            }
            other => other,
        }
    }

    /// Formats an element [`QName`] using its explicit prefix or a matching prefix from `in_scope_namespaces`.
    #[must_use]
    pub fn is_blob(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.is_blob)
    }

    /// Formats an element [`QName`] using its explicit prefix or a matching prefix from `in_scope_namespaces`.
    #[must_use]
    pub fn format_element_qname(&self, name: &QName) -> String {
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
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

    /// Evaluates facets (or `stringAsXml`) against `val` and pushes formatted validation errors into `out`.
    /// Returns the number of validation diagnostics dropped if `out` could not grow.
    pub fn push_facet_validation_errors(
        &self,
        val: &DfdlValue,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> usize {
        let mut dropped = 0usize;
        let qname = self.format_element_qname(name);
        if self.string_as_xml {
            let msg = alloc::format!(
                "Validation Error: Element '{}' is a simple type and cannot contain XML element children (stringAsXml)",
                qname
            );
            if crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_err()
            {
                dropped = dropped.saturating_add(1);
            }
            return dropped;
        }
        let val_disp = alloc::format!("{}", val);
        for detail in self.facets.validate_value_all(val) {
            let msg = match byte_pos {
                Some(bp) => alloc::format!(
                    "Validation Error: element '{}' {} (Value '{}' of element '{}' is not valid) (at byte {})",
                    qname, detail, val_disp, qname, bp
                ),
                None => alloc::format!(
                    "Validation Error: element '{}' {} (Value '{}' of element '{}' is not valid)",
                    qname, detail, val_disp, qname
                ),
            };
            if crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_err()
            {
                dropped = dropped.saturating_add(1);
            }
        }
        dropped
    }

    /// Validates `val` against `xs:element/@fixed` when present and pushes a
    /// `Validation` error into `out` on mismatch. Returns `false` if the diagnostic could not be appended.
    pub fn push_fixed_value_validation_error(
        &self,
        val: &DfdlValue,
        st: crate::infoset::DfdlSimpleType,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        let Some(fixed) = self.fixed_value() else {
            return true;
        };
        if crate::kernel::shared::coercion::dfdl_values_logically_equal(
            val, fixed, st, false,
        ) {
            return true;
        }
        let qname = self.format_element_qname(name);
        let msg = match byte_pos {
            Some(bp) => alloc::format!(
                "Validation Error: element '{}' value '{}' does not match fixed value '{}' (at byte {})",
                qname, val, fixed, bp
            ),
            None => alloc::format!(
                "Validation Error: element '{}' value '{}' does not match fixed value '{}'",
                qname, val, fixed
            ),
        };
        crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg)).is_ok()
    }

    /// Resolves a DFDL property value by name for `dfdl:property($propertyName)` (§18.5.3).
    ///
    /// Returns raw `{ ... }` expression text when the property is dynamic so the evaluator can
    /// interpret it in scope, or `SchemaDefinition` when `prop_name` is unknown or undefined.
    pub fn lookup_dfdl_property(&self, prop_name: &str) -> DFDLResult<alloc::borrow::Cow<'_, str>> {
        use alloc::borrow::Cow;
        use crate::expr::properties::keys::PropertyKey;

        let sde = || {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is not defined on this schema component",
                prop_name
            );
            DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
        };
        let yes_no = |b: bool| Cow::Borrowed(if b { "yes" } else { "no" });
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
    /// as [`DfdlProp::Expression`], avoiding re-parsing already-unescaped `{{` constants.
    pub(crate) fn lookup_dfdl_property_ast(
        &self,
        prop_name: &str,
    ) -> Option<&crate::expr::ast::ExprAst> {
        use crate::expr::properties::keys::PropertyKey;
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
            _ => None,
        }
    }
}

impl Default for ResolvedProperties {
    fn default() -> Self {
        Self {
            // §11 Content & Framing Common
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
            // §12.1–§12.2 Framing & Delimiters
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
            // §13.4 Properties Specific to String
            text_string_justification: TextJustification::Left,
            text_pad_char: String::from(" "),
            truncate_specified_length_string: false,
            // §13.5 Properties Specific to Number with Text or Binary Representation
            decimal_signed: true,
            // §13.6 Properties Specific to Number with Text Representation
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
