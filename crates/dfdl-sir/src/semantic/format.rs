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

/// Canonical static `dfdl:outputNewLine` values (DFDL §12.2) (`R03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum OutputNewLineKind {
    /// Line feed (`%LF;` / `\n`).
    #[default]
    Lf = 0,
    /// Carriage return + line feed (`%CR;%LF;` / `\r\n`).
    CrLf = 1,
    /// Carriage return (`%CR;` / `\r`).
    Cr = 2,
    /// Next line (`%NEL;` / `\u{0085}`).
    Nel = 3,
    /// Line separator (`%LS;` / `\u{2028}`).
    Ls = 4,
}

impl OutputNewLineKind {
    /// Parses one of the five canonical DFDL §12.2 `dfdl:outputNewLine` entity/literal spellings.
    #[inline]
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "%LF;" | "\n" => Some(Self::Lf),
            "%CR;%LF;" | "\r\n" => Some(Self::CrLf),
            "%CR;" | "\r" => Some(Self::Cr),
            "%NEL;" | "\u{0085}" => Some(Self::Nel),
            "%LS;" | "\u{2028}" => Some(Self::Ls),
            _ => None,
        }
    }

    /// Returns the decoded Unicode line-ending string for this canonical kind.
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
}

/// Pre-parsed DFDL pad character specification (`R10`): a decoded Unicode scalar or raw byte (`%#rXX;`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompiledPadSpec {
    /// Single Unicode scalar value (after decoding DFDL character entities such as `%SP;`).
    Char(char),
    /// Single raw byte entity (`%#rXX;`).
    RawByte(u8),
}

impl CompiledPadSpec {
    /// Parses a raw DFDL pad property string into a typed `Char` or `RawByte` specification.
    ///
    /// Fast-paths entity-free strings (e.g. `" "`, `"0"`) without heap allocation.
    #[inline]
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        if !raw.contains('%') {
            return Self::Char(raw.chars().next().unwrap_or(' '));
        }
        if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw) {
            Self::RawByte(rb)
        } else {
            let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw);
            Self::Char(decoded.chars().next().unwrap_or(' '))
        }
    }
}

/// Pre-encoded pad character payload for static character encodings (`Lot S3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledPadEncoding {
    /// Byte-aligned encoded pad character (or single raw byte from `%#rXX;`).
    Bytes(Box<[u8]>),
    /// Sub-byte encoded pad code word (already masked to `char_bits`).
    SubByte(u64),
    /// Deferred SDE or unparse error (e.g. raw-byte pad in UTF-16 or unmappable char under strict policy).
    DeferredError(Box<super::DeferredExprError>),
}

/// Precomputed static text-format extras stored behind `Option<Box<...>>` on [`TextFormatPlan`] (`P4`).
///
/// Boxing keeps [`TextFormatPlan`] well under its `<= 320` byte footprint budget while eliminating
/// repeated runtime entity decoding and delimiter-list parsing for static zero/boolean reps and pad chars.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StaticTextFormatExtras {
    /// Decoded `dfdl:textStringPadCharacter`, when static.
    pub decoded_string_pad_char: Option<Box<str>>,
    /// Decoded `dfdl:textNumberPadCharacter`, when static.
    pub decoded_number_pad_char: Option<Box<str>>,
    /// Decoded `dfdl:textBooleanPadCharacter`, when static.
    pub decoded_boolean_pad_char: Option<Box<str>>,
    /// Pre-parsed token sequences for static `dfdl:textStandardZeroRep` alternatives.
    pub compiled_zero_reps: Option<Box<[Box<[crate::common::DelimToken]>]>>,
    /// Pre-split, entity-decoded static `dfdl:textBooleanTrueRep` tokens (when valid and non-dynamic).
    pub compiled_bool_true_tokens: Option<Box<[Box<str>]>>,
    /// Pre-split, entity-decoded static `dfdl:textBooleanFalseRep` tokens (when valid and non-dynamic).
    pub compiled_bool_false_tokens: Option<Box<[Box<str>]>>,
    /// Pre-parsed `dfdl:textStringPadCharacter` (`R10`), `None` when default `" "`.
    pub string_pad_spec: Option<CompiledPadSpec>,
    /// Pre-parsed `dfdl:textNumberPadCharacter` (`R10`), when set.
    pub number_pad_spec: Option<CompiledPadSpec>,
    /// Pre-parsed `dfdl:textBooleanPadCharacter` (`R10`), when set.
    pub boolean_pad_spec: Option<CompiledPadSpec>,
    /// Pre-encoded `dfdl:textStringPadCharacter` for static encoding (`Lot S3`).
    pub encoded_string_pad: Option<CompiledPadEncoding>,
    /// Pre-encoded `dfdl:textNumberPadCharacter` for static encoding (`Lot S3`).
    pub encoded_number_pad: Option<CompiledPadEncoding>,
    /// Pre-encoded `dfdl:textBooleanPadCharacter` for static encoding (`Lot S3`).
    pub encoded_boolean_pad: Option<CompiledPadEncoding>,
    /// `true` when static text number separator distinctness was validated at lowering (`Lot S5`).
    pub static_number_sep_validated: bool,
    /// Deferred SDE from static text number separator distinctness validation (`Lot S5`).
    pub static_number_sep_error: Option<Box<super::DeferredExprError>>,
    /// `true` when static text boolean reps were validated at lowering (`Lot S5`).
    pub static_bool_rep_validated: bool,
    /// Deferred SDE from static text boolean rep validation (`Lot S5`).
    pub static_bool_rep_error: Option<Box<super::DeferredExprError>>,
}

