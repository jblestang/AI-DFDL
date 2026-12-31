//! Scalar conversion of extracted text strings into typed `DfdlValue` instances.
//!
//! This module implements the post-framing text-to-value conversion stage of the
//! DFDL text parser pipeline. Once the framing and delimiter scanner has extracted
//! the raw text representation (and raw byte slice for `xs:hexBinary`) of a simple
//! element into a `TextScalarPayload`, `ParserEngine::decode_text_scalar_value_with_plan`
//! applies schema-directed trimming, evaluates any dynamic DFDL expression properties
//! (such as runtime separators, exponent representations, boolean reps, or calendar
//! patterns), and parses the scalar into its canonical infoset `DfdlValue`.
//!
//! # Architecture Role
//!
//! * **Trimming**: `trim_scalar_text` strips pad characters according to `dfdl:textTrimKind`
//!   unless framing already trimmed the payload or `dfdl:textPadChar` is a raw byte entity.
//! * **Dispatch**: `decode_text_scalar_value_with_plan` unwraps `PhysicalCodecPlan::RepType`
//!   wrappers and dispatches to string, hexBinary, boolean, calendar, zoned numeric, or
//!   standard/radix numeric decoders.
//! * **Numeric Evaluation Context**: `TextNumberEvalCtx` captures resolved static and dynamic
//!   number properties so signed integers, unsigned integers, floating-point values, and
//!   arbitrary-precision decimals/integers share consistent radix, pattern, zero-rep, and
//!   diagnostic formatting rules.
//!
//! # Parsing Pipeline Overview
//!
//! ```text
//! TextScalarPayload (raw_val_string, bytes, already_trimmed)
//!   └─> decode_text_scalar_value_with_plan
//!         ├─ unwrap PhysicalCodecPlan::RepType
//!         ├─ trim_scalar_text (unless already_trimmed or raw-byte pad)
//!         └─ dispatch by wire plan:
//!              ├─ TextString    ──> DfdlValue::String (zero-copy if untrimmed)
//!              ├─ TextHexBinary ──> decode_text_hex_binary (hex-pair or raw bytes)
//!              ├─ TextBoolean   ──> decode_text_boolean (dynamic true/false reps)
//!              ├─ TextCalendar  ──> decode_text_calendar (lang, pattern, tz exprs)
//!              └─ TextNumber
//!                   ├─ Zoned    ──> parse_zoned_text_scalar
//!                   └─ Standard ──> decode_text_numeric
//!                                     ├─ runtime separator & exponent validation
//!                                     ├─ ASCII plain-integer fast path
//!                                     ├─ textStandardZeroRep match
//!                                     └─ TextNumberEvalCtx::{parse_signed_int,
//!                                          parse_unsigned_int, parse_float,
//!                                          parse_decimal_or_integer}
//! ```
//!
//! # Strict vs. Lax Number Check Policy
//!
//! * `TextNumberCheckPolicy::Strict`: outer whitespace is preserved unless matched by
//!   `dfdl:textTrimKind` + pad char or pattern affixes; grouping separators, decimal points,
//!   and subpattern affixes must conform strictly to `dfdl:textNumberPattern`; patternless
//!   decimal/float fallbacks are disabled.
//! * `TextNumberCheckPolicy::Lax`: outer whitespace is tolerated around numbers, optional
//!   grouping separators and signs are normalized via `normalize_text_number_with_compiled`,
//!   and patternless numeric fields fall back to flexible decimal/float parsing.
//!
//! # Dynamic Property Resolution Precedence
//!
//! Runtime-evaluated DFDL properties follow the schema/parser precedence chain:
//! 1. Active `dynamic_overrides` on `ParserEngine` (when checked, e.g., `textBooleanTrueRep`,
//!    `textBooleanFalseRep`, `textStandardExponentRep`).
//! 2. Per-term dynamic expression AST (`ExprOrigin::DynamicProperty`) evaluated against
//!    the current `InfosetBuilder` and namespace bindings.
//! 3. Effective SIR/static `TextFormatPlan` or `CalendarPlan` property values.
//!
//! # Supported Simple Types & Output Mapping
//!
//! ```text
//! DfdlSimpleType                         Target DfdlValue variant
//! ─────────────────────────────────────────────────────────────────────────────
//! String                                 DfdlValue::String(String)
//! HexBinary                              DfdlValue::HexBinary(Vec<u8>)
//! Boolean                                DfdlValue::Boolean(bool)
//! DateTime / Date / Time                 DfdlValue::{DateTime, Date, Time}
//! Byte / Short / Int / Long              DfdlValue::{Byte, Short, Int, Long}
//! Unsigned{Byte, Short, Int, Long}       DfdlValue::Unsigned{Byte, Short, Int, Long}
//! Float / Double                         DfdlValue::{Float, Double}
//! Decimal / Integer / NonNegativeInteger DfdlValue::Decimal(canonical_str)
//! ```
//!
//! # Key Invariants
//!
//! * Zero-only inputs padded with `'0'` for numeric types collapse to `"0"` rather than an
//!   empty string when `trim_scalar_text` or `try_match_zero_rep` strips pad characters.
//! * Non-base-10 (`dfdl:textStandardBase` != 10) numbers reject signs and are forbidden for
//!   `xs:float`, `xs:double`, and `xs:decimal` per DFDL 1.0.
//! * `TextNumberCheckPolicy::Strict` forbids fallback to lax decimal/float heuristics when
//!   pattern matching fails.
//! * `xs:hexBinary` in text representation falls back to raw wire octets when byte decoding
//!   or ASCII hex-pair validation does not succeed.
//!
//! # Normative References
//!
//! * [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and trimming)
//! * [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties common to all simple types with text representation)
//! * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties for numbers with text representation)
//! * [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Properties for booleans with text representation)
//! * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties for calendar types with text representation)
//! * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Properties for opaque bytes / `xs:hexBinary`)
//! * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple datatype value spaces and lexical representations)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ParseInfosetSink};
use dfdl_sir::semantic::CompiledNumberPattern;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm, TextFormatPlan};
use dfdl_sir::types::{
    LengthUnits, TextNumberCheckPolicy, TextNumberRep, TextPadKind, TextTrimKind,
};

