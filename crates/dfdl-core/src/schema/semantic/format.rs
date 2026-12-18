//! Deduplicated text-format, binary-format, extended framing, and property introspection plans
//! lowered into `SemanticSchema` (`super::lowering::SemanticSchema`).
//!
//! Replaces cold HIR `ResolvedProperties` reads across `expr/`, `kernel/parser`, and `kernel/unparser`.
//!
//! # Architecture
//!
//! During HIR-to-SIR lowering (`SemanticSchema::lower`), per-term formatting and reflection metadata
//! is extracted into four deduplicated, `u16`-indexed pools stored on `SemanticSchema`:
//! - `TextFormatPlan` (referenced by `TextFormatPlanId`): string, text number, text boolean, and bidi rules.
//! - `BinaryFormatPlan` (referenced by `BinaryFormatPlanId`): binary/packed/BCD number, float, and boolean rules.
//! - `ExtendedFramingPlan` (referenced by `ExtendedFramingId`): rare framing features (`lengthKind="pattern"`,
//!   `lengthKind="prefixed"`, `dfdlx:layer`, `dfdl:outputNewLine`, `dfdl:occursStopValue`, IVC/OVC fallbacks).
//! - `PropertyIntrospectionPlan` (referenced by `PropertyIntrospectionId`): cold reflection metadata for
//!   `dfdl:property()` and dynamic-encoding `fillByte` validation.
//!
//! # Key Invariants
//!
//! - **Default elision:** Each plan's `from_props` / `from_term` constructor returns `None` whenever all
//!   lowered fields equal `Default::default()`. Terms using default formatting carry `None` handles and
//!   consume zero pool entries.
//! - **Pool compaction & deduplication:** Identical non-default plans are interned into shared pool slots,
//!   keeping `FramingPlan` and `SemanticTerm` compact and cache-friendly on hot parse/unparse paths.
//! - **Canonical-owner omission:** `PropertyIntrospectionPlan::from_term` omits properties already stored on
//!   canonical owning SIR plans (`SequencePlan`, `ChoicePlan`, `OccurrencePlan`, and `StaticDelimId`) to
//!   avoid duplicating hot-path fields in cold storage.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Properties common to all content)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple types)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional elements)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated values)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` function)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular expressions)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` extension)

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

/// Compact index into `SemanticSchema`'s deduplicated [`TextFormatPlan`] pool.
///
/// Stored on `FramingPlan::text_format_id` as `Option<TextFormatPlanId>`, where `None` means the
/// term uses all-default `TextFormatPlan::default()` formatting. Bounded to `u16` (`0..65536` slots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextFormatPlanId(pub u16);

impl TextFormatPlanId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u16` slot index widened to `usize` for indexing `SemanticSchema`'s text-format pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    ///
    /// # Returns
    ///
    /// The zero-based `usize` pool index matching [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into `SemanticSchema`'s deduplicated [`BinaryFormatPlan`] pool.
///
/// Stored on `FramingPlan::binary_format_id` as `Option<BinaryFormatPlanId>`, where `None` means
/// the term uses all-default `BinaryFormatPlan::default()` formatting. Bounded to `u16` (`0..65536` slots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BinaryFormatPlanId(pub u16);

impl BinaryFormatPlanId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u16` slot index widened to `usize` for indexing `SemanticSchema`'s binary-format pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    ///
    /// # Returns
    ///
    /// The zero-based `usize` pool index matching [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into `SemanticSchema`'s deduplicated [`ExtendedFramingPlan`] pool.
///
/// Stored on `FramingPlan::extended_framing_id` as `Option<ExtendedFramingId>`, where `None` indicates
/// no rare framing properties apply to the term. Bounded to `u16` (`0..65536` slots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtendedFramingId(pub u16);

impl ExtendedFramingId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u16` slot index widened to `usize` for indexing `SemanticSchema`'s extended-framing pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Alias for [`Self::as_usize`].
    ///
    /// # Returns
    ///
    /// The zero-based `usize` pool index matching [`Self::as_usize`].
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact index into `SemanticSchema`'s cold [`PropertyIntrospectionPlan`] pool.
///
/// Stored in `SemanticSchema`'s per-term introspection table (`Option<PropertyIntrospectionId>`)
/// so reflection-only metadata adds zero bytes to `SemanticTerm` and `FramingPlan`. Bounded to `u16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PropertyIntrospectionId(pub u16);

