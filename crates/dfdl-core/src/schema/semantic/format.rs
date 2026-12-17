//! Deduplicated text-format, binary-format, and rare framing extras plans lowered
//! into [`SemanticSchema`](super::lowering::SemanticSchema).
//!
//! Replaces cold HIR `ResolvedProperties` reads for text number/boolean/bidi formatting,
//! binary number/boolean parameters, and rare framing/property metadata across `expr/`,
//! `kernel/parser`, and `kernel/unparser`.

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;

use super::calendar::CalendarPlan;
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::pattern::DfdlRegex;
use crate::schema::ir::{
    AlignmentUnits, BinaryBooleanRep, BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep,
    CompiledNumberPattern, LengthKind, OccursCountKind, PrefixLengthDescriptor,
    ResolvedProperties, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    TextBidiProperties, TextJustification, TextNumberCheckPolicy, TextNumberRep,
    TextNumberRoundingMode, TextTrimKind, TextZonedSignStyle,
};

/// Compact index into [`SemanticSchema`]'s deduplicated [`TextFormatPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextFormatPlanId(pub u16);

impl TextFormatPlanId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into [`SemanticSchema`]'s deduplicated [`BinaryFormatPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BinaryFormatPlanId(pub u16);

impl BinaryFormatPlanId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into [`SemanticSchema`]'s deduplicated [`FramingExtrasPlan`] pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FramingExtrasId(pub u16);

impl FramingExtrasId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Lowered SIR text formatting plan for strings, text numbers, text booleans, and bidi (§13.2–§13.10).
#[derive(Debug, Clone, PartialEq)]
pub struct TextFormatPlan {
    /// Default single-character string padding (`dfdl:textStringPadCharacter`).
    pub text_pad_char: String,
    /// Justification mode for strings (`dfdl:textStringJustification`).
    pub text_string_justification: TextJustification,
    /// Text number representation (`standard` vs `zoned`) (`dfdl:textNumberRep`).
    pub text_number_rep: TextNumberRep,
    /// Strict vs lax text number parsing policy (`dfdl:textNumberCheckPolicy`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// Justification mode for text numbers (`dfdl:textNumberJustification`).
    pub text_number_justification: TextJustification,
    /// Number base (`2`, `8`, `10`, `16`) (`dfdl:textStandardBase`).
    pub text_standard_base: u32,
    /// Whether `dfdl:decimalSigned` is enabled (`"yes"`).
    pub decimal_signed: bool,
    /// Raw `dfdl:textNumberPattern` string, if defined.
    pub text_number_pattern: Option<String>,
    /// Pre-compiled `dfdl:textNumberPattern` IR parsed at schema build time.
    pub compiled_number_pattern: Option<CompiledNumberPattern>,
    /// Constant value or raw expression for `dfdl:textStandardDecimalSeparator` (default `"."`).
    pub text_standard_decimal_separator: String,
    /// Whether `dfdl:textStandardDecimalSeparator` was explicitly set in schema.
    pub text_standard_decimal_separator_explicit: bool,
    /// Constant value or raw expression for `dfdl:textStandardGroupingSeparator` (default `","`).
    pub text_standard_grouping_separator: String,
    /// Whether `dfdl:textStandardGroupingSeparator` was explicitly set in schema.
    pub text_standard_grouping_separator_explicit: bool,
    /// Constant value or raw expression for `dfdl:textStandardExponentRep`.
    pub text_standard_exponent_rep: Option<String>,
    /// Text number pad character (`dfdl:textNumberPadCharacter`).
    pub text_number_pad_character: Option<String>,
    /// Representation of IEEE NaN (`dfdl:textStandardNaNRep`).
    pub text_standard_nan_rep: Option<String>,
    /// Representation of IEEE Infinity (`dfdl:textStandardInfinityRep`).
    pub text_standard_infinity_rep: Option<String>,
    /// Representation of text zero (`dfdl:textStandardZeroRep`).
    pub text_standard_zero_rep: Option<String>,
    /// Text number rounding mode (§13.7.1.4).
    pub text_number_rounding_mode: TextNumberRoundingMode,
    /// Whether `dfdl:textNumberRounding` is `"explicit"` (`false` = `"pattern"`).
    pub text_number_rounding_explicit: bool,
    /// Explicit rounding increment string (`dfdl:textNumberRoundingIncrement`).
    pub text_number_rounding_increment: Option<String>,
    /// Zoned signed representation style (`dfdl:textZonedSignStyle`).
    pub text_zoned_sign_style: TextZonedSignStyle,
    /// Constant or raw expression for `dfdl:textBooleanTrueRep`.
    pub text_boolean_true_rep: Option<String>,
    /// Constant or raw expression for `dfdl:textBooleanFalseRep`.
    pub text_boolean_false_rep: Option<String>,
    /// Justification mode for text booleans (`dfdl:textBooleanJustification`).
    pub text_boolean_justification: TextJustification,
    /// Text boolean pad character (`dfdl:textBooleanPadCharacter`).
    pub text_boolean_pad_character: Option<String>,
    /// Optional DFDL §13.3 bidirectional text properties.
    pub text_bidi: Option<Box<TextBidiProperties>>,
}