use super::super::calendar::{
    parse_calendar_from_text_with_compiled_opts, CalendarParseOpts, CalendarPatternRef,
};
use super::super::numbers::{
    convert_big_radix_to_dec, normalize_text_number_with_compiled, parse_flexible_float_with_props,
    parse_lax_decimal_int_i64_with_exp, parse_lax_decimal_uint_u64_with_exp,
    parse_strict_float_with_compiled, parse_strict_int_i64_with_compiled,
    parse_strict_uint_u64_with_compiled, resolve_pattern_affixes_and_sign_compiled,
    NormalizeTextNumberOpts, ParsedFloat, StrictFloatOptions, StrictIntParseOpts,
};
use super::super::ParserEngine;
use super::zoned::parse_zoned_text_scalar;

/// Extracted scalar content produced by text framing before type-specific parsing.
///
/// Carries both the decoded UTF-8 text string and the original raw byte slice so
/// string-oriented types and `xs:hexBinary` can share one handoff structure from
/// the framing layer. Passing `already_trimmed` prevents double-trimming when the
/// framing scanner has already stripped padding characters during extraction.
pub(in crate::text) struct TextScalarPayload {
    /// Decoded text representation of the element's content region (character units).
    pub(super) raw_val_string: String,
    /// Original un-decoded byte slice from the input stream for `xs:hexBinary` decoding.
    pub(super) bytes: Vec<u8>,
    /// Whether framing/extraction already stripped pad characters according to `dfdl:textTrimKind`.
    pub(super) already_trimmed: bool,
}