impl PropertyIntrospectionId {
    /// Zero-based pool slot index.
    ///
    /// # Returns
    ///
    /// The underlying `u16` slot index widened to `usize` for indexing `SemanticSchema`'s introspection pool.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Lowered SIR text formatting plan for strings, text numbers, text booleans, and bidi (§13.2–§13.10).
///
/// Deduplicated in `SemanticSchema` and accessed during text scalar parsing, unparsing, padding/trimming,
/// rounding validation, and `dfdl:property()` lookup. Optional string and sub-structure fields are boxed
/// (`Box<str>`, `Box<T>`) to keep struct size compact (`<= 320` bytes) while retaining O(1) access.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text simple type justification and padding)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Bidirectional text properties)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Text number rounding)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text booleans)
#[derive(Debug, Clone, PartialEq)]
pub struct TextFormatPlan {
    /// Default single-character string padding (`dfdl:textStringPadCharacter`, default `" "`).
    pub text_pad_char: String,
    /// Justification mode for strings (`dfdl:textStringJustification`, default `Left`).
    pub text_string_justification: TextJustification,
    /// Text number representation (`standard` vs `zoned`) (`dfdl:textNumberRep`).
    pub text_number_rep: TextNumberRep,
    /// Strict vs lax text number parsing policy (`dfdl:textNumberCheckPolicy`, default `Lax`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// Justification mode for text numbers (`dfdl:textNumberJustification`, default `Right`).
    pub text_number_justification: TextJustification,
    /// Number base (`2`, `8`, `10`, `16`) (`dfdl:textStandardBase`, default `10`).
    pub text_standard_base: u32,
    /// Whether `dfdl:decimalSigned` is enabled (`"yes"`, default `true`).
    pub decimal_signed: bool,
    /// Raw `dfdl:textNumberPattern` string, if defined.
    pub text_number_pattern: Option<Box<str>>,
    /// Pre-compiled `dfdl:textNumberPattern` IR parsed at schema build time (boxed to keep [`TextFormatPlan`] compact).
    pub compiled_number_pattern: Option<Box<CompiledNumberPattern>>,
    /// Constant value or raw `{ expr }` expression for `dfdl:textStandardDecimalSeparator` (default `"."`).
    pub text_standard_decimal_separator: String,
    /// Whether `dfdl:textStandardDecimalSeparator` was explicitly set in schema (distinguishes explicit `"."` from default).
    pub text_standard_decimal_separator_explicit: bool,
    /// Constant value or raw `{ expr }` expression for `dfdl:textStandardGroupingSeparator` (default `","`).
    pub text_standard_grouping_separator: String,
    /// Whether `dfdl:textStandardGroupingSeparator` was explicitly set in schema (distinguishes explicit `","` from default).
    pub text_standard_grouping_separator_explicit: bool,
    /// Constant value or raw `{ expr }` expression for `dfdl:textStandardExponentRep`.
    pub text_standard_exponent_rep: Option<Box<str>>,
    /// Text number pad character (`dfdl:textNumberPadCharacter`), falling back to space when unset.
    pub text_number_pad_character: Option<Box<str>>,
    /// Representation of IEEE NaN (`dfdl:textStandardNaNRep`).
    pub text_standard_nan_rep: Option<Box<str>>,
    /// Representation of IEEE Infinity (`dfdl:textStandardInfinityRep`).
    pub text_standard_infinity_rep: Option<Box<str>>,
    /// Representation of text zero (`dfdl:textStandardZeroRep`).
    pub text_standard_zero_rep: Option<Box<str>>,
    /// Text number rounding mode (§13.7.1.4, default `RoundHalfEven`).
    pub text_number_rounding_mode: TextNumberRoundingMode,
    /// Whether `dfdl:textNumberRounding` is `"explicit"` (`false` = `"pattern"`).
    pub text_number_rounding_explicit: bool,
    /// Explicit rounding increment string (`dfdl:textNumberRoundingIncrement`), applied when rounding is explicit.
    pub text_number_rounding_increment: Option<Box<str>>,
    /// Zoned signed representation style (`dfdl:textZonedSignStyle`) for `textNumberRep="zoned"`.
    pub text_zoned_sign_style: TextZonedSignStyle,
    /// Constant or raw `{ expr }` expression for `dfdl:textBooleanTrueRep`.
    pub text_boolean_true_rep: Option<Box<str>>,
    /// Constant or raw `{ expr }` expression for `dfdl:textBooleanFalseRep`.
    pub text_boolean_false_rep: Option<Box<str>>,
    /// Justification mode for text booleans (`dfdl:textBooleanJustification`, default `Left`).
    pub text_boolean_justification: TextJustification,
    /// Text boolean pad character (`dfdl:textBooleanPadCharacter`).
    pub text_boolean_pad_character: Option<Box<str>>,
    /// Optional DFDL §13.3 bidirectional text properties (`textBidi`, `textBidiTextOrdering`, etc.).
    pub text_bidi: Option<Box<TextBidiProperties>>,
}

impl Default for TextFormatPlan {
    /// Returns the canonical DFDL default text-formatting configuration.
    ///
    /// Used both as the baseline for default-elision during lowering (`from_props`) and as the
    /// implicit fallback when a `SemanticTerm` carries `text_format_id: None`.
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
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term, including optional `text_number_extras`,
    ///   `boolean`, and `ext` cold blocks.
    ///
    /// # Returns
    ///
    /// `Some(TextFormatPlan)` if at least one lowered field differs from `TextFormatPlan::default()`,
    /// or `None` when the term relies exclusively on DFDL defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text simple types)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text booleans)
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        // Borrow optional HIR extension blocks once to avoid repeated Option deref lookups.
        let extras = props.text_number_extras.as_deref();
        let boolean = props.boolean.as_deref();
        let text_bidi = props.ext.as_deref().and_then(|e| e.text_bidi.clone());
        // Construct the candidate plan, boxing heap-allocated pattern and literal fields.
        let plan = Self {
            text_pad_char: props.text_pad_char.clone(),
            text_string_justification: props.text_string_justification,
            text_number_rep: props.text_number_rep,
            text_number_check_policy: props.text_number_check_policy,
            text_number_justification: props.text_number_justification,
            text_standard_base: props.text_standard_base,
            decimal_signed: props.decimal_signed,
            text_number_pattern: extras
                .and_then(|e| e.text_number_pattern.as_deref())
                .map(Box::from),
            compiled_number_pattern: extras
                .and_then(|e| e.compiled_number_pattern.clone())
                .map(Box::new),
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
            text_standard_exponent_rep: props.text_standard_exponent_rep_str().map(Box::from),
            text_number_pad_character: extras
                .and_then(|e| e.text_number_pad_character.as_deref())
                .map(Box::from),
            text_standard_nan_rep: extras
                .and_then(|e| e.text_standard_nan_rep.as_deref())
                .map(Box::from),
            text_standard_infinity_rep: extras
                .and_then(|e| e.text_standard_infinity_rep.as_deref())
                .map(Box::from),
            text_standard_zero_rep: extras
                .and_then(|e| e.text_standard_zero_rep.as_deref())
                .map(Box::from),
            text_number_rounding_mode: props.text_number_rounding_mode(),
            text_number_rounding_explicit: props.text_number_rounding_explicit(),
            text_number_rounding_increment: extras
                .and_then(|e| e.text_number_rounding_increment.as_deref())
                .map(Box::from),
            text_zoned_sign_style: props.text_zoned_sign_style(),
            text_boolean_true_rep: props.text_boolean_true_rep_str().map(Box::from),
            text_boolean_false_rep: props.text_boolean_false_rep_str().map(Box::from),
            text_boolean_justification: props.text_boolean_justification(),
            text_boolean_pad_character: boolean
                .and_then(|b| b.text_boolean_pad_character.as_deref())
                .map(Box::from),
            text_bidi,
        };
        // Elide all-default plans so common terms do not allocate a pool slot.
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }

