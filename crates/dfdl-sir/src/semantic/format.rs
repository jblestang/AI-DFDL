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
use crate::common::{CompiledNumberPattern, PrefixLengthDescriptor, TextBidiProperties};
use crate::types::{
    AlignmentUnits, BinaryBooleanRep, BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep,
    LengthKind, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    TextJustification, TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode, TextTrimKind,
    TextZonedSignStyle,
};
use dfdl_core::pattern::DfdlRegex;
use dfdl_infoset::{DfdlSimpleType, DfdlValue};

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

/// Pre-decoded single DFDL pad character or `%#rXX;` raw byte lowered once into SIR.
///
/// Eliminates repeated `parse_raw_byte_entity` and `decode_dfdl_character_entities` calls on
/// every padded or trimmed text element at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecodedPadChar {
    /// Raw byte pad entity (`%#rXX;`).
    RawByte(u8),
    /// Single Unicode scalar pad character (after DFDL entity decoding).
    Char(char),
}

impl DecodedPadChar {
    /// Decodes a raw DFDL pad-character property string into a `DecodedPadChar` when it is
    /// either a valid `%#rXX;` raw-byte entity or decodes to a single Unicode character.
    #[must_use]
    pub fn from_raw(raw: &str) -> Option<Self> {
        if let Some(b) = dfdl_core::expr::properties::parse_raw_byte_entity(raw) {
            return Some(Self::RawByte(b));
        }
        let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(raw);
        let mut chars = decoded.chars();
        let ch = chars.next()?;
        chars.next().is_none().then_some(Self::Char(ch))
    }

    /// Returns the raw byte value if this pad char came from a `%#rXX;` entity.
    #[inline]
    #[must_use]
    pub const fn raw_byte(self) -> Option<u8> {
        match self {
            Self::RawByte(b) => Some(b),
            Self::Char(_) => None,
        }
    }

    /// Returns the Unicode scalar value if this pad char is a character (not a raw byte).
    #[inline]
    #[must_use]
    pub const fn as_char(self) -> Option<char> {
        match self {
            Self::Char(c) => Some(c),
            Self::RawByte(_) => None,
        }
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
    /// Pre-decoded pad character or `%#rXX;` raw byte for [`Self::text_pad_char`].
    pub text_pad_char_decoded: Option<DecodedPadChar>,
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
    /// Pre-decoded pad character or `%#rXX;` raw byte for [`Self::text_number_pad_character`].
    pub text_number_pad_decoded: Option<DecodedPadChar>,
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
    /// Pre-decoded pad character or `%#rXX;` raw byte for [`Self::text_boolean_pad_character`].
    pub text_boolean_pad_decoded: Option<DecodedPadChar>,
    /// Optional DFDL §13.3 bidirectional text properties (`textBidi`, `textBidiTextOrdering`, etc.).
    pub text_bidi: Option<Box<TextBidiProperties>>,
    /// Boxed cold pre-decoded static boolean reps and zero reps (keeps `TextFormatPlan <= 320 B`).
    pub compiled_extras: Option<Box<CompiledTextExtras>>,
}

/// Pre-validated and entity-decoded static `textBooleanTrueRep` / `textBooleanFalseRep` lists (§13.10).
///
/// Stores the exact validation key `(ignore_case, requires_equal_length, length_units_chars, encoding)`
/// so pooled [`TextFormatPlan`] entries remain 100% sound across differing framing scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledTextBooleanReps {
    /// Decoded `dfdl:textBooleanTrueRep` alternatives.
    pub true_tokens: Box<[Box<str>]>,
    /// Decoded `dfdl:textBooleanFalseRep` alternatives.
    pub false_tokens: Box<[Box<str>]>,
    /// `ignoreCase` setting validated when decoding.
    pub ignore_case: bool,
    /// Fixed/equal-length validation policy active when decoding.
    pub requires_equal_length: bool,
    /// Whether `lengthUnits="characters"` was active during equal-length validation.
    pub length_units_chars: bool,
    /// Static encoding validated against token lengths.
    pub encoding: dfdl_core::encoding::EncodingKind,
}

impl CompiledTextBooleanReps {
    /// Returns `true` when this pre-validated entry matches the runtime validation context.
    #[inline]
    #[must_use]
    pub fn matches_context(
        &self,
        ignore_case: bool,
        requires_equal_length: bool,
        length_units_chars: bool,
        encoding: dfdl_core::encoding::EncodingKind,
    ) -> bool {
        self.ignore_case == ignore_case
            && self.requires_equal_length == requires_equal_length
            && self.length_units_chars == length_units_chars
            && self.encoding == encoding
    }
}

