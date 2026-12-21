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

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::UnparserEngine;
use super::validation::validate_text_number_rounding_sir;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlValue;
use crate::kernel::shared::framing::check_raw_byte_pad_encoding;
use crate::schema::semantic::{CalendarPlan, ExprOrigin, SemanticSchema, SemanticTerm, TextFormatPlan};
use crate::schema::types::{
    LengthKind, LengthUnits, TextJustification, TextNumberCheckPolicy, TextNumberRep,
    TextPadKind, TextTrimKind, Utf16Width,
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
    pub(crate) fn unparse_text_value_for_type_with_trunc(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<crate::infoset::DfdlSimpleType>,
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
                                crate::infoset::DfdlSimpleType::Float
                                    | crate::infoset::DfdlSimpleType::Double
                                    | crate::infoset::DfdlSimpleType::Decimal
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
                // Evaluate DFDL expression-valued boolean reps if present in the SIR; both may
                // return `None` if neither static nor dynamic properties were set.
                let true_raw = self
                    .eval_sir_string_prop_opt(term, "textBooleanTrueRep", static_true)?
                    .map(alloc::borrow::Cow::into_owned);
                let false_raw = self
                    .eval_sir_string_prop_opt(term, "textBooleanFalseRep", static_false)?
                    .map(alloc::borrow::Cow::into_owned);
                let enc = self.eff_encoding(term);
                // Decode DFDL entity lists (e.g. `%SP;`, `%NL;`) and validate boolean tokens.
                // Equal-length enforcement triggers when fixed-length/unpadded framing requires
                // `true` and `false` representations to share identical widths in `lengthUnits`.
                let (true_tokens, false_tokens) =
                    crate::expr::properties::entities::validate_and_decode_text_boolean_reps(
                        true_raw.as_deref(),
                        false_raw.as_deref(),
                        term.framing.ignore_case,
                        crate::expr::properties::entities::text_boolean_requires_equal_length_from_framing(
                            &term.framing,
                        ),
                        term.framing.length_units == LengthUnits::Characters,
                        &enc,
                    )?;
                // Per DFDL §13.9, unparsing selects the first token in the whitespace-separated rep list;
                // `unwrap_or_default` guards against an empty decoded vector.
                let chosen = if *b {
                    true_tokens.into_iter().next().unwrap_or_default()
                } else {
                    false_tokens.into_iter().next().unwrap_or_default()
                };
                alloc::borrow::Cow::Owned(chosen)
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
                ));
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
                                    crate::infoset::DfdlSimpleType::Float
                                        | crate::infoset::DfdlSimpleType::Double
                                        | crate::infoset::DfdlSimpleType::Decimal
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
                    && crate::kernel::shared::numbers::is_numeric_zero(val)
                {
                    // Take only the first non-empty token from `textStandardZeroRep` (DFDL §13.6.1).
                    let zero_tok_opt = if let Some(first) = tf_opt
                        .and_then(|t| t.text_standard_zero_rep.as_deref())
                        .and_then(|raw_zero| raw_zero.split_whitespace().next())
                        .filter(|s| !s.is_empty())
                    {
                        // Expand DFDL character/newline entities (e.g. `%NL;`, `%SP;`) using `outputNewLine`.
                        let nl = self.resolve_output_new_line(term)?;
                        Some(
                            super::super::framing::decode_unparse_delimiter(first, &nl)
                                .into_owned(),
                        )
                    } else {
                        None
                    };
                    zero_tok_opt
                } else {
                    None
                };
                if let Some(z) = zero_rep_opt {
                    // Emit decoded `textStandardZeroRep` token verbatim, bypassing pattern formatting.
                    alloc::borrow::Cow::Owned(z)
                } else if text_number_rep == TextNumberRep::Zoned {
                    // DFDL §13.7: Zoned decimal text representation (overpunched sign nibble).
                    // Prefer the schema-declared `simple_type` over the runtime `DfdlValue` variant.
                    let eff_st = simple_type.unwrap_or_else(|| val.simple_type());
                    // Zoned representation is invalid for IEEE binary floating-point types.
                    if matches!(
                        eff_st,
                        crate::infoset::DfdlSimpleType::Float | crate::infoset::DfdlSimpleType::Double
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
                    let eff_signed = crate::util::effective_binary_signed(eff_st, decimal_signed);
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
                    crate::kernel::shared::numbers::validate_zoned_encoding(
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
                    let is_ebcdic = eff_enc == crate::encoding::EncodingKind::Ebcdic;
                    // Zoned encoding applies `NumberRounding` and places the overpunched sign nibble
                    // per `zoned_style` (e.g. modified vs standard) and effective signedness `eff_signed`.
                    alloc::borrow::Cow::Owned(
                        crate::kernel::shared::numbers::encode_zoned_number_with_compiled(
                            val,
                            compiled_pat_opt,
                            num_pat_opt,
                            zoned_style,
                            is_ebcdic,
                            eff_signed,
                            crate::kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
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
                        crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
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
                        crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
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
                            crate::expr::properties::entities::decode_and_validate_runtime_number_prop(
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
                    crate::expr::properties::resolution::number_text::validate_runtime_text_standard_distinctness_for_term(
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
                    // Unparsing emits only the first candidate character of `textStandardDecimalSeparator`.
                    let dec_first = crate::kernel::shared::numbers::first_decimal_sep(&dec);
                    // Apply `textNumberPattern` (or precompiled plan) with rounding and separators.
                    alloc::borrow::Cow::Owned(crate::kernel::shared::numbers::format_text_number_with_compiled(
                        val,
                        tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                        tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                        &dec_first,
                        &grp,
                        exp.as_deref(),
                        crate::kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
                    ))
                }
            }
            // DFDL §13.12: Format xs:dateTime, xs:date, and xs:time using an explicit
            // `calendarPattern` if present, or fall back to implicit ISO-8601/XSD serialization.
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => {
                // Serialize canonical ISO lexical value into a stack buffer to avoid heap allocation
                // for common fixed-format ISO timestamps.
                let mut cal_buf = crate::infoset::IsoStackBuf::new();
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
                    let lang = match self
                        .eval_sir_string_prop_opt(
                            term,
                            "calendarLanguage",
                            cal_opt.and_then(|c| c.language.as_deref()),
                        )?
                        .map(alloc::borrow::Cow::into_owned)
                    {
                        Some(s) => {
                            // Reject malformed BCP-47 language tags before formatting month/day names.
                            crate::kernel::shared::calendar::validate_calendar_language_syntax(&s)?;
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
                    alloc::borrow::Cow::Owned(crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
                        s_val,
                        pat,
                        cal_opt.and_then(|c| c.compiled_pattern.as_ref()),
                        lang.as_deref(),
                        tz_ref,
                        cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
                        cal_opt.map_or(1, |c| c.days_in_first_week),
                        cal_opt.is_none_or(|c| c.observe_dst),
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

    /// Encodes and writes `s` with DFDL text alignment, padding, justification, and optional
    /// truncation for byte-oriented and multi-byte encodings.
    ///
    /// Handles three framing categories:
    /// 1. **Variable-length kinds** (`Delimited`, `Prefixed`, `Pattern`, `EndOfParent`) with
    ///    `textPadKind="padChar"`: pads up to `textOutputMinLength` (or `xs:minLength`/`xs:length`
    ///    for `xs:string`/`xs:hexBinary`).
    /// 2. **Specified-length kinds** (`Explicit`, or `Implicit` for `xs:string`): enforces exact
    ///    character, byte, or bit target length via `padChar` justification, `fillByte` fill
    ///    (`textPadKind="none"`), or whole-character truncation (`truncateSpecifiedLengthString`),
    ///    followed by any sub-byte trailing `fillByte` bits when `lengthUnits="bits"`.
    /// 3. **Unpadded fallback**: encodes and writes `s` directly.
    ///
    /// # Padding & Truncation Invariants
    ///
    /// - Under `lengthKind="delimited"` with no minimum length and UTF-8 (or ASCII text in an
    ///   ASCII-superset encoding), bytes are written directly without intermediate allocation.
    /// - Under `textPadKind="none"` with `lengthUnits="characters"`, variable-width encodings
    ///   (including UTF-16 with `utf16Width="variable"`) cannot determine a fixed per-character
    ///   fill byte count and therefore raise an `Unparse` error when shorter than target length.
    /// - Under `lengthUnits="bits"` with byte-oriented encodings, whole bytes hold text and the
    ///   final `target_len % 8` bits are emitted via `write_fill_padding`.
    /// - Post-truncation re-padding handles boundary cases where dropping a surrogate pair or
    ///   multi-byte character leaves `1..(char_width - 1)` unused units/bytes short of `target_len`.
    ///
    /// # Edge Cases
    ///
    /// - **Raw-byte pad entities (`%#rXX;`)**: Supported only when the encoding's code unit is
    ///   `<= 8` bits (`check_raw_byte_pad_encoding`); rejected with `SchemaDefinition` for UTF-16
    ///   and UTF-32.
    /// - **HexBinary minimum length**: `xs:hexBinary` never uses character-unit
    ///   `textOutputMinLength`; it always resolves minimum length via `xs:minLength` / `xs:length`
    ///   facets and pads in `lengthUnits` bytes/bits.
    /// - **Center justification on overflow**: Raises `Unparse` error when truncation is needed
    ///   because DFDL forbids truncating a center-justified string.
    ///
    /// # Arguments
    ///
    /// - `s`: Text payload (already escaped and checked for unmappable characters when called
    ///   from `unparse_text_value_for_type_with_trunc`).
    /// - `val`: Original infoset value, used to select type-specific pad characters,
    ///   justification, and min-length rules (`xs:string`/`xs:hexBinary` vs scalar types).
    /// - `term`: Semantic schema term providing framing, padding, and facet metadata.
    /// - `emit_facet_warnings`: When `true`, records a non-fatal Schema Definition Warning if a
    ///   `lengthKind="explicit"` length conflicts with `xs:length`, `xs:minLength`, or `xs:maxLength`.
    ///   Set to `false` when unparsing nil values.
    /// - `allow_truncate`: Whether `truncateSpecifiedLengthString="yes"` is permitted; `false`
    ///   when writing nil representations.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all aligned, padded, or truncated content and trailing fill bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when `lengthKind="implicit"` on `xs:string`
    /// lacks `xs:length`/`xs:maxLength`, or when a raw-byte pad entity (`%#rXX;`) is paired with
    /// a multi-byte encoding (`> 8`-bit code unit).
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - `textPadKind="none"` under `lengthUnits="characters"` encounters a short string in a
    ///   variable-width encoding (e.g. UTF-8, or UTF-16 with `utf16Width="variable"`).
    /// - An element exceeds its specified length and truncation is disallowed or `Center`
    ///   justification is active.
    /// - Pad character encoding fails under `encodingErrorPolicy="error"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Mandatory text alignment and `fillByte`)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="implicit"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="explicit"`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text padding, justification, `textOutputMinLength`, and truncation)
    pub(crate) fn write_padded_text_with_trunc(
        &mut self,
        mut s: alloc::borrow::Cow<'_, str>,
        val: &DfdlValue,
        term: &SemanticTerm,
        emit_facet_warnings: bool,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Delegate sub-byte encodings (char width < 8 bits) before byte-oriented alignment.
        let eff_encoding = self.eff_encoding(term);
        if let Some(cb) = self.eff_encoding_char_bits(term) {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }
        // DFDL §12.1: Align to Mandatory Text Alignment boundary before emitting text content.
        self.align_for_delimiter(term)?;

        // Query resolved framing properties from the term and schema plans.
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;

        // Fast path for delimited elements that require neither padding nor transcoding:
        // when `has_min_len` is `false` and the encoding preserves UTF-8 / ASCII bytes verbatim,
        // `s.as_bytes()` can be written straight to `self.writer` with zero extra allocations.
        let has_min_len = eff_pad_kind == TextPadKind::PadChar
            && match val {
                // `xs:string` and `xs:hexBinary` derive minimum length from XSD facets.
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .is_some_and(|n| n > 0),
                // Scalar numbers, booleans, and calendars use `dfdl:textOutputMinLength`.
                _ => term.framing.text_output_min_length > 0,
            };
        // UTF-8 strings or pure-ASCII strings in ASCII-superset encodings match `s.as_bytes()` verbatim.
        if eff_len_kind == LengthKind::Delimited
            && !has_min_len
            && (eff_encoding.is_utf8() || (s.is_ascii() && eff_encoding.is_ascii_superset()))
        {
            return self.writer.write_bytes(s.as_bytes());
        }

        // Resolve pad specification: either a raw byte entity (`%#rXX;`) or a Unicode character.
        let pad_str = pad_char_for_value(self.schema, term, val);
        let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_str);
        // Use NUL as a dummy `char` when `pad_raw_byte` is `Some` so `pad_char_str` stays initialized;
        // raw-byte branches never read `pad_ch` or `pad_char_str`.
        let pad_ch = if pad_raw_byte.is_some() {
            '\0'
        } else {
            // Fall back to ASCII space `' '` if the resolved pad string is empty.
            pad_str.chars().next().unwrap_or(' ')
        };
        // Encode `pad_ch` once into a 4-byte stack UTF-8 buffer for `check_unmappable_text`.
        let mut pad_char_buf = [0u8; 4];
        let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);

        let is_chars = term.framing.length_units == LengthUnits::Characters;
        let justification = TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
        let utf16_width = term.framing.utf16_width;
        // Under `textJustification="none"` (or left-ish defaults), `textTrimKind="head"` places
        // padding at the head (leading side) so a symmetrical head-trimming parser strips it.
        let pad_head = term.framing.text_trim_kind == TextTrimKind::Head;

        // DFDL §13.2.1: textOutputMinLength applies ONLY to numbers/booleans/calendars;
        // xs:string / xs:hexBinary use xs:minLength / xs:length facets.
        let min_unparse_len = match val {
            // Prefer `xs:minLength` over `xs:length` when computing variable-length minimum width.
            DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                .eff_facets_min_length(term)
                .or_else(|| self.eff_facets_length(term))
                .unwrap_or(0),
            // Non-string/non-hexBinary simple types read `dfdl:textOutputMinLength` directly.
            _ => term.framing.text_output_min_length,
        };
        // Variable-length framing kinds apply minimum-length padding only when `textPadKind="padChar"`.
        if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
            && min_unparse_len > 0
        {
            // DFDL §13.2.1: `textOutputMinLength` is always measured in characters for Delimited,
            // Pattern, and EndOfParent (except `xs:hexBinary`), whereas `Prefixed` honors `lengthUnits`.
            let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                && matches!(
                    eff_len_kind,
                    LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                );
            let target_len = min_unparse_len;
            if is_chars || text_output_min_len_in_chars {
                // Character-unit minimum padding path: compare in DFDL character units so fixed-width
                // UTF-16 surrogate pairs count as 2 units when `utf16Width="fixed"`.
                let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                if char_count < target_len {
                    let pad_count = target_len.saturating_sub(char_count);
                    if let Some(rb) = pad_raw_byte {
                        // Raw byte pad entities require single-byte code unit encodings and byte assembly,
                        // so transcode `s` first and justify `[rb]` bytes around it.
                        check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                        let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
                        let padded_bytes = self.build_justified_bytes(
                            &encoded,
                            &[rb],
                            pad_count,
                            justification,
                            pad_head,
                            term,
                        )?;
                        self.writer.write_bytes(&padded_bytes)?;
                        return Ok(());
                    }
                    // Validate pad character encodability before building the padded string.
                    check_unmappable_text(
                        pad_char_str,
                        &eff_encoding,
                        enc_err_policy,
                    )?;
                    // Pre-allocate assuming worst-case 4 UTF-8 bytes per pad character, then fall
                    // through with owned `s` so the unpadded tail encodes and writes it once.
                    let mut padded =
                        String::with_capacity(s.len().saturating_add(pad_count.saturating_mul(4)));
                    append_justified_chars(&mut padded, &s, pad_ch, pad_count, justification, pad_head);
                    s = alloc::borrow::Cow::Owned(padded);
                }
            } else {
                // Byte/bit-unit minimum padding path (used by `Prefixed` with `bytes`/`bits` or `hexBinary`).
                let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
                // Round bit-denominated min lengths up to whole bytes (`div_ceil(8)`).
                let target_bytes = match term.framing.length_units {
                    LengthUnits::Bits => target_len.div_ceil(8),
                    _ => target_len,
                };
                if encoded.len() < target_bytes {
                    // Encode the pad character (or raw byte entity) and justify up to `target_bytes`,
                    // placing any sub-character remainder in `fillByte`.
                    let pad_bytes = encode_pad_bytes_for_unparse(
                        pad_str,
                        &eff_encoding,
                        enc_err_policy,
                    )?;
                    let pad_len = target_bytes.saturating_sub(encoded.len());
                    let padded_bytes = self.build_justified_bytes(
                        &encoded,
                        &pad_bytes,
                        pad_len,
                        justification,
                        pad_head,
                        term,
                    )?;
                    self.writer.write_bytes(&padded_bytes)?;
                    return Ok(());
                }
            }
        }

        // Fixed/specified-length framing (`lengthKind="explicit"`, or `implicit` on `xs:string`).
        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            // Explicit length may return `None` if an expression/unbounded rule defers length;
            // implicit `xs:string` requires an `xs:length` or `xs:maxLength` facet (DFDL-12-054R).
            // Resolve target length in schema-declared units (`characters`, `bits`, or `bytes`).
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                // Explicit lengths may be static constants or dynamic DFDL expressions.
                self.resolve_explicit_length(term)?
            } else {
                // Implicit `xs:string` length comes from `xs:maxLength` or `xs:length` facet.
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            if let Some(target_len) = resolved_len {
                // Convert bit lengths to whole bytes for facet range warning comparisons.
                let eff_len = match term.framing.length_units {
                    LengthUnits::Bits => target_len.checked_div(8).unwrap_or(0),
                    _ => target_len,
                };
                // Emit non-fatal Schema Definition Warnings when explicit length conflicts with XSD facets.
                // Exact `xs:length` takes precedence over `xs:minLength`/`xs:maxLength`; warnings are
                // deduplicated in `self.warnings`. Implicit strings derive length from the facets
                // themselves, so facet mismatch checks only apply to `LengthKind::Explicit`.
                if emit_facet_warnings && eff_len_kind == LengthKind::Explicit {
                    if let Some(fl) = self.eff_facets_length(term) {
                        // Exact `xs:length` facet mismatch check.
                        if eff_len != fl {
                            let w = alloc::format!(
                                "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet length ({})",
                                eff_len, fl
                            );
                            // Avoid repeating identical warnings on repeated/array elements.
                            if !self.warnings.contains(&w) {
                                self.warnings.push(w);
                            }
                        }
                    } else {
                        // Check lower bound against `xs:minLength` facet when no exact `xs:length` exists.
                        if let Some(min_l) = self.eff_facets_min_length(term) {
                            if eff_len < min_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet minLength ({})",
                                    eff_len, min_l
                                );
                                // Deduplicate `minLength` facet warnings across iterations.
                                if !self.warnings.contains(&w) {
                                    self.warnings.push(w);
                                }
                            }
                        }
                        // Check upper bound against `xs:maxLength` facet when no exact `xs:length` exists.
                        if let Some(max_l) = self.eff_facets_max_length(term) {
                            if eff_len > max_l {
                                let w = alloc::format!(
                                    "Schema Definition Warning: Calculated infoset length ({}) is out of range of facet maxLength ({})",
                                    eff_len, max_l
                                );
                                // Deduplicate `maxLength` facet warnings across iterations.
                                if !self.warnings.contains(&w) {
                                    self.warnings.push(w);
                                }
                            }
                        }
                    }
                }
                if is_chars {
                    // Specified length measured in DFDL characters.
                    let char_count = dfdl_char_count(&s, &eff_encoding, utf16_width);
                    if char_count < target_len {
                        // Under-length character path: pad or fill up to `target_len` DFDL characters.
                        let pad_count = target_len.saturating_sub(char_count);
                        if eff_pad_kind == TextPadKind::None {
                            // With `textPadKind="none"`, `ElementUnused` fill bytes only have a well-defined
                            // byte count per missing character in fixed-width encodings; both
                            // inherently variable encodings (UTF-8) and `utf16Width="variable"` reject
                            // under-length character padding without a `padChar`.
                            let is_var_width =
                                crate::encoding::is_variable_width_encoding(eff_encoding)
                                    || (utf16_width == Utf16Width::Variable
                                        && matches!(
                                            eff_encoding,
                                            crate::encoding::EncodingKind::Utf16Be
                                                | crate::encoding::EncodingKind::Utf16Le
                                        ));
                            if is_var_width {
                                // Cannot infer byte width for missing variable-width characters without `padChar`.
                                return Err(DFDLError::new(
                                    DFDLErrorKind::Unparse,
                                    &alloc::format!(
                                        "Unparse Error: textPadKind is 'none' and string length ({}) is shorter than explicit character length ({})",
                                        char_count, target_len
                                    ),
                                ));
                            }
                            // Emit encoded payload followed by `pad_count * fill_unit_bytes` raw `fillByte`s.
                            let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
                            let rem_bytes =
                                pad_count.saturating_mul(fill_unit_bytes(&eff_encoding));
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            self.writer.write_bytes(&encoded)?;
                            // Stream raw `fillByte` octets into the trailing `ElementUnused` region.
                            for _ in 0..rem_bytes {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else if let Some(rb) = pad_raw_byte {
                            // Pad with repeated raw byte entity according to justification.
                            check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                            let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &[rb],
                                pad_count,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        } else {
                            // Pad with Unicode pad character and encode the resulting string.
                            check_unmappable_text(
                                pad_char_str,
                                &eff_encoding,
                                enc_err_policy,
                            )?;
                            let mut padded = String::with_capacity(
                                s.len().saturating_add(pad_count.saturating_mul(4)),
                            );
                            append_justified_chars(
                                &mut padded,
                                &s,
                                pad_ch,
                                pad_count,
                                justification,
                                pad_head,
                            );
                            let encoded = crate::encoding::encode_text_string(&padded, eff_encoding);
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else if char_count > target_len {
                        // DFDL §13.2.1: Only non-nil xs:string values can be truncated.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            // Fail when truncation is disallowed (nil, non-string, or property="no").
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        // Center justification cannot unambiguously choose which end to truncate.
                        if justification == TextJustification::Center {
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    char_count,
                                    target_len
                                ),
                            ));
                        }
                        // Truncate from the right end for `Left`/`None`, or from the left end for `Right`.
                        let truncated = truncate_dfdl_chars(
                            &s,
                            target_len,
                            justification == TextJustification::Right,
                            &eff_encoding,
                            utf16_width,
                        );
                        // Under `utf16Width="fixed"`, dropping a 2-unit surrogate pair may leave
                        // `trunc_units == target_len - 1` (since a lone surrogate half cannot be written);
                        // pad or fill the remaining unit so total output still hits `target_len`.
                        let trunc_units = dfdl_char_count(&truncated, &eff_encoding, utf16_width);
                        if trunc_units < target_len {
                            let rem_units = target_len.saturating_sub(trunc_units);
                            if eff_pad_kind == TextPadKind::PadChar {
                                // Fill the post-truncation deficit using raw-byte or char padding.
                                if let Some(rb) = pad_raw_byte {
                                    // Raw-byte entity padding for remaining units (valid only on 8-bit encodings).
                                    check_raw_byte_pad_encoding(rb, &eff_encoding)?;
                                    let encoded = crate::encoding::encode_text_string(
                                        &truncated,
                                        eff_encoding,
                                    );
                                    let padded_bytes = self.build_justified_bytes(
                                        &encoded,
                                        &[rb],
                                        rem_units,
                                        justification,
                                        pad_head,
                                        term,
                                    )?;
                                    self.writer.write_bytes(&padded_bytes)?;
                                } else {
                                    // Unicode pad-character padding for remaining units before encoding.
                                    check_unmappable_text(
                                        pad_char_str,
                                        &eff_encoding,
                                        enc_err_policy,
                                    )?;
                                    let mut padded = String::with_capacity(
                                        truncated.len().saturating_add(rem_units.saturating_mul(4)),
                                    );
                                    append_justified_chars(
                                        &mut padded,
                                        &truncated,
                                        pad_ch,
                                        rem_units,
                                        justification,
                                        pad_head,
                                    );
                                    let encoded =
                                        crate::encoding::encode_text_string(&padded, eff_encoding);
                                    self.writer.write_bytes(&encoded)?;
                                }
                            } else {
                                // `textPadKind="none"`: emit trailing `fillByte`s for the leftover unit(s).
                                let encoded =
                                    crate::encoding::encode_text_string(&truncated, eff_encoding);
                                let rem_bytes = rem_units.saturating_mul(fill_unit_bytes(&eff_encoding));
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&encoded)?;
                                for _ in 0..rem_bytes {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            // Truncation hit `target_len` exactly; encode and emit without extra padding.
                            let encoded =
                                crate::encoding::encode_text_string(&truncated, eff_encoding);
                            self.writer.write_bytes(&encoded)?;
                        }
                    } else {
                        // Exact character count match: encode and write directly.
                        let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
                        self.writer.write_bytes(&encoded)?;
                    }
                } else {
                    // Specified length measured in bytes or bits (`lengthUnits="bytes"` / `"bits"`).
                    let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
            // `Bits` floor-divides `target_len` by 8 into whole bytes for text payload and padding;
            // any remaining `target_len % 8` bits are emitted afterward as trailing `fillByte` bits.
                    let (target_bytes, trailing_unused_bits) = match term.framing.length_units {
                        LengthUnits::Bits => (target_len / 8, target_len % 8),
                        _ => (target_len, 0),
                    };
                    if encoded.len() < target_bytes {
                        // Under-length byte path: fill or pad to `target_bytes`.
                        let pad_len = target_bytes.saturating_sub(encoded.len());
                        if eff_pad_kind == TextPadKind::None {
                            // DFDL §13.2.1 / T2-P1-2: Fill unused byte space directly with fillByte without justification.
                            self.writer.write_bytes(&encoded)?;
                            let fill = self.eff_fill_byte_value(term)? as u8;
                            // Emit `pad_len` trailing `fillByte` octets directly.
                            for _ in 0..pad_len {
                                self.writer.write_bytes(&[fill])?;
                            }
                        } else {
                            // Pad with encoded pad-character bytes; `build_justified_bytes` places
                            // whole `pad_bytes` units per justification and any remainder in `fillByte`.
                            let pad_bytes = encode_pad_bytes_for_unparse(
                                pad_str,
                                &eff_encoding,
                                enc_err_policy,
                            )?;
                            let padded_bytes = self.build_justified_bytes(
                                &encoded,
                                &pad_bytes,
                                pad_len,
                                justification,
                                pad_head,
                                term,
                            )?;
                            self.writer.write_bytes(&padded_bytes)?;
                        }
                    } else if encoded.len() > target_bytes {
                        // DFDL §13.2.1 / T2-P1-3: Only non-nil xs:string values can be truncated, on whole char boundaries.
                        let can_truncate = allow_truncate
                            && matches!(val, DfdlValue::String(_))
                            && term.framing.truncate_specified_length_string;
                        if !can_truncate {
                            // Reject overflow when truncation is disabled or element is nil / non-string.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        if justification == TextJustification::Center {
                            // DFDL forbids truncating center-justified strings.
                            return Err(DFDLError::new(
                                DFDLErrorKind::Unparse,
                                &alloc::format!(
                                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                    encoded.len(),
                                    target_bytes
                                ),
                            ));
                        }
                        // Truncate on whole character boundaries so multi-byte sequences stay valid.
                        let trunc_bytes = truncate_encoded_whole_chars(
                            &s,
                            &eff_encoding,
                            target_bytes,
                            justification == TextJustification::Right,
                        );
                        // Dropping a multi-byte character at the boundary can leave `trunc_bytes.len() < target_bytes`
                        // by `1..(char_bytes - 1)` bytes; pad or fill the remaining bytes to reach `target_bytes`.
                        if trunc_bytes.len() < target_bytes {
                            let rem = target_bytes.saturating_sub(trunc_bytes.len());
                            if eff_pad_kind == TextPadKind::PadChar {
                                // Pad the remaining byte deficit with `pad_bytes` (plus `fillByte` if `rem < pad_bytes.len()`).
                                let pad_bytes = encode_pad_bytes_for_unparse(
                                    pad_str,
                                    &eff_encoding,
                                    enc_err_policy,
                                )?;
                                let padded_bytes = self.build_justified_bytes(
                                    &trunc_bytes,
                                    &pad_bytes,
                                    rem,
                                    justification,
                                    pad_head,
                                    term,
                                )?;
                                self.writer.write_bytes(&padded_bytes)?;
                            } else {
                                // `textPadKind="none"`: emit trailing `fillByte`s for the leftover byte(s).
                                let fill = self.eff_fill_byte_value(term)? as u8;
                                self.writer.write_bytes(&trunc_bytes)?;
                                for _ in 0..rem {
                                    self.writer.write_bytes(&[fill])?;
                                }
                            }
                        } else {
                            // Truncated bytes matched `target_bytes` exactly.
                            self.writer.write_bytes(&trunc_bytes)?;
                        }
                    } else {
                        // Exact byte length match: write encoded payload directly.
                        self.writer.write_bytes(&encoded)?;
                    }
        // Emit any remaining `target_len % 8` bits when `lengthUnits="bits"`.
                    // Note: `write_fill_padding` writes low-order fill bits in the writer's current bit order.
                    if trailing_unused_bits > 0 {
                        let fill = self.eff_fill_byte_value(term)?;
                        super::super::framing::write_fill_padding(
                            self.writer,
                            fill,
                            trailing_unused_bits,
                        )?;
                    }
                }
                // Explicit/implicit specified-length handling already emitted the element; return early.
                return Ok(());
            }
        }

        // Unpadded fallback: UTF-8 and ASCII-compatible encodings can stream `s` bytes directly.
        // ASCII text in an ASCII-superset encoding (e.g. ISO-8859-1, Windows-1252) has identical bytes.
        if eff_encoding.is_utf8() || (s.is_ascii() && eff_encoding.is_ascii_superset()) {
            self.writer.write_bytes(s.as_bytes())?;
            return Ok(());
        }

        // Non-UTF-8/non-ASCII unpadded fallback: transcode `s` into target encoding bytes and write.
        let encoded = crate::encoding::encode_text_string(&s, eff_encoding);
        self.writer.write_bytes(&encoded)?;
        Ok(())
    }

    /// Writes `s` in a sub-byte packed encoding whose characters are `cb` bits wide
    /// (e.g. 5-bit packed, 6-bit, or 7-bit character encodings).
    ///
    /// Each Unicode character in `s` is mapped to a `cb`-bit code word, padded or truncated
    /// to satisfy specified-length or minimum-length framing rules, and emitted sequentially
    /// via `self.writer.write_bits(code, cb)` in the encoding's required bit order. Any trailing
    /// sub-character or unpadded remainder bits are filled with `fillByte`, and the writer's
    /// prior bit order is restored if the write ends on a byte boundary.
    ///
    /// # Bit-Level Framing Rules
    ///
    /// - Under `lengthKind="explicit"` or `implicit` (`xs:string`), `target` character slots are
    ///   computed from `lengthUnits`: `len` for `Characters`, `len / cb` (plus `len % cb`
    ///   trailing fill bits) for `Bits`, and `(len * 8) / cb` (plus `(len * 8) % cb` trailing
    ///   fill bits) for `Bytes`.
    /// - Under `textPadKind="none"` and `lengthUnits="characters"`, missing slots are padded with
    ///   `fillByte & ((1 << cb) - 1)` directly as `cb`-bit groups; under `Bits`/`Bytes`, missing
    ///   slots are appended to `sub_byte_trailing_unused_bits` as raw `fillByte` bits.
    /// - If the writer's bit order is switched for the encoding, `prev_bit_order` is restored
    ///   only when `writer.position().0` is byte-aligned (`% 8 == 0`).
    ///
    /// # Edge Cases
    ///
    /// - **Raw-byte pad entities (`%#rXX;`)**: Masked to `cb` bits via `rb & ((1 << cb) - 1)`
    ///   without consulting character encoding tables.
    /// - **Unmappable characters**: Under `encodingErrorPolicy="error"`, any unmappable payload
    ///   or pad character fails immediately with `UnmappableCharacterException`; under `"replace"`,
    ///   `sub_byte_replacement_code` is emitted instead.
    /// - **Variable-length min-length**: `Delimited`, `Prefixed`, `Pattern`, and `EndOfParent`
    ///   elements with `textPadKind="padChar"` still pad up to `textOutputMinLength` (or
    ///   `xs:minLength`/`xs:length` for strings and `hexBinary`).
    ///
    /// # Arguments
    ///
    /// - `s`: Text payload (post-escape and post-pre-encode truncation if applicable).
    /// - `val`: Original infoset value, used to select pad character, justification, and
    ///   `xs:string` truncation / `xs:minLength` vs `textOutputMinLength` rules.
    /// - `term`: Semantic schema term supplying framing, encoding, and facet properties.
    /// - `cb`: Character width in bits (typically `1..=7` from `eff_encoding_char_bits`).
    /// - `allow_truncate`: Whether `truncateSpecifiedLengthString="yes"` is permitted; `false`
    ///   when unparsing nil representations.
    ///
    /// # Returns
    ///
    /// `Ok(())` once all `cb`-bit character codes and trailing `fillByte` bits are written.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `lengthKind="implicit"` on `xs:string` lacks
    /// `xs:length` or `xs:maxLength`.
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - A character in `s` or the pad character has no code in `eff_encoding` while
    ///   `encodingErrorPolicy="error"` (`UnmappableCharacterException`).
    /// - Code count exceeds explicit/implicit target capacity and truncation is disallowed or
    ///   `Center` justification is active.
    /// - Bit-writer or bit-order alignment fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit order and `fillByte`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthUnits`)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text padding, justification, and truncation)
    pub(crate) fn unparse_sub_byte_text(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        cb: usize,
        allow_truncate: bool,
    ) -> DFDLResult<()> {
        // Resolve bit/character/byte framing properties for this sub-byte element.
        let eff_encoding = self.eff_encoding(term);
        let eff_len_kind = self.eff_length_kind(term);
        let eff_pad_kind = self.eff_text_pad_kind(term);
        let tf_opt = term.text_format(self.schema);
        let cal_opt = term.calendar_plan(self.schema);
        let enc_err_policy = term.framing.encoding_error_policy_error;
        // Transcode every character in `s` to its `cb`-bit code word, enforcing `encodingErrorPolicy`.
        let mut codes: Vec<u64> = Vec::new();
        for ch in s.chars() {
            // `strict_sub_byte_code` returns `None` if `ch` has no entry in the sub-byte codepage.
            let code = match crate::encoding::strict_sub_byte_code(ch, eff_encoding) {
                Some(c) => c,
                // Under `encodingErrorPolicy="error"`, fail immediately with the offending Unicode scalar.
                None if enc_err_policy => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                            ch,
                            ch as u32,
                            eff_encoding
                        ),
                    ));
                }
                // Under `encodingErrorPolicy="replace"`, substitute the encoding's replacement code word.
                None => crate::encoding::sub_byte_replacement_code(eff_encoding),
            };
            codes.push(code);
        }
        // Track leftover sub-character bits (`length % cb`) or unpadded fill slots to emit at the end.
        let mut sub_byte_trailing_unused_bits = 0usize;
        if eff_len_kind == LengthKind::Explicit
            || (eff_len_kind == LengthKind::Implicit && matches!(val, DfdlValue::String(_)))
        {
            // Resolve target length in schema-declared units (`characters`, `bits`, or `bytes`).
            let resolved_len = if eff_len_kind == LengthKind::Explicit {
                // Explicit sub-byte length may be static or expression-driven.
                self.resolve_explicit_length(term)?
            } else {
                // Implicit `xs:string` length requires `xs:length` or `xs:maxLength`.
                Some(term.implicit_string_length().ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
                    )
                })?)
            };
            // `Characters` specifies `cb`-bit character slots directly, so no sub-character remainder
            // bits exist unless `textPadKind="none"` fills missing slots differently below.
            if let Some(len) = resolved_len {
                // Convert target length into `cb`-bit character slots; any remainder bits become unused fill.
                let target = match term.framing.length_units {
                    // `Characters` directly specifies the count of `cb`-bit slots; no remainder bits.
                    LengthUnits::Characters => len,
                    // `Bits` floor-divides `len` by `cb` and queues `len % cb` trailing `fillByte` bits.
                    LengthUnits::Bits => {
                        sub_byte_trailing_unused_bits = len.checked_rem(cb).unwrap_or(0);
                        len.checked_div(cb).unwrap_or(0)
                    }
                    // `Bytes` scales `len * 8` bits first, then divides by `cb` and queues remainder bits.
                    LengthUnits::Bytes => {
                        let total_bits = len.saturating_mul(8);
                        sub_byte_trailing_unused_bits = total_bits.checked_rem(cb).unwrap_or(0);
                        total_bits.checked_div(cb).unwrap_or(0)
                    }
                };
                let justification =
                    TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                if codes.len() > target {
                    // Truncate excess `cb`-bit codes only for non-nil `xs:string` when permitted.
                    let can_truncate = allow_truncate
                        && matches!(val, DfdlValue::String(_))
                        && term.framing.truncate_specified_length_string;
                    if !can_truncate {
                        // Overflow cannot be truncated when nil, non-string, or truncation is disabled.
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    // Center justification cannot unambiguously choose which side to discard.
                    if justification == TextJustification::Center {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                                codes.len(),
                                target
                            ),
                        ));
                    }
                    // Right-justified strings keep the trailing `target` characters (`drain(..skip)`);
                    // left/none-justified strings keep the leading `target` characters (`truncate(target)`).
                    if justification == TextJustification::Right {
                        let skip = codes.len().saturating_sub(target);
                        codes.drain(..skip);
                    } else {
                        codes.truncate(target);
                    }
                } else if codes.len() < target {
                    // Under-length sub-byte path: fill with `fillByte` slots/bits or pad with `pad_code`.
                    let pad_count = target.saturating_sub(codes.len());
                    if eff_pad_kind == TextPadKind::None {
                        if term.framing.length_units == LengthUnits::Characters {
                            // Sub-byte `lengthUnits="characters"` with `textPadKind="none"` fills unused
                            // character slots with the low `cb` bits of `fillByte` (DFDL §12.1).
                            let fill = self.eff_fill_byte_value(term)?;
                            let mask = (1u64 << cb).saturating_sub(1);
                            codes.extend(core::iter::repeat_n(fill & mask, pad_count));
                        } else {
                            // Under `bits`/`bytes` with `textPadKind="none"`, defer unused slots to trailing `fillByte` bits.
                            sub_byte_trailing_unused_bits = sub_byte_trailing_unused_bits
                                .saturating_add(pad_count.saturating_mul(cb));
                        }
                    } else {
                        // Pad with `pad_code` according to `justification` and `textTrimKind`.
                        let pad_str = pad_char_for_value(self.schema, term, val);
                        let pad_code = sub_byte_pad_code(
                            pad_str,
                            &eff_encoding,
                            cb,
                            enc_err_policy,
                        )?;
                        match justification {
                            // Right justification prepends all pad codes before the content.
                            TextJustification::Right => {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            }
                            // Center justification splits pad codes with any odd extra pad on the left.
                            TextJustification::Center => {
                                let pad_left = pad_count.div_ceil(2);
                                let pad_right = pad_count.checked_div(2).unwrap_or(0);
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                                codes.extend(core::iter::repeat_n(pad_code, pad_right));
                            }
                            // Left/None justification pads at the head only when `textTrimKind="head"`.
                            _ => {
                                if term.framing.text_trim_kind == TextTrimKind::Head {
                                    codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                                } else {
                                    codes.extend(core::iter::repeat_n(pad_code, pad_count));
                                }
                            }
                        }
                    }
                }
            }
        } else if matches!(
            eff_len_kind,
            LengthKind::Delimited
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
        ) && eff_pad_kind == TextPadKind::PadChar
        {
            // Variable-length sub-byte elements still honor `textOutputMinLength` / `xs:minLength` when `padChar` is active.
            let min_unparse_len = match val {
                DfdlValue::String(_) | DfdlValue::HexBinary(_) => self
                    .eff_facets_min_length(term)
                    .or_else(|| self.eff_facets_length(term))
                    .unwrap_or(0),
                _ => term.framing.text_output_min_length,
            };
            if min_unparse_len > 0 {
                // DFDL §13.2.1: `textOutputMinLength` is in characters for Delimited/Pattern/EndOfParent
                // (except `hexBinary`); `Prefixed` honors `lengthUnits`.
                let text_output_min_len_in_chars = !matches!(val, DfdlValue::HexBinary(_))
                    && matches!(
                        eff_len_kind,
                        LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
                    );
                // Convert `min_unparse_len` into `cb`-bit character slots.
                let target = if text_output_min_len_in_chars {
                    min_unparse_len
                } else {
                    match term.framing.length_units {
                        // `Characters` specifies `cb`-bit slots directly.
                        LengthUnits::Characters => min_unparse_len,
                        // `Bits` floor-divides the bit minimum by `cb`.
                        LengthUnits::Bits => {
                            min_unparse_len.checked_div(cb).unwrap_or(0)
                        }
                        // `Bytes` converts byte minimum to bits (`* 8`) and floor-divides by `cb`.
                        LengthUnits::Bytes => {
                            (min_unparse_len.saturating_mul(8)).checked_div(cb).unwrap_or(0)
                        }
                    }
                };
                if codes.len() < target {
                    // Pad short variable-length sub-byte output up to `target` `cb`-bit slots.
                    let pad_count = target.saturating_sub(codes.len());
                    let pad_str = pad_char_for_value(self.schema, term, val);
                    let pad_code = sub_byte_pad_code(
                        pad_str,
                        &eff_encoding,
                        cb,
                        enc_err_policy,
                    )?;
                    let justification =
                        TextFormatPlan::text_justification_for_value(tf_opt, cal_opt, val);
                    match justification {
                        // Right justification prepends pad codes to the start of `codes`.
                        TextJustification::Right => {
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                        }
                        // Center justification splits pad codes around `codes` (`ceil` left, `floor` right).
                        TextJustification::Center => {
                            let pad_left = pad_count.div_ceil(2);
                            let pad_right = pad_count.checked_div(2).unwrap_or(0);
                            codes.splice(0..0, core::iter::repeat_n(pad_code, pad_left));
                            codes.extend(core::iter::repeat_n(pad_code, pad_right));
                        }
                        // Left/None justification pads at the head if `textTrimKind="head"`, else at the tail.
                        _ => {
                            if term.framing.text_trim_kind == TextTrimKind::Head {
                                codes.splice(0..0, core::iter::repeat_n(pad_code, pad_count));
                            } else {
                                codes.extend(core::iter::repeat_n(pad_code, pad_count));
                            }
                        }
                    }
                }
            }
        }
        // Switch writer bit order if the sub-byte encoding mandates a specific bit order (e.g. LSB-first),
        // saving `prev_bit_order` so it can be restored if writing finishes on a byte boundary.
        let req_bo = crate::encoding::encoding_required_bit_order(eff_encoding);
        let prev_bit_order = self.writer.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bit_order);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bit_order) {
            self.ensure_bit_order(bo)?;
        }
        // Emit character code words and any trailing unused fill bits inside a closure so bit-order
        // restoration runs even if writing returns an error.
        let write_res = (|| -> DFDLResult<()> {
            // Write each `cb`-bit character group sequentially.
            for code in codes {
                self.writer.write_bits(code, cb)?;
            }
            // Write any sub-character or unpadded remainder bits as `fillByte`.
            if sub_byte_trailing_unused_bits > 0 {
                let fill = self.eff_fill_byte_value(term)?;
                super::super::framing::write_fill_padding(
                    self.writer,
                    fill,
                    sub_byte_trailing_unused_bits,
                )?;
            }
            Ok(())
        })();
        // Restore prior bit order only when aligned to an 8-bit byte boundary (`position().0 % 8 == 0`);
        // unaligned writes stay in the sub-byte encoding's bit order so subsequent sub-byte siblings
        // within the same byte continue packing without mid-byte bit-order reversals.
        if switched_bo && self.writer.position().0.is_multiple_of(8) {
            self.writer.set_bit_order(prev_bit_order);
        }
        write_res
    }

    /// Performs pre-encode and pre-escape truncation for `xs:string` elements when
    /// `dfdl:truncateSpecifiedLengthString="yes"` (`DFDL 1.0 §13.2.1`).
    ///
    /// When an escape scheme is active, truncating *after* escaping could sever an escape
    /// character or block-end delimiter. Instead, this helper binary-searches the longest raw
    /// character prefix (or suffix for `Right` justification) whose *escaped* representation fits
    /// within the resolved length budget. Without an escape scheme, it truncates raw characters
    /// or whole-character byte prefixes/suffixes directly.
    ///
    /// # Binary Search Invariants
    ///
    /// - `boundaries` stores byte indices of every `char` boundary in `s` plus `s.len()`, so
    ///   `slice_k(k)` is always valid UTF-8 for `k in 0..=n_chars`.
    /// - An upper-biased midpoint (`lo + (hi - lo).div_ceil(2)`) prevents infinite loops when
    ///   `hi == lo + 1`.
    /// - When `from_right` is combined with `EscapeBlock` (`GenerateEscapeBlock::WhenNeeded`),
    ///   adding a character on the left can change whether block delimiters are emitted, making
    ///   escaped length slightly non-monotonic; a 4-character lookahead (`lo + 1..=lo + 4`)
    ///   recovers any longer valid suffix.
    ///
    /// # Edge Cases
    ///
    /// - **Unresolved explicit length**: If `resolve_explicit_length(term)` returns `Ok(None)`,
    ///   truncation is skipped (`Ok(None)`) so downstream framing can proceed.
    /// - **Empty escaped string over budget**: Even `""` can expand to non-empty block
    ///   delimiters under `EscapeBlock`; if `measure(esc0) > budget`, truncation is impossible and
    ///   an `Unparse` error is returned.
    /// - **Non-string or truncation-disabled values**: Returns `Ok(None)` immediately without
    ///   modifying `s`.
    ///
    /// # Arguments
    ///
    /// - `s`: Unescaped raw string value.
    /// - `val`: Original infoset value (must be `DfdlValue::String` for truncation to apply).
    /// - `term`: Semantic schema term providing length kind, length units, justification, and
    ///   optional escape scheme.
    /// - `eff_encoding`: Resolved effective character encoding.
    /// - `sub_byte_cb`: `Some(cb)` for sub-byte encodings of `cb` bits/char, or `None` for
    ///   byte-oriented / multi-byte encodings.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(text))` if truncation (or escaped-full-string resolution when an escape scheme
    ///   is present and fits within budget) produced the final pre-encode string to emit.
    /// - `Ok(None)` if pre-encode truncation does not apply (non-string value, truncation
    ///   disabled, non-specified length kind, unresolved explicit length, or unescaped string
    ///   already within budget).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `lengthKind="implicit"` lacks `xs:length` or
    /// `xs:maxLength`.
    ///
    /// Returns `DFDLErrorKind::Unparse` when:
    /// - `textStringJustification="center"` is combined with truncation on an over-long string.
    /// - Even the escaped empty string exceeds the resolved length budget.
    /// - Escape-scheme expansion fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (`escapeScheme`)
    fn truncate_specified_string_before_encode(
        &mut self,
        s: &str,
        val: &DfdlValue,
        term: &SemanticTerm,
        eff_encoding: &crate::encoding::EncodingKind,
        sub_byte_cb: Option<usize>,
    ) -> DFDLResult<Option<String>> {
        let eff_len_kind = self.eff_length_kind(term);
        // Only non-escaped/escaped `xs:string` with specified length and truncation enabled qualify.
        if !matches!(val, DfdlValue::String(_))
            || !term.framing.truncate_specified_length_string
            || !matches!(eff_len_kind, LengthKind::Explicit | LengthKind::Implicit)
        {
            return Ok(None);
        }
        // Resolve the raw length value from explicit length expression/literal or XSD string facet.
        let target_len = if eff_len_kind == LengthKind::Explicit {
            match self.resolve_explicit_length(term)? {
                Some(l) => l,
                None => return Ok(None),
            }
        } else {
            term.implicit_string_length().ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Implicit length not defined for unparse string",
                )
            })?
        };
        let justification = TextFormatPlan::text_justification_for_value(
            term.text_format(self.schema),
            term.calendar_plan(self.schema),
            val,
        );
        let is_center = justification == TextJustification::Center;
        let from_right = justification == TextJustification::Right;
        let utf16_width = term.framing.utf16_width;
        // Convert `target_len` into a scalar/character/byte budget matching `measure`:
        // - sub-byte encodings: whole `cb`-bit character slots (`floor(bits / cb)`)
        // - byte/multi-byte `Characters`: DFDL characters (`utf16Width`-aware)
        // - byte/multi-byte `Bits`/`Bytes`: whole payload bytes (`floor(bits / 8)`)
        let budget = if let Some(cb) = sub_byte_cb {
            match term.framing.length_units {
                // Character-denominated sub-byte lengths already count character slots.
                LengthUnits::Characters => target_len,
                // Bit-denominated lengths floor-divide by `cb`; partial trailing bits cannot hold a char.
                LengthUnits::Bits => target_len.checked_div(cb).unwrap_or(0),
                // Byte-denominated lengths convert to total bits first (`target_len * 8 / cb`).
                LengthUnits::Bytes => {
                    target_len.saturating_mul(8).checked_div(cb).unwrap_or(0)
                }
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            target_len
        } else {
            // Byte/bit byte-oriented lengths floor-divide `Bits` by 8 to get whole payload bytes.
            match term.framing.length_units {
                LengthUnits::Bits => target_len / 8,
                _ => target_len,
            }
        };
        // Measurement closure in the same units as `budget`.
        let measure = |text: &str| -> usize {
            if sub_byte_cb.is_some() {
                // Each Unicode scalar maps to one `cb`-bit slot in sub-byte encodings.
                text.chars().count()
            } else if term.framing.length_units == LengthUnits::Characters {
                // Count UTF-16 code units under `utf16Width="fixed"`, else Unicode scalar values.
                dfdl_char_count(text, eff_encoding, utf16_width)
            } else {
                // Measure exact encoded byte length in `eff_encoding`.
                crate::encoding::encode_text_string(text, eff_encoding).len()
            }
        };

        // Escape-scheme truncation branch: search raw character boundaries while measuring
        // the escaped byte/character width so escape sequences are never split.
        if let Some(scheme) = term.escape_scheme(self.schema) {
            // Escape the full string first; if it fits, return it directly to avoid re-escaping.
            // Pass `use_active_delims = false` because specified-length elements have no active delimiters.
            let escaped_full =
                self.apply_escape_scheme_with_delims(s, scheme, false, Some(eff_encoding))?;
            let cur = measure(&escaped_full);
            if cur <= budget {
                // Fast exit when the complete escaped string already fits within `budget`.
                return Ok(Some(escaped_full));
            }
            if is_center {
                // Center justification forbids truncation of over-long strings.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                        cur,
                        budget
                    ),
                ));
            }
            // Verify even an empty string (which may still emit mandatory escape-block delimiters)
            // fits within `budget` before binary searching raw character counts.
            let esc0 =
                self.apply_escape_scheme_with_delims("", scheme, false, Some(eff_encoding))?;
            if measure(&esc0) > budget {
                // Even 0 payload characters overflow `budget` once delimiters/escapes are added.
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Data length ({}) exceeds explicit length ({}) and cannot truncate (data too long, unable to truncate)",
                        cur,
                        budget
                    ),
                ));
            }
            // Collect UTF-8 byte offsets of each Unicode scalar boundary (`boundaries.len() == n_chars + 1`),
            // guaranteeing `slice_k(k)` always slices cleanly on UTF-8 character boundaries.
            let mut boundaries: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
            boundaries.push(s.len());
            let n_chars = boundaries.len().saturating_sub(1);
            // Slice `k` raw characters from the left (prefix) or right (suffix for `Right` justification).
            let slice_k = |k: usize| -> &str {
                if !from_right {
                    // Prefix of `k` Unicode scalars: bytes `[0 .. boundaries[k]]`.
                    s.get(..boundaries.get(k).copied().unwrap_or(0)).unwrap_or("")
                } else {
                    // Suffix of `k` Unicode scalars: bytes `[boundaries[n_chars - k] ..]`.
                    s.get(boundaries.get(n_chars.saturating_sub(k)).copied().unwrap_or(s.len())..)
                        .unwrap_or("")
                }
            };
            // Binary search the maximum raw character count `k` in `[0..=min(n_chars, budget)]`
            // whose escaped form measures `<= budget`. Upper bound is `min(n_chars, budget)` because
            // escaping never shrinks output below `k` units/bytes for >=1-unit chars, and `lo = 0`
            // is already known valid via `esc0`.
            let mut lo = 0usize;
            let mut hi = n_chars.min(budget);
            let mut best_escaped = esc0;
            while lo < hi {
                // Upper-biased midpoint ensures convergence when `hi == lo + 1`.
                let mid = lo.saturating_add(hi.saturating_sub(lo).div_ceil(2));
                let esc_mid = self.apply_escape_scheme_with_delims(
                    slice_k(mid),
                    scheme,
                    false,
                    Some(eff_encoding),
                )?;
                if measure(&esc_mid) <= budget {
                    // `mid` fits within `budget`: record `esc_mid` and search `[mid ..= hi]`.
                    lo = mid;
                    best_escaped = esc_mid;
                } else {
                    // `mid` overflows `budget`: discard `[mid ..= hi]`.
                    hi = mid.saturating_sub(1);
                }
            }
            // Under `from_right` + `EscapeBlock` + `WhenNeeded`, adding characters to the left of
            // the suffix can cross a whitespace/escape-trigger threshold or drop block delimiters
            // non-monotonically; probe a small lookahead window `[lo + 1..=lo + 4]` to recover any valid longer fit.
            if from_right
                && scheme.escape_kind == crate::schema::types::EscapeKind::EscapeBlock
                && scheme.generate_escape_block == crate::schema::types::GenerateEscapeBlock::WhenNeeded
            {
                let cap = n_chars.min(budget);
                // Probe up to 4 additional raw characters beyond `lo`, keeping the longest that fits.
                for extra in 1..=4 {
                    let k = lo.saturating_add(extra);
                    if k > cap {
                        break;
                    }
                    let esc_k = self.apply_escape_scheme_with_delims(
                        slice_k(k),
                        scheme,
                        false,
                        Some(eff_encoding),
                    )?;
                    if measure(&esc_k) <= budget {
                        best_escaped = esc_k;
                    }
                }
            }
            return Ok(Some(best_escaped));
        }

        // Unescaped path: return `None` when `s` already fits within `budget`.
        let cur = measure(s);
        if cur <= budget {
            return Ok(None);
        }
        // Center-justified strings cannot be truncated even without an escape scheme.
        if is_center {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: textStringJustification is 'center' but truncateSpecifiedLengthString is 'yes', cannot truncate data length ({}) to explicit length ({})",
                    cur,
                    budget
                ),
            ));
        }
        // Truncate in the unit matching `measure`: scalar chars (sub-byte), DFDL chars, or encoded bytes.
        let truncated = if sub_byte_cb.is_some() {
            if !from_right {
                // Keep leading `budget` scalar characters for left/none-justified sub-byte text.
                s.chars().take(budget).collect()
            } else {
                // Skip leading excess characters to retain the trailing `budget` characters.
                let skip = cur.saturating_sub(budget);
                s.chars().skip(skip).collect()
            }
        } else if term.framing.length_units == LengthUnits::Characters {
            // Character-unit truncation respects `utf16Width="fixed"` surrogate-pair boundaries.
            truncate_dfdl_chars(s, budget, from_right, eff_encoding, utf16_width)
        } else {
            // Byte/bit-unit truncation trims whole characters so encoded byte length stays `<= budget`.
            truncate_str_to_encoded_bytes(s, eff_encoding, budget, from_right)
        };
        Ok(Some(truncated))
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
fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    let s_val = s_val.trim();
    // Validate the schema's configured `calendarTimeZone` even if `s_val` carries no suffix.
    let tz_str = cal_opt.and_then(|c| c.time_zone.as_deref());
    if let Some(tz) = tz_str {
        crate::kernel::shared::calendar::validate_calendar_time_zone(tz)?;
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
    if let Some(schema_tz_off) = tz_str
        .filter(|tz| !tz.is_empty())
        .and_then(|tz| {
            crate::kernel::shared::calendar::effective_tz_offset_minutes_at_hms(
                tz,
                y_dst,
                m_dst,
                d_dst,
                h_dst,
                min_dst,
                sec_dst,
                eff_observe_dst,
                false,
            )
        })
    {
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
            if crate::kernel::shared::calendar::parse_tz_offset_minutes(tz_suffix)
                == Some(schema_tz_off)
            {
                return Ok(String::from(prefix));
            }
        }
    }
    // Retain the full canonical stringification when no redundant timezone suffix was stripped.
    Ok(alloc::string::ToString::to_string(val))
}