    /// Returns the active text justification for `val` from lowered SIR format plans (§13.2).
    ///
    /// Selects `textNumberJustification` (default `Right`), `textBooleanJustification` (default `Left`),
    /// `textCalendarJustification` (default `Left`), or `textStringJustification` (default `Left`)
    /// based on the runtime `DfdlValue` variant.
    ///
    /// # Arguments
    ///
    /// - `tf`: Optional pooled `TextFormatPlan` for the element (`None` uses DFDL defaults).
    /// - `cal`: Optional pooled `CalendarPlan` for calendar elements (`None` uses `Left`).
    /// - `val`: Typed infoset value being unparsed or padded.
    ///
    /// # Returns
    ///
    /// The effective `TextJustification` governing pad placement for `val`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text justification per type)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:textCalendarJustification`)
    #[inline]
    #[must_use]
    pub fn text_justification_for_value(
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        val: &DfdlValue,
    ) -> TextJustification {
        match val {
            // Numeric types default to Right justification when no TextFormatPlan is attached.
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
            // Boolean values use textBooleanJustification (default Left).
            DfdlValue::Boolean(_) => {
                tf.map_or(TextJustification::Left, |t| t.text_boolean_justification)
            }
            // Calendar values consult CalendarPlan::text_calendar_justification (default Left).
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
                cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
            }
            // Strings, hexBinary, and remaining values use textStringJustification (default Left).
            _ => tf.map_or(TextJustification::Left, |t| t.text_string_justification),
        }
    }

    /// Resolves effective [`TextTrimKind`] for `simple_type` from lowered SIR format plans (§13.2).
    ///
    /// When `trim_kind` is `TextTrimKind::PadChar`, DFDL derives the trimmed edge(s) from the
    /// type's active justification: `Left` trims `Tail`, `Right` trims `Head`, `Center` trims `Both`,
    /// and `None` disables trimming. All other `TextTrimKind` variants are returned unchanged.
    ///
    /// # Arguments
    ///
    /// - `trim_kind`: Declared `dfdl:textTrimKind` (`None`, `PadChar`, `Head`, `Tail`, or `Both`).
    /// - `tf`: Optional pooled `TextFormatPlan` (`None` uses DFDL defaults).
    /// - `cal`: Optional pooled `CalendarPlan` (`None` uses `Left` for calendar types).
    /// - `simple_type`: Static schema `DfdlSimpleType` of the element being parsed.
    ///
    /// # Returns
    ///
    /// The concrete `TextTrimKind` to apply during text payload reading or nil matching.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind="padChar"` rules)
    #[inline]
    #[must_use]
    pub fn effective_trim_kind(
        trim_kind: TextTrimKind,
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
    ) -> TextTrimKind {
        match trim_kind {
            // Resolve `padChar` trimming dynamically from the simple type's justification.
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
                // Padding appears opposite the justified content, so trim the opposite side(s).
                match just {
                    TextJustification::Left => TextTrimKind::Tail,
                    TextJustification::Right => TextTrimKind::Head,
                    TextJustification::Center => TextTrimKind::Both,
                    TextJustification::None => TextTrimKind::None,
                }
            }
            // Explicit trim kinds (`None`, `Head`, `Tail`, `Both`) pass through unmodified.
            other => other,
        }
    }
}

