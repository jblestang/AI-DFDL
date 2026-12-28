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
pub(super) struct TextScalarPayload {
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
struct TextNumberEvalCtx<'a> {
    /// Compiled semantic schema containing shared text formats and expression tables.
    ///
    /// Borrowed for the lifetime of the parse pass to resolve `TextFormatPlan`,
    /// `CalendarPlan`, and dynamic property ASTs without copying schema metadata.
    schema: &'a SemanticSchema,
    /// Semantic element/simple-type term being decoded (used for facet and schema lookups).
    ///
    /// Supplies `term.id` for expression resolution, `term.facets()` for XSD integer subtype
    /// diagnostics, and `term.framing` for case sensitivity and padding rules.
    term: &'a SemanticTerm,
    /// Effective text format plan for `term`, if present in the schema.
    ///
    /// `None` yields DFDL defaults (base 10, `"."` decimal separator, `","` grouping separator,
    /// no pattern, no zero/NaN/infinity overrides).
    text_fmt: Option<&'a TextFormatPlan>,
    /// Strictness policy (`Strict` vs `Lax`) governing pattern, whitespace, and grouping checks.
    ///
    /// Controls both whether outer whitespace is trimmed before radix/decimal parsing and
    /// whether patternless fallback parsers may run.
    check_policy: TextNumberCheckPolicy,
    /// Trimming mode applied to pad characters (`None`, `Head`, `Tail`, `Both`, or `PadChar`).
    ///
    /// Propagated to strict/lax pattern matchers and `try_match_zero_rep` so pad characters
    /// are stripped consistently across numeric sub-parsers.
    trim_kind: TextTrimKind,
    /// Raw `dfdl:textNumberPattern` string, if configured on the format plan.
    ///
    /// When `Some`, lax normalization failures do not fall back to unpatterned decimal/float
    /// parsers because pattern constraints are authoritative.
    pattern_opt: Option<&'a str>,
    /// Pre-compiled pattern metadata derived from `pattern_opt`, when available.
    ///
    /// Avoids re-parsing the ICU number pattern on every scalar occurrence and exposes
    /// structural flags (`has_vp`, `allows_zero_fraction`, `any_affix_has_whitespace`).
    compiled_pat_opt: Option<&'a CompiledNumberPattern>,
    /// Numeric radix (`2`, `8`, `10`, or `16`) from `dfdl:textStandardBase`.
    ///
    /// Values other than `10` are restricted to integer simple types and forbid leading signs.
    base: u32,
    /// Resolved `dfdl:textStandardDecimalSeparator` character/string (after dynamic evaluation).
    ///
    /// Defaults to `"."` when no static or dynamic decimal separator is specified.
    dec_sep: Cow<'a, str>,
    /// Resolved `dfdl:textStandardGroupingSeparator` character/string (defaults to `","` when empty).
    ///
    /// Validated against `dec_sep` and `exp_rep` for distinctness in standard base-10 mode.
    grp_sep: Cow<'a, str>,
    /// Effective `dfdl:textStandardExponentRep` marker (e.g., `"E"`), if any.
    ///
    /// May be multi-character when evaluated dynamically; normalized to `'E'` during pattern
    /// normalization before final numeric conversion.
    exp_rep: Option<Cow<'a, str>>,
    /// Configured `dfdl:textStandardNaNRep` literal, if specified.
    ///
    /// Defaults to `"NaN"` in float parsing when `None`; empty string disables NaN matching.
    nan_rep: Option<&'a str>,
    /// Configured `dfdl:textStandardInfinityRep` literal, if specified.
    ///
    /// Defaults to `"Infinity"` (plus `"INF"`/`"Inf"`) in float parsing when `None`.
    inf_rep: Option<&'a str>,
    /// Whether case-insensitive matching is enabled (`dfdl:ignoreCase="yes"`).
    ///
    /// Applies to affixes, exponent markers, `textStandardZeroRep`, `NaN`, and `Infinity`.
    ignore_case: bool,
    /// Pad character string for numeric trimming, if padding or trimming is active.
    ///
    /// Derived from `textNumberPadCharacter` or `textPadChar` when `trim_kind != None` or
    /// `textPadKind == PadChar`.
    num_pad_char_str: Option<&'a str>,
    /// Whether a fractional part consisting solely of `'0'` digits is accepted for integer types.
    ///
    /// True when no compiled pattern exists or the pattern specifies fractional placeholders.
    allow_zero_frac: bool,
    /// Pre-normalized signed decimal representation computed for types needing normalized diagnostics.
    ///
    /// Populated for unsigned integers and arbitrary-precision decimal/integer types so
    /// pattern-encoded negative values (e.g., `"(12)"` -> `"-12"`) report accurate errors.
    normalized_storage: Option<String>,
    /// Untrimmed scalar text prior to `trim_scalar_text`, used when matching `textStandardZeroRep`.
    ///
    /// Needed when a zero representation itself consists of spaces or pad characters that
    /// `trim_scalar_text` removed from `val_str`.
    raw_val_str: &'a str,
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
fn trim_scalar_text<'a>(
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

impl<'a> TextNumberEvalCtx<'a> {
    /// Returns the pre-normalized number string if computed, or trims outer whitespace from `val_str`.
    ///
    /// Used primarily when formatting range/signedness error messages so normalized
    /// pattern-decoded bodies (including resolved signs) are reported consistently.
    ///
    /// # Arguments
    ///
    /// * `val_str` - Trimmed input scalar string.
    ///
    /// # Returns
    ///
    /// Borrowed reference to `normalized_storage` when present, otherwise `val_str.trim()`.
    ///
    /// # Edge Cases
    ///
    /// * Only populated for standard base-10 unsigned integers and decimal/integer types;
    ///   other types receive `val_str.trim()`.
    fn clean_num_str<'b>(&'b self, val_str: &'b str) -> &'b str {
        self.normalized_storage
            .as_deref()
            .unwrap_or_else(|| val_str.trim())
    }

    /// Returns the effective `dfdl:textStandardExponentRep` as an `Option<&str>`.
    ///
    /// Helper to avoid repeating `.as_deref()` across number-parsing helper invocations.
    ///
    /// # Returns
    ///
    /// `Some(exponent_rep)` if a static or dynamic exponent representation is configured,
    /// or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardExponentRep`)
    fn exp_rep_ref(&self) -> Option<&str> {
        self.exp_rep.as_deref()
    }

