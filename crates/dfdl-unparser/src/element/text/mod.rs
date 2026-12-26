//! Text representation and sub-byte packed text unparsing methods for simple elements.
//!
//! This module implements the text-serialization stage of `UnparserEngine`, transforming
//! typed infoset values (`DfdlValue`) into DFDL-compliant text strings and byte/bit streams.
//!
//! # Architecture Role
//!
//! 1. `UnparserEngine::unparse_text_value_for_type_with_trunc` converts an infoset value into
//!    its lexical text representation according to DFDL number, boolean, calendar, and string
//!    properties, runs rounding validation, applies escape-scheme escaping and pre-encode
//!    truncation when allowed, and validates encodability.
//! 2. `UnparserEngine::unparse_sub_byte_text` handles encodings whose character width is fewer
//!    than 8 bits (such as 5-bit packed or 6-bit/7-bit encodings), emitting bit groups in the
//!    encoding's required bit order and restoring the writer's prior bit order at byte boundaries.
//! 3. `UnparserEngine::write_padded_text_with_trunc` handles byte-aligned and multi-byte text
//!    encodings (`UTF-8`, `UTF-16`, `UTF-32`, `EBCDIC`, single-byte codepages), applying
//!    mandatory text alignment, minimum output length / facet padding, explicit/implicit length
//!    padding or truncation, and trailing `fillByte` bits.
//!
//! # Processing Flow
//!
//! ```text
//! DfdlValue + SemanticTerm
//!   └─► unparse_text_value_for_type_with_trunc
//!         ├─► Lexical formatting (string / bool / radix / zoned / decimal / calendar)
//!         ├─► validate_text_number_rounding_sir
//!         ├─► truncate_specified_string_before_encode + apply_escape_scheme_with_delims
//!         ├─► [char_bits < 8] ─► unparse_sub_byte_text (bit-order switch + write_bits)
//!         └─► [char_bits >= 8] ─► check_unmappable_text ─► write_padded_text_with_trunc
//!                                   ├─► align_for_delimiter
//!                                   ├─► min-length padding (Delimited/Prefixed/Pattern/EndOfParent)
//!                                   └─► explicit/implicit padding, truncation, trailing fillByte bits
//! ```
//!
//! # Key Invariants
//!
//! - **Pre-escape vs. post-escape truncation**: When `dfdl:truncateSpecifiedLengthString="yes"`
//!   and an escape scheme is active, truncation searches on raw character boundaries and measures
//!   the *escaped* output so escape delimiters/characters are never severed mid-sequence.
//! - **Nillable elements (`allow_truncate = false`)**: Nil representations must never be
//!   truncated even when `truncateSpecifiedLengthString="yes"`.
//! - **Min-length property split**: `dfdl:textOutputMinLength` governs numbers, booleans, and
//!   calendars, whereas `xs:string` and `xs:hexBinary` derive minimum unparse length from
//!   `xs:minLength` / `xs:length` schema facets.
//! - **Pad vs. fill region split**: When `textPadKind="padChar"` pads in bytes with a multi-byte
//!   pad character (or when `lengthUnits="bits"` leaves sub-character/sub-byte remainder bits),
//!   only whole pad units are justified around the content; any leftover sub-unit bytes or bits
//!   are emitted at the trailing end in the `ElementUnused` region using `fillByte`.
//! - **Zoned unsigned pattern check**: Under `textNumberRep="zoned"` and
//!   `textNumberCheckPolicy="lax"`, unsigned numbers require a leading or trailing `'+'` in
//!   `textNumberPattern` so the overpunched sign position is unambiguous.
//! - **Character vs. byte/bit units**: `dfdl:lengthUnits="characters"` measures UTF-16 code units
//!   when `dfdl:utf16Width="fixed"`, and Unicode scalar values otherwise; `bytes`/`bits` measure
//!   encoded output bytes without splitting multi-byte characters during truncation.
//!
//! # Type-Specific Formatting Rules
//!
//! - **Strings (`xs:string`)**: Borrowed directly unless an escape scheme or truncation applies.
//!   When `simple_type` indicates an integral XSD numeric type under `textStandardBase != 10`,
//!   the string is parsed as an integer/decimal and converted to base 2, 8, or 16.
//! - **Booleans (`xs:boolean`)**: `textBooleanTrueRep` and `textBooleanFalseRep` (static or
//!   SIR-evaluated) are decoded, validated against framing length/case rules, and the first token
//!   of the matching list is emitted.
//! - **Standard Numbers**: Checks `textStandardZeroRep` for zero values first, then IEEE `NaN`
//!   and `+/-Infinity` (`textStandardNaNRep` / `textStandardInfinityRep`), then formats finite
//!   values using static or dynamic decimal, grouping, and exponent properties.
//! - **Zoned Numbers (`textNumberRep="zoned"`)**: Encodes signed/unsigned decimal digits with
//!   ASCII or EBCDIC overpunched sign nibbles; disallowed for `xs:float` and `xs:double`.
//! - **Calendars (`xs:dateTime`, `xs:date`, `xs:time`)**: Uses `calendarPattern` (with optional
//!   dynamic `calendarLanguage` and `calendarTimeZone`), or falls back to canonical XSD lexical
//!   representation with any redundant default timezone suffix stripped.
//!
//! # Sub-Byte & Encoding Details
//!
//! - Encodings with character width `cb < 8` bits (`eff_encoding_char_bits`) switch the
//!   `BitWriter` into the encoding's required bit order, emit `cb`-bit codes plus any
//!   `fillByte` bits, and restore the prior bit order only when aligned to an 8-bit boundary.
//! - Raw-byte pad entities (`%#rXX;`) bypass character encoding and are rejected on encodings
//!   whose minimum code unit exceeds 8 bits (e.g. `UTF-16`, `UTF-32`).
//!
//! # Error Handling
//!
//! - **Schema Definition Errors (`DFDLErrorKind::SchemaDefinition`)**: Emitted for static or
//!   semi-dynamic schema violations (e.g., non-base-10 `textStandardBase` on floats, `zoned`
//!   representation on floats or missing `'+'` in `textNumberPattern` under `lax`, missing
//!   `calendarPattern` with `calendarPatternKind="explicit"`, missing `xs:length`/`xs:maxLength`
//!   on `xs:string` with `lengthKind="implicit"`, or `%#rXX;` pad on multi-byte encodings).
//! - **Unparse Errors (`DFDLErrorKind::Unparse`)**: Emitted for data-dependent failures
//!   (e.g., negative/fractional values with `textStandardBase != 10`, `UnmappableCharacterException`
//!   under `encodingErrorPolicy="error"`, or un-truncatable over-length values).
//! - **Warnings (`self.warnings`)**: Non-fatal Schema Definition Warnings are recorded and
//!   deduplicated when `lengthKind="explicit"` conflicts with XSD length facets.
//!
//! # Module Helpers
//!
//! - `implicit_calendar_string`: Canonical XSD calendar unparsing with default-timezone elision.
//! - `check_unmappable_text`: Pre-encode validation for `encodingErrorPolicy="error"`.
//! - `pad_char_for_value`: Type-family pad character selection.
//! - `dfdl_char_count` / `fill_unit_bytes`: DFDL character-unit and fill-byte accounting.
//! - `append_justified_chars` / `UnparserEngine::build_justified_bytes`: Justified padding.
//! - `truncate_dfdl_chars` / `truncate_encoded_whole_chars` / `truncate_str_to_encoded_bytes`:
//!   Whole-character and surrogate-safe truncation.
//! - `convert_big_dec_to_radix`: Arbitrary-precision decimal-to-radix conversion.
//! - `format_infinity_with_pattern_affixes`: Infinity formatting with number pattern affixes.
//! - `encode_pad_bytes_for_unparse` / `sub_byte_pad_code`: Pad encoding for byte and sub-byte paths.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding and `encodingErrorPolicy`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `fillByte`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding, justification, and trimming)
//! - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Escape schemes)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text strings)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Standard text numbers)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Zoned text numbers)
//! - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Text booleans)
//! - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text calendars)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in simple types and facets)