/// Lowered SIR binary number and binary boolean formatting plan (§13.5, §13.7, §13.8, §13.10).
///
/// Deduplicated in `SemanticSchema` and referenced via `BinaryFormatPlanId`. Captures representation
/// properties needed by binary integer/decimal/float and binary boolean codecs without consulting HIR.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (`dfdl:decimalSigned`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers, packed/BCD, virtual decimal point)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floating-point numbers)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryFormatPlan {
    /// Physical binary integer/decimal encoding (`binary`, `packed`, `bcd`, `ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// Virtual decimal scale (`dfdl:binaryDecimalVirtualPoint`) in base-10 digits (positive shifts right, negative shifts left).
    pub binary_decimal_virtual_point: i32,
    /// Whether `dfdl:decimalSigned` is enabled (`"yes"`, default `true`).
    pub decimal_signed: bool,
    /// Static or fallback IEEE vs IBM floating-point representation (`dfdl:binaryFloatRep`, default `Ieee`).
    pub binary_float_rep: BinaryFloatRep,
    /// Raw `{ expr }` expression string when `dfdl:binaryFloatRep` is dynamic (`None` when static).
    pub binary_float_rep_raw: Option<String>,
    /// Packed/BCD nibble sign and digit validation policy (`dfdl:binaryNumberCheckPolicy`, default `Lax`).
    pub binary_number_check_policy: BinaryNumberCheckPolicy,
    /// Custom packed decimal sign nibbles (`dfdl:binaryPackedSignCodes`, 4-token positive/negative/unsigned/zero codes).
    pub binary_packed_sign_codes: Option<String>,
    /// Binary integer representation for logical `true` (`dfdl:binaryBooleanTrueRep`, or `NotSpecified` for any non-false value).
    pub binary_boolean_true_rep: BinaryBooleanRep,
    /// Binary integer representation for logical `false` (`dfdl:binaryBooleanFalseRep`, default `0` at runtime if `NotSpecified`).
    pub binary_boolean_false_rep: BinaryBooleanRep,
}