/// Pre-resolved evaluation context for parsing a standard or non-base-10 text number.
///
/// Holds borrowed schema metadata, evaluated dynamic DFDL properties (separators,
/// exponent marker), compiled ICU-like number pattern data, and optional normalized
/// decimal strings so integer, float, and decimal parsers operate consistently.
///
/// # Invariants
///
/// * When `base != 10`, DFDL forbids explicit `+`/`-` signs and restricts target types
///   to integer simple types (enforced earlier by `decode_text_numeric`).
/// * `grp_sep` defaults to `","` when `textStandardGroupingSeparator` is empty in static config.
/// * `allow_zero_frac` is `true` if no compiled pattern exists or the pattern allows fractional zeros.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number representation properties)
pub(super) struct TextNumberEvalCtx<'a> {
    /// Compiled semantic schema containing shared text formats and expression tables.
    ///
    /// Borrowed for the lifetime of the parse pass to resolve `TextFormatPlan`,
    /// `CalendarPlan`, and dynamic property ASTs without copying schema metadata.
    pub(super) schema: &'a SemanticSchema,
    /// Semantic element/simple-type term being decoded (used for facet and schema lookups).
    ///
    /// Supplies `term.id` for expression resolution, `term.facets()` for XSD integer subtype
    /// diagnostics, and `term.framing` for case sensitivity and padding rules.
    pub(super) term: &'a SemanticTerm,
    /// Effective text format plan for `term`, if present in the schema.
    ///
    /// `None` yields DFDL defaults (base 10, `"."` decimal separator, `","` grouping separator,
    /// no pattern, no zero/NaN/infinity overrides).
    pub(super) text_fmt: Option<&'a TextFormatPlan>,
    /// Strictness policy (`Strict` vs `Lax`) governing pattern, whitespace, and grouping checks.
    ///
    /// Controls both whether outer whitespace is trimmed before radix/decimal parsing and
    /// whether patternless fallback parsers may run.
    pub(super) check_policy: TextNumberCheckPolicy,
    /// Trimming mode applied to pad characters (`None`, `Head`, `Tail`, `Both`, or `PadChar`).
    ///
    /// Propagated to strict/lax pattern matchers and `try_match_zero_rep` so pad characters
    /// are stripped consistently across numeric sub-parsers.
    pub(super) trim_kind: TextTrimKind,
    /// Raw `dfdl:textNumberPattern` string, if configured on the format plan.
    ///
    /// When `Some`, lax normalization failures do not fall back to unpatterned decimal/float
    /// parsers because pattern constraints are authoritative.
    pub(super) pattern_opt: Option<&'a str>,
    /// Pre-compiled pattern metadata derived from `pattern_opt`, when available.
    ///
    /// Avoids re-parsing the ICU number pattern on every scalar occurrence and exposes
    /// structural flags (`has_vp`, `allows_zero_fraction`, `any_affix_has_whitespace`).
    pub(super) compiled_pat_opt: Option<&'a CompiledNumberPattern>,
    /// Numeric radix (`2`, `8`, `10`, or `16`) from `dfdl:textStandardBase`.
    ///
    /// Values other than `10` are restricted to integer simple types and forbid leading signs.
    pub(super) base: u32,
    /// Resolved `dfdl:textStandardDecimalSeparator` character/string (after dynamic evaluation).
    ///
    /// Defaults to `"."` when no static or dynamic decimal separator is specified.
    pub(super) dec_sep: Cow<'a, str>,
    /// Resolved `dfdl:textStandardGroupingSeparator` character/string (defaults to `","` when empty).
    ///
    /// Validated against `dec_sep` and `exp_rep` for distinctness in standard base-10 mode.
    pub(super) grp_sep: Cow<'a, str>,
    /// Effective `dfdl:textStandardExponentRep` marker (e.g., `"E"`), if any.
    ///
    /// May be multi-character when evaluated dynamically; normalized to `'E'` during pattern
    /// normalization before final numeric conversion.
    pub(super) exp_rep: Option<Cow<'a, str>>,
    /// Configured `dfdl:textStandardNaNRep` literal, if specified.
    ///
    /// Defaults to `"NaN"` in float parsing when `None`; empty string disables NaN matching.
    pub(super) nan_rep: Option<&'a str>,
    /// Configured `dfdl:textStandardInfinityRep` literal, if specified.
    ///
    /// Defaults to `"Infinity"` (plus `"INF"`/`"Inf"`) in float parsing when `None`.
    pub(super) inf_rep: Option<&'a str>,
    /// Whether case-insensitive matching is enabled (`dfdl:ignoreCase="yes"`).
    ///
    /// Applies to affixes, exponent markers, `textStandardZeroRep`, `NaN`, and `Infinity`.
    pub(super) ignore_case: bool,
    /// Pad character string for numeric trimming, if padding or trimming is active.
    ///
    /// Derived from `textNumberPadCharacter` or `textPadChar` when `trim_kind != None` or
    /// `textPadKind == PadChar`.
    pub(super) num_pad_char_str: Option<&'a str>,
    /// Whether a fractional part consisting solely of `'0'` digits is accepted for integer types.
    ///
    /// True when no compiled pattern exists or the pattern specifies fractional placeholders.
    pub(super) allow_zero_frac: bool,
    /// Pre-normalized signed decimal representation computed for types needing normalized diagnostics.
    ///
    /// Populated for unsigned integers and arbitrary-precision decimal/integer types so
    /// pattern-encoded negative values (e.g., `"(12)"` -> `"-12"`) report accurate errors.
    pub(super) normalized_storage: Option<String>,
    /// Untrimmed scalar text prior to `trim_scalar_text`, used when matching `textStandardZeroRep`.
    ///
    /// Needed when a zero representation itself consists of spaces or pad characters that
    /// `trim_scalar_text` removed from `val_str`.
    pub(super) raw_val_str: &'a str,
}