mod encoding_helpers;
mod padding;
mod sub_byte;

extern crate alloc;
use alloc::string::String;

use crate::element::validation::validate_text_number_rounding_sir;
use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{CalendarPlan, ExprOrigin, SemanticTerm};
use dfdl_sir::types::{LengthKind, LengthUnits, TextNumberCheckPolicy, TextNumberRep};

use encoding_helpers::*;
pub(crate) use encoding_helpers::{
    check_unmappable_text, encode_pad_bytes_for_unparse, pad_char_for_value,
};

impl<'a> UnparserEngine<'a> {
    /// Formats a simple infoset value as DFDL text, applies escaping/truncation, and writes
    /// the encoded, justified, and padded result to the output bitstream.
    ///
    /// Handles all simple types represented in text: strings, booleans, standard and zoned
    /// numbers (including non-base-10 integer radices and special IEEE values), and calendars
    /// (both explicit `calendarPattern` and implicit XSD/DFDL formatting).
    ///
    /// # Pipeline Stages
    ///
    /// 1. **Lexical Formatting**: Dispatches on `(val, text_standard_base, text_number_rep)` to
    ///    produce an unescaped UTF-8 lexical string (`Cow::Borrowed` for passthrough strings,
    ///    `Cow::Owned` for formatted booleans, numbers, or calendars).
    /// 2. **Rounding Guard**: Runs `validate_text_number_rounding_sir` to reject inexact values
    ///    when `textNumberRoundingMode="roundUnnecessary"`.
    /// 3. **Truncation & Escaping**: Calls `truncate_specified_string_before_encode` (if
    ///    `allow_truncate` is `true`), falling back to `apply_escape_scheme_with_delims` for
    ///    untruncated `xs:string` values.
    /// 4. **Encoding & Emission**: Branches to `unparse_sub_byte_text` for `< 8`-bit encodings,
    ///    or validates `check_unmappable_text` and delegates to `write_padded_text_with_trunc`.
    ///
    /// # Edge Cases
    ///
    /// - **Numeric strings under non-decimal `textStandardBase`**: If `val` is `DfdlValue::String`
    ///   and `simple_type` is an integer XSD type (`Int`, `Long`, `Integer`, etc.), radix
    ///   conversion runs and rejects negative or non-zero fractional values (while allowing `-0`
    ///   and `.0*`).
    /// - **Zero representation precedence**: For non-zoned numbers, `textStandardZeroRep`
    ///   overrides `textNumberPattern` and sign formatting whenever `is_numeric_zero(val)` holds.
    /// - **Nil unparsing (`allow_truncate = false`)**: Bypasses truncation while still applying
    ///   escape-scheme rules if the nil value is a `DfdlValue::String`.
    /// - **Unmappable validation order**: `check_unmappable_text` runs *after* escape-scheme
    ///   expansion so introduced escape or block-delimiter characters are also validated.
    ///
    /// # Arguments
    ///
    /// - `val`: Infoset value to unparse. May be a typed variant or a `DfdlValue::String`
    ///   carrying lexical data when `simple_type` indicates a numeric XSD type.
    /// - `term`: Semantic schema term supplying framing, text format, calendar, and escape plans.
    /// - `simple_type`: Optional resolved XSD simple type; used to distinguish numeric-typed
    ///   string values under non-decimal `textStandardBase` and `textNumberRep="zoned"`.
    /// - `allow_truncate`: Whether `dfdl:truncateSpecifiedLengthString="yes"` may take effect.
    ///   Callers pass `false` when unparsing nil values (`dfdl:nilValue`) because nil literals
    ///   must never be truncated.
    ///
    /// # Returns
    ///
    /// `Ok(())` after all formatted, escaped, and padded bits/bytes are written to `self.writer`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when:
    /// - A non-base-10 `textStandardBase` is used with floating-point types.
    /// - `textNumberRep="zoned"` is used with `xs:float`/`xs:double`, an incompatible encoding,
    ///   or an unsigned number lacking a leading/trailing `'+'` under `textNumberCheckPolicy="lax"`.
    /// - `calendarPatternKind="explicit"` lacks a non-empty `calendarPattern`.
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - A negative or fractional value is unparsed with `textStandardBase != 10`.
    /// - Any runtime expression property (`textBooleanTrueRep`, separators, `calendarLanguage`,
    ///   `calendarTimeZone`), rounding constraint, escape scheme, or `encodingErrorPolicy="error"`
    ///   check fails, or an over-long value cannot be truncated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text padding, justification, and `textOutputMinLength`)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Escape schemes)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text strings)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Standard text numbers)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Zoned text numbers)
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Text booleans)
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Text calendars)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple types)
    /// Test-helper wrapper exposing `unparse_text_value_for_type_with_trunc` to integration tests.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn unparse_text_value_for_type_with_trunc_for_test(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
        truncate_specified: bool,
    ) -> DFDLResult<()> {
        self.unparse_text_value_for_type_with_trunc(val, term, simple_type, truncate_specified)
    }

    pub(crate) fn unparse_text_value_for_type_with_trunc(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Resolve static schema plans and effective length kind up front to guide formatting.
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        // Default base is 10 and default representation is Standard when no `TextFormatPlan` exists.
        let text_standard_base = tf_opt.map_or(10, |t| t.text_standard_base);
        let text_number_rep = tf_opt.map_or(TextNumberRep::Standard, |t| t.text_number_rep);
        // Effective length kind may reflect dynamic overrides or default rules on `SemanticTerm`.
        let eff_len_kind = self.eff_length_kind(term);

        // Phase 1: Convert `val` into its unpadded, unescaped lexical text representation.
        let mut s: alloc::borrow::Cow<'_, str> = match val {
            // Fast borrow for `DfdlValue::String` whenever non-base-10 numeric radix conversion
            // does not apply: non-numeric types, base-10, zoned numbers, or float/double/decimal
            // whose lexical strings are not subject to integer radix 2/8/16 conversion here.
            DfdlValue::String(ref s_val)
                // Negated guard: skip fast borrow only when an integer-typed string needs
                // radix 2/8/16 conversion (non-zoned, `text_standard_base != 10`, and an integral
                // `simple_type` rather than `Float`, `Double`, or `Decimal`).
                if !(text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned
                    && simple_type.is_some_and(|st| {
                        st.is_numeric()
                            && !matches!(
                                st,
                                dfdl_core::infoset::DfdlSimpleType::Float
                                    | dfdl_core::infoset::DfdlSimpleType::Double
                                    | dfdl_core::infoset::DfdlSimpleType::Decimal
                            )
                    })) =>
            {
                // Zero-copy borrow; converted to `Cow::Owned` later only if escaped or padded.
                alloc::borrow::Cow::Borrowed(s_val.as_str())
            }
            // DFDL §13.9: Evaluate dynamic/static boolean rep tokens, validate case/length rules,
            // and emit the first token of the matching polarity (`true` vs `false`).
            DfdlValue::Boolean(b) => {
                // Static string literals serve as fallbacks when no SIR expression exists.
                let static_true = tf_opt.and_then(|t| t.text_boolean_true_rep.as_deref());
                let static_false = tf_opt.and_then(|t| t.text_boolean_false_rep.as_deref());
                let has_dyn_true = self
                    .schema
                    .term_expr_ast(
                        term.id,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty("textBooleanTrueRep"),
                    )
                    .is_some();
                let has_dyn_false = self
                    .schema
                    .term_expr_ast(
                        term.id,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty("textBooleanFalseRep"),
                    )
                    .is_some();
                let enc = self.eff_encoding(term);
                let req_eq =
                    dfdl_sir::semantic::text_boolean_requires_equal_length_from_framing(
                        &term.framing,
                    );
                let len_chars = term.framing.length_units == LengthUnits::Characters;
                // Fast path: reuse pre-validated SIR boolean rep tokens when static & matching.
                if !has_dyn_true && !has_dyn_false {
                    if let Some(pre) = tf_opt
                        .and_then(|t| t.compiled_extras.as_deref())
                        .and_then(|e| e.static_boolean_reps.as_ref())
                        .filter(|p| {
                            p.matches_context(term.framing.ignore_case, req_eq, len_chars, enc)
                        })
                    {
                        let chosen = if *b {
                            pre.true_tokens.first().map(alloc::boxed::Box::as_ref)
                        } else {
                            pre.false_tokens.first().map(alloc::boxed::Box::as_ref)
                        }
                        .unwrap_or("");
                        alloc::borrow::Cow::Borrowed(chosen)
                    } else {
                        let (true_tokens, false_tokens) =
                            dfdl_core::expr::properties::entities::validate_and_decode_text_boolean_reps(
                                static_true,
                                static_false,
                                term.framing.ignore_case,
                                req_eq,
                                len_chars,
                                &enc,
                            )?;
                        let chosen = if *b {
                            true_tokens.into_iter().next().unwrap_or_default()
                        } else {
                            false_tokens.into_iter().next().unwrap_or_default()
                        };
                        alloc::borrow::Cow::Owned(chosen)
                    }
                } else {
                    let true_raw = self
                        .eval_sir_string_prop_opt(term, "textBooleanTrueRep", static_true)?
                        .map(alloc::borrow::Cow::into_owned);
                    let false_raw = self
                        .eval_sir_string_prop_opt(term, "textBooleanFalseRep", static_false)?
                        .map(alloc::borrow::Cow::into_owned);
                    let (true_tokens, false_tokens) =
                        dfdl_core::expr::properties::entities::validate_and_decode_text_boolean_reps(
                            true_raw.as_deref(),
                            false_raw.as_deref(),
                            term.framing.ignore_case,
                            req_eq,
                            len_chars,
                            &enc,
                        )?;
                    let chosen = if *b {
                        true_tokens.into_iter().next().unwrap_or_default()
                    } else {
                        false_tokens.into_iter().next().unwrap_or_default()
                    };
                    alloc::borrow::Cow::Owned(chosen)
                }
            }
            // DFDL §13.6: Non-decimal `textStandardBase` (2, 8, 16) is restricted to integer types
            // (and integral decimals); floating-point types are a Schema Definition Error.
            DfdlValue::Float(_) | DfdlValue::Double(_)
                if text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned =>
            {
                // Report schema definition error when binary float/double encounters non-decimal base.
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for floating-point values",
                        text_standard_base
                    ),
                )
                .with_sde_kind(dfdl_core::SdeKind::IncompatiblePropertyForType));
            }
            // Non-decimal integer radix conversion (base 2, 8, or 16) when `textNumberRep != "zoned"`.
            // Handles typed integers, `Decimal` (which may hold large integers or `.0*` suffixes),
            // and integer-typed `DfdlValue::String` values carrying base-10 digit strings.
            DfdlValue::Decimal(_)
            | DfdlValue::String(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_)
                // Guard: `String` values enter only when `simple_type` is an integral numeric type.
                if text_standard_base != 10
                    && text_number_rep != TextNumberRep::Zoned
                    && (!matches!(val, DfdlValue::String(_))
                        || simple_type.is_some_and(|st| {
                            st.is_numeric()
                                && !matches!(
                                    st,
                                    dfdl_core::infoset::DfdlSimpleType::Float
                                        | dfdl_core::infoset::DfdlSimpleType::Double
                                        | dfdl_core::infoset::DfdlSimpleType::Decimal
                                )
                        })) =>
            {
                // Fast integer path for values fitting in `i128` (all fixed-width signed/unsigned ints).
                if let Some(n) = val.as_i128() {
                    // DFDL §13.6: Non-base-10 text representations do not permit negative values.
                    if n < 0 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                n,
                                text_standard_base
                            ),
                        ));
                    }
                    // Format in binary (`2`), lowercase octal (`8`), or lowercase hex (`16`), falling back
                    // to standard decimal stringification for any other base.
                    match text_standard_base {
                        2 => alloc::borrow::Cow::Owned(alloc::format!("{:b}", n)),
                        8 => alloc::borrow::Cow::Owned(alloc::format!("{:o}", n)),
                        16 => alloc::borrow::Cow::Owned(alloc::format!("{:x}", n)),
                        _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
                    }
                } else if let DfdlValue::Decimal(dec_str) | DfdlValue::String(dec_str) = val {
                    // Arbitrary-precision `Decimal` or numeric-typed `String` path: trim surrounding
                    // XML whitespace, normalize sign, and validate integral digits before converting
                    // via `convert_big_dec_to_radix`.
                    let trimmed = dec_str.trim();
                    let unsigned = if let Some(neg_body) = trimmed.strip_prefix('-') {
                        // Allow `-0` / `-0.0` (value zero) while rejecting any non-zero negative magnitude.
                        // `ni` holds the integer digits before `.` and `nf` holds optional fractional digits;
                        // both must consist exclusively of `'0'` (and `ni` must be non-empty).
                        let (ni, nf) = neg_body.split_once('.').unwrap_or((neg_body, ""));
                        if ni.is_empty()
                            || !ni.bytes().all(|b| b == b'0')
                            || !nf.bytes().all(|b| b == b'0')
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                                    trimmed,
                                    text_standard_base
                                ),
                            ));
                        }
                        // Retain `neg_body` (`0` / `0.0`) so fractional validation still runs below.
                        neg_body
                    } else {
                        // Strip an optional leading '+' sign so only unsigned digits remain.
                        trimmed.strip_prefix('+').unwrap_or(trimmed)
                    };
                    // Reject any non-zero fractional digits since non-base-10 radix formatting is integer-only.
                    let int_digits = if let Some((i, f)) = unsigned.split_once('.') {
                        // All fractional digits after `.` must be `'0'` (e.g. `42.00` is accepted as `42`).
                        if !f.bytes().all(|b| b == b'0') {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: dfdl:textStandardBase=\"{}\" cannot unparse fractional value {}",
                                    text_standard_base, dec_str
                                ),
                            ));
                        }
                        i
                    } else {
                        unsigned
                    };
                    // Check if any character in `int_digits` is non-ASCII-digit (or if empty, e.g. `".0"`),
                    // rejecting malformed numeric strings before base conversion.
                    if int_digits.is_empty() || !int_digits.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                                dec_str, text_standard_base
                            ),
                        ));
                    }
                    // Convert arbitrarily large base-10 integer string into target radix without `i128` overflow.
                    alloc::borrow::Cow::Owned(convert_big_dec_to_radix(int_digits, text_standard_base))
                } else {
                    // Defensive fallback for any remaining numeric variant without `as_i128()`.
                    alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val))
                }
            }
            // Base-10 standard text numbers and all zoned numeric representations.
            DfdlValue::Float(_)
            | DfdlValue::Double(_)
            | DfdlValue::Decimal(_)
            | DfdlValue::Int(_)
            | DfdlValue::Long(_)
            | DfdlValue::Short(_)
            | DfdlValue::Byte(_)
            | DfdlValue::UnsignedInt(_)
            | DfdlValue::UnsignedLong(_)
            | DfdlValue::UnsignedShort(_)
            | DfdlValue::UnsignedByte(_) => {
                // DFDL §13.6.1: When `textStandardZeroRep` is specified on a non-zoned number and the
                // infoset value equals zero, unparse using the first whitespace-separated token.
                let zero_rep_opt = if text_number_rep != TextNumberRep::Zoned
                    && dfdl_kernel::shared::numbers::is_numeric_zero(val)
                {
                    if let Some(pre_first) = tf_opt
                        .and_then(|t| t.compiled_extras.as_deref())
                        .and_then(|e| e.static_zero_first_alt.as_deref())
                    {
                        Some(alloc::borrow::Cow::Borrowed(pre_first))
                    } else if let Some(first) = tf_opt
                        .and_then(|t| t.text_standard_zero_rep.as_deref())
                        .and_then(|raw_zero| raw_zero.split_whitespace().next())
                        .filter(|s| !s.is_empty())
                    {
                        // Expand DFDL character/newline entities (e.g. `%NL;`, `%SP;`) using `outputNewLine`.
                        let nl = self.resolve_output_new_line(term)?;
                        Some(alloc::borrow::Cow::Owned(
                            crate::framing::decode_unparse_delimiter(first, &nl).into_owned(),
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(z) = zero_rep_opt {
                    // Emit decoded `textStandardZeroRep` token verbatim, bypassing pattern formatting.
                    z
                } else if text_number_rep == TextNumberRep::Zoned {
                    // DFDL §13.7: Zoned decimal text representation (overpunched sign nibble).
                    // Prefer the schema-declared `simple_type` over the runtime `DfdlValue` variant.
                    let eff_st = simple_type.unwrap_or_else(|| val.simple_type());
                    // Zoned representation is invalid for IEEE binary floating-point types.
                    if matches!(
                        eff_st,
                        dfdl_core::infoset::DfdlSimpleType::Float | dfdl_core::infoset::DfdlSimpleType::Double
                    ) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                                eff_st
                            ),
                        ));
                    }
                    // Resolve effective signedness (`decimalSigned` governs `xs:decimal`; unsigned ints are always unsigned).
                    // `simple_type` takes precedence over `val.simple_type()` because an infoset value
                    // (e.g. `Decimal` or `Long`) may represent a more specific schema type.
                    let decimal_signed = tf_opt.is_none_or(|t| t.decimal_signed);
                    let eff_signed = dfdl_core::util::effective_binary_signed(eff_st, decimal_signed);
                    let eff_enc = self.eff_encoding(term);
                    // Zoned sign style determines overpunch convention (e.g., ASCII vs EBCDIC modified).
                    let zoned_style = tf_opt
                        .map(|t| t.text_zoned_sign_style)
                        .unwrap_or_default();
                    let check_policy = tf_opt
                        .map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy);
                    // Prefer precompiled number pattern when available, passing raw pattern for diagnostics/fallback.
                    let num_pat_opt = tf_opt.and_then(|t| t.text_number_pattern.as_deref());
                    let compiled_pat_opt = tf_opt.and_then(|t| t.compiled_number_pattern.as_deref());
                    // Validate that the effective encoding (ASCII vs EBCDIC) supports the chosen sign style.
                    dfdl_kernel::shared::numbers::validate_zoned_encoding(
                        &eff_enc,
                        zoned_style,
                    )?;
                    // Under `textNumberCheckPolicy="lax"`, an unsigned zoned number still requires
                    // an explicit leading or trailing '+' in `textNumberPattern` to mark the sign
                    // nibble position (leading vs trailing overpunch).
                    if !eff_signed && check_policy == TextNumberCheckPolicy::Lax {
                        if let Some(pat) = num_pat_opt {
                            if !pat.starts_with('+') && !pat.ends_with('+') {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                                ));
                            }
                        }
                    }
                    // Select EBCDIC vs ASCII overpunch table and encode zoned digits + rounding.
                    let is_ebcdic = eff_enc == dfdl_core::encoding::EncodingKind::Ebcdic;
                    // Zoned encoding applies `NumberRounding` and places the overpunched sign nibble
                    // per `zoned_style` (e.g. modified vs standard) and effective signedness `eff_signed`.
                    alloc::borrow::Cow::Owned(
                        dfdl_kernel::shared::numbers::encode_zoned_number_with_compiled(
                            val,
                            compiled_pat_opt,
                            num_pat_opt,
                            zoned_style,
                            is_ebcdic,
                            eff_signed,
                            dfdl_kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
                        )?,
                    )
                } else if let Some(special_str) = match val {
                    // DFDL §13.6.1: Handle IEEE 754 `NaN` and `+/-Infinity` before pattern formatting.
                    // Note: `NaN` is emitted verbatim without positive/negative pattern affixes.
                    DfdlValue::Float(f) if f.is_nan() => Some(alloc::string::String::from(
                        tf_opt
                            .and_then(|t| t.text_standard_nan_rep.as_deref())
                            .unwrap_or("NaN"),
                    )),
                    // `f64` NaN mirrors `f32` NaN using `textStandardNaNRep` (default `"NaN"`).
                    DfdlValue::Double(d) if d.is_nan() => Some(alloc::string::String::from(
                        tf_opt
                            .and_then(|t| t.text_standard_nan_rep.as_deref())
                            .unwrap_or("NaN"),
                    )),
                    // `Infinity` / `-Infinity` receive prefix/suffix/padding affixes from `textNumberPattern`
                    // selected according to `f.is_sign_negative()`.
                    DfdlValue::Float(f) if f.is_infinite() => {
                        let rep = tf_opt
                            .and_then(|t| t.text_standard_infinity_rep.as_deref())
                            .unwrap_or("Inf");
                        Some(format_infinity_with_pattern_affixes(
                            rep,
                            f.is_sign_negative(),
                            tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                            tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        ))
                    }
                    // `f64` +/-Infinity mirrors `f32` +/-Infinity with `textStandardInfinityRep` (default `"Inf"`).
                    DfdlValue::Double(d) if d.is_infinite() => {
                        let rep = tf_opt
                            .and_then(|t| t.text_standard_infinity_rep.as_deref())
                            .unwrap_or("Inf");
                        Some(format_infinity_with_pattern_affixes(
                            rep,
                            d.is_sign_negative(),
                            tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                            tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        ))
                    }
                    // Finite numeric values fall through to standard decimal pattern formatting.
                    _ => None,
                } {
                    alloc::borrow::Cow::Owned(special_str)
                } else {
                    // Standard finite decimal number path: check whether decimal/grouping/exponent
                    // properties are driven by runtime DFDL expressions in the SIR so static terms
                    // avoid expression-lookup overhead.
                    let dec_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardDecimalSeparator"))
                        .is_some();
                    let grp_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardGroupingSeparator"))
                        .is_some();
                    let exp_is_dyn = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::DynamicProperty("textStandardExponentRep"))
                        .is_some();

                    // Evaluate dynamic `textStandardDecimalSeparator`, `textStandardGroupingSeparator`,
                    // and `textStandardExponentRep` expressions in the SIR when present, otherwise
                    // pull static plan defaults.
                    // `is_char_list = true` validates single-char lists for decimal/grouping separators,
                    // while `false` allows multi-character strings for `textStandardExponentRep`.
                    let dec = if dec_is_dyn {
                        // Evaluate dynamic `textStandardDecimalSeparator` expression and decode entities.
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardDecimalSeparator", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        // Decode DFDL entities and verify each whitespace-separated entry is 1 char.
                        dfdl_core::expr::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardDecimalSeparator",
                            &raw,
                            true,
                        )?
                    } else {
                        // Static fallback defaults to `.` when no `TextFormatPlan` is attached.
                        String::from(
                            tf_opt.map_or(".", |t| t.text_standard_decimal_separator.as_str()),
                        )
                    };
                    let grp = if grp_is_dyn {
                        // Evaluate dynamic `textStandardGroupingSeparator` expression and decode entities.
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardGroupingSeparator", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        // Decode DFDL entities and verify single-character grouping separator syntax.
                        dfdl_core::expr::properties::entities::decode_and_validate_runtime_number_prop(
                            "textStandardGroupingSeparator",
                            &raw,
                            true,
                        )?
                    } else {
                        // Static fallback defaults to `,` when no `TextFormatPlan` is attached.
                        String::from(
                            tf_opt.map_or(",", |t| t.text_standard_grouping_separator.as_str()),
                        )
                    };
                    let exp = if exp_is_dyn {
                        // Evaluate dynamic `textStandardExponentRep` expression (may be multi-character).
                        let raw = self
                            .eval_sir_string_prop_opt(term, "textStandardExponentRep", None)?
                            .map(alloc::borrow::Cow::into_owned)
                            .unwrap_or_default();
                        // Decode DFDL entities; exponent rep allows multi-character strings (`is_char_list = false`).
                        Some(
                            dfdl_core::expr::properties::entities::decode_and_validate_runtime_number_prop(
                                "textStandardExponentRep",
                                &raw,
                                false,
                            )?,
                        )
                    } else {
                        // Static fallback preserves `None` when `textStandardExponentRep` was unset.
                        tf_opt
                            .and_then(|t| t.text_standard_exponent_rep.as_deref())
                            .map(String::from)
                    };
                    // DFDL §13.6.1: Enforce mutual distinctness among runtime-resolved decimal,
                    // grouping, and exponent separators. The `*_explicit` flags ensure inherited
                    // defaults do not spuriously conflict unless explicitly set on the term.
                    // Skip runtime distinctness check when separators are all static and pre-validated
                    // (or `tf_opt` is `None`, representing default `"."` / `","` / `"E"`).
                    let distinct_prevalidated = !dec_is_dyn
                        && !grp_is_dyn
                        && !exp_is_dyn
                        && tf_opt.is_none_or(|t| {
                            t.compiled_extras
                                .as_deref()
                                .is_some_and(|e| e.static_text_standard_distinct_ok)
                        });
                    if !distinct_prevalidated {
                        dfdl_sir::semantic::validate_runtime_text_standard_distinctness_for_term(
                            self.schema,
                            term,
                            (!dec.is_empty()).then_some((
                                dec.as_str(),
                                tf_opt.is_some_and(|t| t.text_standard_decimal_separator_explicit),
                            )),
                            (!grp.is_empty()).then_some((
                                grp.as_str(),
                                tf_opt.is_some_and(|t| t.text_standard_grouping_separator_explicit),
                            )),
                            exp.as_deref(),
                        )?;
                    }
                    // Unparsing emits only the first candidate character of `textStandardDecimalSeparator`.
                    let dec_first = dfdl_kernel::shared::numbers::first_decimal_sep(&dec);
                    // Apply `textNumberPattern` (or precompiled plan) with rounding and separators.
                    alloc::borrow::Cow::Owned(dfdl_kernel::shared::numbers::format_text_number_with_compiled(
                        val,
                        tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                        tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        &dec_first,
                        &grp,
                        exp.as_deref(),
                        dfdl_kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
                    ))
                }
            }
            // DFDL §13.12: Format xs:dateTime, xs:date, and xs:time using an explicit
            // `calendarPattern` if present, or fall back to implicit ISO-8601/XSD serialization.
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
                // Serialize canonical ISO lexical value into a stack buffer to avoid heap allocation
                // for common fixed-format ISO timestamps.
                let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
                let s_val = match val {
                    DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf),
                    DfdlValue::Date(d) => d.as_str_in(&mut cal_buf),
                    DfdlValue::Time(t) => t.as_str_in(&mut cal_buf),
                    _ => "",
                };
                // `calendarPatternKind="explicit"` requires a non-empty `calendarPattern`; report
                // a Schema Definition Error if the schema omitted or emptied the pattern.
                if cal_opt.is_some_and(|c| {
                    c.pattern_kind_explicit && c.pattern_raw.as_deref().is_none_or(str::is_empty)
                }) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
                    ));
                }
                if let Some(pat) = cal_opt.and_then(|c| c.pattern_raw.as_deref()).filter(|p| !p.is_empty()) {
                    // Resolve and validate optional dynamic `calendarLanguage` (BCP-47 tag);
                    // falls back to static `CalendarPlan::language` if no SIR expression exists.
                    let has_dyn_lang = self
                        .schema
                        .term_expr_ast(
                            term.id,
                            dfdl_sir::semantic::ExprOrigin::DynamicProperty("calendarLanguage"),
                        )
                        .is_some();
                    let lang = match self
                        .eval_sir_string_prop_opt(
                            term,
                            "calendarLanguage",
                            cal_opt.and_then(|c| c.language.as_deref()),
                        )?
                        .map(alloc::borrow::Cow::into_owned)
                    {
                        Some(s) => {
                            if has_dyn_lang || !cal_opt.is_some_and(|c| c.language_valid) {
                                // Reject malformed BCP-47 language tags before formatting month/day names.
                                dfdl_kernel::shared::calendar::validate_calendar_language_syntax(&s)?;
                            }
                            Some(s)
                        }
                        None => None,
                    };
                    // Resolve optional dynamic `calendarTimeZone` (`time_zone_raw` preserves unparsed
                    // schema text so expression overrides and static zone strings use one path).
                    let tz_owned = self
                        .eval_sir_string_prop_opt(
                            term,
                            "calendarTimeZone",
                            cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
                        )?
                        .map(alloc::borrow::Cow::into_owned);
                    let tz_ref = tz_owned.as_deref();
                    // Format calendar fields using precompiled pattern when available, else parse `pat`.
                    // Week-numbering and DST options default to ISO/Gregorian conventions when `cal_opt` is `None`.
                    alloc::borrow::Cow::Owned(dfdl_kernel::shared::calendar::format_calendar_with_compiled_opts(
                        s_val,
                        pat,
                        &dfdl_kernel::shared::calendar::CalendarFormatOpts {
                            compiled_pattern_opt: cal_opt.and_then(|c| c.compiled_pattern.as_ref()),
                            lang_opt: lang.as_deref(),
                            tz_override_opt: tz_ref,
                            first_day_of_week: cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
                            days_in_first_week: cal_opt.map_or(1, |c| c.days_in_first_week),
                            observe_dst: cal_opt.is_none_or(|c| c.observe_dst),
                        },
                    )?)
                } else {
                    // Implicit calendar mode: emit ISO-8601 form, stripping redundant default TZ.
                    alloc::borrow::Cow::Owned(implicit_calendar_string(s_val, val, cal_opt)?)
                }
            }
            // Fallback for remaining simple types (e.g. `xs:hexBinary`, `xs:anyURI`).
            _ => alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(val)),
        };
        let eff_encoding = self.eff_encoding(term);
        // Enforce `textNumberRoundingMode="roundUnnecessary"` after lexical formatting and before
        // length/truncation checks so inexact numeric values fail regardless of target width.
        validate_text_number_rounding_sir(self.schema, term, val)?;

        // Phase 2: Apply pre-encode truncation (when permitted) and DFDL escape-scheme expansion.
        // `sub_byte_cb` is `Some(cb)` when the encoding uses `< 8` bits per character.
        let sub_byte_cb = self.eff_encoding_char_bits(term);
        if allow_truncate {
            // `truncate_specified_string_before_encode` handles both escape-scheme expansion and
            // truncation together when `truncateSpecifiedLengthString="yes"` applies; if it returns
            // `None` (no truncation needed or not applicable), escape the full string below.
            if let Some(pre_trunc) = self.truncate_specified_string_before_encode(
                &s,
                val,
                term,
                &eff_encoding,
                sub_byte_cb,
            )? {
                s = alloc::borrow::Cow::Owned(pre_trunc);
            } else if matches!(val, DfdlValue::String(_)) {
                // Only `xs:string` elements participate in `dfdl:escapeScheme` escaping.
                if let Some(scheme) = term.escape_scheme(self.schema) {
                    // Active surrounding delimiters only trigger `WhenNeeded` escaping for `Delimited` elements.
                    let use_active_delims = eff_len_kind == LengthKind::Delimited;
                    s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
                        &s,
                        scheme,
                        use_active_delims,
                        Some(&eff_encoding),
                    )?);
                }
            }
        } else if matches!(val, DfdlValue::String(_)) {
            // Nil values (`allow_truncate = false`) bypass truncation but still apply escape schemes.
            if let Some(scheme) = term.escape_scheme(self.schema) {
                // Preserve active-delimiter escaping for delimited nil representations as well.
                let use_active_delims = eff_len_kind == LengthKind::Delimited;
                s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
                    &s,
                    scheme,
                    use_active_delims,
                    Some(&eff_encoding),
                )?);
            }
        }

        // Phase 3: Dispatch to sub-byte packed writer if the encoding width is < 8 bits/char.
        // Sub-byte transcoding validates `encodingErrorPolicy` per scalar code word internally.
        if let Some(cb) = sub_byte_cb {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }

        // DFDL §11.2 / T2-P0-2: Validate unmappable characters after escape scheme expansion
        // so escape characters and block delimiters introduced by escaping are checked too.
        check_unmappable_text(&s, &eff_encoding, term.framing.encoding_error_policy_error)?;

        // Phase 4: Align, pad/justify/truncate to length constraints, and write encoded bytes.
        // `emit_facet_warnings = true` enables non-fatal length facet diagnostics for non-nil values.
        self.write_padded_text_with_trunc(s, val, term, true, allow_truncate)
    }
}