/// Checks `text` for characters that cannot be represented in `eff_encoding` when
/// `dfdl:encodingErrorPolicy="error"`.
///
/// # Arguments
///
/// - `text`: UTF-8 string to validate before encoding.
/// - `eff_encoding`: Target character encoding (`EncodingKind`).
/// - `policy_error`: `true` when `encodingErrorPolicy="error"`, `false` when `"replace"`.
///
/// # Returns
///
/// `Ok(())` if `policy_error` is `false` or all characters in `text` are representable.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) naming the first
/// unmappable Unicode scalar value and codepoint when `policy_error` is `true`.
///
/// # Edge Cases
///
/// - **`policy_error == false` (`"replace"`)**: Returns `Ok(())` without scanning `text`,
///   allowing downstream `encode_text_string` to emit the encoding's replacement character.
/// - **Empty `text`**: Always succeeds in `O(1)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
pub(crate) fn check_unmappable_text(
    text: &str,
    eff_encoding: &crate::encoding::EncodingKind,
    policy_error: bool,
) -> DFDLResult<()> {
    // Only scan when `encodingErrorPolicy="error"`; under `"replace"`, `encode_text_string`
    // substitutes the encoding's replacement character automatically.
    if policy_error {
        if let Some(ch) = crate::encoding::find_unmappable_char(text, eff_encoding) {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                    ch,
                    ch as u32,
                    eff_encoding
                ),
            ));
        }
    }
    Ok(())
}