impl Default for BinaryFormatPlan {
    /// Returns the canonical DFDL default binary-formatting configuration.
    ///
    /// Used for default-elision in `BinaryFormatPlan::from_props` and as the implicit configuration
    /// when `FramingPlan::binary_format_id` is `None`.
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
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term.
    ///
    /// # Returns
    ///
    /// `Some(BinaryFormatPlan)` when at least one binary number or boolean property differs from
    /// `BinaryFormatPlan::default()`, or `None` when all fields match defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        // Preserve raw `{ expr }` text if `binaryFloatRep` is dynamically evaluated.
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
        // Elide all-default plans so default terms consume no pool space.
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }
}

/// Compact operational framing metadata for rare runtime features (`lengthKind="pattern"`,
/// `lengthKind="prefixed"`, `dfdlx:layer`, `dfdl:outputNewLine`, `dfdl:occursStopValue`,
/// distinct constant `length_prop`, and non-AST literal/unterminated IVC/OVC fallbacks).
///
/// Most terms remain `None` (no pool entry) unless one or more rare operational properties apply.
/// Boxed string and descriptor fields keep struct size within `<= 160` bytes so `FramingPlan`
/// holds only a 2-byte `Option<ExtendedFramingId>` handle.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:lengthKind="prefixed"`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular expressions)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer` / `dfdlx:layerTransform`)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtendedFramingPlan {
    /// Raw regex string for `dfdl:lengthPattern` (§12.3.5, §19).
    pub length_pattern: Option<Box<str>>,
    /// Pre-compiled DFDL Section 19 regular expression for `dfdl:lengthPattern` (`Arc`-shared across clones).
    pub length_pattern_regex: Option<Arc<DfdlRegex>>,
    /// Compiled prefix-length descriptor for `dfdl:lengthKind="prefixed"` (`dfdl:prefixLengthType`).
    pub prefix_length_type: Option<Box<PrefixLengthDescriptor>>,
    /// Whether the prefix header length includes itself (`dfdl:prefixIncludesPrefixLength`, default `false`).
    pub prefix_includes_prefix_length: bool,
    /// Declared `dfdlx:layer` / `dfdlx:layerTransform` name.
    pub layer: Option<Box<str>>,
    /// Constant or raw `{ expr }` specification for `dfdl:outputNewLine`.
    pub output_new_line: Option<Box<str>>,
    /// Whitespace-separated stop values for `dfdl:occursStopValue`.
    pub occurs_stop_value: Option<Box<str>>,
    /// Fallback raw `dfdl:inputValueCalc` when declared without a lowered `ExprOrigin::InputValueCalc` AST.
    pub ivc_fallback_raw: Option<Box<str>>,
    /// Fallback raw `dfdl:outputValueCalc` when declared without a lowered `ExprOrigin::OutputValueCalc` AST.
    pub ovc_fallback_raw: Option<Box<str>>,
}