/// Precomputed extras for `dfdl:lengthKind="prefixed"` stored behind `Option<Box<...>>` on
/// [`ExtendedFramingPlan`] (`P4`), preserving the `<= 160` byte footprint budget.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrefixLengthExtras {
    /// Pre-compiled `CompiledNumberPattern` for `PrefixLengthDescriptor::text_number_pattern`.
    pub compiled_number_pattern: Option<CompiledNumberPattern>,
    /// Local type name stripped of any XML namespace prefix (e.g. `"xs:unsignedShort"` -> `"unsignedShort"`).
    pub local_type_name: Box<str>,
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
    /// Precomputed static pad-char / zero-rep / boolean-rep extras (`P4`).
    pub static_extras: Option<Box<StaticTextFormatExtras>>,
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
            static_extras: None,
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
    /// Pre-parsed `[positive, negative, unsigned, zero]` sign nibbles from `binary_packed_sign_codes` (`P4`).
    pub packed_sign_nibbles: Option<[u8; 4]>,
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
            packed_sign_nibbles: None,
            binary_boolean_true_rep: BinaryBooleanRep::NotSpecified,
            binary_boolean_false_rep: BinaryBooleanRep::NotSpecified,
        }
    }
}

/// Single precompiled whitespace-separated alternative from `dfdl:occursStopValue` (§16.1).
///
/// Precomputes entity decoding, raw-byte/newline flags, and typed logical coercion once during
/// HIR-to-SIR lowering so neither `dfdl-parser` nor `dfdl-unparser` re-splits or re-parses
/// `occursStopValue` strings at runtime (`SIR-02`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and character entities
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `dfdl:occursStopValue`
#[derive(Debug, Clone)]
pub struct StopValueAlt {
    /// Original raw token (e.g. `"%ES;"`, `"%#r00;"`, `"-1"`, `"END"`), retained for raw-byte
    /// emission under dynamic encodings and diagnostics.
    pub token: Box<str>,
    /// `true` when the token is literally `"%ES;"`.
    pub is_es: bool,
    /// `true` when the token contains an unescaped `%NL;` entity (depends on runtime `outputNewLine`).
    pub has_nl: bool,
    /// `true` when the token contains any unescaped `%#rXX;` raw byte entity.
    pub has_raw_byte: bool,
    /// Pre-decoded character entity string (`""` for `%ES;`).
    pub decoded_text: Box<str>,
    /// Pre-parsed logical value for the element's `DfdlSimpleType` (honoring `is_positive_integer`),
    /// `None` if untyped, raw-byte, `%NL;`-bearing, calendar `%ES;`, or unparseable for the type.
    pub typed_value: Option<dfdl_infoset::DfdlValue>,
}

impl PartialEq for StopValueAlt {
    fn eq(&self, other: &Self) -> bool {
        let typed_eq = match (&self.typed_value, &other.typed_value) {
            (Some(a), Some(b)) => a.bitwise_eq(b),
            (None, None) => true,
            _ => false,
        };
        self.token == other.token
            && self.is_es == other.is_es
            && self.has_nl == other.has_nl
            && self.has_raw_byte == other.has_raw_byte
            && self.decoded_text == other.decoded_text
            && typed_eq
    }
}

impl Eq for StopValueAlt {}