/// Resolves the effective DFDL pad character (or `%#rXX;` raw byte entity string) for a given
/// infoset value type.
///
/// Uses type-specific pad properties (`textNumberPadCharacter`, `textBooleanPadCharacter`,
/// `textCalendarPadCharacter`) when defined, falling back to `textStringPadCharacter`
/// (`text_pad_char`, default `" "`).
///
/// # Arguments
///
/// - `schema`: Owning `SemanticSchema` used to retrieve `TextFormatPlan` and `CalendarPlan`.
/// - `term`: Schema term whose pad properties are queried.
/// - `val`: Infoset value determining which DFDL type-family pad property applies.
///
/// # Returns
///
/// Borrowed string slice containing either a single pad character or a raw byte entity.
///
/// # Edge Cases
///
/// - **Unset `TextFormatPlan` or unset type-specific pad**: Falls back to `textStringPadCharacter`
///   (`text_pad_char`) and finally `" "` when no `TextFormatPlan` is attached.
/// - **Raw byte pad entities (`%#rXX;`)**: Returned verbatim as borrowed slices so callers can
///   detect them via `parse_raw_byte_entity` before attempting UTF-8 char extraction.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`textPadKind` and pad character properties)
pub(crate) fn pad_char_for_value<'a>(
    schema: &'a SemanticSchema,
    term: &'a SemanticTerm,
    val: &DfdlValue,
) -> &'a str {
    let tf = term.text_format(schema);
    // `text_pad_char` holds `dfdl:textStringPadCharacter` (or the default single ASCII space `" "`).
    let default_pad = tf.map_or(" ", |t| t.text_pad_char.as_str());
    match val {
        // Numeric types consult `textNumberPadCharacter` first.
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
            .and_then(|t| t.text_number_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Boolean types consult `textBooleanPadCharacter` first.
        DfdlValue::Boolean(_) => tf
            .and_then(|t| t.text_boolean_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Calendar types consult `textCalendarPadCharacter` on `CalendarPlan` first.
        DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => term
            .calendar_plan(schema)
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .unwrap_or(default_pad),
        // Strings, hexBinary, and remaining types use `default_pad` directly.
        _ => default_pad,
    }
}

/// Computes the DFDL character count of `s` under `enc` and `utf16_width`.
///
/// For `UTF-16BE` / `UTF-16LE` with `dfdl:utf16Width="fixed"`, each 16-bit code unit (including
/// each half of a surrogate pair) counts as one DFDL character. Otherwise counts Unicode scalar
/// values (`s.chars().count()`).
///
/// # Arguments
///
/// - `s`: Input UTF-8 string slice.
/// - `enc`: Effective encoding kind.
/// - `utf16_width`: Schema `dfdl:utf16Width` setting (`Fixed` vs `Variable`).
///
/// # Returns
///
/// Character length of `s` in DFDL `lengthUnits="characters"` units.
///
/// # Edge Cases
///
/// - **UTF-16 surrogate pairs**: Under `utf16Width="fixed"`, supplementary-plane characters
///   (`U+10000..=U+10FFFF`) count as `2` UTF-16 code units; under `utf16Width="variable"` or
///   other encodings, they count as `1` Unicode scalar value.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`utf16Width`)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthUnits="characters"`)
fn dfdl_char_count(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> usize {
    // Only UTF-16 under `utf16Width="fixed"` counts 16-bit code units (surrogate pairs = 2).
    if matches!(
        enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == Utf16Width::Fixed
    {
        s.encode_utf16().count()
    } else {
        // All other encodings (including UTF-16 with `utf16Width="variable"`) count Unicode scalars.
        s.chars().count()
    }
}

/// Returns the fixed byte width per character unit used when emitting `ElementUnused`
/// `fillByte` padding under `lengthUnits="characters"` and `textPadKind="none"`.
///
/// # Arguments
///
/// - `enc`: Effective fixed-width character encoding (`UTF-16` -> `2`, `UTF-32` -> `4`, else `1`).
///
/// # Returns
///
/// Number of bytes per character code unit (`1`, `2`, or `4`).
///
/// # Edge Cases
///
/// - Assumes caller already rejected variable-width encodings (UTF-8, `utf16Width="variable"`)
///   when `textPadKind="none"` and `lengthUnits="characters"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`ElementUnused` region)
const fn fill_unit_bytes(enc: &crate::encoding::EncodingKind) -> usize {
    match enc {
        // UTF-16 fixed code unit is 2 bytes wide.
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => 2,
        // UTF-32 fixed code unit is 4 bytes wide.
        crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => 4,
        // Single-byte encodings (ASCII, ISO-8859-1, EBCDIC, etc.) occupy 1 byte per char.
        _ => 1,
    }
}

/// Appends `s` and `pad_count` copies of `pad_ch` into `out` according to DFDL text
/// justification (`Right`, `Center`, or `Left`/`None` governed by `pad_head`).
///
/// For `Center` justification with an odd `pad_count`, the extra pad character is placed on
/// the left (`pad_left = ceil(pad_count / 2)`, `pad_right = floor(pad_count / 2)`).
///
/// # Arguments
///
/// - `out`: Destination string buffer appended to in place.
/// - `s`: Content string to pad.
/// - `pad_ch`: Pad character to repeat.
/// - `pad_count`: Total number of pad characters to insert.
/// - `justification`: Effective `TextJustification` for the element's simple type.
/// - `pad_head`: When `true` and `justification` is neither `Right` nor `Center`, inserts
///   padding at the head (`textTrimKind="head"`) instead of the tail.
///
/// # Edge Cases
///
/// - **Zero `pad_count`**: Emits `s` into `out` unmodified without inserting pad characters.
/// - **Head trimming (`textTrimKind="head"`)**: When `justification` is `Left` or `None` and
///   `pad_head` is `true`, padding is placed before `s` (matching head-trimming parsers).
/// - **Odd `Center` padding**: Places the extra pad character on the left (`ceil(pad_count / 2)`
///   left, `floor(pad_count / 2)` right).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text justification and padding)
fn append_justified_chars(
    out: &mut String,
    s: &str,
    pad_ch: char,
    pad_count: usize,
    justification: crate::schema::types::TextJustification,
    pad_head: bool,
) {
    match justification {
        // Right-justified: prepend `pad_count` pad chars, then content.
        crate::schema::types::TextJustification::Right => {
            out.extend(core::iter::repeat_n(pad_ch, pad_count));
            out.push_str(s);
        }
        // Center-justified: split pad chars with odd extra pad placed on the left.
        crate::schema::types::TextJustification::Center => {
            let pad_left = pad_count.div_ceil(2);
            let pad_right = pad_count.checked_div(2).unwrap_or(0);
            out.extend(core::iter::repeat_n(pad_ch, pad_left));
            out.push_str(s);
            out.extend(core::iter::repeat_n(pad_ch, pad_right));
        }
        // Left/None-justified: prepend when `textTrimKind="head"`, otherwise append.
        _ => {
            if pad_head {
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
                out.push_str(s);
            } else {
                out.push_str(s);
                out.extend(core::iter::repeat_n(pad_ch, pad_count));
            }
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Builds a byte buffer containing `encoded` padded by whole `pad_bytes` characters up to
    /// `pad_len` bytes, placing any sub-character remainder in `ElementUnusedRegion` at the end.
    ///
    /// When `pad_bytes` is multi-byte (e.g. UTF-16 or UTF-8 multi-byte pad character) and
    /// `pad_len` is not an exact multiple of `pad_bytes.len()`, `pad_len / unit` whole pad
    /// characters are justified around `encoded`, and the remaining `pad_len % unit` bytes are
    /// appended as `fillByte` at the trailing end of the element.
    ///
    /// # Byte Layout
    ///
    /// - `Right`: `[pad_bytes * total_pad_chars] [encoded] [fillByte * unused_rem]`
    /// - `Center`: `[pad_bytes * ceil(N/2)] [encoded] [pad_bytes * floor(N/2)] [fillByte * unused_rem]`
    /// - `Left`/`None` (`pad_head = false`): `[encoded] [pad_bytes * total_pad_chars] [fillByte * unused_rem]`
    /// - `Left`/`None` (`pad_head = true`): `[pad_bytes * total_pad_chars] [encoded] [fillByte * unused_rem]`
    ///
    /// # Arguments
    ///
    /// - `encoded`: Already-encoded payload bytes.
    /// - `pad_bytes`: Encoded byte sequence of a single pad character (or 1-byte raw entity).
    /// - `pad_len`: Total padding byte budget (`target_bytes - encoded.len()`).
    /// - `justification`: Effective `TextJustification` controlling pad placement.
    /// - `pad_head`: When `true` and `justification` is not `Right`/`Center`, places pad
    ///   characters before `encoded`.
    /// - `term`: Semantic schema term used to resolve `eff_fill_byte_value` for `unused_rem`.
    ///
    /// # Returns
    ///
    /// Newly allocated `Vec<u8>` of exact length `encoded.len() + pad_len`.
    ///
    /// # Errors
    ///
    /// Propagates errors from `self.eff_fill_byte_value(term)` when `unused_rem > 0`.
    ///
    /// # Edge Cases
    ///
    /// - **Empty `pad_bytes` (`unit == 0`)**: Degenerates safely to emitting `encoded` followed by
    ///   `pad_len` copies of `fillByte`.
    /// - **Zero `pad_len`**: Returns an exact copy of `encoded` without invoking `eff_fill_byte_value`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Justified padding and `ElementUnused` region)
    pub(crate) fn build_justified_bytes(
        &self,
        encoded: &[u8],
        pad_bytes: &[u8],
        pad_len: usize,
        justification: TextJustification,
        pad_head: bool,
        term: &SemanticTerm,
    ) -> DFDLResult<Vec<u8>> {
        let mut out = Vec::with_capacity(encoded.len().saturating_add(pad_len));
        let unit = pad_bytes.len();
        // Split `pad_len` into whole pad-character multiples plus trailing sub-character `fillByte`s.
        // Guard against `unit == 0` so empty `pad_bytes` degenerates safely to pure `fillByte` output.
        let total_pad_chars = if unit > 0 {
            pad_len.checked_div(unit).unwrap_or(0)
        } else {
            0
        };
        let unused_rem = if unit > 0 {
            pad_len.checked_rem(unit).unwrap_or(pad_len)
        } else {
            pad_len
        };
        // Helper closure to repeat `pad_bytes` `char_count` times with a single-byte fast path.
        let push_pad_chars = |buf: &mut Vec<u8>, char_count: usize| {
            // Skip work when zero pad chars are needed or `pad_bytes` is empty.
            if char_count == 0 || unit == 0 {
                return;
            }
            if unit == 1 {
                // Single-byte pad fast path avoids slice copying overhead in a loop.
                if let Some(&b) = pad_bytes.first() {
                    buf.extend(core::iter::repeat_n(b, char_count));
                }
            } else {
                // Multi-byte pad characters repeat the entire encoded unit slice `char_count` times.
                for _ in 0..char_count {
                    buf.extend_from_slice(pad_bytes);
                }
            }
        };
        match justification {
            // Right justification places all whole pad characters before `encoded`.
            TextJustification::Right => {
                push_pad_chars(&mut out, total_pad_chars);
                out.extend_from_slice(encoded);
            }
            // Center justification places `ceil(N / 2)` pad chars on the left and `floor(N / 2)` on the right.
            TextJustification::Center => {
                let left_chars = total_pad_chars.div_ceil(2);
                let right_chars = total_pad_chars.checked_div(2).unwrap_or(0);
                push_pad_chars(&mut out, left_chars);
                out.extend_from_slice(encoded);
                push_pad_chars(&mut out, right_chars);
            }
            // Left/None justification prepends pad chars when `textTrimKind="head"`, else appends them.
            _ => {
                if pad_head {
                    push_pad_chars(&mut out, total_pad_chars);
                    out.extend_from_slice(encoded);
                } else {
                    out.extend_from_slice(encoded);
                    push_pad_chars(&mut out, total_pad_chars);
                }
            }
        }
        // Emit any sub-character byte remainder at the end as `ElementUnused` `fillByte`.
        if unused_rem > 0 {
            let fill = self.eff_fill_byte_value(term)? as u8;
            out.extend(core::iter::repeat_n(fill, unused_rem));
        }
        Ok(out)
    }
}

/// Truncates `s` to at most `target_len` DFDL character units without splitting UTF-16 surrogate pairs.
///
/// When `from_right` is `false` (left/none justification), keeps the longest prefix fitting
/// within `target_len`; when `from_right` is `true` (`Right` justification), keeps the longest
/// suffix fitting within `target_len`. Under `utf16Width="fixed"` on `UTF-16`, supplementary-plane
/// characters (`len_utf16() == 2`) count as 2 units and are never half-emitted.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `target_len`: Maximum allowed DFDL character units.
/// - `from_right`: `true` to keep trailing characters, `false` to keep leading characters.
/// - `enc`: Effective encoding kind.
/// - `utf16_width`: `Utf16Width::Fixed` vs `Utf16Width::Variable`.
///
/// # Returns
///
/// Truncated `String` whose `dfdl_char_count` is `<= target_len`.
///
/// # Edge Cases
///
/// - **Zero `target_len`**: Returns an empty `String`.
/// - **Boundary surrogate pair under `utf16Width="fixed"`**: If 1 unit remains and the next
///   character requires 2 UTF-16 code units (`len_utf16() == 2`), stops cleanly before that
///   character so no lone surrogate half is ever emitted; caller re-pads the 1-unit deficit.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
fn truncate_dfdl_chars(
    s: &str,
    target_len: usize,
    from_right: bool,
    enc: &crate::encoding::EncodingKind,
    utf16_width: Utf16Width,
) -> String {
    // Only `UTF-16BE` / `UTF-16LE` with `utf16Width="fixed"` weigh supplementary scalars as 2 units.
    let fixed_utf16 = matches!(
        enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == Utf16Width::Fixed;
    let unit_len = |ch: char| -> usize {
        if fixed_utf16 { ch.len_utf16() } else { 1 }
    };
    if !from_right {
        // Keep leading characters up to `target_len` units.
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            let w = unit_len(ch);
            // Stop before adding a character whose code-unit width would exceed `target_len`.
            if used.saturating_add(w) > target_len {
                break;
            }
            out.push(ch);
            used = used.saturating_add(w);
        }
        out
    } else {
        // Collect trailing characters in reverse up to `target_len` units, then reverse back into
        // original logical forward order.
        let mut rev: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let w = unit_len(ch);
            // Stop before adding a character from the right whose width would overflow `target_len`.
            if used.saturating_add(w) > target_len {
                break;
            }
            rev.push(ch);
            used = used.saturating_add(w);
        }
        rev.into_iter().rev().collect()
    }
}

/// Encodes and truncates `s` to at most `target_bytes` bytes without splitting multi-byte
/// characters in `enc`.
///
/// Each scalar character in `s` is encoded independently via a 4-byte stack buffer (`char_buf`)
/// and accumulated whole-character-at-a-time until the next character would exceed
/// `target_bytes`.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `enc`: Target character encoding (`EncodingKind`).
/// - `target_bytes`: Maximum byte budget.
/// - `from_right`: `true` to retain trailing whole characters (`Right` justification),
///   `false` to retain leading whole characters.
///
/// # Returns
///
/// Encoded `Vec<u8>` of length `<= target_bytes` ending (or starting) on a whole character
/// boundary.
///
/// # Edge Cases
///
/// - **Multi-byte characters at the boundary**: Never emits partial code units of a character;
///   any byte gap left below `target_bytes` is filled by the caller using `padChar` or `fillByte`.
/// - **Zero `target_bytes`**: Returns an empty `Vec<u8>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
fn truncate_encoded_whole_chars(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> Vec<u8> {
    // Reusable stack buffer for formatting each scalar `char` as UTF-8 prior to transcoding.
    // Avoids intermediate heap `String` allocations during per-character width measurement.
    let mut char_buf = [0u8; 4];
    if !from_right {
        // Encode and accumulate whole characters from the start until `target_bytes` would be exceeded.
        let mut out = Vec::with_capacity(target_bytes);
        for ch in s.chars() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            // Stop cleanly before adding a character that would overflow `target_bytes`.
            if out.len().saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            out.extend_from_slice(&enc_ch);
        }
        out
    } else {
        // Encode whole characters from the end, stopping before exceeding `target_bytes`, then restore order.
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            // Stop cleanly before adding a character from the right that would overflow `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            chunks.push(enc_ch);
        }
        // Pre-allocate exact `used` byte capacity and flatten chunks in forward character order.
        let mut out = Vec::with_capacity(used);
        for chunk in chunks.into_iter().rev() {
            out.extend_from_slice(&chunk);
        }
        out
    }
}

/// Converts an arbitrary-precision base-10 non-negative integer digit string into lowercase
/// base `radix` (e.g. `2`, `8`, or `16`).
///
/// Performs repeated base-10 long division by `radix.max(2)`, collecting remainders from
/// least-significant to most-significant digit and reversing at the end. Used for `xs:decimal`
/// or large numeric strings that exceed `i128` range under non-decimal `textStandardBase`.
///
/// # Arguments
///
/// - `digits`: String of base-10 ASCII digits (non-digit characters are ignored).
/// - `radix`: Target radix (`>= 2`, typically `2`, `8`, or `16`).
///
/// # Returns
///
/// Lowercase digit string in base `radix`, or `"0"` if `digits` is empty or all zeros.
///
/// # Edge Cases
///
/// - **Empty or all-zero `digits`**: Immediately returns `"0"` without entering the division loop.
/// - **Sub-2 `radix`**: Clamped via `radix.max(2)` to guarantee loop termination.
/// - **Non-digit bytes**: Filtered out upfront before base-10 long division.
///
/// # Complexity
///
/// Runs in `O(D^2 / log(radix))` time and `O(D)` space where `D` is `digits.len()`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
pub(crate) fn convert_big_dec_to_radix(digits: &str, radix: u32) -> String {
    // Parse decimal digit bytes into `0..=9` values, ignoring any non-digit separators.
    let mut cur: alloc::vec::Vec<u8> = digits
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b.saturating_sub(b'0'))
        .collect();
    // Short-circuit empty or all-zero digit sequences directly to `"0"`.
    if cur.is_empty() || cur.iter().all(|&d| d == 0) {
        return String::from("0");
    }
    // Clamp radix to at least 2 so division cannot divide by zero or 1.
    let r = radix.max(2);
    let mut out_digits: alloc::vec::Vec<char> = alloc::vec::Vec::new();
    // Repeatedly divide `cur` by `r` in base 10; each final remainder is the next radix digit.
    while !cur.is_empty() {
        let mut next: alloc::vec::Vec<u8> = alloc::vec::Vec::with_capacity(cur.len());
        let mut rem: u32 = 0;
        for &d in &cur {
            // Carry previous remainder (`rem * 10 + d`) and divide by `r`.
            let acc = rem.saturating_mul(10).saturating_add(u32::from(d));
            let q = acc.checked_div(r).unwrap_or(0);
            rem = acc.checked_rem(r).unwrap_or(0);
            // Suppress leading zero digits in the quotient `next`.
            if !next.is_empty() || q > 0 {
                next.push(q as u8);
            }
        }
        // `rem` is strictly `< r`, so `char::from_digit` succeeds for all radices up to 36.
        out_digits.push(char::from_digit(rem, r).unwrap_or('0'));
        cur = next;
    }
    // Reverse collected remainders from least-significant-first to most-significant-first.
    out_digits.into_iter().rev().collect()
}

/// Formats `Infinity` / `-Infinity` including prefix, suffix, and padding affixes resolved
/// from `textNumberPattern`.
///
/// Falls back to `"-{rep}"` or `"{rep}"` when no compiled or raw `textNumberPattern` is
/// available.
///
/// # Arguments
///
/// - `rep`: Base infinity token from `textStandardInfinityRep` (default `"Inf"`).
/// - `is_negative`: `true` for negative infinity (`-INF`), `false` for positive infinity.
/// - `pattern_opt`: Optional raw `dfdl:textNumberPattern` string.
/// - `compiled_opt`: Optional precompiled `CompiledNumberPattern`.
///
/// # Returns
///
/// Formatted infinity representation with pattern affixes applied.
///
/// # Edge Cases
///
/// - **Empty `pattern_opt` (`Some("")`)**: Filtered out so empty patterns fall back cleanly to
///   `"-{rep}"` / `"{rep}"` instead of triggering pattern parsing.
/// - **Precompiled pattern**: Reuses `compiled_opt` from `TextFormatPlan` when available,
///   avoiding repeated pattern compilation on hot unparse loops.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textStandardInfinityRep` and `textNumberPattern`)
fn format_infinity_with_pattern_affixes(
    rep: &str,
    is_negative: bool,
    pattern_opt: Option<&str>,
    compiled_opt: Option<&crate::schema::semantic::CompiledNumberPattern>,
) -> String {
    // Resolve a compiled pattern from either the precompiled SIR cache or raw pattern string.
    let Some(c_pat) = crate::kernel::shared::numbers::resolve_compiled_pattern(
        pattern_opt.filter(|p| !p.is_empty()),
        compiled_opt,
    ) else {
        // Without a pattern, negative infinity receives a bare `'-'` prefix and positive infinity is `rep`.
        return if is_negative {
            alloc::format!("-{}", rep)
        } else {
            alloc::string::ToString::to_string(rep)
        };
    };
    // Apply the compiled pattern's positive/negative prefix, suffix, and pattern padding around `rep`.
    crate::kernel::shared::numbers::apply_pattern_affixes_and_pad_compiled(rep, is_negative, &c_pat)
}

/// Truncates `s` on whole character boundaries so its encoded byte length in `enc` does not
/// exceed `target_bytes`, returning a UTF-8 `String` rather than raw encoded bytes.
///
/// Used by `truncate_specified_string_before_encode` when `lengthUnits` is `bytes`/`bits`
/// without an escape scheme so the returned `String` can still pass through subsequent
/// unmappable-character validation and padded byte encoding.
///
/// # Arguments
///
/// - `s`: Input UTF-8 string.
/// - `enc`: Target character encoding (`EncodingKind`).
/// - `target_bytes`: Maximum encoded byte budget.
/// - `from_right`: `true` to keep trailing characters, `false` to keep leading characters.
///
/// # Returns
///
/// Truncated UTF-8 `String` whose encoded byte length in `enc` is `<= target_bytes`.
///
/// # Edge Cases
///
/// - **Multi-byte boundary shortfall**: Unlike `truncate_encoded_whole_chars`, returns UTF-8
///   text so callers can still run `check_unmappable_text`; downstream `write_padded_text_with_trunc`
///   pads any remaining byte gap up to `target_bytes`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`truncateSpecifiedLengthString`)
fn truncate_str_to_encoded_bytes(
    s: &str,
    enc: &crate::encoding::EncodingKind,
    target_bytes: usize,
    from_right: bool,
) -> String {
    // Reusable 4-byte UTF-8 stack buffer for per-scalar encoding width measurement.
    let mut char_buf = [0u8; 4];
    if !from_right {
        // Measure each character's encoded byte width and stop before exceeding `target_bytes`.
        let mut out = String::new();
        let mut used = 0usize;
        for ch in s.chars() {
            // Transcode a single scalar at a time to measure its exact byte footprint in `enc`.
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            // Break before a multi-byte character that would cross `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            out.push(ch);
        }
        out
    } else {
        // Collect whole characters from the right while total encoded bytes remain `<= target_bytes`.
        let mut kept: Vec<char> = Vec::new();
        let mut used = 0usize;
        for ch in s.chars().rev() {
            // Transcode from the right to avoid cutting a multi-byte character in half.
            let enc_ch = crate::encoding::encode_text_string(ch.encode_utf8(&mut char_buf), enc);
            // Break before a multi-byte character from the right that would cross `target_bytes`.
            if used.saturating_add(enc_ch.len()) > target_bytes {
                break;
            }
            used = used.saturating_add(enc_ch.len());
            kept.push(ch);
        }
        // Reverse collected suffix characters back into logical forward order.
        kept.into_iter().rev().collect()
    }
}

/// Encodes a resolved pad character property (or exact `%#rXX;` raw byte entity) for
/// byte-oriented unparsing.
///
/// # Arguments
///
/// - `pad_str`: Raw pad property string (single character, decoded entity, or `%#rXX;` literal).
/// - `eff_enc`: Target character encoding (`EncodingKind`).
/// - `encoding_error_policy_error`: `true` to error on unmappable pad characters; `false` to
///   substitute the encoding's replacement character.
///
/// # Returns
///
/// Byte slice representing one pad unit (`[rb]` for raw byte entities, or encoded pad character).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a raw byte entity is used with a multi-byte
/// encoding (`> 8`-bit code unit), or `DFDLErrorKind::Unparse` if the pad character is unmappable
/// under `encodingErrorPolicy="error"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL raw byte entities)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text pad characters)
pub(crate) fn encode_pad_bytes_for_unparse(
    pad_str: &str,
    eff_enc: &crate::encoding::EncodingKind,
    encoding_error_policy_error: bool,
) -> DFDLResult<Vec<u8>> {
    // Raw byte entities bypass character encoding, provided the encoding's code unit is <= 8 bits.
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(pad_str) {
        crate::kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
        return Ok(alloc::vec![rb]);
    }
    // Extract the first scalar from `pad_str` (DFDL pad character properties specify one char;
    // empty values default to ASCII space), validate encodability against `encodingErrorPolicy`,
    // and encode into target bytes.
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    let mut pad_char_buf = [0u8; 4];
    let pad_char_str = pad_ch.encode_utf8(&mut pad_char_buf);
    check_unmappable_text(pad_char_str, eff_enc, encoding_error_policy_error)?;
    Ok(crate::encoding::encode_text_string(pad_char_str, eff_enc))
}

/// Resolves the `cb`-bit integer code word for a pad character or `%#rXX;` raw byte entity
/// in a sub-byte encoding.
///
/// # Arguments
///
/// - `pad_str`: Raw pad property string (single character or `%#rXX;` raw byte entity).
/// - `eff_enc`: Target sub-byte encoding (`EncodingKind`).
/// - `cb`: Character bit width (`1..=7`) used to mask raw byte entities (`rb & ((1 << cb) - 1)`).
/// - `encoding_error_policy_error`: `true` to raise `UnmappableCharacterException` on an
///   unmappable pad character; `false` to fall back to `sub_byte_replacement_code`.
///
/// # Returns
///
/// `cb`-bit code word stored in the low bits of `u64`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` (`UnmappableCharacterException`) if `pad_ch` has no mapping
/// in `eff_enc` and `encoding_error_policy_error` is `true`.
///
/// # Edge Cases
///
/// - **Empty `pad_str`**: Defaults to ASCII space `' '` before sub-byte code lookup.
/// - **`encoding_error_policy_error == false` (`"replace"`)**: Falls back to
///   `sub_byte_replacement_code` when `pad_ch` has no entry in `eff_enc`.
/// - **Raw byte entity (`%#rXX;`)**: Truncated to the low `cb` bits rather than encoded as text.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Text pad characters)
fn sub_byte_pad_code(
    pad_str: &str,
    eff_enc: &crate::encoding::EncodingKind,
    cb: usize,
    encoding_error_policy_error: bool,
) -> DFDLResult<u64> {
    // Mask `%#rXX;` raw byte pad entities to the low `cb` bits of the character width
    // so the entity value fits inside a single `cb`-bit sub-byte code slot.
    if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(pad_str) {
        return Ok(u64::from(rb) & (1u64 << cb).saturating_sub(1));
    }
    // Default to ASCII space when `pad_str` is empty, mirroring byte-oriented pad resolution.
    let pad_ch = pad_str.chars().next().unwrap_or(' ');
    // Look up `pad_ch` in the sub-byte encoding table, honoring `encodingErrorPolicy` on miss.
    match crate::encoding::strict_sub_byte_code(pad_ch, eff_enc) {
        Some(c) => Ok(c),
        // Under `encodingErrorPolicy="error"`, unmappable pad characters abort unparsing.
        None if encoding_error_policy_error => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: UnmappableCharacterException: character '{}' (U+{:04X}) cannot be encoded in {}",
                pad_ch,
                pad_ch as u32,
                eff_enc
            ),
        )),
        // Under `encodingErrorPolicy="replace"`, substitute the encoding's sub-byte replacement code.
        None => Ok(crate::encoding::sub_byte_replacement_code(eff_enc)),
    }
}
