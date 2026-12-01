//! Pre-compiled property wrappers (`DfdlProp`), `ResolvedProperties`, and `SimpleTypeFacets`.

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::enums::*;
use super::escape::CompiledEscapeScheme;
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
    ///   into an [`ExprAst`] immediately using [`crate::expr::parse_expr`].
    ///   If the expression evaluates to a constant literal at compile time, it is folded to `Constant(T)`.
    /// - If `raw` starts with `{{`, it is treated as an escaped literal `{` and passed to `convert_const`.
    /// - Otherwise, `convert_const` converts the static string into `T`.
    pub fn parse_with<F>(raw: &str, convert_const: F) -> DFDLResult<Self>
    where
        F: FnOnce(&str) -> DFDLResult<T>,
    {
        let trimmed = raw.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') && !trimmed.starts_with("{{") {
            let expr_body = trimmed
                .get(1..trimmed.len().saturating_sub(1))
                .unwrap_or("")
                .trim();
            let ast = crate::expr::parse_expr(expr_body)?;
            Ok(Self::Expression(Box::new(DfdlPropExpr {
                raw: String::from(raw),
                ast,
            })))
        } else if let Some(stripped) = trimmed.strip_prefix("{{") {
            let unescaped = alloc::format!("{{{stripped}");
            let val = convert_const(&unescaped)?;
            Ok(Self::Constant(val))
        } else {
            let val = convert_const(raw)?;
            Ok(Self::Constant(val))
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
}

impl Default for CalendarProperties {
    fn default() -> Self {
        Self {
            calendar_pattern_prop: None,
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
        }
    }
}

/// Cold text-number pattern, separator, rounding, special representations, and zoned sign properties (§13.6),
/// boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextNumberExtras {
    /// Optional text number pattern (ICU DecimalFormat pattern string) (`dfdl:textNumberPattern`).
    pub text_number_pattern: Option<String>,
    /// Pre-compiled decimal separator property (default `"."`).
    pub text_standard_decimal_separator_prop: DfdlProp<String>,
    /// Pre-compiled grouping separator property (default `","`).
    pub text_standard_grouping_separator_prop: DfdlProp<String>,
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
    /// DFDL textZonedSignStyle property (`dfdl:textZonedSignStyle`), default asciiStandard (§13.7.3).
    pub text_zoned_sign_style: TextZonedSignStyle,
}

impl Default for TextNumberExtras {
    fn default() -> Self {
        Self {
            text_number_pattern: None,
            text_standard_decimal_separator_prop: DfdlProp::constant(String::from(".")),
            text_standard_grouping_separator_prop: DfdlProp::constant(String::from(",")),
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

/// Cold extension and rare framing properties, boxed inside [`ResolvedProperties`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColdExtProperties {
    /// DFDL binaryPackedSignCodes property (`dfdl:binaryPackedSignCodes`).
    pub binary_packed_sign_codes: Option<String>,
    /// DFDL extension layer transform name (`dfdlx:layer` or `dfdlx:layerTransform`).
    pub layer: Option<String>,
    /// Optional hidden group reference string (`dfdl:hiddenGroupRef`).
    pub hidden_group_ref: Option<String>,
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
    /// DFDL decimalSigned property (`dfdl:decimalSigned`), default true (§13.7.2).
    pub decimal_signed: bool,

    // -------------------------------------------------------------------------
    // §13.6 Properties Specific to Number with Text Representation
    // -------------------------------------------------------------------------
    /// DFDL textNumberRep property (`dfdl:textNumberRep`), default standard (§13.7.2).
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
    /// In-scope XML namespace prefix-to-URI bindings active for this term (§23.1).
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

    /// Returns `dfdl:textStandardDecimalSeparator` property if `text_number_extras` is present.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_decimal_separator_prop)
    }

    /// Returns `dfdl:textStandardGroupingSeparator` property if `text_number_extras` is present.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_grouping_separator_prop)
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
    pub fn push_facet_validation_errors(
        &self,
        val: &DfdlValue,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) {
        let qname = self.format_element_qname(name);
        if self.string_as_xml {
            let msg = alloc::format!(
                "Validation Error: Element '{}' is a simple type and cannot contain XML element children (stringAsXml)",
                qname
            );
            let _ = crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg));
            return;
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
            let _ = crate::util::try_push(out, DFDLError::new(DFDLErrorKind::Validation, &msg));
        }
    }
}