    /// Parses a signed integer value (`i64`) from `s` honoring base, check policy, and pattern.
    ///
    /// Dispatches between non-base-10 radix parsing (rejecting explicit signs), strict
    /// base-10 pattern validation, and lax base-10 normalization (including exponent
    /// expansion up to 20 digits and zero-valued fractional suffixes when permitted).
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the integer.
    ///
    /// # Returns
    ///
    /// `Some(i64)` on valid parse within 64-bit signed bounds, or `None` on syntax/range failure.
    ///
    /// # Edge Cases
    ///
    /// * `i64::MIN` (`-9223372036854775808`) is handled via `parse_unsigned_as_i64` in lax mode.
    /// * Scientific notation (e.g., `"1E3"`) expands up to 20 digits before integer parsing.
    /// * Trailing all-zero fractional parts (e.g., `"42.00"`) succeed when `allow_zero_frac` is `true`
    ///   and the integer part is non-empty.
    /// * When `pattern_opt` is `Some`, failed normalization does not fall back to patternless parsing.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`, `textNumberCheckPolicy`, `textNumberPattern`)
    fn parse_int(&self, s: &str) -> Option<i64> {
        // Non-base-10 integers in DFDL cannot carry '+' or '-' signs.
        // In Strict mode, outer whitespace is rejected by `from_str_radix`; in Lax mode,
        // leading/trailing whitespace is stripped first.
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            // Reject explicit sign prefixes even though Rust's `from_str_radix` normally accepts them.
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return i64::from_str_radix(clean, self.base).ok();
        }
        // Strict base-10 mode delegates directly to strict pattern/format validation
        // with no lax fallback. All separator, pad, trim, and exponent rules are checked.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_int_i64_with_compiled(
                s,
                &StrictIntParseOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            );
        }
        // Lax base-10 mode: first attempt pattern-aware normalization (strips affixes,
        // grouping separators, padding, and normalizes exponent marker to `'E'`).
        // Pass `strict = false` because `Strict` returned above.
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // Expand scientific notation (capped at 20 digits, which bounds any valid `i64`
            // magnitude) before integer parsing.
            if norm_str.contains('E') {
                norm_str = crate::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            // Direct integral match without decimal point.
            if let Some(v) = parse_unsigned_as_i64(is_neg, &norm_str) {
                return Some(v);
            }
            // Accept zero-valued fractional digits (e.g., "42.00") if the pattern permits them.
            // Require a non-empty integer part so bare ".00" is not treated as an integer.
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Some(v) = parse_unsigned_as_i64(is_neg, int_part) {
                            return Some(v);
                        }
                    }
                }
            }
        }
        // Only fall back to patternless lax decimal parsing when no pattern was specified;
        // if a pattern was given and normalization failed, the value must not bypass it.
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_int_i64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    /// Parses an unsigned integer value (`u64`) from `s` honoring base, check policy, and pattern.
    ///
    /// Mirrors `parse_int` for unsigned 64-bit targets: rejects signed non-base-10 inputs,
    /// enforces strict pattern validation when `check_policy` is `Strict`, and in `Lax` mode
    /// permits negative zero (`-0` or `-0.0`) while rejecting strictly negative non-zero values.
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the unsigned integer.
    ///
    /// # Returns
    ///
    /// `Some(u64)` on valid non-negative parse within 64-bit unsigned bounds, or `None` otherwise.
    ///
    /// # Edge Cases
    ///
    /// * Negative zero (`-0` or `-0.00` when `allow_zero_frac` is `true`) yields `Some(0)`.
    /// * Strictly negative values return `None` here so `parse_unsigned_int` can diagnose
    ///   signedness mismatches or fallback errors uniformly.
    /// * Non-base-10 values reject `+`/`-` prefixes regardless of `check_policy`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`, `textNumberCheckPolicy`, `textNumberPattern`)
    fn parse_uint(&self, s: &str) -> Option<u64> {
        // Non-base-10 unsigned integers reject explicit leading '+' or '-' signs.
        // Strict mode forbids outer whitespace; Lax mode trims it before `from_str_radix`.
        if self.base != 10 {
            let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
                s
            } else {
                s.trim()
            };
            if clean.starts_with('+') || clean.starts_with('-') {
                return None;
            }
            return u64::from_str_radix(clean, self.base).ok();
        }
        // Strict base-10 mode delegates directly to strict unsigned pattern validation;
        // negative non-zero values and unmatched affixes are rejected without lax fallback.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_uint_u64_with_compiled(
                s,
                &StrictIntParseOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            );
        }
        // Lax base-10 mode: normalize affixes/separators and expand scientific notation up to 20 digits.
        if let Some((is_neg, mut norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // Expand scientific notation up to 20 digits (`u64::MAX` is 20 decimal digits).
            if norm_str.contains('E') {
                norm_str = crate::rounding::expand_exponent_checked(&norm_str, 20)?;
            }
            // Reject negative values unless the parsed magnitude is zero (`-0` -> `0`).
            if let Ok(v) = norm_str.parse::<u64>() {
                if !is_neg || v == 0 {
                    return Some(v);
                }
            }
            // Accept zero-valued fractional digits (e.g., "10.00") if permitted by pattern.
            // Like the integral path, negative zero (`-0.00`) maps to `Some(0)`.
            if self.allow_zero_frac {
                if let Some((int_part, dec_part)) = norm_str.split_once('.') {
                    if !int_part.is_empty() && dec_part.chars().all(|c| c == '0') {
                        if let Ok(v) = int_part.parse::<u64>() {
                            if !is_neg || v == 0 {
                                return Some(v);
                            }
                        }
                    }
                }
            }
        }
        // Only fall back to patternless lax unsigned parsing when no pattern was specified;
        // when a pattern is present, failed normalization is authoritative.
        if self.pattern_opt.is_some() {
            None
        } else {
            parse_lax_decimal_uint_u64_with_exp(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        }
    }

    /// Parses a floating-point value (`ParsedFloat`) from `s` honoring strict/lax policy and special reps.
    ///
    /// In `Strict` mode, delegates to `parse_strict_float_with_compiled`. In `Lax` mode:
    /// 1. Matches bare `NaN` (or `dfdl:textStandardNaNRep`) without pattern affixes or signs.
    /// 2. Matches `Infinity` / `INF` (or `dfdl:textStandardInfinityRep`), resolving pattern affixes
    ///    and negative subpattern signs when a `CompiledNumberPattern` is present.
    /// 3. Normalizes finite numbers via `normalize_text_number_with_compiled` and parses with
    ///    `parse_flexible_float_with_props`, flipping signs when a negative subpattern matched.
    /// 4. Falls back to `parse_flexible_float_with_props` directly only when no pattern is configured.
    ///
    /// # Arguments
    ///
    /// * `s` - Trimmed scalar text representing the floating-point value.
    ///
    /// # Returns
    ///
    /// `Some(ParsedFloat)` (`Finite`, `NaN`, `PosInf`, or `NegInf`) on success, or `None` on failure.
    ///
    /// # Edge Cases
    ///
    /// * `NaN` never accepts leading signs or pattern affixes; if normalization produces `NaN`, it is
    ///   intentionally ignored so patterned `NaN` cannot slip through.
    /// * When a compiled pattern's affix includes whitespace, `dir_untrimmed` is tested before
    ///   `clean_lax` so affix spaces are not prematurely stripped.
    /// * Pattern sign (`is_neg`) and normalized body sign (`n`) combine via XOR (`is_neg ^ n`).
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardNaNRep`, `textStandardInfinityRep`, `textNumberPattern`)
    fn parse_float(&self, s: &str) -> Option<ParsedFloat> {
        // Strict mode validates pattern affixes, grouping, pad characters, and special reps in one pass.
        // `StrictFloatOptions` bundles NaN/Inf/exponent reps, case folding, and trim settings.
        if self.check_policy == TextNumberCheckPolicy::Strict {
            return parse_strict_float_with_compiled(
                s,
                self.pattern_opt,
                self.compiled_pat_opt,
                &self.dec_sep,
                &self.grp_sep,
                StrictFloatOptions {
                    nan_rep: self.nan_rep,
                    inf_rep: self.inf_rep,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                },
            );
        }
        // Lax mode strips outer whitespace first, then directional numeric pad characters, then
        // any remaining outer whitespace uncovered by pad trimming before checking NaN/Inf.
        let clean_lax = {
            let mut c = s.trim();
            if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    // Remove leading/trailing pad characters in the direction specified by `trim_kind`,
                    // then re-trim whitespace that may have been adjacent to the pad run.
                    c = super::super::numbers::trim_pad_directional(c, pad, self.trim_kind);
                    c = c.trim();
                }
            }
            c
        };
        // Helper matching non-empty `textStandardNaNRep` (with optional case folding).
        // Empty `r` disables matching so empty fields cannot match an empty NaN rep.
        let eq_nan_rep = |candidate: &str, r: &str| {
            !r.is_empty()
                && (candidate == r
                    || (self.ignore_case
                        && dfdl_core::properties::entities::eq_ignore_case(candidate, r)))
        };
        // Check bare NaN representation first; NaN does not take signs or pattern affixes in DFDL.
        // When `textStandardNaNRep` is unset, default to `"NaN"`.
        let is_bare_nan = match self.nan_rep {
            Some(r) => eq_nan_rep(clean_lax, r),
            None => eq_nan_rep(clean_lax, "NaN"),
        };
        if is_bare_nan {
            return Some(ParsedFloat::NaN);
        }
        // When a pattern is compiled, try resolving positive/negative affixes around infinity
        // representations before falling back to finite numeric normalization.
        if let Some(c_pat) = self.compiled_pat_opt {
            let had_ws = super::super::numbers::has_outer_whitespace(s);
            // Apply directional pad trimming without `.trim()` so whitespace-bearing affixes remain intact.
            let dir_untrimmed = if self.trim_kind != TextTrimKind::None {
                if let Some(pad) = self.num_pad_char_str.filter(|p| !p.is_empty()) {
                    super::super::numbers::trim_pad_directional(s, pad, self.trim_kind)
                } else {
                    s
                }
            } else {
                s
            };
            // Preserve outer whitespace when an affix itself contains whitespace, rejecting inner signs
            // in the body so `clean_lax` can re-resolve if needed.
            // Pass `strict = false` because this branch exclusively handles `TextNumberCheckPolicy::Lax`.
            let m_opt = if had_ws && c_pat.any_affix_has_whitespace {
                resolve_pattern_affixes_and_sign_compiled(
                    dir_untrimmed,
                    c_pat,
                    had_ws,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
                // If an affix consumed whitespace but left a sign inside `body_str`, retry on `clean_lax`.
                .filter(|m| !m.body_str.trim().starts_with(['+', '-']))
                .or_else(|| {
                    resolve_pattern_affixes_and_sign_compiled(
                        clean_lax,
                        c_pat,
                        false,
                        self.trim_kind,
                        self.num_pad_char_str,
                        false,
                    )
                })
            } else {
                // No affix uses whitespace, so match affixes directly on the trimmed `clean_lax` slice.
                resolve_pattern_affixes_and_sign_compiled(
                    clean_lax,
                    c_pat,
                    false,
                    self.trim_kind,
                    self.num_pad_char_str,
                    false,
                )
            };
            // Match `Inf` inside the resolved affix body (`allow_nan=false`, `allow_inf=true`, `allow_bare_signs=false`).
            // If the negative subpattern matched (`m.is_neg`), flip `PosInf` to `NegInf`.
            if let Some(m) = m_opt {
                if let Some(special) = super::super::numbers::match_special_inf_nan(
                    m.body_str.trim(),
                    self.nan_rep,
                    self.inf_rep,
                    self.ignore_case,
                    false,
                    true,
                    false,
                ) {
                    return Some(match special {
                        ParsedFloat::PosInf if m.is_neg => ParsedFloat::NegInf,
                        other => other,
                    });
                }
            }
        } else if let Some(special) = super::super::numbers::match_special_inf_nan(
            clean_lax,
            self.nan_rep,
            self.inf_rep,
            self.ignore_case,
            false,
            true,
            true,
        ) {
            // Without a pattern, allow bare `+`/`-` signs directly on infinity tokens
            // (`allow_nan=false`, `allow_inf=true`, `allow_bare_signs=true`).
            return Some(special);
        }
        // Normalize finite float text (separators, affixes, exponent marker) before flexible parsing.
        // Passes `strict = false` because `Strict` returned at the top of `parse_float`.
        if let Some((is_neg, norm_str)) = normalize_text_number_with_compiled(
            s,
            &NormalizeTextNumberOpts {
                pattern: self.pattern_opt,
                compiled_pattern: self.compiled_pat_opt,
                decimal_sep: &self.dec_sep,
                grouping_sep: &self.grp_sep,
                pad_char: self.num_pad_char_str,
                trim_kind: self.trim_kind,
                strict: false,
                exp_rep: self.exp_rep_ref(),
                ignore_case: self.ignore_case,
            },
        ) {
            // `norm_str` already normalized `exp_rep` -> `'E'`; do not pass `exp_rep` again.
            // NaN never takes pattern affixes or signs (bare NaN checked above).
            // Decimal separator is `"."` and grouping separator is `""` after normalization.
            // `norm_str` already stripped sign and pattern affixes; reject residual leading signs
            // (e.g., `"+-1.5"` or `"--1.5"`) instead of letting `parse_flexible_float_with_props`
            // strip a second sign (`AUD-F17`).
            if norm_str.starts_with(['+', '-']) {
                return None;
            }
            if let Some(pf) = parse_flexible_float_with_props(
                &norm_str,
                ".",
                "",
                self.nan_rep,
                self.inf_rep,
                None,
                self.ignore_case,
            ) {
                if !matches!(pf, ParsedFloat::NaN) {
                    // Combine pattern sign `is_neg` with any sign parsed from `norm_str` via XOR
                    // (e.g., negative subpattern around `-1.5` cancels or combines consistently).
                    // Infinity polarity flips when the pattern itself matched a negative subpattern.
                    return Some(match pf {
                        ParsedFloat::Finite { is_neg: n, repr } => ParsedFloat::Finite {
                            is_neg: is_neg ^ n,
                            repr,
                        },
                        ParsedFloat::PosInf if is_neg => ParsedFloat::NegInf,
                        ParsedFloat::NegInf if is_neg => ParsedFloat::PosInf,
                        other => other,
                    });
                }
            }
        }
        // Only fall back to unpatterned flexible float parsing if no pattern was supplied;
        // patterned values that failed normalization must not bypass pattern affixes.
        if self.pattern_opt.is_none() {
            parse_flexible_float_with_props(
                s,
                &self.dec_sep,
                &self.grp_sep,
                self.nan_rep,
                self.inf_rep,
                self.exp_rep_ref(),
                self.ignore_case,
            )
        } else {
            None
        }
    }

    /// Produces a detailed out-of-range `DFDLError` when a non-base-10 integer exceeds 64-bit bounds.
    ///
    /// Attempts to decode `s` in `self.base` via `u128` first, then falls back to arbitrary-size
    /// `convert_big_radix_to_dec` so error messages report both the decimal value and raw digits.
    ///
    /// # Arguments
    ///
    /// * `s` - Input text that failed 64-bit radix parsing.
    /// * `type_name` - XSD type name (e.g., `"xs:int"`) included in the diagnostic message.
    ///
    /// # Returns
    ///
    /// `Some(DFDLError)` if `self.base != 10` and `s` consists solely of valid digits in `self.base`,
    /// or `None` for base-10 inputs, signed inputs, empty strings, or invalid radix characters.
    ///
    /// # Edge Cases
    ///
    /// * Preserves outer whitespace in `Strict` mode so padded/spaced radix inputs are reported as
    ///   syntax errors rather than overflow.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
    fn parse_radix_u128_overflow(&self, s: &str, type_name: &str) -> Option<DFDLError> {
        // Base-10 overflow diagnostics are handled separately in `int_parse_err`.
        if self.base == 10 {
            return None;
        }
        let clean = if self.check_policy == TextNumberCheckPolicy::Strict {
            s
        } else {
            s.trim()
        };
        // Signed or empty inputs represent syntax errors rather than radix magnitude overflow.
        if clean.starts_with('+') || clean.starts_with('-') || clean.is_empty() {
            return None;
        }
        // Fast path: value fits in `u128` even though it overflowed `i64`/`u64`.
        if let Ok(dec_val) = u128::from_str_radix(clean, self.base) {
            return Some(DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    dec_val,
                    clean,
                    type_name
                ),
            ));
        }
        // Arbitrary-precision fallback when all characters are valid digits for `self.base`
        // (e.g. a 40-hex-digit integer exceeding `u128::MAX`).
        if clean.chars().all(|c| c.is_digit(self.base)) {
            if let Ok(dec_val) = convert_big_radix_to_dec(clean, self.base) {
                return Some(DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Parse Error: Parsed value {} ({}) out of range for {}",
                        dec_val,
                        clean,
                        type_name
                    ),
                ));
            }
        }
        None
    }

    /// Formats a range-overflow `DFDLError` tailored to base-10 vs non-base-10 representations.
    ///
    /// # Arguments
    ///
    /// * `val_display` - Decoded numeric value to display in non-base-10 error messages.
    /// * `raw` - Original scalar text shown to the user.
    /// * `type_name` - Target XSD type name (e.g., `"xs:short"`, `"xs:unsignedByte"`).
    ///
    /// # Returns
    ///
    /// A `DFDLError` of kind `DFDLErrorKind::Parse`.
    ///
    /// # Edge Cases
    ///
    /// * Non-base-10 diagnostics include both the decimal representation (`val_display`) and
    ///   trimmed raw radix text (`raw.trim()`) to match Daffodil-compatible diagnostic wording.
    fn range_err(
        &self,
        val_display: &dyn core::fmt::Display,
        raw: &str,
        type_name: &str,
    ) -> DFDLError {
        if self.base != 10 {
            // Non-base-10 diagnostics show both the base-10 value and trimmed raw radix literal.
            DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} ({}) out of range for {}",
                    val_display,
                    raw.trim(),
                    type_name
                ),
            )
        } else {
            DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!("Parsed value {} out of range for {}", raw, type_name),
            )
        }
    }

    /// Constructs a diagnostic `DFDLError` when integer parsing returns `None`.
    ///
    /// Classifies the failure into radix overflow, `NaN`/`Infinity` out-of-range for integer
    /// types, base-10 64-bit integer overflow, empty input, invalid radix characters, or a
    /// generic syntax error.
    ///
    /// # Arguments
    ///
    /// * `raw` - Scalar text that failed to parse as an integer.
    /// * `type_name` - XSD type name (used to distinguish signed vs `"unsigned"` overflow checks).
    ///
    /// # Returns
    ///
    /// A `DFDLError` with kind `DFDLErrorKind::Parse` and a specific diagnostic message.
    fn int_parse_err(&self, raw: &str, type_name: &str) -> DFDLError {
        // First check if a valid non-base-10 digit string simply overflowed 64 bits so the error
        // reports the decoded decimal value alongside the raw radix digits.
        if let Some(err) = self.parse_radix_u128_overflow(raw, type_name) {
            return err;
        }
        let clean = raw.trim();
        if self.base == 10 {
            // Report explicit `NaN` or `Infinity` representations as out-of-range for integer types
            // rather than generic syntax failures.
            if let Some(nan_s) = self.nan_rep {
                // Non-empty `textStandardNaNRep` matches exact string or ASCII case-insensitively.
                if !nan_s.is_empty()
                    && (clean == nan_s || (self.ignore_case && clean.eq_ignore_ascii_case(nan_s)))
                {
                    return DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: NaN ('{}') is Out of range for {}",
                            clean,
                            type_name
                        ),
                    );
                }
            }
            if let Some(inf_s) = self.inf_rep {
                if !inf_s.is_empty() {
                    // Strip optional leading `+` or `-` before comparing against `textStandardInfinityRep`.
                    let stripped_inf = clean
                        .strip_prefix('-')
                        .or_else(|| clean.strip_prefix('+'))
                        .unwrap_or(clean);
                    if stripped_inf == inf_s
                        || (self.ignore_case && stripped_inf.eq_ignore_ascii_case(inf_s))
                    {
                        return DFDLError::parse(
                            dfdl_core::ParseKind::ValueOutOfRange,
                            &alloc::format!(
                                "Parse Error: Infinity ('{}') is Out of range for {}",
                                clean,
                                type_name
                            ),
                        );
                    }
                }
            }
            // Detect well-formed decimal integers that exceed `i64` or `u64` capacity.
            let digits = clean
                .strip_prefix('+')
                .or_else(|| clean.strip_prefix('-'))
                .unwrap_or(clean);
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                // Unsigned types reject any `-` prefix as well as magnitudes exceeding `u64::MAX`.
                let is_overflow = if type_name.contains("unsigned") {
                    clean.starts_with('-') || digits.parse::<u64>().is_err()
                } else {
                    clean.parse::<i64>().is_err()
                };
                if is_overflow {
                    return DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: Parsed value {} is Out of Range for {}",
                            clean,
                            type_name
                        ),
                    );
                }
            }
        }
        // Fall back to empty-string, invalid-radix, or general syntax parse diagnostics:
        // 1. Empty string after trimming.
        // 2. Non-base-10 string containing characters outside the configured radix.
        // 3. General base-10 syntax/pattern mismatch.
        if clean.is_empty() {
            DFDLError::parse(
                dfdl_core::ParseKind::PatternMismatch,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: (empty string)",
                    type_name
                ),
            )
        } else if self.base != 10 {
            DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: '{}' in base-{} (invalid characters)",
                    type_name, clean, self.base
                ),
            )
        } else {
            DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from text: {}",
                    type_name,
                    clean
                ),
            )
        }
    }

    /// Attempts to match `dfdl:textStandardZeroRep` and synthesize a zero `DfdlValue`.
    ///
    /// Applies only to standard base-10 numbers (never zoned or non-base-10). Checks both
    /// the pad-trimmed candidate (collapsing all-`'0'` zero-padded text to `"0"`) and the
    /// untrimmed `self.raw_val_str` against the whitespace-separated DFDL string literal list
    /// in `textStandardZeroRep`.
    ///
    /// # Arguments
    ///
    /// * `val_str` - Scalar text after outer `trim_scalar_text`.
    /// * `simple_type` - Numeric `DfdlSimpleType` determining the zero `DfdlValue` variant.
    ///
    /// # Returns
    ///
    /// `Some(zero_value)` matching `simple_type` if `textStandardZeroRep` matches, or `None`.
    ///
    /// # Edge Cases
    ///
    /// * An empty or whitespace-only `textStandardZeroRep` defines no zero representation and
    ///   immediately yields `None`.
    /// * If `'0'` pad trimming reduced a non-empty all-`'0'` field to `""`, `zero_candidate` is
    ///   restored to `"0"` so `textStandardZeroRep="0"` still matches.
    /// * Decimal/integer types produce `DfdlValue::Decimal("0")`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardZeroRep`)
    fn try_match_zero_rep(&self, val_str: &str, simple_type: DfdlSimpleType) -> Option<DfdlValue> {
        let tf = self.text_fmt?;
        // `textStandardZeroRep` only applies to standard base-10 representations
        // (zoned numbers and non-base-10 radices do not consult it).
        if self.base != 10 || tf.text_number_rep == TextNumberRep::Zoned {
            return None;
        }
        let zero_reps = tf.text_standard_zero_rep.as_deref()?;
        // Strip numeric pad characters according to `trim_kind` before matching zero reps,
        // because `val_str` may still carry `textNumberPadCharacter` if generic trimming used `textPadChar`.
        // `Both` and `PadChar` both trim leading and trailing occurrences of `num_pad_char_str`.
        let zero_candidate_raw = match self.trim_kind {
            TextTrimKind::Head => val_str
                .trim_start_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c))),
            TextTrimKind::Tail => val_str
                .trim_end_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c))),
            TextTrimKind::Both | TextTrimKind::PadChar => {
                val_str.trim_matches(|c: char| self.num_pad_char_str.is_some_and(|p| p.contains(c)))
            }
            TextTrimKind::None => val_str,
        };
        // Preserve `"0"` if numeric `'0'` padding trimmed every character from an all-zero value.
        let zero_candidate = if zero_candidate_raw.is_empty()
            && !val_str.is_empty()
            && self.num_pad_char_str.is_some_and(|p| p.contains('0'))
            && val_str.bytes().all(|b| b == b'0')
        {
            "0"
        } else {
            zero_candidate_raw
        };

        // An empty zero-rep list defines no zero representation (DFDL §13.6).
        // Reuse pre-parsed token sequences from `StaticTextFormatExtras` when available (`P4`),
        // falling back to runtime list splitting only for dynamic/uncompiled values.
        let is_zero = if let Some(compiled) = tf
            .static_extras
            .as_deref()
            .and_then(|e| e.compiled_zero_reps.as_deref())
        {
            compiled.iter().any(|toks| {
                crate::delimiters::match_delim_tokens_against_str(
                    toks,
                    zero_candidate,
                    self.ignore_case,
                ) || crate::delimiters::match_delim_tokens_against_str(
                    toks,
                    self.raw_val_str,
                    self.ignore_case,
                )
            })
        } else {
            !zero_reps.trim().is_empty()
                && (crate::delimiters::match_dfdl_string_literal_list(
                    zero_reps,
                    zero_candidate,
                    self.ignore_case,
                ) || crate::delimiters::match_dfdl_string_literal_list(
                    zero_reps,
                    self.raw_val_str,
                    self.ignore_case,
                ))
        };
        if !is_zero {
            return None;
        }
        // Construct the typed zero `DfdlValue` corresponding to `simple_type`.
        // Integer and float variants emit numeric zeros; canonical decimal/integer types emit `"0"`.
        // Non-numeric simple types return `None` because `textStandardZeroRep` does not apply.
        match simple_type {
            DfdlSimpleType::Int => Some(DfdlValue::Int(0)),
            DfdlSimpleType::Long => Some(DfdlValue::Long(0)),
            DfdlSimpleType::Short => Some(DfdlValue::Short(0)),
            DfdlSimpleType::Byte => Some(DfdlValue::Byte(0)),
            DfdlSimpleType::UnsignedInt => Some(DfdlValue::UnsignedInt(0)),
            DfdlSimpleType::UnsignedLong => Some(DfdlValue::UnsignedLong(0)),
            DfdlSimpleType::UnsignedShort => Some(DfdlValue::UnsignedShort(0)),
            DfdlSimpleType::UnsignedByte => Some(DfdlValue::UnsignedByte(0)),
            DfdlSimpleType::Float => Some(DfdlValue::Float(0.0)),
            DfdlSimpleType::Double => Some(DfdlValue::Double(0.0)),
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => {
                Some(DfdlValue::Decimal(alloc::string::ToString::to_string("0")))
            }
            _ => None,
        }
    }

    /// Parses and range-checks a signed fixed-width integer (`xs:long`, `xs:int`, `xs:short`, `xs:byte`).
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target signed integer `DfdlSimpleType` (`Long`, `Int`, `Short`, or `Byte`).
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// Typed `DfdlValue` (`Long`, `Int`, `Short`, or `Byte`) on success.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` via `int_parse_err` on syntax/64-bit failure or
    /// `range_err` when the parsed `i64` overflows the narrower target width.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.3.16-3.3.19](https://www.w3.org/TR/xmlschema-2/) (`xs:long`, `xs:int`, `xs:short`, `xs:byte` value bounds)
    fn parse_signed_int(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        // Parse into `i64` first using base, check-policy, and pattern rules.
        let v = self
            .parse_int(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        // Narrow the 64-bit signed integer into the exact target XSD subtype width:
        // `Long` fits directly, `Int`/`Short`/`Byte` check 32/16/8-bit signed bounds via `try_from`.
        // Note: fallback arm `_` handles `DfdlSimpleType::Byte`.
        match simple_type {
            DfdlSimpleType::Long => Ok(DfdlValue::Long(v)),
            DfdlSimpleType::Int => i32::try_from(v)
                .map(DfdlValue::Int)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            DfdlSimpleType::Short => i16::try_from(v)
                .map(DfdlValue::Short)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
            _ => i8::try_from(v)
                .map(DfdlValue::Byte)
                .map_err(|_| self.range_err(&v, val_str, type_name)),
        }
    }

    /// Parses and range-checks an unsigned fixed-width integer (`xs:unsignedLong`..`xs:unsignedByte`).
    ///
    /// Explicitly detects negative numeric bodies (from either `normalized_storage` or base-10
    /// `val_str`) unless the value is `-0` so signedness mismatches produce the expected DFDL
    /// signedness diagnostic before falling through to generic parse errors.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Target unsigned integer `DfdlSimpleType`.
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// Typed unsigned `DfdlValue` (`UnsignedLong`, `UnsignedInt`, `UnsignedShort`, or `UnsignedByte`).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on negative non-zero values, syntax errors, or integer
    /// narrowing overflow.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.3.21-3.3.24](https://www.w3.org/TR/xmlschema-2/) (`xs:unsignedLong`..`xs:unsignedByte` value bounds)
    fn parse_unsigned_int(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        let type_name = simple_type.xsd_name();
        // Recognizes numeric bodies (optionally with decimal point / exponent) after a leading `-`
        // so pattern-derived negative values (e.g. `(42)`) are detected in `normalized_storage`.
        // Splits off any `'E'`/`'e'` exponent suffix before inspecting mantissa characters.
        let is_numeric_neg_body = |b: &str| {
            let core = b.split(['E', 'e']).next().unwrap_or(b);
            !core.is_empty()
                && core.bytes().any(|c| c.is_ascii_digit())
                && core.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        };
        // Distinguish negative non-zero numbers from syntax errors for clearer signedness diagnostics:
        // - Check `normalized_storage` for a negative sign synthesized by pattern affixes.
        // - Check raw base-10 `-digits` directly.
        // - Exclude `-0` / `-0.0` (where `parse_uint` returns `Some(0)`) because negative zero is valid `0`.
        let has_neg_num = (self
            .normalized_storage
            .as_deref()
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(is_numeric_neg_body)
            || (self.base == 10
                && val_str
                    .trim()
                    .strip_prefix('-')
                    .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))))
            && !(self.base == 10 && self.parse_uint(val_str) == Some(0));
        if has_neg_num {
            // Prefer the normalized negative representation if it begins with `-`; otherwise raw trimmed input.
            let clean = self.clean_num_str(val_str);
            let disp = if clean.starts_with('-') {
                clean
            } else {
                val_str.trim()
            };
            return Err(DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Parsed value {} out of range for {}: must match in signedness (xs:unsignedLong or xs:long or a subtype of those)",
                    disp, type_name
                ),
            ));
        }
        let v = self
            .parse_uint(val_str)
            .ok_or_else(|| self.int_parse_err(val_str, type_name))?;
        // Narrow `u64` into `u8`, `u16`, `u32`, or keep as `u64` for `UnsignedLong`
        // (`UnsignedLong` already fits within `u64` returned by `parse_uint`).
        let fits = match simple_type {
            DfdlSimpleType::UnsignedByte => u8::try_from(v).ok().map(DfdlValue::UnsignedByte),
            DfdlSimpleType::UnsignedShort => u16::try_from(v).ok().map(DfdlValue::UnsignedShort),
            DfdlSimpleType::UnsignedInt => u32::try_from(v).ok().map(DfdlValue::UnsignedInt),
            _ => Some(DfdlValue::UnsignedLong(v)),
        };
        // Format range errors differently for non-base-10 (includes decimal + radix) vs base-10
        // (includes the XSD unsigned hierarchy message expected by Daffodil tests).
        fits.ok_or_else(|| {
            if self.base != 10 {
                self.range_err(&v, val_str, type_name)
            } else {
                DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Parsed value {} out of range for {} (xs:unsignedLong or xs:long or a subtype of those)",
                        val_str.trim(),
                        type_name
                    ),
                )
            }
        })
    }

    /// Parses arbitrary-precision `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` values.
    ///
    /// Supports both base-10 (with pattern normalization, up to 10,000-digit exponent expansion,
    /// strict/lax zero-fraction checks, and canonical leading-zero stripping) and non-base-10
    /// integers (converted via `u128` or `convert_big_radix_to_dec` for `xs:integer` subtypes).
    ///
    /// # Arguments
    ///
    /// * `simple_type` - `Decimal`, `Integer`, or `NonNegativeInteger`.
    /// * `val_str` - Trimmed scalar text to parse.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue::Decimal(canonical_string))` representing the normalized decimal or integer.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on invalid syntax, out-of-range exponents (over 10,000 digits),
    /// disallowed fractional digits on integer types, or negative non-zero `xs:nonNegativeInteger`.
    ///
    /// # Edge Cases
    ///
    /// * `Strict` policy and `trim_kind == None` preserve outer whitespace in `raw` so pattern
    ///   whitespace validation is not bypassed.
    /// * `xs:positiveInteger`, `xs:nonPositiveInteger`, and `xs:negativeInteger` are diagnosed
    ///   with their exact XSD names by inspecting `self.term.facets()`.
    /// * Virtual decimal point (`V`) and scaling (`P`) patterns (`has_vp`) bypass literal-dot
    ///   pattern checks on integer types.
    /// * Negative zero (`-0`, `-0.0`) normalizes to `"0"` for all types including `xs:nonNegativeInteger`.
    ///
    /// # Normative References
    ///
    /// * [XML Schema 1.0 Part 2 §3.2.3](https://www.w3.org/TR/xmlschema-2/) (`xs:decimal` and `xs:integer` canonical lexical space)
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Numeric patterns and `textStandardBase`)
    fn parse_decimal_or_integer(
        &self,
        simple_type: DfdlSimpleType,
        val_str: &str,
    ) -> DFDLResult<DfdlValue> {
        // Preserve raw whitespace when strict or when base-10 trimming is `None` so unstripped
        // whitespace is validated by `normalize_text_number_with_compiled` against the pattern.
        let raw = if self.check_policy == TextNumberCheckPolicy::Strict
            || (self.base == 10 && self.trim_kind == TextTrimKind::None)
        {
            val_str
        } else {
            val_str.trim()
        };
        // Infer the most specific XSD integer subtype label from facets for accurate error messages
        // (`positiveInteger`, `nonPositiveInteger`, `negativeInteger` all compile as `Integer` + facets).
        let dec_type_label = match simple_type {
            DfdlSimpleType::NonNegativeInteger => "xs:nonNegativeInteger",
            DfdlSimpleType::Integer => {
                let facets = self.term.facets();
                if self.term.is_positive_integer() {
                    "xs:positiveInteger"
                } else if facets.is_some_and(|f| f.max_inclusive.as_deref() == Some("0")) {
                    "xs:nonPositiveInteger"
                } else if facets.is_some_and(|f| f.max_exclusive.as_deref() == Some("0")) {
                    "xs:negativeInteger"
                } else {
                    "xs:integer"
                }
            }
            _ => "xs:decimal",
        };
        let _ = self.schema;
        // Track whether the compiled pattern uses virtual decimal point (`V`) or scaling (`P`),
        // which shifts digits logically without a literal decimal separator in the input.
        let has_vp = self.compiled_pat_opt.is_some_and(|c| c.has_vp);
        let mut had_dot_before_exp = false;
        let (norm, is_neg) = if self.base == 10 {
            let is_strict = self.check_policy == TextNumberCheckPolicy::Strict;
            // Normalize base-10 input according to separators, grouping, padding, pattern, and exponent.
            if let Some((neg, mut norm_str)) = normalize_text_number_with_compiled(
                raw,
                &NormalizeTextNumberOpts {
                    pattern: self.pattern_opt,
                    compiled_pattern: self.compiled_pat_opt,
                    decimal_sep: &self.dec_sep,
                    grouping_sep: &self.grp_sep,
                    pad_char: self.num_pad_char_str,
                    trim_kind: self.trim_kind,
                    strict: is_strict,
                    exp_rep: self.exp_rep_ref(),
                    ignore_case: self.ignore_case,
                },
            ) {
                // Record whether the mantissa originally contained a decimal point before expansion,
                // because positive exponent scaling (e.g. `1.0E1` -> `10`) can remove the `.`.
                had_dot_before_exp = norm_str
                    .split('E')
                    .next()
                    .unwrap_or(&norm_str)
                    .contains('.');
                if norm_str.contains('E') {
                    // Expand scientific notation up to 10,000 digits to materialize canonical decimal text;
                    // reject extreme exponents to prevent unbounded allocation.
                    norm_str = crate::rounding::expand_exponent_checked(&norm_str, 10_000)
                        .ok_or_else(|| {
                            DFDLError::parse(
                                dfdl_core::ParseKind::ValueOutOfRange,
                                &alloc::format!(
                                    "Parse Error: {}: Unable to parse '{}' (exponent out of range)",
                                    dec_type_label,
                                    raw
                                ),
                            )
                        })?;
                }
                (norm_str, neg)
            } else {
                // Differentiate empty-string failures from non-empty malformed inputs
                // so DFDL diagnostics distinguish missing content from bad syntax.
                let msg = if raw.is_empty() {
                    alloc::format!(
                        "Parse Error: Unable to parse {} from text: '' (empty string)",
                        dec_type_label
                    )
                } else {
                    alloc::format!("Parse Error: {}: Unable to parse '{}'", dec_type_label, raw)
                };
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::ConversionFailed,
                    &msg,
                ));
            }
        } else {
            // Non-base-10 paths preserve `raw` for sign stripping and radix conversion below.
            let is_neg = raw.starts_with('-');
            (alloc::string::ToString::to_string(raw), is_neg)
        };

        // Strip any remaining leading sign on non-base-10 inputs before radix conversion;
        // base-10 normalization already returned `is_neg` and stripped signs.
        let stripped = if self.base == 10 {
            norm.as_str()
        } else {
            norm.strip_prefix('+')
                .or_else(|| norm.strip_prefix('-'))
                .unwrap_or(&norm)
        };
        // Guard against bare signs (`"+"` or `"-"`) or empty normalized strings;
        // reuse the same empty-vs-malformed error distinction.
        if stripped.is_empty() {
            let msg = if raw.is_empty() {
                alloc::format!(
                    "Parse Error: Unable to parse {} from text: '' (empty string)",
                    dec_type_label
                )
            } else {
                alloc::format!("Parse Error: {}: Unable to parse '{}'", dec_type_label, raw)
            };
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &msg,
            ));
        }

        // Convert arbitrary-length non-base-10 integer digits into a base-10 decimal string
        // (using `u128` fast path and falling back to big-integer conversion for wider inputs).
        if self.base != 10 {
            let dec_str = if let Ok(v) = u128::from_str_radix(stripped, self.base) {
                alloc::format!("{}", v)
            } else {
                convert_big_radix_to_dec(stripped, self.base)?
            };
            return Ok(DfdlValue::Decimal(if is_neg {
                alloc::format!("-{}", dec_str)
            } else {
                dec_str
            }));
        }

        // Validate that the normalized base-10 string has at most one `.` and at least one
        // ASCII digit in either the integer or fractional component (rejecting bare `"."`).
        let mut parts = stripped.split('.');
        let int_part = parts.next().unwrap_or("");
        let frac_part = parts.next();
        let has_more_dots = parts.next().is_some();
        // All four conjuncts must hold: single dot, ASCII digits in int/frac, and at least one digit overall.
        let valid_digits = !has_more_dots
            && (int_part.is_empty() || int_part.chars().all(|c| c.is_ascii_digit()))
            && frac_part.is_none_or(|f| f.chars().all(|c| c.is_ascii_digit()))
            && (!int_part.is_empty() || frac_part.is_some_and(|f| !f.is_empty()));
        if !valid_digits {
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Unable to parse value '{}' for {} (xs:decimal or xs:integer)",
                    raw,
                    dec_type_label
                ),
            ));
        }

        // Integer types: an all-zero fraction (e.g. "5.000") is the same integer when allowed by pattern.
        // Note: `DfdlSimpleType::Int..Byte` and `Unsigned*` are routed to `parse_signed_int` /
        // `parse_unsigned_int` instead of `parse_decimal_or_integer`.
        let is_int_type = matches!(
            simple_type,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        );
        let zero_fraction = frac_part.is_none_or(|f| f.chars().all(|c| c == '0'));
        // Inspect fractional/dot presence using `had_dot_before_exp`, `frac_part`, or `norm.contains('.')`
        // so inputs like `1.0E2` or `5.` are still checked against integer pattern rules.
        if is_int_type && (had_dot_before_exp || frac_part.is_some() || norm.contains('.')) {
            // Non-zero fractional digits or missing integer part (e.g. `.0`) are never valid integers.
            if int_part.is_empty() || !zero_fraction {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::PatternMismatch,
                    &alloc::format!(
                        "Parse Error: {}: Unable to parse '{}' (xs:integer)",
                        dec_type_label,
                        raw
                    ),
                ));
            }
            // Virtual decimal point (`V`/`P`) patterns produce implied fractions without strict literal dot checks.
            if self.base == 10 && !has_vp {
                if self.check_policy == TextNumberCheckPolicy::Strict {
                    // Under strict policy, a decimal point in input requires a decimal point in the pattern,
                    // and a trailing dot (`5.`) is only valid if the pattern itself ends with `.`.
                    let pat_has_dot = self
                        .compiled_pat_opt
                        .is_some_and(dfdl_sir::semantic::CompiledNumberPattern::has_decimal);
                    let pat_ends_dot = self
                        .compiled_pat_opt
                        .is_some_and(dfdl_sir::semantic::CompiledNumberPattern::ends_with_dot);
                    if !pat_has_dot || (frac_part == Some("") && !pat_ends_dot) {
                        return Err(DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                            &alloc::format!(
                                "Parse Error: {}: Unable to parse '{}' under strict pattern (xs:integer)",
                                dec_type_label, raw
                            ),
                        ));
                    }
                } else if frac_part.is_some() && !self.allow_zero_frac {
                    // Under lax policy, reject fractional text when the compiled pattern explicitly disallows it.
                    return Err(DFDLError::parse(dfdl_core::ParseKind::PatternMismatch,
                        &alloc::format!(
                            "Parse Error: {}: Unable to parse '{}' without fractional pattern (xs:integer)",
                            dec_type_label, raw
                        ),
                    ));
                }
            }
        }
        // Canonicalize integer leading zeros (`0007` -> `7`, `000` -> `0`) and strip empty fractions.
        // Note: fractional trailing zeros are preserved on `xs:decimal` as formatted by `canon`.
        let canon_int = {
            let t = int_part.trim_start_matches('0');
            if t.is_empty() {
                "0"
            } else {
                t
            }
        };
        // Integer types drop any `.000` suffix; decimal types keep non-empty fractional digits.
        let canon = if is_int_type {
            alloc::string::ToString::to_string(canon_int)
        } else if let Some(f) = frac_part.filter(|f| !f.is_empty()) {
            alloc::format!("{}.{}", canon_int, f)
        } else {
            alloc::string::ToString::to_string(canon_int)
        };
        // Check zero value so `-0` and `-0.0` normalize to `"0"` even for `xs:nonNegativeInteger`.
        // For decimal types, all fractional digits must also be `'0'` for the total value to be zero.
        let norm_is_zero = canon_int == "0"
            && (is_int_type || frac_part.is_none_or(|f| f.bytes().all(|b| b == b'0')));
        // Reject negative non-zero values for `xs:nonNegativeInteger`; collapse `-0` to `"0"`.
        if simple_type == DfdlSimpleType::NonNegativeInteger && is_neg {
            if norm_is_zero {
                return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string("0")));
            }
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!("Parse Error: nonNegativeInteger: Out of Range '{}'", raw),
            ));
        }

        // Apply `-` prefix only when the canonical value is non-zero (`-0.00` stays unsigned);
        // non-negative zero values keep `canon` directly (e.g. `"0"` or `"0.00"`).
        let final_dec = if norm_is_zero {
            canon
        } else if is_neg {
            alloc::format!("-{}", canon)
        } else {
            canon
        };
        Ok(DfdlValue::Decimal(final_dec))
    }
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
    pub(super) fn decode_text_scalar_value_with_plan(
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
            } => self.decode_text_calendar(*cal_st, term, val_str, trim_kind, builder, elem_name),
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
                    *num_st,
                    term,
                    (val_str, raw_val_str),
                    trim_kind,
                    builder,
                    elem_name,
                )
            }
            // Exhaustive fallback arm for any text plan variant not matched above.
            _ => self.decode_text_numeric(
                simple_type,
                term,
                (val_str, raw_val_str),
                trim_kind,
                builder,
                elem_name,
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

    /// Decodes a text `xs:dateTime`, `xs:date`, or `xs:time` value using the term's calendar plan.
    ///
    /// Evaluates dynamic `calendarLanguage`, `calendarPattern`, and `calendarTimeZone`
    /// expressions, validates BCP-47/DFDL language syntax, enforces that explicit pattern mode
    /// provides a non-empty `calendarPattern`, and invokes `parse_calendar_from_text_with_compiled_opts`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Calendar `DfdlSimpleType` (`DateTime`, `Date`, or `Time`).
    /// * `term` - Semantic term owning the `CalendarPlan` and text format properties.
    /// * `val_str` - Trimmed scalar text representing the calendar value.
    /// * `trim_kind` - Effective `dfdl:textTrimKind` passed to the calendar parser.
    /// * `builder` - Infoset builder context for evaluating dynamic calendar expressions.
    /// * `elem_name` - Optional element name for expression context.
    ///
    /// # Returns
    ///
    /// `DfdlValue::DateTime`, `DfdlValue::Date`, or `DfdlValue::Time` matching `simple_type`.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` when `calendarPatternKind="explicit"` lacks a pattern
    ///   or `calendarLanguage` has invalid syntax.
    /// * `DFDLErrorKind::Parse` when `val_str` does not match the calendar pattern or check policy.
    ///
    /// # Edge Cases
    ///
    /// * Pad character defaults in order: `textCalendarPadCharacter` -> `textPadChar` -> `" "`.
    /// * `days_in_first_week` defaults to `1`, `century_start` to `53`, and `observe_dst` to `true`
    ///   when no `CalendarPlan` is attached to `term`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties for calendar types with text representation)
    fn decode_text_calendar(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        val_str: &str,
        trim_kind: TextTrimKind,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        // Look up optional `CalendarPlan` compiled onto `term`.
        let cal = term.calendar_plan(self.core.schema);
        // Evaluate and syntax-check `dfdl:calendarLanguage` (supports runtime DFDL expressions).
        // Invalid BCP-47/DFDL language tags fail early with `SchemaDefinition` or `Parse`.
        let eval_lang = self.eval_sir_string_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
            cal.and_then(|c| c.language.as_deref()),
            builder,
            elem_name,
        )?;
        if let Some(ref lang) = eval_lang {
            let prevalidated = cal.is_some_and(|c| {
                c.static_locale_tz_validated && c.language.as_deref() == Some(lang)
            });
            if !prevalidated {
                crate::calendar::validate_calendar_language_syntax(lang)?;
            }
        }
        // Resolve calendar pad character, falling back to generic `textPadChar` or space (`" "`).
        let cal_pad_str = cal
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .or_else(|| {
                term.text_format(self.core.schema)
                    .map(|tf| tf.text_pad_char.as_str())
            })
            .unwrap_or(" ");
        // Read static `dfdl:calendarPattern` directly (literal-only per GFD.240 §13.11);
        // explicit pattern kind requires a non-empty pattern.
        let eval_cal_pat = cal.and_then(|c| c.pattern_raw.as_deref());
        // Enforce DFDL §13.11 rule: `calendarPatternKind="explicit"` without a non-empty pattern is an SDE.
        let pat_kind_explicit = cal.is_some_and(|c| c.pattern_kind_explicit);
        if pat_kind_explicit && eval_cal_pat.is_none_or(str::is_empty) {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        // Evaluate `dfdl:calendarTimeZone` dynamically when configured as an expression.
        let eval_cal_tz = self.eval_sir_string_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
            cal.and_then(|c| c.time_zone_raw.as_deref()),
            builder,
            elem_name,
        )?;
        // Assemble calendar parser options with DFDL defaults (`daysInFirstWeek=1`, `centuryStart=53`, `observeDst=true`).
        // Prefer dynamically evaluated timezone (`eval_cal_tz`) over static `cal.time_zone`.
        let opts = CalendarParseOpts {
            default_tz: eval_cal_tz
                .as_deref()
                .or_else(|| cal.and_then(|c| c.time_zone.as_deref())),
            days_in_first_week: cal.map_or(1, |c| c.days_in_first_week),
            century_start: cal.map_or(53, |c| c.century_start),
            reference_year: self.options.reference_year,
            calendar_language: eval_lang.as_deref(),
            calendar_observe_dst: cal.is_none_or(|c| c.observe_dst),
            trim_kind,
            truncate_to_millis: self.options.truncate_datetime_to_millis,
        };
        // Invoke calendar parser with pre-compiled pattern (if static), check policy, and runtime options.
        let parsed = parse_calendar_from_text_with_compiled_opts(
            val_str,
            CalendarPatternRef {
                pattern_opt: eval_cal_pat,
                compiled_pattern_opt: cal.and_then(|c| c.compiled_pattern.as_ref()),
                pattern_error_opt: cal.and_then(|c| c.pattern_error.as_deref()),
            },
            Some(cal_pad_str),
            simple_type,
            cal.map_or_else(Default::default, |c| c.check_policy),
            cal.map_or_else(Default::default, |c| c.first_day_of_week),
            opts,
        )?;
        // Convert the intermediate parsed calendar into the requested `DfdlValue` variant
        // (`_ =>` handles `DfdlSimpleType::Time`).
        match simple_type {
            DfdlSimpleType::DateTime => {
                // Apply opt-in millisecond truncation when `truncate_datetime_to_millis` is enabled.
                let dt_str = if self.options.truncate_datetime_to_millis {
                    dfdl_core::infoset::iso_calendar::try_truncate_iso_datetime_to_millis(&parsed)?
                } else {
                    parsed
                };
                Ok(DfdlValue::DateTime(
                    dfdl_core::infoset::CalendarDateTime::from(dt_str),
                ))
            }
            DfdlSimpleType::Date => Ok(DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(
                parsed,
            ))),
            _ => Ok(DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(
                parsed,
            ))),
        }
    }

    /// Decodes a standard or non-base-10 text numeric scalar into its typed `DfdlValue`.
    ///
    /// Performs schema-level base checks, evaluates dynamic `textStandardDecimalSeparator`,
    /// `textStandardGroupingSeparator`, and `textStandardExponentRep` expressions, validates
    /// separator distinctness at runtime, runs a zero-allocation ASCII integer fast path when
    /// no pattern or zero-rep applies, constructs `TextNumberEvalCtx`, rejects leading signs in
    /// non-base-10 inputs, checks `textStandardZeroRep`, and dispatches to the target parser.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Numeric `DfdlSimpleType` (`Int`..`Byte`, `Unsigned*`, `Float`, `Double`,
    ///   `Decimal`, `Integer`, `NonNegativeInteger`).
    /// * `term` - Semantic term owning the numeric text format properties and expressions.
    /// * `raw_pair` - `(val_str, raw_val_str)` tuple: trimmed and untrimmed scalar text.
    /// * `trim_kind` - Effective `dfdl:textTrimKind` for this term.
    /// * `builder` - Infoset builder context for evaluating dynamic separator/exponent expressions.
    /// * `elem_name` - Optional element name for expression context.
    ///
    /// # Returns
    ///
    /// `Ok(DfdlValue)` representing the parsed integer, float, double, or canonical decimal.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if `base != 10` for `Float`/`Double`/`Decimal`, or if
    ///   runtime separators/exponent conflict.
    /// * `DFDLErrorKind::Parse` on invalid syntax, non-base-10 signs, or numeric range overflow.
    /// * `DFDLErrorKind::InternalInvariant` if called with a non-numeric `DfdlSimpleType`.
    ///
    /// # Edge Cases
    ///
    /// * Empty `textStandardGroupingSeparator` in static configuration defaults to `","` so
    ///   unconfigured grouping still matches DFDL defaults.
    /// * The ASCII integer fast path intentionally skips inputs with leading `'+'`, overflow,
    ///   arbitrary-precision integer types (`Integer`/`NonNegativeInteger`), or active
    ///   `textStandardZeroRep` / `textNumberPattern`.
    /// * Non-base-10 inputs are checked for leading `'+'`/`'-'` via `clean_num_str`
    ///   before dispatching to `TextNumberEvalCtx`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Standard and non-base-10 text number properties)
    fn decode_text_numeric(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        raw_pair: (&str, &str),
        trim_kind: TextTrimKind,
        builder: &dyn ParseInfosetSink,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let (val_str, raw_val_str) = raw_pair;
        let tf = term.text_format(self.core.schema);
        // Default numeric radix is base 10 when no `TextFormatPlan` is attached.
        let base = tf.map_or(10, |t| t.text_standard_base);
        // DFDL restricts non-base-10 (`textStandardBase` != 10) to integer types only;
        // floating-point and arbitrary-precision decimal types cannot use radix 2/8/16.
        if base != 10
            && matches!(
                simple_type,
                DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Decimal
            )
        {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::IncompatiblePropertyForType,
                &alloc::format!(
                    "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for {}",
                    base,
                    simple_type.xsd_name()
                ),
            ));
        }
        // Extract check policy, optional pattern string, and pre-compiled pattern metadata.
        let check_policy = tf.map_or_else(Default::default, |t| t.text_number_check_policy);
        let pattern_opt = tf.and_then(|t| t.text_number_pattern.as_deref());
        // Reuse pre-compiled number pattern metadata from the schema; reject invalid raw patterns (`SF-14`).
        let compiled_pat_cow = dfdl_kernel::shared::numbers::try_resolve_compiled_pattern(
            pattern_opt,
            tf.and_then(|t| t.compiled_number_pattern.as_deref()),
        )?;
        let compiled_pat_opt = compiled_pat_cow.as_deref();
        let text_num_rep = tf.map_or_else(Default::default, |t| t.text_number_rep);
        // Standard base-10 properties (`decimalSeparator`, `groupingSeparator`, `exponentRep`)
        // are evaluated only for `TextNumberRep::Standard` in base 10.
        let uses_standard_base10_number = text_num_rep == TextNumberRep::Standard && base == 10;

        // Resolve `textStandardDecimalSeparator` (evaluating dynamic DFDL expression when present;
        // `require_single_char = true` enforces single-character/DFDL-entity rules).
        use dfdl_sir::semantic::DynamicPropertyKey;
        let dec_sep_static = tf.map_or(".", |t| t.text_standard_decimal_separator.as_str());
        let dec_sep_origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(
            DynamicPropertyKey::TextStandardDecimalSeparator,
        );
        let dec_sep: Cow<'_, str> = if uses_standard_base10_number
            && term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardDecimalSeparator)
        {
            if let Some(entry) = self.core.schema.term_expr_entry(term.id, dec_sep_origin) {
                if let Some(ast) = entry.ast.as_ref() {
                    // Dynamic expression overrides static `textStandardDecimalSeparator`.
                    let ns = self
                        .core
                        .schema
                        .term_origin_namespaces(term.id, dec_sep_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    Cow::Owned(
                        dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardDecimalSeparator",
                            &s,
                            true,
                        )?,
                    )
                } else {
                    Cow::Borrowed(dec_sep_static)
                }
            } else {
                // No dynamic AST: borrow the static separator directly.
                Cow::Borrowed(dec_sep_static)
            }
        } else {
            // Non-base-10 or non-standard rep: keep static separator without evaluating expressions.
            Cow::Borrowed(dec_sep_static)
        };

        // Resolve `textStandardGroupingSeparator`, defaulting empty static values to `","`.
        // Track `eval_grp_sep_used` so distinctness validation knows a dynamic value was supplied.
        let grp_sep_static = tf.map_or("", |t| t.text_standard_grouping_separator.as_str());
        let mut eval_grp_sep_used = false;
        let grp_sep_origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(
            DynamicPropertyKey::TextStandardGroupingSeparator,
        );
        let grp_sep: Cow<'_, str> = if uses_standard_base10_number
            && term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardGroupingSeparator)
        {
            if let Some(entry) = self.core.schema.term_expr_entry(term.id, grp_sep_origin) {
                if let Some(ast) = entry.ast.as_ref() {
                    // Dynamic expression overrides static `textStandardGroupingSeparator`.
                    eval_grp_sep_used = true;
                    let ns = self
                        .core
                        .schema
                        .term_origin_namespaces(term.id, grp_sep_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    Cow::Owned(
                        dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardGroupingSeparator",
                            &s,
                            true,
                        )?,
                    )
                } else if grp_sep_static.is_empty() {
                    Cow::Borrowed(",")
                } else {
                    Cow::Borrowed(grp_sep_static)
                }
            } else if grp_sep_static.is_empty() {
                // Static grouping separator was unset/empty; default to `","`.
                Cow::Borrowed(",")
            } else {
                // Static grouping separator was configured; borrow it directly.
                Cow::Borrowed(grp_sep_static)
            }
        } else if grp_sep_static.is_empty() {
            // Non-base-10 or non-standard rep with empty static grouping separator defaults to `","`.
            Cow::Borrowed(",")
        } else {
            Cow::Borrowed(grp_sep_static)
        };

        // Resolve `textStandardExponentRep` dynamically unless already overridden by a caller scope
        // (`allow_multi_char`, i.e., `require_single_char = false`, since exponent reps may be multi-char).
        let exp_rep_origin = dfdl_sir::semantic::ExprOrigin::DynamicProperty(
            DynamicPropertyKey::TextStandardExponentRep,
        );
        let eval_exp_rep = if uses_standard_base10_number
            && self.dynamic_overrides.text_standard_exponent_rep.is_none()
            && term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardExponentRep)
        {
            if let Some(entry) = self.core.schema.term_expr_entry(term.id, exp_rep_origin) {
                if let Some(ast) = entry.ast.as_ref() {
                    // Evaluate runtime exponent representation expression in the term's namespace scope.
                    let ns = self
                        .core
                        .schema
                        .term_origin_namespaces(term.id, exp_rep_origin);
                    let s = self.evaluate_ast_at(
                        ast,
                        entry.needs_infoset_doc,
                        builder,
                        elem_name,
                        Some(ns),
                    )?;
                    Some(
                        dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardExponentRep",
                            &s,
                            false,
                        )?,
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // Prefer dynamically evaluated exponent rep; fall back to SIR effective property.
        let exp_rep: Option<Cow<'_, str>> = eval_exp_rep
            .map(Cow::Owned)
            .or_else(|| self.eff_exponent_rep_sir(term).map(Cow::Borrowed));

        let ignore_case = term.framing.ignore_case;
        // Ensure runtime decimal/grouping separators and exponent markers remain mutually distinct
        // (DFDL §13.6 forbids ambiguous overlap between explicitly specified separators).
        // `eval_grp_sep_used` ensures a dynamically evaluated grouping separator is checked even
        // when the static `textStandardGroupingSeparator` was empty.
        if uses_standard_base10_number {
            let static_extras = tf.and_then(|t| t.static_extras.as_deref());
            let no_dyn_num_sep = !self.core.fused_telemetry.force_general_exec
                && !term
                    .framing
                    .dynamic_props
                    .contains(dfdl_sir::semantic::DynamicPropertyKey::TextStandardDecimalSeparator)
                && !term.framing.dynamic_props.contains(
                    dfdl_sir::semantic::DynamicPropertyKey::TextStandardGroupingSeparator,
                )
                && !term
                    .framing
                    .dynamic_props
                    .contains(dfdl_sir::semantic::DynamicPropertyKey::TextStandardExponentRep);
            if no_dyn_num_sep {
                if let Some(err) = static_extras.and_then(|e| e.static_number_sep_error.as_ref()) {
                    return Err(err.to_dfdl_error());
                }
            }
            if !(no_dyn_num_sep && static_extras.is_some_and(|e| e.static_number_sep_validated)) {
                let dec_sep_explicit =
                    tf.is_some_and(|t| t.text_standard_decimal_separator_explicit);
                let grp_sep_explicit =
                    tf.is_some_and(|t| t.text_standard_grouping_separator_explicit);
                dfdl_sir::semantic::validate_runtime_text_standard_distinctness_for_term(
                    self.core.schema,
                    term,
                    (!dec_sep.is_empty()).then_some((&dec_sep, dec_sep_explicit)),
                    (!grp_sep_static.is_empty() || eval_grp_sep_used)
                        .then_some((&grp_sep, grp_sep_explicit)),
                    exp_rep.as_deref(),
                )?;
            }

            // Fast path for plain ASCII integer literals when neither pattern nor `textStandardZeroRep` applies.
            // Note: leading `+` falls through to the general path so strict/lax `+` sign rules apply cleanly,
            // and overflow falls through to `TextNumberEvalCtx` so DFDL-formatted range errors are produced.
            if pattern_opt.is_none()
                && !val_str.is_empty()
                && tf
                    .and_then(|t| t.text_standard_zero_rep.as_deref())
                    .is_none_or(str::is_empty)
            {
                let val_bytes = val_str.as_bytes();
                // Unsigned fast path requires purely ASCII digits; signed fast path also permits leading `-`.
                let is_ascii_uint = val_bytes.iter().all(u8::is_ascii_digit);
                let is_ascii_sint = is_ascii_uint
                    || val_bytes.strip_prefix(b"-").is_some_and(|rest| {
                        !rest.is_empty() && rest.iter().all(u8::is_ascii_digit)
                    });
                if is_ascii_sint {
                    // Dispatch fixed-width signed and unsigned integer types directly via std `parse`.
                    // Note: arbitrary-precision `Integer` / `NonNegativeInteger` intentionally skip this
                    // fast path so leading zeros are canonicalized (e.g. `"007"` -> `"7"`).
                    // If `val_str.parse::<T>()` fails (for example due to integer overflow), execution
                    // falls through to `TextNumberEvalCtx` so consistent range diagnostics are emitted.
                    match simple_type {
                        // Signed 32/64/16/8-bit fast paths (accept optional leading `-` via `is_ascii_sint`).
                        DfdlSimpleType::Int => {
                            if let Ok(v) = val_str.parse::<i32>() {
                                return Ok(DfdlValue::Int(v));
                            }
                        }
                        DfdlSimpleType::Long => {
                            if let Ok(v) = val_str.parse::<i64>() {
                                return Ok(DfdlValue::Long(v));
                            }
                        }
                        DfdlSimpleType::Short => {
                            if let Ok(v) = val_str.parse::<i16>() {
                                return Ok(DfdlValue::Short(v));
                            }
                        }
                        DfdlSimpleType::Byte => {
                            if let Ok(v) = val_str.parse::<i8>() {
                                return Ok(DfdlValue::Byte(v));
                            }
                        }
                        // Unsigned 32/64/16/8-bit fast paths require `is_ascii_uint` (no leading `-`).
                        DfdlSimpleType::UnsignedInt if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u32>() {
                                return Ok(DfdlValue::UnsignedInt(v));
                            }
                        }
                        DfdlSimpleType::UnsignedLong if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u64>() {
                                return Ok(DfdlValue::UnsignedLong(v));
                            }
                        }
                        DfdlSimpleType::UnsignedShort if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u16>() {
                                return Ok(DfdlValue::UnsignedShort(v));
                            }
                        }
                        DfdlSimpleType::UnsignedByte if is_ascii_uint => {
                            if let Ok(v) = val_str.parse::<u8>() {
                                return Ok(DfdlValue::UnsignedByte(v));
                            }
                        }
                        // Decimal, float, double, and arbitrary-precision integers fall through below.
                        _ => {}
                    }
                }
            }
        }

        // Resolve numeric pad character only when trimming or PadChar padding is configured.
        // Prefer `textNumberPadCharacter` over the generic `textPadChar`.
        let num_pad_char_str = if trim_kind != TextTrimKind::None
            || term.framing.text_pad_kind == TextPadKind::PadChar
        {
            tf.and_then(|t| t.text_number_pad_character.as_deref())
                .or_else(|| tf.map(|t| t.text_pad_char.as_str()))
        } else {
            None
        };
        // Pre-normalize unsigned and arbitrary-precision decimal/integer types so signedness
        // and range diagnostics can report canonical negative forms (e.g. from pattern `(123)`).
        // Signed fixed-width integers and floats skip this extra normalization pass.
        let needs_normalized_storage = uses_standard_base10_number
            && !matches!(
                simple_type,
                DfdlSimpleType::Int
                    | DfdlSimpleType::Long
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::Byte
                    | DfdlSimpleType::Float
                    | DfdlSimpleType::Double
            );
        let normalized_storage = if needs_normalized_storage {
            // Normalize once here using the resolved strictness, separators, pad char, and exponent rep.
            normalize_text_number_with_compiled(
                val_str,
                &NormalizeTextNumberOpts {
                    pattern: pattern_opt,
                    compiled_pattern: compiled_pat_opt,
                    decimal_sep: &dec_sep,
                    grouping_sep: &grp_sep,
                    pad_char: num_pad_char_str,
                    trim_kind,
                    strict: check_policy == TextNumberCheckPolicy::Strict,
                    exp_rep: exp_rep.as_deref(),
                    ignore_case,
                },
            )
            // Prepend `'-'` when `normalize_text_number_with_compiled` reports `is_neg` via pattern affixes.
            .map(|(is_neg, body)| {
                if is_neg && !body.starts_with('-') {
                    alloc::format!("-{}", body)
                } else {
                    body
                }
            })
        } else {
            None
        };

        // Construct the shared evaluation context for zero-rep matching and type parsing.
        // - `nan_rep` / `inf_rep`: static special-float tokens from `TextFormatPlan`.
        // - `allow_zero_frac`: defaults to `true` when no pattern is compiled; otherwise
        //   mirrors `CompiledNumberPattern::allows_zero_fraction`.
        // - `normalized_storage`: populated for unsigned/decimal types to preserve
        //   pattern-derived negative signs in error diagnostics.
        // - `raw_val_str`: pre-trim text preserved for `textStandardZeroRep` matching.
        let ctx = TextNumberEvalCtx {
            schema: self.core.schema,
            term,
            text_fmt: tf,
            check_policy,
            trim_kind,
            pattern_opt,
            compiled_pat_opt,
            base,
            dec_sep,
            grp_sep,
            exp_rep,
            nan_rep: tf.and_then(|t| t.text_standard_nan_rep.as_deref()),
            inf_rep: tf.and_then(|t| t.text_standard_infinity_rep.as_deref()),
            ignore_case,
            num_pad_char_str,
            allow_zero_frac: compiled_pat_opt.is_none_or(|c| c.allows_zero_fraction),
            normalized_storage,
            raw_val_str,
        };

        // Enforce DFDL rule forbidding leading '+' or '-' signs in non-base-10 representations.
        // Uses `clean_num_str` so trimmed outer whitespace does not mask a leading sign in lax mode.
        let clean_num_str = ctx.clean_num_str(val_str);
        if base != 10 && (clean_num_str.starts_with('+') || clean_num_str.starts_with('-')) {
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::ConversionFailed,
                &alloc::format!(
                    "Parse Error: Non-base 10 representation cannot contain leading sign: '{}'",
                    clean_num_str
                ),
            ));
        }

        // Check `dfdl:textStandardZeroRep` before general numeric parsing so custom zero tokens
        // (such as `"-"` or `"NIL"`) map directly to typed zero.
        if let Some(zero_val) = ctx.try_match_zero_rep(val_str, simple_type) {
            return Ok(zero_val);
        }

        // Dispatch to the numeric parser corresponding to `simple_type`.
        match simple_type {
            // Fixed-width signed integers (`i32`, `i64`, `i16`, `i8`).
            DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte => ctx.parse_signed_int(simple_type, val_str),
            // Fixed-width unsigned integers (`u32`, `u64`, `u16`, `u8`).
            DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte => ctx.parse_unsigned_int(simple_type, val_str),
            // Single-precision IEEE 754 float; `into_f32` converts finite/Inf/NaN or returns `None` on overflow.
            // Note: `parse_float` returns `None` for syntax/pattern mismatches, while `into_f32`
            // handles finite magnitude conversion into `f32`.
            DfdlSimpleType::Float => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f32)
                .map(DfdlValue::Float)
                .ok_or_else(|| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::PatternMismatch,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:float from text: '{}'",
                            val_str
                        ),
                    )
                }),
            // Double-precision IEEE 754 float; `into_f64` converts `ParsedFloat` to `f64` or fails on out-of-range.
            DfdlSimpleType::Double => ctx
                .parse_float(val_str)
                .and_then(ParsedFloat::into_f64)
                .map(DfdlValue::Double)
                .ok_or_else(|| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: Unable to parse xs:double from text: '{}'",
                            val_str
                        ),
                    )
                }),
            // Arbitrary-precision decimal and integer types stored in canonical lexical form.
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => {
                ctx.parse_decimal_or_integer(simple_type, val_str)
            }
            // Defensive guard: non-numeric simple types must be routed to string/boolean/calendar arms.
            _ => Err(DFDLError::internal_invariant_static(
                "Unexpected non-numeric simple type in text numeric decoder",
            )),
        }
    }
}