/// Boxed auxiliary pre-decoded text caches kept off inline [`TextFormatPlan`] bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompiledTextExtras {
    /// Pre-validated static `textBooleanTrueRep` / `textBooleanFalseRep` token lists (§13.10).
    pub static_boolean_reps: Option<CompiledTextBooleanReps>,
    /// Pre-split, entity-decoded static `textStandardZeroRep` alternatives when free of
    /// `%NL;`, `%WSP*`, and `%#rXX;` entities (§13.6).
    pub static_zero_reps: Option<Box<[Box<str>]>>,
    /// Pre-decoded first non-empty `textStandardZeroRep` alternative for unparsing when
    /// free of `%NL;` and `%#rXX;` entities.
    pub static_zero_first_alt: Option<Box<str>>,
    /// `true` when `textStandardDecimalSeparator`, `textStandardGroupingSeparator`, and
    /// `textStandardExponentRep` are all static and mutually distinct (§13.6.2).
    pub static_text_standard_distinct_ok: bool,
}

/// `Eq`-implementing mirror of typed `dfdl:occursStopValue` literals.
///
/// Uses bit patterns for `f32`/`f64` so [`ExtendedFramingPlan`] preserves `PartialEq + Eq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopTypedValue {
    /// Signed 64-bit integer stop value.
    Int(i64),
    /// Signed 32-bit integer stop value.
    Int32(i32),
    /// Signed 16-bit integer stop value.
    Int16(i16),
    /// Signed 8-bit integer stop value.
    Int8(i8),
    /// Unsigned 64-bit integer stop value.
    UInt64(u64),
    /// Unsigned 32-bit integer stop value.
    UInt32(u32),
    /// Unsigned 16-bit integer stop value.
    UInt16(u16),
    /// Unsigned 8-bit integer stop value.
    UInt8(u8),
    /// IEEE-754 binary32 bits.
    FloatBits(u32),
    /// IEEE-754 binary64 bits.
    DoubleBits(u64),
    /// Boolean stop value.
    Bool(bool),
    /// Canonical decimal string stop value.
    Decimal(Box<str>),
    /// Logical string stop value.
    Str(Box<str>),
}

impl StopTypedValue {
    /// Converts a [`DfdlValue`] into an `Eq`-safe [`StopTypedValue`] when representable.
    #[must_use]
    pub fn from_dfdl_value(val: &DfdlValue) -> Option<Self> {
        match val {
            DfdlValue::Long(v) => Some(Self::Int(*v)),
            DfdlValue::Int(v) => Some(Self::Int32(*v)),
            DfdlValue::Short(v) => Some(Self::Int16(*v)),
            DfdlValue::Byte(v) => Some(Self::Int8(*v)),
            DfdlValue::UnsignedLong(v) => Some(Self::UInt64(*v)),
            DfdlValue::UnsignedInt(v) => Some(Self::UInt32(*v)),
            DfdlValue::UnsignedShort(v) => Some(Self::UInt16(*v)),
            DfdlValue::UnsignedByte(v) => Some(Self::UInt8(*v)),
            DfdlValue::Float(v) => Some(Self::FloatBits(v.to_bits())),
            DfdlValue::Double(v) => Some(Self::DoubleBits(v.to_bits())),
            DfdlValue::Boolean(v) => Some(Self::Bool(*v)),
            DfdlValue::Decimal(s) => Some(Self::Decimal(Box::from(s.as_str()))),
            DfdlValue::String(s) => Some(Self::Str(Box::from(s.as_str()))),
            _ => None,
        }
    }

    /// Materializes this cached stop value back into a [`DfdlValue`].
    #[must_use]
    pub fn to_dfdl_value(&self) -> DfdlValue {
        match self {
            Self::Int(v) => DfdlValue::Long(*v),
            Self::Int32(v) => DfdlValue::Int(*v),
            Self::Int16(v) => DfdlValue::Short(*v),
            Self::Int8(v) => DfdlValue::Byte(*v),
            Self::UInt64(v) => DfdlValue::UnsignedLong(*v),
            Self::UInt32(v) => DfdlValue::UnsignedInt(*v),
            Self::UInt16(v) => DfdlValue::UnsignedShort(*v),
            Self::UInt8(v) => DfdlValue::UnsignedByte(*v),
            Self::FloatBits(b) => DfdlValue::Float(f32::from_bits(*b)),
            Self::DoubleBits(b) => DfdlValue::Double(f64::from_bits(*b)),
            Self::Bool(v) => DfdlValue::Boolean(*v),
            Self::Decimal(s) => DfdlValue::Decimal(String::from(s.as_ref())),
            Self::Str(s) => DfdlValue::String(String::from(s.as_ref())),
        }
    }
}