impl ExtendedFramingPlan {
    /// Lowers rare runtime framing properties from `props`, returning `None` when every field is default.
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved HIR properties for a term.
    ///
    /// # Returns
    ///
    /// `Some(ExtendedFramingPlan)` if any rare framing field or non-AST IVC/OVC fallback is present,
    /// or `None` when all fields equal `ExtendedFramingPlan::default()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthPattern`)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:prefixLengthType`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
    #[must_use]
    pub fn from_props(props: &ResolvedProperties) -> Option<Self> {
        // Capture raw `inputValueCalc` only when no lowered `ExprAst` was produced (e.g. literal or malformed expr).
        let ivc_fallback_raw = props
            .input_value_calc_prop
            .as_ref()
            .filter(|p| p.expr_ast().is_none())
            .and_then(|_| props.input_value_calc_str())
            .map(Box::from);
        // Capture raw `outputValueCalc` only when no lowered `ExprAst` was produced.
        let ovc_fallback_raw = props
            .output_value_calc_prop
            .as_ref()
            .filter(|p| p.expr_ast().is_none())
            .and_then(|_| props.output_value_calc_str())
            .map(Box::from);

        let plan = Self {
            length_pattern: props.length_pattern().map(Box::from),
            length_pattern_regex: props.length_pattern_regex().cloned(),
            prefix_length_type: props.prefix_length_type.clone(),
            prefix_includes_prefix_length: props.prefix_includes_prefix_length,
            layer: props.layer().map(Box::from),
            output_new_line: props.output_new_line_str().map(Box::from),
            occurs_stop_value: props.occurs_stop_value().map(Box::from),
            ivc_fallback_raw,
            ovc_fallback_raw,
        };
        // Elide all-default plans to keep the extended framing pool sparse.
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }
}

/// Cold, deduplicated declarative and inherited property metadata used by `dfdl:property()`
/// introspection (§18.5.3) and dynamic-encoding `fillByte` re-encoding.
///
/// Stored off `SemanticTerm` in a separate `SemanticSchema`
/// pool so cold reflection data adds zero bytes to `SemanticTerm` or `FramingPlan`.
/// Properties already owned by `SequencePlan`, `ChoicePlan`, `OccurrencePlan`, or `StaticDelimId` are
/// reset to defaults on their canonical owner term kinds to maximize deduplication.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and skips)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`dfdl:hiddenGroupRef`)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice dispatch and branch keys)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` function)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyIntrospectionPlan {
    /// Declared `dfdl:alignment` value in [`Self::alignment_units`] (`1` when implicit or byte-aligned default).
    pub alignment: usize,
    /// Declared `dfdl:alignmentUnits` (`bytes` or `bits`).
    pub alignment_units: AlignmentUnits,
    /// Whether `dfdl:alignment="implicit"` was specified (distinguishes implicit alignment from literal `1`).
    pub alignment_is_implicit: bool,
    /// Declared `dfdl:leadingSkip` in [`Self::alignment_units`].
    pub leading_skip: usize,
    /// Declared `dfdl:trailingSkip` in [`Self::alignment_units`].
    pub trailing_skip: usize,
    /// Whether `dfdl:encodingErrorPolicy` was explicitly defined (`dfdl:property` schema-definition check).
    pub encoding_error_policy_defined: bool,
    /// Raw `{ expr }` expression for `dfdl:byteOrder`, if dynamic.
    pub byte_order_raw: Option<Box<str>>,
    /// Raw `{ expr }` expression for `dfdl:encoding`, if dynamic.
    pub encoding_raw: Option<Box<str>>,
    /// Raw unparsed `dfdl:fillByte` string (e.g. `"%NUL;"` or `"0"`) for dynamic-encoding re-encoding and `dfdl:property`.
    pub fill_byte_raw: Option<Box<str>>,
    /// Raw `{ expr }` expression for dynamic `dfdl:initiator`.
    pub initiator_dyn_raw: Option<Box<str>>,
    /// Raw `{ expr }` expression for dynamic `dfdl:terminator`.
    pub terminator_dyn_raw: Option<Box<str>>,
    /// Raw `{ expr }` expression for dynamic `dfdl:separator`.
    pub separator_dyn_raw: Option<Box<str>>,
    /// Raw `{ expr }` expression for `dfdl:length`, if dynamic.
    pub length_raw: Option<Box<str>>,
    /// Declared `dfdl:hiddenGroupRef` QName target string (§14.5).
    pub hidden_group_ref: Option<Box<str>>,
    /// Declared `dfdl:escapeSchemeRef` QName string.
    pub escape_scheme_ref: Option<Box<str>>,
    /// Declared `dfdl:choiceDispatchKey` specification string (§15.1.2).
    pub choice_dispatch_key: Option<Box<str>>,
    /// Declared `dfdl:choiceBranchKey` whitespace-separated key list (§15.1.3).
    pub choice_branch_key: Option<Box<str>>,
    /// Raw `{ expr }` expression for `dfdl:occursCount`, if dynamic (§16.1).
    pub occurs_count_raw: Option<Box<str>>,
    /// Raw string for `dfdl:inputValueCalc` (§17), retained for `dfdl:property()` inspection.
    pub input_value_calc_raw: Option<Box<str>>,
    /// `true` when `input_value_calc_prop` is a `DfdlProp::Expression` AST (`lookup_dfdl_property_ast` gate).
    pub input_value_calc_is_expr: bool,
    /// Raw string for `dfdl:outputValueCalc` (§17), retained for `dfdl:property()` inspection.
    pub output_value_calc_raw: Option<Box<str>>,
    /// `true` when `output_value_calc_prop` is a `DfdlProp::Expression` AST (`lookup_dfdl_property_ast` gate).
    pub output_value_calc_is_expr: bool,
    /// Declared/inherited `dfdl:useNilForDefault` (omitted on elements, where `NilPlan` owns it).
    pub use_nil_for_default: bool,
    /// Declared/inherited `dfdl:sequenceKind` (omitted on sequences, where `SequencePlan` owns it).
    pub sequence_kind: SequenceKind,
    /// Declared/inherited `dfdl:separatorPosition` (omitted on sequences, where `SequencePlan` owns it).
    pub separator_position: SeparatorPosition,
    /// Declared/inherited `dfdl:separatorSuppressionPolicy` (omitted on sequences, where `SequencePlan` owns it).
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Declared/inherited `dfdl:initiatedContent` (omitted on sequences and choices, where their plans own it).
    pub initiated_content: bool,
    /// Declared/inherited `dfdl:choiceLengthKind` (omitted on choices, where `ChoicePlan` owns it).
    pub choice_length_kind: LengthKind,
    /// Declared/inherited constant `dfdl:choiceLength` in bytes (omitted on choices, where `ChoicePlan` owns it).
    pub choice_length: Option<usize>,
    /// Declared/inherited `dfdl:occursCountKind` (omitted on elements, where `OccurrencePlan` owns it).
    pub occurs_count_kind: OccursCountKind,
    /// Constant `dfdl:occursCount` when specified on non-element terms (elements store it on `OccurrencePlan`).
    pub occurs_count_constant: Option<usize>,
}