/// XSD Simple Type Facet Restrictions (§5.2, §15.2).
#[derive(Debug, Clone, Default)]
pub struct SimpleTypeFacets {
    /// xs:minInclusive value string.
    pub min_inclusive: Option<String>,
    /// xs:maxInclusive value string.
    pub max_inclusive: Option<String>,
    /// xs:minExclusive value string.
    pub min_exclusive: Option<String>,
    /// xs:maxExclusive value string.
    pub max_exclusive: Option<String>,
    /// xs:pattern regular expression string.
    pub pattern: Option<String>,
    /// Pre-compiled XSD `xs:pattern` facet regex for zero-recompile validation.
    pub compiled_pattern: Option<Arc<crate::pattern::DfdlRegex>>,
    /// xs:enumeration allowed value strings.
    pub enumeration: Vec<String>,
    /// xs:minLength constraint.
    pub min_length: Option<usize>,
    /// xs:maxLength constraint.
    pub max_length: Option<usize>,
    /// xs:length constraint.
    pub length: Option<usize>,
    /// xs:totalDigits constraint.
    pub total_digits: Option<usize>,
    /// xs:fractionDigits constraint.
    pub fraction_digits: Option<usize>,
    /// DFDL extension repValues mapping: (logical_value, canonical_rep_value).
    pub rep_values: Vec<(String, String)>,
    /// Pre-compiled numeric repValues mapping sorted by wire integer: (wire_integer, logical_value).
    pub rep_values_numeric: Vec<(i64, String)>,
    /// Member simple-type facets when this type is derived from `xs:union` (must satisfy >= 1).
    pub union_members: Vec<SimpleTypeFacets>,
}

impl PartialEq for SimpleTypeFacets {
    fn eq(&self, other: &Self) -> bool {
        self.min_inclusive == other.min_inclusive
            && self.max_inclusive == other.max_inclusive
            && self.min_exclusive == other.min_exclusive
            && self.max_exclusive == other.max_exclusive
            && self.pattern == other.pattern
            && self.enumeration == other.enumeration
            && self.min_length == other.min_length
            && self.max_length == other.max_length
            && self.length == other.length
            && self.total_digits == other.total_digits
            && self.fraction_digits == other.fraction_digits
            && self.rep_values == other.rep_values
            && self.rep_values_numeric == other.rep_values_numeric
            && self.union_members == other.union_members
    }
}

impl Eq for SimpleTypeFacets {}

impl SimpleTypeFacets {
    /// Checks whether `val` satisfies all defined facets.
    #[must_use]
    pub fn validate_value(&self, val: &DfdlValue) -> bool {
        self.validate_value_all(val).is_empty()
    }