/// Pre-decoded single token from `dfdl:occursStopValue` (§16.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStopToken {
    /// `true` when the raw token is literally `%ES;`.
    pub is_es: bool,
    /// Entity-decoded token text (`""` for `%ES;`).
    pub decoded: Box<str>,
    /// Pre-parsed typed stop value when the owning element's simple type is known and valid.
    pub typed_val: Option<StopTypedValue>,
}

/// Pre-lowered `dfdl:occursStopValue` metadata cached on [`ExtendedFramingPlan`] (§16.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStopValues {
    /// `true` when any token is `%ES;` or decodes to the empty string.
    pub allows_es: bool,
    /// Pre-split and entity-decoded stop-value alternatives.
    pub tokens: Box<[CompiledStopToken]>,
    /// Element simple type used when pre-parsing `typed_val`.
    pub simple_type: Option<DfdlSimpleType>,
    /// Whether `xs:positiveInteger` (`minExclusive="0"`) applied when pre-parsing `typed_val`.
    pub positive_int: bool,
    /// First whitespace-separated alternative for unparsing.
    pub unparse_first_alt: Box<str>,
    /// `true` when [`Self::unparse_first_alt`] contains `%NL;`.
    pub unparse_has_nl: bool,
    /// `true` when [`Self::unparse_first_alt`] contains `%#r`.
    pub unparse_has_raw_byte: bool,
    /// Pre-decoded static unparse text when neither `%NL;` nor `%#r` is present.
    pub unparse_decoded_text: Option<Box<str>>,
}

impl Default for TextFormatPlan {
    /// Returns the canonical DFDL default text-formatting configuration.
    ///
    /// Used both as the baseline for default-elision during lowering (`from_props`) and as the
    /// implicit fallback when a `SemanticTerm` carries `text_format_id: None`.
    fn default() -> Self {
        Self {
            text_pad_char: String::from(" "),
            text_pad_char_decoded: Some(DecodedPadChar::Char(' ')),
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
            text_number_pad_decoded: None,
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
            text_boolean_pad_decoded: None,
            text_bidi: None,
            compiled_extras: None,
        }
    }
}

impl TextFormatPlan {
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

    /// Returns the pre-decoded [`DecodedPadChar`] for `simple_type` when available in SIR.
    ///
    /// Applies the same type-specific fallback precedence as `pad_char_for_type`:
    /// numeric -> `text_number_pad_decoded`, calendar -> `text_calendar_pad_decoded`,
    /// boolean -> `text_boolean_pad_decoded`, falling back to `text_pad_char_decoded`
    /// (or ASCII space when no `TextFormatPlan` is attached).
    #[inline]
    #[must_use]
    pub fn decoded_pad_char_for_simple_type(
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        simple_type: DfdlSimpleType,
    ) -> Option<DecodedPadChar> {
        let fallback = tf.map_or(Some(DecodedPadChar::Char(' ')), |t| t.text_pad_char_decoded);
        if simple_type.is_numeric() {
            tf.and_then(|t| {
                t.text_number_pad_character
                    .as_ref()
                    .map(|_| t.text_number_pad_decoded)
            })
            .unwrap_or(fallback)
        } else if matches!(
            simple_type,
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
        ) {
            cal.and_then(|c| {
                c.text_calendar_pad_character
                    .as_ref()
                    .map(|_| c.text_calendar_pad_decoded)
            })
            .unwrap_or(fallback)
        } else if simple_type == DfdlSimpleType::Boolean {
            tf.and_then(|t| {
                t.text_boolean_pad_character
                    .as_ref()
                    .map(|_| t.text_boolean_pad_decoded)
            })
            .unwrap_or(fallback)
        } else {
            fallback
        }
    }