/// Trims pad characters from `raw_val_str` according to `trim_kind` and `simple_type`.
///
/// Selects the type-appropriate pad character (numeric, calendar, boolean, or generic
/// `textPadChar`), skips trimming if framing already trimmed the slice or the pad
/// character is a raw byte entity, and preserves `"0"` when a numeric field consists
/// entirely of `'0'` pad characters.
///
/// # Arguments
///
/// * `raw_val_str` - Extracted text slice prior to scalar trimming.
/// * `simple_type` - Target XSD/DFDL simple type determining which pad property applies.
/// * `schema` - Compiled semantic schema used to resolve text/calendar format plans.
/// * `term` - Semantic term owning the format properties.
/// * `already_trimmed` - `true` when the framing layer already stripped pad characters.
/// * `trim_kind` - Effective `dfdl:textTrimKind` policy for this term.
///
/// # Returns
///
/// A subslice of `raw_val_str` with applicable padding removed, or `"0"` for numeric
/// inputs whose non-empty all-zero content was completely trimmed by `'0'` padding.
///
/// # Edge Cases
///
/// * Raw byte pad entities (e.g., `%#r00;`) are left untouched here because byte-level
///   framing handles them before UTF-8 decoding.
/// * An empty `raw_val_str` remains `""` even under `'0'` padding so missing/empty
///   content still triggers empty-string diagnostics or nil handling upstream.
///
/// # Normative References
///
/// * [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind`, `textPadKind`, and pad character properties)
pub(super) fn trim_scalar_text<'a>(
    raw_val_str: &'a str,
    simple_type: DfdlSimpleType,
    schema: &SemanticSchema,
    term: &SemanticTerm,
    already_trimmed: bool,
    trim_kind: TextTrimKind,
) -> &'a str {
    // Skip redundant trimming when framing already stripped pad characters.
    if already_trimmed {
        return raw_val_str;
    }
    // Resolve pre-parsed type-specific pad spec (`Char` or `RawByte`, `R10`) so entity-encoded
    // pads like `%SP;` match their decoded Unicode scalar rather than literal entity text (`T5`).
    let pad_ch = match term.effective_pad_spec(schema, simple_type) {
        dfdl_sir::semantic::CompiledPadSpec::RawByte(_) => return raw_val_str,
        dfdl_sir::semantic::CompiledPadSpec::Char(ch) => ch,
    };
    // Strip matching pad characters from the head, tail, or both ends per `textTrimKind`.
    let trimmed = match trim_kind {
        TextTrimKind::None => raw_val_str,
        TextTrimKind::Head => raw_val_str.trim_start_matches(pad_ch),
        TextTrimKind::Tail => raw_val_str.trim_end_matches(pad_ch),
        TextTrimKind::Both | TextTrimKind::PadChar => raw_val_str.trim_matches(pad_ch),
    };
    // Preserve a single `"0"` when numeric zero-padding consumed every `'0'` in a non-empty field
    // (for example, `"0000"` with `textNumberPadCharacter="0"` represents numeric zero, not empty).
    if simple_type.is_numeric()
        && trimmed.is_empty()
        && !raw_val_str.is_empty()
        && pad_ch == '0'
        && raw_val_str.bytes().all(|b| b == b'0')
    {
        "0"
    } else {
        trimmed
    }
}