    /// Checks whether `val` satisfies all defined facets and returns all failure descriptions.
    pub fn validate_value_all(&self, val: &DfdlValue) -> Vec<String> {
        let mut errors = Vec::new();
        let pua_str;
        let str_rep = match val {
            DfdlValue::String(s) => {
                pua_str = crate::util::remap_raw_chars_to_pua(s);
                &pua_str
            }
            _ => {
                pua_str = alloc::format!("{}", val);
                &pua_str
            }
        };

        if let Some(ref pattern) = self.pattern {
            // W3C XML Schema 1.0 Part 2 §4.3.4 (Pattern Facet):
            // Matches the entire literal representation and disallows lookarounds/backreferences.
            let fallback_re;
            let compiled_re = if let Some(ref cached) = self.compiled_pattern {
                Some(cached.as_ref())
            } else if let Ok(re) = crate::pattern::DfdlRegex::new_xsd_pattern(pattern) {
                fallback_re = re;
                Some(&fallback_re)
            } else {
                None
            };
            if let Some(re) = compiled_re {
                if !re.is_full_match(str_rep) {
                    errors.push(alloc::format!(
                        "failed facet checks due to: facet pattern match failed for '{}' - Value '{}' is not facet-valid with respect to pattern '{}'",
                        pattern,
                        str_rep,
                        pattern
                    ));
                }
            } else {
                errors.push(alloc::format!(
                    "failed facet checks due to invalid facet pattern: {}",
                    pattern
                ));
            }
        }

        if !self.enumeration.is_empty() {
            let clean_val = str_rep.trim();
            if !self.enumeration.iter().any(|e| e.trim() == clean_val) {
                let pipe_joined = self.enumeration.join("|");
                let comma_joined = self.enumeration.join(", ");
                errors.push(alloc::format!(
                    "failed facet checks due to: facet enumeration(s) ({}) - Value '{}' is not facet-valid with respect to enumeration '[{}]'. It must be a value from the enumeration.",
                    pipe_joined,
                    clean_val,
                    comma_joined
                ));
            }
        }

        let actual_len = match val {
            DfdlValue::HexBinary(b) => b.len(),
            DfdlValue::String(s) => s.chars().count(),
            _ => str_rep.chars().count(),
        };

        if let Some(expected_len) = self.length {
            if actual_len != expected_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet length ({}) - Value '{}' with length = '{}' is not facet-valid with respect to length '{}'",
                    expected_len,
                    str_rep,
                    actual_len,
                    expected_len
                ));
            }
        }

        if let Some(min_len) = self.min_length {
            if actual_len < min_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet minLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to minLength '{}'",
                    min_len,
                    str_rep,
                    actual_len,
                    min_len
                ));
            }
        }

        if let Some(max_len) = self.max_length {
            if actual_len > max_len {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet maxLength ({}) - Value '{}' with length = '{}' is not facet-valid with respect to maxLength '{}'",
                    max_len,
                    str_rep,
                    actual_len,
                    max_len
                ));
            }
        }

        if let Some(total_digits) = self.total_digits {
            let count = if let Some(dot_idx) = str_rep.find('.') {
                let int_part = str_rep
                    .get(..dot_idx)
                    .unwrap_or("")
                    .trim_start_matches('-')
                    .trim_start_matches('+')
                    .trim_start_matches('0');
                let frac_part = str_rep
                    .get(dot_idx.saturating_add(1)..)
                    .unwrap_or("")
                    .trim_end_matches('0');
                let int_count = int_part.chars().filter(|c| c.is_ascii_digit()).count();
                let frac_count = frac_part.chars().filter(|c| c.is_ascii_digit()).count();
                let total = int_count.saturating_add(frac_count);
                if total == 0 {
                    1
                } else {
                    total
                }
            } else {
                let digits_only: String = str_rep
                    .trim_start_matches('-')
                    .trim_start_matches('+')
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect();
                let clean_digits = digits_only.trim_start_matches('0');
                if clean_digits.is_empty() && !digits_only.is_empty() {
                    1
                } else {
                    clean_digits.len()
                }
            };
            if count > total_digits {
                errors.push(alloc::format!(
                    "failed facet checks due to: facet totalDigits ({}) - Value '{}' has {} total digits, number of total digits has been limited to {}. Value '{}' is not valid",
                    total_digits,
                    str_rep,
                    count,
                    total_digits,
                    str_rep
                ));
            }
        }

        if let Some(fraction_digits) = self.fraction_digits {
            if let Some(dot_idx) = str_rep.find('.') {
                let frac_start = dot_idx.saturating_add(1);
                let frac_part = str_rep
                    .get(frac_start..)
                    .unwrap_or("")
                    .trim_end_matches('0');
                let frac_count = frac_part.chars().filter(|c| c.is_ascii_digit()).count();
                if frac_count > fraction_digits {
                    errors.push(alloc::format!(
                        "failed facet checks due to: facet fractionDigits ({}) - number of fraction digits has been limited to {}, exceeded by value '{}', is not valid",
                        fraction_digits,
                        fraction_digits,
                        str_rep
                    ));
                }
            }
        }

        let num_opt = match val {
            DfdlValue::Int(n) => Some(*n as f64),
            DfdlValue::Long(n) => Some(*n as f64),
            DfdlValue::Short(n) => Some(*n as f64),
            DfdlValue::Byte(n) => Some(*n as f64),
            DfdlValue::UnsignedLong(n) => Some(*n as f64),
            DfdlValue::UnsignedInt(n) => Some(*n as f64),
            DfdlValue::UnsignedShort(n) => Some(*n as f64),
            DfdlValue::UnsignedByte(n) => Some(*n as f64),
            DfdlValue::Float(f) => Some(*f as f64),
            DfdlValue::Double(d) => Some(*d),
            DfdlValue::Decimal(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };

        if let Some(num) = num_opt {
            let is_float = matches!(val, DfdlValue::Float(_) | DfdlValue::Double(_));
            let fmt_num = if is_float {
                if num.is_nan() {
                    alloc::string::String::from("NaN")
                } else if num.is_infinite() {
                    if num.is_sign_negative() {
                        alloc::string::String::from("-INF")
                    } else {
                        alloc::string::String::from("INF")
                    }
                } else {
                    let s = alloc::format!("{}", num);
                    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                        alloc::format!("{}.0", s)
                    } else {
                        s
                    }
                }
            } else {
                alloc::format!("{}", num)
            };
            let fmt_bound = |raw: &str| -> String {
                let t = raw.trim();
                if is_float && !t.contains('.') && !t.contains('e') && !t.contains('E') && t.parse::<f64>().is_ok() {
                    alloc::format!("{}.0", t)
                } else {
                    alloc::string::String::from(t)
                }
            };
            let parse_bound = |s: &str| -> Option<f64> {
                let trimmed = s.trim();
                let clean = trimmed.strip_prefix('+').unwrap_or(trimmed);
                clean.parse::<f64>().ok()
            };

            if let Some(ref min_inc) = self.min_inclusive {
                if let Some(bound) = parse_bound(min_inc) {
                    if !matches!(
                        num.partial_cmp(&bound),
                        Some(core::cmp::Ordering::Greater | core::cmp::Ordering::Equal)
                    ) {
                        let b_disp = fmt_bound(min_inc);
                        errors.push(alloc::format!(
                            "failed facet checks due to: facet minInclusive ({}) - Value '{}' is not facet-valid with respect to minInclusive '{}'",
                            b_disp, fmt_num, b_disp
                        ));
                    }
                }
            }
            if let Some(ref max_inc) = self.max_inclusive {
                if let Some(bound) = parse_bound(max_inc) {
                    if !matches!(
                        num.partial_cmp(&bound),
                        Some(core::cmp::Ordering::Less | core::cmp::Ordering::Equal)
                    ) {
                        let b_disp = fmt_bound(max_inc);
                        errors.push(alloc::format!(
                            "failed facet checks due to: facet maxInclusive ({}) - Value '{}' is not facet-valid with respect to maxInclusive '{}'",
                            b_disp, fmt_num, b_disp
                        ));
                    }
                }
            }
            if let Some(ref min_exc) = self.min_exclusive {
                if let Some(bound) = parse_bound(min_exc) {
                    if !matches!(num.partial_cmp(&bound), Some(core::cmp::Ordering::Greater)) {
                        let b_disp = fmt_bound(min_exc);
                        errors.push(alloc::format!(
                            "failed facet checks due to: facet minExclusive ({}) - Value '{}' is not facet-valid with respect to minExclusive '{}'",
                            b_disp, fmt_num, b_disp
                        ));
                    }
                }
            }
            if let Some(ref max_exc) = self.max_exclusive {
                if let Some(bound) = parse_bound(max_exc) {
                    if !matches!(num.partial_cmp(&bound), Some(core::cmp::Ordering::Less)) {
                        let b_disp = fmt_bound(max_exc);
                        errors.push(alloc::format!(
                            "failed facet checks due to: facet maxExclusive ({}) - Value '{}' is not facet-valid with respect to maxExclusive '{}'",
                            b_disp, fmt_num, b_disp
                        ));
                    }
                }
            }
        } else if matches!(
            val,
            DfdlValue::String(_) | DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_)
        ) {
            let val_str = str_rep.trim();
            let is_cal = matches!(
                val,
                DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_)
            );
            let to_utc_ms = |raw: &str| -> Option<i64> {
                if !is_cal {
                    return None;
                }
                let normalized = match val {
                    DfdlValue::Date(_) if !raw.contains('T') => alloc::format!("{}T00:00:00", raw),
                    DfdlValue::Time(_) if !raw.contains('T') => alloc::format!("1970-01-01T{}", raw),
                    _ => alloc::string::String::from(raw),
                };
                let (wall_ms, tz) =
                    crate::kernel::parser::calendar::parse_xs_date_time_wall_ms(&normalized).ok()?;
                let offset_ms = if tz == "Z" || tz.is_empty() {
                    0i64
                } else if let Some(rest) = tz.strip_prefix('+') {
                    let (h, m) = rest.split_once(':')?;
                    let hh: i64 = h.parse().ok()?;
                    let mm: i64 = m.parse().ok()?;
                    hh.checked_mul(3600)?.checked_add(mm.checked_mul(60)?)?.checked_mul(1000)?
                } else if let Some(rest) = tz.strip_prefix('-') {
                    let (h, m) = rest.split_once(':')?;
                    let hh: i64 = h.parse().ok()?;
                    let mm: i64 = m.parse().ok()?;
                    hh.checked_mul(3600)?.checked_add(mm.checked_mul(60)?)?.checked_mul(1000)?.checked_neg()?
                } else {
                    0i64
                };
                // Shift from year 0000-01-01 epoch to Unix epoch 1970-01-01 (719,162 days).
                wall_ms.checked_sub(offset_ms)?.checked_sub(62_135_596_800_000)
            };
            let fmt_cal_bound = |facet_name: &str, bound: &str| -> String {
                if let Some(ms) = to_utc_ms(bound) {
                    alloc::format!(
                        "failed facet checks due to: facet {} ({}) ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                        facet_name,
                        ms,
                        bound,
                        val_str,
                        facet_name,
                        bound
                    )
                } else {
                    alloc::format!(
                        "failed facet checks due to: facet {} ({}) - Value '{}' is not facet-valid with respect to {} '{}'",
                        facet_name,
                        bound,
                        val_str,
                        facet_name,
                        bound
                    )
                }
            };
            let val_ms = to_utc_ms(val_str);
            let cmp_cal_or_str = |bound: &str| -> core::cmp::Ordering {
                if let (Some(vm), Some(bm)) = (val_ms, to_utc_ms(bound)) {
                    vm.cmp(&bm)
                } else {
                    val_str.cmp(bound)
                }
            };

            if let Some(ref min_inc) = self.min_inclusive {
                if cmp_cal_or_str(min_inc.trim()) == core::cmp::Ordering::Less {
                    errors.push(fmt_cal_bound("minInclusive", min_inc.trim()));
                }
            }
            if let Some(ref max_inc) = self.max_inclusive {
                if cmp_cal_or_str(max_inc.trim()) == core::cmp::Ordering::Greater {
                    errors.push(fmt_cal_bound("maxInclusive", max_inc.trim()));
                }
            }
            if let Some(ref min_exc) = self.min_exclusive {
                if cmp_cal_or_str(min_exc.trim()) != core::cmp::Ordering::Greater {
                    errors.push(fmt_cal_bound("minExclusive", min_exc.trim()));
                }
            }
            if let Some(ref max_exc) = self.max_exclusive {
                if cmp_cal_or_str(max_exc.trim()) != core::cmp::Ordering::Less {
                    errors.push(fmt_cal_bound("maxExclusive", max_exc.trim()));
                }
            }
        }

        if !self.union_members.is_empty()
            && !self.union_members.iter().any(|m| m.validate_value(val))
        {
            errors.push(alloc::format!(
                "Value '{}' is not one of the union members",
                str_rep
            ));
        }

        errors
    }

    /// Checks whether `val` satisfies all defined facets and returns a detailed `DFDLError` if invalid.
    pub fn validate_value_detailed(&self, val: &DfdlValue) -> DFDLResult<()> {
        let errs = self.validate_value_all(val);
        if errs.is_empty() {
            Ok(())
        } else {
            let msg = alloc::format!("Validation Error: {}", errs.join("; "));
            Err(DFDLError::new(DFDLErrorKind::Validation, &msg))
        }
    }

    /// Returns `true` if any facets are defined.
    #[must_use]
    pub fn has_facets(&self) -> bool {
        self.min_inclusive.is_some()
            || self.max_inclusive.is_some()
            || self.min_exclusive.is_some()
            || self.max_exclusive.is_some()
            || self.pattern.is_some()
            || !self.enumeration.is_empty()
            || self.min_length.is_some()
            || self.max_length.is_some()
            || self.length.is_some()
            || self.total_digits.is_some()
            || self.fraction_digits.is_some()
            || !self.union_members.is_empty()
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
            document_final_terminator_can_be_missing: true,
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