impl Default for PropertyIntrospectionPlan {
    /// Returns the baseline DFDL defaults for cold property introspection.
    ///
    /// Matches default term expectations (`alignment = 1`, `encoding_error_policy_defined = true`,
    /// `choice_length_kind = LengthKind::Implicit`) so terms with no overrides elide to `None`.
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
            initiator_dyn_raw: None,
            terminator_dyn_raw: None,
            separator_dyn_raw: None,
            length_raw: None,
            hidden_group_ref: None,
            escape_scheme_ref: None,
            choice_dispatch_key: None,
            choice_branch_key: None,
            occurs_count_raw: None,
            input_value_calc_raw: None,
            input_value_calc_is_expr: false,
            output_value_calc_raw: None,
            output_value_calc_is_expr: false,
            use_nil_for_default: false,
            sequence_kind: SequenceKind::default(),
            separator_position: SeparatorPosition::default(),
            separator_suppression_policy: SeparatorSuppressionPolicy::default(),
            initiated_content: false,
            choice_length_kind: LengthKind::Implicit,
            choice_length: None,
            occurs_count_kind: OccursCountKind::default(),
            occurs_count_constant: None,
        }
    }
}

impl PropertyIntrospectionPlan {
    /// Lowers cold `dfdl:property()` introspection fields from `term`, omitting fields already
    /// stored on canonical owning plans (`SequencePlan`, `ChoicePlan`, `OccurrencePlan`, and
    /// `StaticDelimId`) and returning `None` when every field matches its DFDL default.
    ///
    /// # Arguments
    ///
    /// - `term`: Compiled HIR term (`CompiledTerm`) whose resolved properties and `TermKind`
    ///   determine which introspection fields must be retained.
    ///
    /// # Returns
    ///
    /// `Some(PropertyIntrospectionPlan)` when any non-redundant reflection field differs from
    /// `PropertyIntrospectionPlan::default()`, or `None` when all fields match defaults.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` introspection)
    #[must_use]
    pub fn from_term(term: &crate::schema::ir::CompiledTerm) -> Option<Self> {
        // Classify term kind to avoid duplicating properties already owned by specialized SIR plans.
        let props = &term.properties;
        let is_elem = matches!(term.kind, crate::schema::ir::TermKind::Element(_));
        let is_seq = matches!(term.kind, crate::schema::ir::TermKind::Sequence(_));
        let is_choice = matches!(term.kind, crate::schema::ir::TermKind::Choice(_));

        let ext = props.ext.as_deref();
        // Retain `dfdl:length` raw text only for dynamic expressions; constants live in `FramingPlan`.
        let length_raw = match props.length_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
            _ => None,
        };
        // Elements store constant `occursCount` on `OccurrencePlan`; non-elements retain it here.
        let (occurs_count_constant, occurs_count_raw) = match props.occurs_count_prop.as_ref() {
            Some(crate::schema::ir::DfdlProp::Constant(n)) if !is_elem => (Some(*n), None),
            Some(crate::schema::ir::DfdlProp::Expression(e)) => {
                (None, Some(e.raw.as_str().into()))
            }
            _ => (None, None),
        };
        // Extract raw `{ expr }` text for dynamic delimiters (static delimiters use `StaticDelimId`).
        let dyn_delim_raw = |prop: Option<&crate::schema::ir::DfdlProp<String>>| -> Option<Box<str>> {
            match prop {
                Some(crate::schema::ir::DfdlProp::Expression(e)) => Some(e.raw.as_str().into()),
                _ => None,
            }
        };