/// Converts an unsigned decimal digit string `int_str` and sign flag `is_neg` into an `i64`.
///
/// Handles the asymmetric two's-complement range of `i64` so `-9223372036854775808`
/// (`i64::MIN`) parses cleanly without overflowing `i64::MAX`.
///
/// # Arguments
///
/// * `is_neg` - Whether the number carries a negative sign.
/// * `int_str` - Unsigned ASCII decimal digit string (no leading sign or decimal point).
///
/// # Returns
///
/// `Some(value)` if `int_str` parses as `u64` and fits in `i64` after applying `is_neg`,
/// or `None` on invalid digits or signed 64-bit overflow.
///
/// # Edge Cases
///
/// * `-0` (`is_neg == true`, `int_str == "0"`) evaluates to `Some(0)` via `checked_neg()`.
/// * Values strictly between `i64::MAX` and `i64::MAX + 1` with `is_neg == false` return `None`.
pub(crate) fn parse_unsigned_as_i64(is_neg: bool, int_str: &str) -> Option<i64> {
    // Parse magnitude first as `u64` so `|i64::MIN|` (`2^63`) does not overflow prematurely.
    let abs_val = int_str.parse::<u64>().ok()?;
    if is_neg {
        // `|i64::MIN|` equals `(i64::MAX as u64) + 1`, which cannot be negated via `as i64`.
        let max_neg = (i64::MAX as u64).saturating_add(1);
        if abs_val > max_neg {
            // Magnitude exceeds `2^63`; out of range for `i64`.
            None
        } else if abs_val == max_neg {
            // Exact `i64::MIN` boundary case.
            Some(i64::MIN)
        } else {
            // Safe to cast to `i64` and negate since `abs_val <= i64::MAX as u64`.
            (abs_val as i64).checked_neg()
        }
    } else if abs_val > i64::MAX as u64 {
        // Positive values strictly above `i64::MAX` overflow signed 64-bit integer.
        None
    } else {
        Some(abs_val as i64)
    }
}


mod decode;
mod numeric;

/// Target element and raw text slice context shared by `decode_text_calendar` and `decode_text_numeric`.
pub(super) struct TextScalarDecodeTarget<'a> {
    pub(super) simple_type: DfdlSimpleType,
    pub(super) term: &'a SemanticTerm,
    pub(super) trim_kind: TextTrimKind,
    pub(super) elem_name: Option<&'a str>,
}