impl Default for TextFormatPlan {
    fn default() -> Self {
        Self {
            text_pad_char: String::from(" "),
            text_string_justification: TextJustification::Left,
            text_number_rep: TextNumberRep::default(),
            text_number_check_policy: TextNumberCheckPolicy::Lax,
            text_number_justification: TextJustification::Right,
            text_standard_base: 10,
            decimal_signed: true,
            text_number_pattern: None,
            compiled_number_pattern: None,
            text_standard_decimal_separator: String::from("."),
            text_standard_decimal_separator_explicit: false,
            text_standard_grouping_separator: String::from(","),
            text_standard_grouping_separator_explicit: false,
            text_standard_exponent_rep: None,
            text_number_pad_character: None,
            text_standard_nan_rep: None,
            text_standard_infinity_rep: None,
            text_standard_zero_rep: None,
            text_number_rounding_mode: TextNumberRoundingMode::RoundHalfEven,
            text_number_rounding_explicit: false,
            text_number_rounding_increment: None,
            text_zoned_sign_style: TextZonedSignStyle::default(),
            text_boolean_true_rep: None,
            text_boolean_false_rep: None,
            text_boolean_justification: TextJustification::Left,
            text_boolean_pad_character: None,
            text_bidi: None,
        }
    }
}

impl TextFormatPlan {
    /// Lowers text-formatting fields from HIR `props`, returning `None` when all match defaults.
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        let extras = props.text_number_extras.as_deref();
        let boolean = props.boolean.as_deref();
        let text_bidi = props.ext.as_deref().and_then(|e| e.text_bidi.clone());
        let plan = Self {
            text_pad_char: props.text_pad_char.clone(),
            text_string_justification: props.text_string_justification,
            text_number_rep: props.text_number_rep,
            text_number_check_policy: props.text_number_check_policy,
            text_number_justification: props.text_number_justification,
            text_standard_base: props.text_standard_base,
            decimal_signed: props.decimal_signed,
            text_number_pattern: extras.and_then(|e| e.text_number_pattern.clone()),
            compiled_number_pattern: extras.and_then(|e| e.compiled_number_pattern.clone()),
            text_standard_decimal_separator: String::from(
                props.text_standard_decimal_separator_str(),
            ),
            text_standard_decimal_separator_explicit: extras
                .is_some_and(|e| e.text_standard_decimal_separator_explicit),
            text_standard_grouping_separator: String::from(
                props.text_standard_grouping_separator_str(),
            ),
            text_standard_grouping_separator_explicit: extras
                .is_some_and(|e| e.text_standard_grouping_separator_explicit),
            text_standard_exponent_rep: props.text_standard_exponent_rep_str().map(String::from),
            text_number_pad_character: extras.and_then(|e| e.text_number_pad_character.clone()),
            text_standard_nan_rep: extras.and_then(|e| e.text_standard_nan_rep.clone()),
            text_standard_infinity_rep: extras.and_then(|e| e.text_standard_infinity_rep.clone()),
            text_standard_zero_rep: extras.and_then(|e| e.text_standard_zero_rep.clone()),
            text_number_rounding_mode: props.text_number_rounding_mode(),
            text_number_rounding_explicit: props.text_number_rounding_explicit(),
            text_number_rounding_increment: extras
                .and_then(|e| e.text_number_rounding_increment.clone()),
            text_zoned_sign_style: props.text_zoned_sign_style(),
            text_boolean_true_rep: props.text_boolean_true_rep_str().map(String::from),
            text_boolean_false_rep: props.text_boolean_false_rep_str().map(String::from),
            text_boolean_justification: props.text_boolean_justification(),
            text_boolean_pad_character: boolean
                .and_then(|b| b.text_boolean_pad_character.clone()),
            text_bidi,
        };
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }

    /// Returns the active text justification for `val` from lowered SIR format plans (§13.2).
    #[inline]
    #[must_use]
    pub fn text_justification_for_value(
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        val: &DfdlValue,
    ) -> TextJustification {
        match val {
            DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
            | DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Decimal(_) => {
                tf.map_or(TextJustification::Right, |t| t.text_number_justification)
            }
            DfdlValue::Boolean(_) => {
                tf.map_or(TextJustification::Left, |t| t.text_boolean_justification)
            }
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
                cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
            }
            _ => tf.map_or(TextJustification::Left, |t| t.text_string_justification),
        }
    }

    /// Resolves effective [`TextTrimKind`] for `simple_type` from lowered SIR format plans (§13.2).
    #[inline]
    #[must_use]
    pub fn effective_trim_kind(
        trim_kind: TextTrimKind,
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
    ) -> TextTrimKind {
        match trim_kind {
            TextTrimKind::PadChar => {
                let just = if simple_type.is_numeric() {
                    tf.map_or(TextJustification::Right, |t| t.text_number_justification)
                } else if matches!(
                    simple_type,
                    DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                ) {
                    cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
                } else if simple_type == DfdlSimpleType::Boolean {
                    tf.map_or(TextJustification::Left, |t| t.text_boolean_justification)
                } else {
                    tf.map_or(TextJustification::Left, |t| t.text_string_justification)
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
}

/// Lowered SIR binary number and binary boolean formatting plan (§13.5, §13.7, §13.8, §13.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryFormatPlan {
    /// Physical binary integer/decimal encoding (`binary`, `packed`, `bcd`, `ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// Virtual decimal scale (`dfdl:binaryDecimalVirtualPoint`).
    pub binary_decimal_virtual_point: i32,
    /// Whether `dfdl:decimalSigned` is enabled (`"yes"`).
    pub decimal_signed: bool,
    /// IEEE vs IBM floating-point representation (`dfdl:binaryFloatRep`).
    pub binary_float_rep: BinaryFloatRep,
    /// Raw expression string when `dfdl:binaryFloatRep` is dynamic.
    pub binary_float_rep_raw: Option<String>,
    /// Packed/BCD nibble sign policy (`dfdl:binaryNumberCheckPolicy`).
    pub binary_number_check_policy: BinaryNumberCheckPolicy,
    /// Custom packed decimal sign nibbles (`dfdl:binaryPackedSignCodes`).
    pub binary_packed_sign_codes: Option<String>,
    /// Binary representation for logical `true` (`dfdl:binaryBooleanTrueRep`).
    pub binary_boolean_true_rep: BinaryBooleanRep,
    /// Binary representation for logical `false` (`dfdl:binaryBooleanFalseRep`).
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

impl Default for BinaryFormatPlan {
    fn default() -> Self {
        Self {
            binary_number_rep: BinaryNumberRep::default(),
            binary_decimal_virtual_point: 0,
            decimal_signed: true,
            binary_float_rep: BinaryFloatRep::default(),
            binary_float_rep_raw: None,
            binary_number_check_policy: BinaryNumberCheckPolicy::default(),
            binary_packed_sign_codes: None,
            binary_boolean_true_rep: BinaryBooleanRep::NotSpecified,
            binary_boolean_false_rep: BinaryBooleanRep::NotSpecified,
        }
    }
}

impl BinaryFormatPlan {
    /// Lowers binary formatting fields from HIR `props`, returning `None` when all match defaults.
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        let binary_float_rep_raw = props
            .binary_float_rep_prop()
            .and_then(|p| p.raw_expr())
            .map(String::from);
        let plan = Self {
            binary_number_rep: props.binary_number_rep,
            binary_decimal_virtual_point: props.binary_decimal_virtual_point,
            decimal_signed: props.decimal_signed,
            binary_float_rep: props.binary_float_rep(),
            binary_float_rep_raw,
            binary_number_check_policy: props.binary_number_check_policy(),
            binary_packed_sign_codes: props.binary_packed_sign_codes().map(String::from),
            binary_boolean_true_rep: props.binary_boolean_true_rep(),
            binary_boolean_false_rep: props.binary_boolean_false_rep(),
        };
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }
}

/// Lowered rare framing, delimiter raw strings, layer/prefix, and property-introspection metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct FramingExtrasPlan {
    /// Declared `dfdl:alignment` value in [`Self::alignment_units`].
    pub alignment: usize,
    /// Declared `dfdl:alignmentUnits` (`bytes` or `bits`).
    pub alignment_units: AlignmentUnits,
    /// Whether `dfdl:alignment="implicit"` was specified.
    pub alignment_is_implicit: bool,
    /// Declared `dfdl:leadingSkip` in [`Self::alignment_units`].
    pub leading_skip: usize,
    /// Declared `dfdl:trailingSkip` in [`Self::alignment_units`].
    pub trailing_skip: usize,
    /// Whether `dfdl:encodingErrorPolicy` was explicitly defined (`dfdl:property` check).
    pub encoding_error_policy_defined: bool,
    /// Raw `{ expr }` expression for `dfdl:byteOrder`, if dynamic.
    pub byte_order_raw: Option<String>,
    /// Raw `{ expr }` expression for `dfdl:encoding`, if dynamic.
    pub encoding_raw: Option<String>,
    /// Raw unparsed `dfdl:fillByte` string for dynamic-encoding validation and `dfdl:property`.
    pub fill_byte_raw: Option<String>,
    /// Constant or raw `{ expr }` specification for `dfdl:initiator`.
    pub initiator_raw: Option<String>,
    /// Constant or raw `{ expr }` specification for `dfdl:terminator`.
    pub terminator_raw: Option<String>,
    /// Constant or raw `{ expr }` specification for `dfdl:separator`.
    pub separator_raw: Option<String>,
    /// Constant or raw `{ expr }` specification for `dfdl:outputNewLine`.
    pub output_new_line: Option<String>,
    /// Raw `{ expr }` expression for `dfdl:length`, if dynamic.
    pub length_raw: Option<String>,
    /// Constant `dfdl:length` stored on `length_prop` when defined.
    pub length_prop_constant: Option<usize>,
    /// Raw regex string for `dfdl:lengthPattern`.
    pub length_pattern: Option<String>,
    /// Pre-compiled DFDL Section 19 regular expression for `dfdl:lengthPattern`.
    pub length_pattern_regex: Option<Arc<DfdlRegex>>,
    /// Compiled prefix-length descriptor for `dfdl:lengthKind="prefixed"`.
    pub prefix_length_type: Option<Box<PrefixLengthDescriptor>>,
    /// Whether the prefix header length includes itself (`dfdl:prefixIncludesPrefixLength`).
    pub prefix_includes_prefix_length: bool,
    /// Declared `dfdl:hiddenGroupRef` target string.
    pub hidden_group_ref: Option<String>,
    /// Declared `dfdl:escapeSchemeRef` QName string.
    pub escape_scheme_ref: Option<String>,
    /// Declared `dfdlx:layer` / `dfdlx:layerTransform` name.
    pub layer: Option<String>,
    /// Declared `dfdlx:repType` QName string.
    pub rep_type: Option<String>,
    /// Resolved `dfdlx:repType` primitive simple type.
    pub rep_simple_type: Option<DfdlSimpleType>,
    /// `true` when `dfdlx:objectKind="bytes"` (blob element).
    pub is_blob: bool,
    /// `true` when `dfdl:useNilForDefault="yes"`.
    pub use_nil_for_default: bool,
    /// Declared `dfdl:sequenceKind`.
    pub sequence_kind: SequenceKind,
    /// Declared `dfdl:separatorPosition`.
    pub separator_position: SeparatorPosition,
    /// Declared `dfdl:separatorSuppressionPolicy`.
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Declared `dfdl:initiatedContent`.
    pub initiated_content: bool,
    /// Declared `dfdl:choiceLengthKind`.
    pub choice_length_kind: LengthKind,
    /// Declared constant `dfdl:choiceLength` in bytes.
    pub choice_length: Option<usize>,
    /// Declared `dfdl:choiceDispatchKey` specification string.
    pub choice_dispatch_key: Option<String>,
    /// Declared `dfdl:choiceBranchKey` whitespace-separated key list.
    pub choice_branch_key: Option<String>,
    /// Declared `dfdl:occursCountKind`.
    pub occurs_count_kind: OccursCountKind,
    /// Constant `dfdl:occursCount` when specified as a static integer.
    pub occurs_count_constant: Option<usize>,
    /// Raw `{ expr }` expression for `dfdl:occursCount`, if dynamic.
    pub occurs_count_raw: Option<String>,
    /// Whitespace-separated stop values for `dfdl:occursStopValue`.
    pub occurs_stop_value: Option<String>,
    /// Raw string for `dfdl:inputValueCalc`.
    pub input_value_calc_raw: Option<String>,
    /// `true` when `input_value_calc_prop` is a `DfdlProp::Expression` AST.
    pub input_value_calc_is_expr: bool,
    /// Raw string for `dfdl:outputValueCalc`.
    pub output_value_calc_raw: Option<String>,
    /// `true` when `output_value_calc_prop` is a `DfdlProp::Expression` AST.
    pub output_value_calc_is_expr: bool,
    /// Pre-compiled binding-specific source line numbers `(PropertyKeyName, 1-based line)`.
    pub binding_source_lines: Box<[(crate::expr::PropertyKeyName, u32)]>,
}

impl Default for FramingExtrasPlan {
    fn default() -> Self {
        Self {
            alignment: 1,
            alignment_units: AlignmentUnits::default(),
            alignment_is_implicit: false,
            leading_skip: 0,
            trailing_skip: 0,
            encoding_error_policy_defined: true,
            byte_order_raw: None,
            encoding_raw: None,
            fill_byte_raw: None,
            initiator_raw: None,
            terminator_raw: None,
            separator_raw: None,
            output_new_line: None,
            length_raw: None,
            length_prop_constant: None,
            length_pattern: None,
            length_pattern_regex: None,
            prefix_length_type: None,
            prefix_includes_prefix_length: false,
            hidden_group_ref: None,
            escape_scheme_ref: None,
            layer: None,
            rep_type: None,
            rep_simple_type: None,
            is_blob: false,
            use_nil_for_default: false,
            sequence_kind: SequenceKind::default(),
            separator_position: SeparatorPosition::default(),
            separator_suppression_policy: SeparatorSuppressionPolicy::default(),
            initiated_content: false,
            choice_length_kind: LengthKind::Implicit,
            choice_length: None,
            choice_dispatch_key: None,
            choice_branch_key: None,
            occurs_count_kind: OccursCountKind::default(),
            occurs_count_constant: None,
            occurs_count_raw: None,
            occurs_stop_value: None,
            input_value_calc_raw: None,
            input_value_calc_is_expr: false,
            output_value_calc_raw: None,
            output_value_calc_is_expr: false,
            binding_source_lines: Box::new([]),
        }
    }
}

impl FramingExtrasPlan {
    /// Lowers rare framing, delimiter, length, and property-lookup metadata from `props`,
    /// returning `None` when every field matches its DFDL default.
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        let ext = props.ext.as_deref();
        let (length_prop_constant, length_raw) = match props.length_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(n)) if props.length != Some(*n) => {
                (Some(*n), None)
            }
            Some(crate::schema::ir::DfdlProp::Constant(_)) => (None, None),
            Some(crate::schema::ir::DfdlProp::Expression(e)) => (None, Some(e.raw.clone())),
            None => (None, None),
        };
        let (occurs_count_constant, occurs_count_raw) = match props.occurs_count_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(n)) => (Some(*n), None),
            Some(crate::schema::ir::DfdlProp::Expression(e)) => (None, Some(e.raw.clone())),
            None => (None, None),
        };
        let binding_source_lines = ext
            .map(|e| e.binding_source_lines.clone().into_boxed_slice())
            .unwrap_or_default();

        let plan = Self {
            alignment: props.alignment,
            alignment_units: props.alignment_units,
            alignment_is_implicit: props.is_alignment_implicit(),
            leading_skip: props.leading_skip,
            trailing_skip: props.trailing_skip,
            encoding_error_policy_defined: props.encoding_error_policy_defined,
            byte_order_raw: props.byte_order_expr_str().map(String::from),
            encoding_raw: props.encoding_prop.raw_expr().map(String::from),
            fill_byte_raw: props.fill_byte_raw().map(String::from),
            initiator_raw: props.initiator_str().map(String::from),
            terminator_raw: props.terminator_str().map(String::from),
            separator_raw: props.separator_str().map(String::from),
            output_new_line: props.output_new_line_str().map(String::from),
            length_raw,
            length_prop_constant,
            length_pattern: props.length_pattern().map(String::from),
            length_pattern_regex: props.length_pattern_regex().cloned(),
            prefix_length_type: props.prefix_length_type.clone(),
            prefix_includes_prefix_length: props.prefix_includes_prefix_length,
            hidden_group_ref: props.hidden_group_ref().map(String::from),
            escape_scheme_ref: ext.and_then(|e| e.escape_scheme_ref.clone()),
            layer: props.layer().map(String::from),
            rep_type: props.rep_type().map(String::from),
            rep_simple_type: props.rep_simple_type(),
            is_blob: props.is_blob(),
            use_nil_for_default: props.use_nil_for_default(),
            sequence_kind: props.sequence_kind,
            separator_position: props.separator_position,
            separator_suppression_policy: props.separator_suppression_policy,
            initiated_content: props.initiated_content,
            choice_length_kind: props.choice_length_kind,
            choice_length: props.choice_length,
            choice_dispatch_key: props.choice_dispatch_key.clone(),
            choice_branch_key: props.choice_branch_key.clone(),
            occurs_count_kind: props.occurs_count_kind,
            occurs_count_constant,
            occurs_count_raw,
            occurs_stop_value: props.occurs_stop_value().map(String::from),
            input_value_calc_raw: props.input_value_calc_str().map(String::from),
            input_value_calc_is_expr: props
                .input_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            output_value_calc_raw: props.output_value_calc_str().map(String::from),
            output_value_calc_is_expr: props
                .output_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            binding_source_lines,
        };
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }
}