/// Formats a calendar value using its implicit XSD/DFDL representation when no
/// `calendarPattern` is specified (`DFDL 1.0 §13.12`).
///
/// Strips a trailing timezone indicator (`Z` or `±HH:MM`) if and only if its offset at the
/// calendar value's date/time equals the schema's effective `calendarTimeZone` offset
/// (including DST rules when `calendarObserveDST` is enabled and a date component is present).
///
/// # Arguments
///
/// - `s_val`: Canonical ISO-8601 lexical string for the calendar value.
/// - `val`: Typed `DfdlValue` (`DateTime`, `Date`, or `Time`).
/// - `cal_opt`: Optional `CalendarPlan` supplying `calendarTimeZone` and `calendarObserveDST`.
///
/// # Returns
///
/// The lexical calendar string to emit, with redundant default timezone suffix removed when
/// it matches `calendarTimeZone`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` or `DFDLErrorKind::Unparse` if
/// `calendarTimeZone` fails validation via `validate_calendar_time_zone`.
///
/// # Edge Cases
///
/// - **Negative / BCE years**: A leading `'-'` is preserved and negated into `y_dst` for
///   year-aware DST lookup.
/// - **`Time`-only values**: Since `xs:time` has no civil date, DST lookup uses a fallback
///   date `(2020, 1, 1)` and disables `eff_observe_dst` (`has_date = false`).
/// - **Unrecognized or mismatched timezone suffix**: Returned unchanged via `val.to_string()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Properties for Calendar Values)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Lexical representations of `dateTime`, `date`, `time`)
pub(super) fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    let s_val = s_val.trim();
    // Validate the schema's configured `calendarTimeZone` even if `s_val` carries no suffix.
    let tz_str = cal_opt.and_then(|c| c.time_zone.as_deref());
    if let Some(tz) = tz_str {
        dfdl_kernel::shared::calendar::validate_calendar_time_zone(tz)?;
    }
    // Extract `(year, month, day)` for DST offset lookup; `Time`-only values use a fallback date.
    let has_date = matches!(val, DfdlValue::Date(_) | DfdlValue::DateTime(_));
    let (y_dst, m_dst, d_dst) = if has_date {
        // Split off any `T...` time portion to isolate the `[-]YYYY-MM-DD[TZ]` date prefix.
        let date_part = s_val.split_once('T').map_or(s_val, |(d, _)| d);
        // Handle leading `-` for BCE / negative ISO years before splitting on `-`.
        let (is_neg, abs_d) = match date_part.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, date_part),
        };
        let mut it = abs_d.split('-');
        match (it.next(), it.next(), it.next()) {
            (Some(ys), Some(ms), Some(ds)) => {
                // Parse year magnitude and reapply negative sign if the date was BCE/negative.
                let raw_y = ys.parse::<i64>().unwrap_or(2020);
                let y = if is_neg {
                    raw_y.checked_neg().unwrap_or(2020)
                } else {
                    raw_y
                };
                // Parse 1-based month (`1..=12`).
                let m = ms.parse::<usize>().unwrap_or(1);
                // Strip any trailing `Z` or `±HH:MM` timezone suffix attached directly to the day field.
                let d_no_z = ds.strip_suffix('Z').unwrap_or(ds);
                let d_clean = d_no_z
                    .split_once('+')
                    .or_else(|| d_no_z.split_once('-'))
                    .map_or(d_no_z, |(dp, _)| dp);
                let d = d_clean.parse::<i64>().unwrap_or(1);
                (y, m, d)
            }
            // Malformed date strings fall back to a safe neutral Gregorian date `(2020, 1, 1)`.
            _ => (2020, 1, 1),
        }
    } else {
        (2020, 1, 1)
    };
    // Extract `(hour, minute, second)` from `DateTime` for exact DST transition comparison;
    // `Date`-only values default to noon (`12:00:00`) so midnight DST edges do not skew the date's offset.
    let (h_dst, min_dst, sec_dst) = if matches!(val, DfdlValue::DateTime(_)) {
        if let Some((_, t)) = s_val.split_once('T') {
            // Slice fixed-width `HH`, `MM`, `SS` positions from the ISO time suffix (`HH:MM:SS...`).
            // Falls back to `12:00:00` if any slice is out of bounds or non-numeric.
            (
                t.get(..2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(12),
                t.get(3..5).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0),
                t.get(6..8).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0),
            )
        } else {
            (12, 0, 0)
        }
    } else {
        (12, 0, 0)
    };
    // Only apply DST when a date component is available to determine the calendar instant.
    let eff_observe_dst = cal_opt.is_none_or(|c| c.observe_dst) && has_date;
    // Resolve the schema timezone's offset (in minutes from UTC) at the value's civil date/time.
    if let Some(schema_tz_off) = tz_str.filter(|tz| !tz.is_empty()).and_then(|tz| {
        dfdl_kernel::shared::calendar::effective_tz_offset_minutes_at_hms(
            tz,
            dfdl_kernel::shared::calendar::CivilDateTime {
                year: y_dst,
                month: m_dst,
                day: d_dst,
                hour: h_dst,
                minute: min_dst,
                second: sec_dst,
            },
            eff_observe_dst,
            false,
        )
    }) {
        // Detect trailing `Z` or fixed 6-byte `±HH:MM` timezone suffix on `s_val`.
        let split_opt = if let Some(prefix) = s_val.strip_suffix('Z') {
            // UTC `'Z'` suffix maps to offset `0` in `parse_tz_offset_minutes`.
            Some((prefix, "Z"))
        } else {
            let bytes = s_val.as_bytes();
            // A valid `±HH:MM` suffix requires at least 7 bytes total (1+ prefix byte + 6-byte offset)
            // so stripping the offset never yields an empty date/time body.
            if bytes.len() > 6 {
                let split_at = bytes.len().saturating_sub(6);
                // Validate exact `[+|-][0-9]{2}:[0-9]{2}` structure on the trailing 6 ASCII bytes.
                let is_hhmm_tz = matches!(bytes.get(split_at), Some(b'+' | b'-'))
                    && matches!(bytes.get(split_at.saturating_add(3)), Some(b':'))
                    && bytes
                        .get(split_at.saturating_add(1)..split_at.saturating_add(3))
                        .is_some_and(|h| h.iter().all(u8::is_ascii_digit))
                    && bytes
                        .get(split_at.saturating_add(4)..)
                        .is_some_and(|m| m.iter().all(u8::is_ascii_digit));
                if is_hhmm_tz {
                    // Split `s_val` into the local date/time prefix and the 6-byte offset suffix.
                    Some((
                        s_val.get(..split_at).unwrap_or(s_val),
                        s_val.get(split_at..).unwrap_or(""),
                    ))
                } else {
                    None
                }
            } else {
                None
            }
        };
        // Omit the explicit timezone suffix when it matches the schema's defaulted offset;
        // parsing both `Z` and `±HH:MM` via `parse_tz_offset_minutes` normalizes `+00:00`/`-00:00`/`Z`.
        if let Some((prefix, tz_suffix)) = split_opt {
            if dfdl_kernel::shared::calendar::parse_tz_offset_minutes(tz_suffix)
                == Some(schema_tz_off)
            {
                return Ok(String::from(prefix));
            }
        }
    }
    // Retain the full canonical stringification when no redundant timezone suffix was stripped.
    Ok(alloc::string::ToString::to_string(val))
}