    /// Returns the pre-decoded [`DecodedPadChar`] for a runtime `DfdlValue` when available in SIR.
    ///
    /// Mirrors `pad_char_for_value` precedence across numeric, boolean, calendar, and string values.
    #[inline]
    #[must_use]
    pub fn decoded_pad_char_for_value(
        tf: Option<&Self>,
        cal: Option<&CalendarPlan>,
        val: &DfdlValue,
    ) -> Option<DecodedPadChar> {
        let fallback = tf.map_or(Some(DecodedPadChar::Char(' ')), |t| t.text_pad_char_decoded);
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
            | DfdlValue::Decimal(_) => tf
                .and_then(|t| {
                    t.text_number_pad_character
                        .as_ref()
                        .map(|_| t.text_number_pad_decoded)
                })
                .unwrap_or(fallback),
            DfdlValue::Boolean(_) => tf
                .and_then(|t| {
                    t.text_boolean_pad_character
                        .as_ref()
                        .map(|_| t.text_boolean_pad_decoded)
                })
                .unwrap_or(fallback),
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => cal
                .and_then(|c| {
                    c.text_calendar_pad_character
                        .as_ref()
                        .map(|_| c.text_calendar_pad_decoded)
                })
                .unwrap_or(fallback),
            _ => fallback,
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
    /// Pre-parsed `[positive, negative, unsigned, zero]` nibbles for [`Self::binary_packed_sign_codes`].
    pub parsed_packed_sign_codes: Option<[u8; 4]>,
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
            parsed_packed_sign_codes: None,
            binary_boolean_true_rep: BinaryBooleanRep::NotSpecified,
            binary_boolean_false_rep: BinaryBooleanRep::NotSpecified,
        }
    }
}

/// Pre-lowered static `dfdl:outputNewLine` choice (§12.2).
///
/// Stored as a 1-byte `Option<OutputNewLine>` inside [`ExtendedFramingPlan`] padding
/// so static `%NL;` expansion skips runtime entity decoding and validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputNewLine {
    /// Unix Line Feed (`%LF;` / `\n`).
    Lf,
    /// Windows/Internet CRLF (`%CR;%LF;` / `\r\n`).
    CrLf,
    /// Bare Carriage Return (`%CR;` / `\r`).
    Cr,
    /// Unicode/EBCDIC Next Line (`%NEL;` / `U+0085`).
    Nel,
    /// Unicode Line Separator (`%LS;` / `U+2028`).
    Ls,
}

impl OutputNewLine {
    /// Returns the decoded UTF-8 line-ending string slice.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
            Self::Nel => "\u{0085}",
            Self::Ls => "\u{2028}",
        }
    }

    /// Parses and validates a static `dfdl:outputNewLine` literal string.
    ///
    /// Returns `None` for disallowed entities (`%NL;`, `%ES;`, `%#r`) or non-canonical
    /// values so runtime execution preserves exact Schema Definition Error reporting.
    #[must_use]
    pub fn try_from_raw(raw: &str) -> Option<Self> {
        if raw.contains("%NL;") || raw.contains("%ES;") || raw.contains("%#r") {
            return None;
        }
        let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(raw);
        match decoded.as_str() {
            "\n" => Some(Self::Lf),
            "\r\n" => Some(Self::CrLf),
            "\r" => Some(Self::Cr),
            "\u{0085}" => Some(Self::Nel),
            "\u{2028}" => Some(Self::Ls),
            _ => None,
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
    /// Pre-compiled `textNumberPattern` for text-represented `prefix_length_type` headers,
    /// avoiding per-field ICU pattern re-parsing during `read_text_prefix_length`.
    pub prefix_compiled_number_pattern: Option<Box<CompiledNumberPattern>>,
    /// Whether the prefix header length includes itself (`dfdl:prefixIncludesPrefixLength`, default `false`).
    pub prefix_includes_prefix_length: bool,
    /// Pre-lowered static `dfdl:outputNewLine` choice (`None` when dynamic or invalid).
    pub static_output_new_line: Option<OutputNewLine>,
    /// Declared `dfdlx:layer` / `dfdlx:layerTransform` name.
    pub layer: Option<Box<str>>,
    /// Constant or raw `{ expr }` specification for `dfdl:outputNewLine`.
    pub output_new_line: Option<Box<str>>,
    /// Whitespace-separated stop values for `dfdl:occursStopValue`.
    pub occurs_stop_value: Option<Box<str>>,
    /// Pre-decoded and optionally type-parsed cache for [`Self::occurs_stop_value`].
    pub compiled_stop_values: Option<Box<CompiledStopValues>>,
    /// Fallback raw `dfdl:inputValueCalc` when declared without a lowered `ExprOrigin::InputValueCalc` AST.
    pub ivc_fallback_raw: Option<Box<str>>,
    /// Fallback raw `dfdl:outputValueCalc` when declared without a lowered `ExprOrigin::OutputValueCalc` AST.
    pub ovc_fallback_raw: Option<Box<str>>,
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
    /// Bitset of normative DFDL properties defined in scope (`dfdl:property` schema-definition check).
    pub defined_properties: dfdl_core::expr::DefinedProperties,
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
            defined_properties: dfdl_core::expr::DefinedProperties::ALL,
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