impl<'a> ParserEngine<'a> {
    /// Decodes an extracted `TextScalarPayload` into a typed `DfdlValue` according to `plan`.
    ///
    /// Unwraps `PhysicalCodecPlan::RepType` wrappers to obtain the underlying wire plan,
    /// trims pad characters via `trim_scalar_text`, and dispatches to the specialized
    /// string, hexBinary, boolean, calendar, zoned numeric, or standard/radix numeric decoder.
    ///
    /// # Dispatch Rules
    ///
    /// * `RepType` unwraps to its inner `wire_plan` because `simple_type` carries the logical
    ///   type while the wire plan dictates text encoding/trimming mechanics.
    /// * `TextString` reuses the owned `raw_val_string` without allocation when trimming was a no-op.
    /// * `TextHexBinary` consumes `payload.bytes` rather than `val_str` so invalid hex can fall back
    ///   losslessly to raw wire octets.
    /// * `TextNumber` branches on `TextNumberRep::Zoned` vs `Standard` before numeric parsing.
    ///
    /// # Arguments
    ///
    /// * `plan` - Physical codec plan compiled for `term` (possibly a `RepType` wrapper).
    /// * `simple_type` - Logical `DfdlSimpleType` of the element being parsed.
    /// * `term` - Semantic term supplying format, calendar, and expression metadata.
    /// * `payload` - Extracted text string, raw bytes, and trimming flag from framing.
    /// * `builder` - Current infoset builder context used to evaluate dynamic DFDL expressions.
    /// * `elem_name` - Optional element name for expression context and error reporting.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue)` matching the wire/logical scalar representation.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::InternalInvariant` if `plan` does not unwrap to a text codec plan.
    /// * `DFDLErrorKind::Parse` or `DFDLErrorKind::SchemaDefinition` propagated from the
    ///   type-specific decoder or runtime property evaluation.
    ///
    /// # Edge Cases
    ///
    /// * When `plan` is `PhysicalCodecPlan::RepType`, trimming uses the outer logical
    ///   `simple_type` while dispatch follows the unwrapped `wire_plan`.
    /// * When `payload.already_trimmed` is `true` or the pad char is a raw-byte entity,
    ///   `trim_scalar_text` returns `raw_val_str` unmodified.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties common to simple types with text representation)
    pub(in crate::text) fn decode_text_scalar_value_with_plan(
        &mut self,
        plan: &dfdl_sir::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        payload: TextScalarPayload,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        use dfdl_sir::semantic::PhysicalCodecPlan;

        // Unwrap `RepType` indirection so we inspect the actual wire-level text plan.
        let wire_plan = match plan {
            PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        // Verify that the wire plan is one of the five text scalar codec variants and extract `trim_kind`.
        // Binary plans must never reach this text scalar decoder.
        let (text_plan, trim_kind) = match wire_plan {
            PhysicalCodecPlan::TextString { trim_kind, .. }
            | PhysicalCodecPlan::TextNumber { trim_kind, .. }
            | PhysicalCodecPlan::TextBoolean { trim_kind, .. }
            | PhysicalCodecPlan::TextCalendar { trim_kind, .. }
            | PhysicalCodecPlan::TextHexBinary { trim_kind, .. } => (wire_plan, *trim_kind),
            _ => {
                return Err(DFDLError::internal_invariant_static(
                    "Internal Semantic IR invariant violation: expected text PhysicalCodecPlan",
                ));
            }
        };
        // Preserve `raw_val_str` for `textStandardZeroRep` matching before scalar trimming.
        let raw_val_str = payload.raw_val_string.as_str();
        // Trim pad characters using the type-specific pad character unless framing already trimmed.
        let val_str = trim_scalar_text(
            raw_val_str,
            simple_type,
            self.core.schema,
            term,
            payload.already_trimmed,
            trim_kind,
        );

        // Route to the decoder matching the physical text codec plan variant.
        match text_plan {
            PhysicalCodecPlan::TextString { .. } => {
                // Reuse the owned `String` buffer without allocation when no characters were trimmed
                // (`trim_scalar_text` returns a subslice of `raw_val_str`, so equal length implies identity).
                if val_str.len() == payload.raw_val_string.len() {
                    Ok(DfdlValue::String(payload.raw_val_string))
                } else {
                    Ok(DfdlValue::String(alloc::string::ToString::to_string(
                        val_str,
                    )))
                }
            }
            PhysicalCodecPlan::TextHexBinary { .. } => {
                // Decode hex text using raw bytes rather than `val_str` so binary fallback remains exact.
                self.decode_text_hex_binary(term, payload.bytes)
            }
            PhysicalCodecPlan::TextBoolean { .. } => {
                // Match `val_str` against decoded `textBooleanTrueRep` / `textBooleanFalseRep` token lists.
                self.decode_text_boolean(term, val_str, builder, elem_name)
            }
            PhysicalCodecPlan::TextCalendar {
                simple_type: cal_st,
                ..
            } => self.decode_text_calendar(
                &TextScalarDecodeTarget {
                    simple_type: *cal_st,
                    term,
                    trim_kind,
                    elem_name,
                },
                val_str,
                builder,
            ),
            PhysicalCodecPlan::TextNumber {
                simple_type: num_st,
                rep,
                ..
            } => {
                // Zoned numbers use dedicated overpunch/sign decoding rather than standard base-10/radix logic.
                // Resolve encoding and optional `textNumberPattern` directly from the term/schema.
                if *rep == TextNumberRep::Zoned {
                    // P5: Surface any lazily deferred static zoned SDE in O(1)/O(log k).
                    self.core.schema.check_deferred_sde(term.id, true)?;
                    let eff_enc = self.eff_encoding_sir(term);
                    let tf = term.text_format(self.core.schema);
                    let pattern_opt = tf.and_then(|t| t.text_number_pattern.as_deref());
                    return parse_zoned_text_scalar(*num_st, val_str, pattern_opt, tf, &eff_enc);
                }
                // Standard and non-base-10 numeric types share `decode_text_numeric`,
                // passing both trimmed `val_str` and untrimmed `raw_val_str` for zero-rep checks.
                self.decode_text_numeric(
                    &TextScalarDecodeTarget {
                        simple_type: *num_st,
                        term,
                        trim_kind,
                        elem_name,
                    },
                    (val_str, raw_val_str),
                    builder,
                )
            }
            // Exhaustive fallback arm for any text plan variant not matched above.
            _ => self.decode_text_numeric(
                &TextScalarDecodeTarget {
                    simple_type,
                    term,
                    trim_kind,
                    elem_name,
                },
                (val_str, raw_val_str),
                builder,
            ),
        }
    }

    /// Decodes an `xs:hexBinary` element whose bytes were extracted under text framing.
    ///
    /// Attempts to decode `bytes` using the effective character encoding of `term`; if the
    /// resulting trimmed string has a non-empty even length of ASCII hexadecimal digits,
    /// parses each pair of hex nibbles into raw binary bytes. Otherwise falls back to
    /// wrapping the raw byte slice directly in `DfdlValue::HexBinary`.
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term providing the effective `dfdl:encoding`.
    /// * `bytes` - Raw byte vector extracted from the stream.
    ///
    /// # Returns
    ///
    /// `DfdlValue::HexBinary` containing either the parsed hex octets or the original `bytes`.
    ///
    /// # Edge Cases
    ///
    /// * Empty text, odd hex digit counts, non-hex characters, or encoding decode errors all
    ///   preserve the original `bytes` slice verbatim rather than failing.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`xs:hexBinary` representation)
    fn decode_text_hex_binary(&self, term: &SemanticTerm, bytes: Vec<u8>) -> DFDLResult<DfdlValue> {
        let s = dfdl_core::encoding::decode_text_bytes(&bytes, self.eff_encoding_ref_sir(term))?;
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Ok(DfdlValue::HexBinary(Vec::new()));
        }
        if trimmed.len().checked_rem(2) != Some(0)
            || !trimmed.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Invalid xs:hexBinary text value '{}' (expected even number of hex digits)",
                    trimmed
                ),
            ));
        }
        let mut parsed_bytes = Vec::with_capacity(trimmed.len() / 2);
        let b_arr = trimmed.as_bytes();
        for i in (0..b_arr.len()).step_by(2) {
            let (Some(&b1), Some(&b2)) = (b_arr.get(i), b_arr.get(i.saturating_add(1))) else {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::ConversionFailed,
                    "Parse Error: Truncated hex digit pair in xs:hexBinary",
                ));
            };
            let (Some(h1), Some(h2)) = ((b1 as char).to_digit(16), (b2 as char).to_digit(16))
            else {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::ConversionFailed,
                    "Parse Error: Non-hex character in xs:hexBinary",
                ));
            };
            parsed_bytes.push(((h1 << 4) | h2) as u8);
        }
        Ok(DfdlValue::HexBinary(parsed_bytes))
    }

    /// Decodes an `xs:boolean` text value against `dfdl:textBooleanTrueRep` and `dfdl:textBooleanFalseRep`.
    ///
    /// Evaluates dynamic `textBooleanTrueRep` / `textBooleanFalseRep` expressions when no
    /// dynamic override is active, decodes DFDL string literal lists (respecting character-length
    /// equality constraints when required by framing), and compares `val_str` with optional
    /// case folding (`dfdl:ignoreCase`).
    ///
    /// # Arguments
    ///
    /// * `term` - Semantic term defining boolean format and framing properties.
    /// * `val_str` - Trimmed scalar text to match against true/false token lists.
    /// * `builder` - Infoset builder context for evaluating dynamic property expressions.
    /// * `elem_name` - Optional element name for expression context.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue::Boolean(true | false))` when `val_str` matches one of the decoded tokens.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if boolean rep validation fails or
    /// `DFDLErrorKind::Parse` when `val_str` matches neither true nor false tokens.
    ///
    /// # Edge Cases
    ///
    /// * Active `dynamic_overrides` bypass per-term expression evaluation so scoped runtime
    ///   overrides take precedence over term expressions.
    /// * Fixed-length boolean fields require true/false reps to have equal length in either
    ///   characters (`LengthUnits::Characters`) or encoded bytes (`enc`).
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Properties for booleans with text representation)
    fn decode_text_boolean(
        &mut self,
        term: &SemanticTerm,
        val_str: &str,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        // Read static `textBooleanTrueRep` / `textBooleanFalseRep` from the term's text format plan.
        let tf = term.text_format(self.core.schema);
        let static_true = tf.and_then(|t| t.text_boolean_true_rep.as_deref());
        let static_false = tf.and_then(|t| t.text_boolean_false_rep.as_deref());
        // Evaluate dynamic true/false rep expressions unless overridden by a parent runtime scope
        // (`dynamic_overrides` takes precedence over term-level dynamic property ASTs).
        let fallback_true = if self.dynamic_overrides.text_boolean_true_rep.is_none() {
            self.eval_sir_string_prop_opt(
                term,
                dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep,
                static_true,
                builder,
                elem_name,
            )?
        } else {
            None
        };
        let fallback_false = if self.dynamic_overrides.text_boolean_false_rep.is_none() {
            self.eval_sir_string_prop_opt(
                term,
                dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep,
                static_false,
                builder,
                elem_name,
            )?
        } else {
            None
        };
        // Prefer dynamically evaluated strings; otherwise read effective SIR boolean rep overrides
        // (which include `dynamic_overrides` and static defaults).
        let true_rep_opt = fallback_true
            .as_deref()
            .or_else(|| self.eff_bool_true_rep_sir(term));
        let false_rep_opt = fallback_false
            .as_deref()
            .or_else(|| self.eff_bool_false_rep_sir(term));
        // Fetch effective encoding and case-folding flag for entity decoding and length checks.
        let enc = self.eff_encoding_sir(term);
        let ignore_case = term.framing.ignore_case;
        let static_extras = tf.and_then(|t| t.static_extras.as_deref());
        let no_dyn_bool = !self.core.fused_telemetry.force_general_exec
            && self.dynamic_overrides.text_boolean_true_rep.is_none()
            && self.dynamic_overrides.text_boolean_false_rep.is_none()
            && self.dynamic_overrides.encoding.is_none()
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep)
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep)
            && !term
                .framing
                .dynamic_props
                .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding);
        if no_dyn_bool {
            if let Some(err) = static_extras.and_then(|e| e.static_bool_rep_error.as_ref()) {
                return Err(err.to_dfdl_error());
            }
        }
        // Decode DFDL entity/literal lists and enforce equal-length rules for fixed-length booleans
        // (checked in characters or encoded bytes depending on `lengthUnits`), or reuse
        // pre-validated static tokens (`Lot S5`).
        let parsed_bool = if no_dyn_bool
            && static_extras.is_some_and(|e| {
                e.static_bool_rep_validated
                    && e.compiled_bool_true_tokens.is_some()
                    && e.compiled_bool_false_tokens.is_some()
            }) {
            let tt = static_extras
                .and_then(|e| e.compiled_bool_true_tokens.as_deref())
                .unwrap_or(&[]);
            let ft = static_extras
                .and_then(|e| e.compiled_bool_false_tokens.as_deref())
                .unwrap_or(&[]);
            let matches_tok = |candidate: &str, tokens: &[alloc::boxed::Box<str>]| -> bool {
                tokens.iter().any(|tok| {
                    if ignore_case {
                        dfdl_core::properties::entities::eq_ignore_case(candidate, tok)
                    } else {
                        candidate == tok.as_ref()
                    }
                })
            };
            if matches_tok(val_str, tt) {
                Some(true)
            } else if matches_tok(val_str, ft) {
                Some(false)
            } else {
                None
            }
        } else {
            let (true_tokens, false_tokens) =
                dfdl_core::properties::entities::validate_and_decode_text_boolean_reps(
                    true_rep_opt,
                    false_rep_opt,
                    ignore_case,
                    dfdl_sir::semantic::text_boolean_requires_equal_length_from_framing(
                        &term.framing,
                    ),
                    term.framing.length_units == LengthUnits::Characters,
                    &enc,
                )?;
            // Compare `candidate` against all decoded tokens, folding case when `ignoreCase="yes"`.
            let matches_decoded = |candidate: &str, tokens: &[String]| -> bool {
                tokens.iter().any(|tok| {
                    if ignore_case {
                        dfdl_core::properties::entities::eq_ignore_case(candidate, tok)
                    } else {
                        candidate == tok
                    }
                })
            };
            // Check true tokens before false tokens; return parse error if neither list matches.
            if matches_decoded(val_str, &true_tokens) {
                Some(true)
            } else if matches_decoded(val_str, &false_tokens) {
                Some(false)
            } else {
                None
            }
        };
        // Wrap matched boolean into `DfdlValue::Boolean` or emit standard boolean parse error.
        parsed_bool.map(DfdlValue::Boolean).ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidBooleanLexical,
                "Parse Error: Unable to parse xs:boolean from text",
            )
        })
    }

}