        // Populate cold reflection fields, resetting fields owned by `NilPlan`, `SequencePlan`,
        // `ChoicePlan`, or `OccurrencePlan` back to defaults on their respective owner term kinds.
        let plan = Self {
            alignment: props.alignment,
            alignment_units: props.alignment_units,
            alignment_is_implicit: props.is_alignment_implicit(),
            leading_skip: props.leading_skip,
            trailing_skip: props.trailing_skip,
            encoding_error_policy_defined: props.encoding_error_policy_defined,
            byte_order_raw: props.byte_order_expr_str().map(Box::from),
            encoding_raw: props.encoding_prop.raw_expr().map(Box::from),
            fill_byte_raw: props.fill_byte_raw().map(Box::from),
            initiator_dyn_raw: dyn_delim_raw(props.initiator_prop.as_ref()),
            terminator_dyn_raw: dyn_delim_raw(props.terminator_prop.as_ref()),
            separator_dyn_raw: dyn_delim_raw(props.separator_prop.as_ref()),
            length_raw,
            hidden_group_ref: props.hidden_group_ref().map(Box::from),
            escape_scheme_ref: ext.and_then(|e| e.escape_scheme_ref.as_deref()).map(Box::from),
            choice_dispatch_key: props.choice_dispatch_key.as_deref().map(Box::from),
            choice_branch_key: props.choice_branch_key.as_deref().map(Box::from),
            occurs_count_raw,
            input_value_calc_raw: props.input_value_calc_str().map(Box::from),
            input_value_calc_is_expr: props
                .input_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            output_value_calc_raw: props.output_value_calc_str().map(Box::from),
            output_value_calc_is_expr: props
                .output_value_calc_prop
                .as_ref()
                .is_some_and(|p| p.expr_ast().is_some()),
            use_nil_for_default: if is_elem { false } else { props.use_nil_for_default() },
            sequence_kind: if is_seq { SequenceKind::default() } else { props.sequence_kind },
            separator_position: if is_seq {
                SeparatorPosition::default()
            } else {
                props.separator_position
            },
            separator_suppression_policy: if is_seq {
                SeparatorSuppressionPolicy::default()
            } else {
                props.separator_suppression_policy
            },
            initiated_content: if is_seq || is_choice {
                false
            } else {
                props.initiated_content
            },
            choice_length_kind: if is_choice {
                LengthKind::Implicit
            } else {
                props.choice_length_kind
            },
            choice_length: if is_choice { None } else { props.choice_length },
            occurs_count_kind: if is_elem {
                OccursCountKind::default()
            } else {
                props.occurs_count_kind
            },
            occurs_count_constant,
        };
        // Elide all-default introspection plans so standard terms occupy no cold pool slot.
        if plan == Self::default() {
            None
        } else {
            Some(plan)
        }
    }
}