/// Compiled executable plan for `dfdl:occursStopValue` (`DFDL 1.0 §16.1`).
///
/// Shared by both parser stop-value matching and unparser sentinel emission (`SIR-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopValuePlan {
    /// Pre-split, pre-decoded, pre-coerced stop-value alternatives in schema declaration order.
    pub alternatives: Box<[StopValueAlt]>,
    /// Precomputed `true` when at least one alternative is `%ES;` or decodes to `""` (`M14`).
    pub allows_empty_string: bool,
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
    /// Pre-parsed canonical `dfdl:outputNewLine` when static and valid (`R03`).
    pub output_new_line_kind: Option<OutputNewLineKind>,
    /// Precompiled executable stop-value plan for `dfdl:occursStopValue` (`SIR-02`).
    pub occurs_stop_value_plan: Option<Box<StopValuePlan>>,
    /// Precomputed prefix-length pattern and local type name (`P4`).
    pub prefix_extras: Option<Box<PrefixLengthExtras>>,
}

/// Boxed list of schema-authored raw `{ expr }` strings keyed by [`DynamicPropertyKey`](super::DynamicPropertyKey).
pub type DynPropRawList = Box<[(super::DynamicPropertyKey, Box<str>)]>;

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
    /// Raw `dfdl:nilValue` string retained strictly for `dfdl:property()` introspection (`SIR-03`).
    pub nil_value_raw: Option<Box<str>>,
    /// Raw `dfdl:occursStopValue` string retained strictly for `dfdl:property()` introspection (`SIR-02`).
    pub occurs_stop_value_raw: Option<Box<str>>,
    /// Declared/inherited `dfdl:occursCountKind` (omitted on elements, where `OccurrencePlan` owns it).
    pub occurs_count_kind: OccursCountKind,
    /// Constant `dfdl:occursCount` when specified on non-element terms (elements store it on `OccurrencePlan`).
    pub occurs_count_constant: Option<usize>,
    /// Authored raw `{ expr }` strings for dynamic properties whose runtime pools may be promoted
    /// to static constants by Lot S1 (`dfdl:property()` §18.5.3 must return the authored form).
    pub dyn_prop_raw: Option<DynPropRawList>,
}

impl PropertyIntrospectionPlan {
    /// Returns the schema-authored raw `{ expr }` text for a dynamic property key, if recorded.
    #[inline]
    #[must_use]
    pub fn dyn_prop_raw(&self, key: super::DynamicPropertyKey) -> Option<&str> {
        self.dyn_prop_raw
            .as_deref()?
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, s)| s.as_ref())
    }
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
            nil_value_raw: None,
            occurs_stop_value_raw: None,
            occurs_count_kind: OccursCountKind::default(),
            occurs_count_constant: None,
            dyn_prop_raw: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CompiledPadSpec, OutputNewLineKind};

    #[test]
    fn output_new_line_kind_roundtrips_all_canonical_spellings() {
        for (raw, expected, decoded) in [
            ("%LF;", OutputNewLineKind::Lf, "\n"),
            ("\n", OutputNewLineKind::Lf, "\n"),
            ("%CR;%LF;", OutputNewLineKind::CrLf, "\r\n"),
            ("\r\n", OutputNewLineKind::CrLf, "\r\n"),
            ("%CR;", OutputNewLineKind::Cr, "\r"),
            ("\r", OutputNewLineKind::Cr, "\r"),
            ("%NEL;", OutputNewLineKind::Nel, "\u{0085}"),
            ("\u{0085}", OutputNewLineKind::Nel, "\u{0085}"),
            ("%LS;", OutputNewLineKind::Ls, "\u{2028}"),
            ("\u{2028}", OutputNewLineKind::Ls, "\u{2028}"),
        ] {
            let parsed = OutputNewLineKind::parse(raw);
            assert_eq!(parsed, Some(expected), "failed parsing '{raw:?}'");
            assert_eq!(expected.as_str(), decoded);
        }
        for invalid in ["", "%NL;", "%ES;", "CRLF", "\n\r"] {
            assert_eq!(OutputNewLineKind::parse(invalid), None);
        }
    }

    #[test]
    fn compiled_pad_spec_parses_raw_byte_entity_and_literal() {
        assert_eq!(
            CompiledPadSpec::parse("%#r00;"),
            CompiledPadSpec::RawByte(0)
        );
        assert_eq!(
            CompiledPadSpec::parse("%#rFF;"),
            CompiledPadSpec::RawByte(0xFF)
        );
        assert_eq!(CompiledPadSpec::parse("%SP;"), CompiledPadSpec::Char(' '));
        assert_eq!(CompiledPadSpec::parse("0"), CompiledPadSpec::Char('0'));
        assert_eq!(CompiledPadSpec::parse(""), CompiledPadSpec::Char(' '));
    }
}
