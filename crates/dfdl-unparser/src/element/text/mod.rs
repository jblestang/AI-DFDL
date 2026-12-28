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
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::semantic::{CalendarPlan, SemanticTerm};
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
        let eff_len_kind = self.eff_length_kind(term);

        // Phase 1: Convert `val` into its unpadded, unescaped lexical text representation.
        let mut s = self.format_lexical_text_for_type(val, term, simple_type)?;
        let eff_encoding = self.eff_encoding(term);
        // Enforce `textNumberRoundingMode="roundUnnecessary"` before length/truncation checks.
        validate_text_number_rounding_sir(self.core.schema, term, val)?;

        // Phase 2: Apply pre-encode truncation (when permitted) and DFDL escape-scheme expansion.
        let sub_byte_cb = self.eff_encoding_char_bits(term);
        self.apply_text_pre_truncation_and_escaping(
            &mut s,
            val,
            term,
            TextEscapeOpts {
                eff_encoding: &eff_encoding,
                eff_len_kind,
                sub_byte_cb,
                allow_truncate,
            },
        )?;

        // Phase 3: Dispatch to sub-byte packed writer if the encoding width is < 8 bits/char.
        if let Some(cb) = sub_byte_cb {
            return self.unparse_sub_byte_text(&s, val, term, cb, allow_truncate);
        }

        // DFDL §11.2 / T2-P0-2: Validate unmappable characters after escape scheme expansion.
        check_unmappable_text(&s, &eff_encoding, term.framing.encoding_error_policy_error)?;

        // Phase 4: Align, pad/justify/truncate to length constraints, and write encoded bytes.
        self.write_padded_text_with_trunc(s, val, term, true, allow_truncate)
    }

    /// Zero-alloc fast path unparsing a borrowed `xs:string` slice straight from `InfosetArena::bytes_slab`.
    pub(crate) fn unparse_borrowed_string_for_term(
        &mut self,
        s: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        let eff_len_kind = self.eff_length_kind(term);
        let eff_encoding = self.eff_encoding(term);
        let sub_byte_cb = self.eff_encoding_char_bits(term);
        let mut cow = alloc::borrow::Cow::Borrowed(s);
        let dummy = DfdlValue::String(alloc::string::String::new());
        self.apply_text_pre_truncation_and_escaping(
            &mut cow,
            &dummy,
            term,
            TextEscapeOpts {
                eff_encoding: &eff_encoding,
                eff_len_kind,
                sub_byte_cb,
                allow_truncate: true,
            },
        )?;
        if let Some(cb) = sub_byte_cb {
            return self.unparse_sub_byte_text(&cow, &dummy, term, cb, true);
        }
        check_unmappable_text(
            &cow,
            &eff_encoding,
            term.framing.encoding_error_policy_error,
        )?;
        self.write_padded_text_with_trunc(cow, &dummy, term, true, true)
    }

    /// Phase 1: Converts `val` into its unpadded, unescaped lexical text representation.
    fn format_lexical_text_for_type<'v>(
        &mut self,
        val: &'v DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
    ) -> DFDLResult<alloc::borrow::Cow<'v, str>> {
        let tf_opt = term.text_format(self.core.schema);
        let cal_opt = term.calendar_plan(self.core.schema);
        let text_standard_base = tf_opt.map_or(10, |t| t.text_standard_base);
        let text_number_rep = tf_opt.map_or(TextNumberRep::Standard, |t| t.text_number_rep);

        match val {
            DfdlValue::String(ref s_val)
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
                Ok(alloc::borrow::Cow::Borrowed(s_val.as_str()))
            }
            DfdlValue::Boolean(b) => {
                let static_true = tf_opt.and_then(|t| t.text_boolean_true_rep.as_deref());
                let static_false = tf_opt.and_then(|t| t.text_boolean_false_rep.as_deref());
                let true_raw = self
                    .eval_sir_string_prop_opt(
                        term,
                        dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep,
                        static_true,
                    )?
                    .map(alloc::borrow::Cow::into_owned);
                let false_raw = self
                    .eval_sir_string_prop_opt(
                        term,
                        dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep,
                        static_false,
                    )?
                    .map(alloc::borrow::Cow::into_owned);
                let enc = self.eff_encoding(term);
                let static_extras = tf_opt.and_then(|t| t.static_extras.as_deref());
                let (true_tokens, false_tokens) = if !self.core.fused_telemetry.force_general_exec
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
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
                    && static_extras.is_some_and(|e| e.static_bool_rep_error.is_some())
                {
                    if let Some(err) = static_extras.and_then(|e| e.static_bool_rep_error.as_ref()) {
                        return Err(err.to_dfdl_error());
                    }
                    (alloc::vec::Vec::new(), alloc::vec::Vec::new())
                } else if !self.core.fused_telemetry.force_general_exec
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
                        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding)
                    && static_extras.is_some_and(|e| {
                        e.static_bool_rep_validated
                            && e.compiled_bool_true_tokens.is_some()
                            && e.compiled_bool_false_tokens.is_some()
                    })
                {
                    let tt = static_extras
                        .and_then(|e| e.compiled_bool_true_tokens.as_deref())
                        .map(|s| s.iter().map(|b| String::from(b.as_ref())).collect())
                        .unwrap_or_default();
                    let ft = static_extras
                        .and_then(|e| e.compiled_bool_false_tokens.as_deref())
                        .map(|s| s.iter().map(|b| String::from(b.as_ref())).collect())
                        .unwrap_or_default();
                    (tt, ft)
                } else {
                    dfdl_core::properties::entities::validate_and_decode_text_boolean_reps(
                        true_raw.as_deref(),
                        false_raw.as_deref(),
                        term.framing.ignore_case,
                        dfdl_sir::semantic::text_boolean_requires_equal_length_from_framing(
                            &term.framing,
                        ),
                        term.framing.length_units == LengthUnits::Characters,
                        &enc,
                    )?
                };
                let chosen = if *b {
                    true_tokens.into_iter().next().unwrap_or_default()
                } else {
                    false_tokens.into_iter().next().unwrap_or_default()
                };
                Ok(alloc::borrow::Cow::Owned(chosen))
            }
            DfdlValue::Float(_) | DfdlValue::Double(_)
                if text_standard_base != 10 && text_number_rep != TextNumberRep::Zoned =>
            {
                Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidZonedConfig,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:textStandardBase=\"{}\" is not allowed for floating-point values",
                        text_standard_base
                    ),
                ))
            }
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
                Ok(alloc::borrow::Cow::Owned(format_non_decimal_integer_text(
                    val,
                    text_standard_base,
                )?))
            }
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
            | DfdlValue::UnsignedByte(_) => Ok(alloc::borrow::Cow::Owned(
                self.format_decimal_or_zoned_number_text(val, term, simple_type, tf_opt)?,
            )),
            DfdlValue::DateTime(_) | DfdlValue::Date(_) | DfdlValue::Time(_) => Ok(
                alloc::borrow::Cow::Owned(self.format_calendar_text(val, term, cal_opt)?),
            ),
            _ => Ok(alloc::borrow::Cow::Owned(alloc::string::ToString::to_string(
                val,
            ))),
        }
    }

    /// Formats base-10 standard, special IEEE, or zoned decimal numbers to lexical text.
    fn format_decimal_or_zoned_number_text(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        simple_type: Option<dfdl_core::infoset::DfdlSimpleType>,
        tf_opt: Option<&dfdl_sir::semantic::TextFormatPlan>,
    ) -> DFDLResult<String> {
        let text_number_rep = tf_opt.map_or(TextNumberRep::Standard, |t| t.text_number_rep);
        if text_number_rep != TextNumberRep::Zoned
            && dfdl_kernel::shared::numbers::is_numeric_zero(val)
        {
            if let Some(first) = tf_opt
                .and_then(|t| t.text_standard_zero_rep.as_deref())
                .and_then(|raw_zero| raw_zero.split_whitespace().next())
                .filter(|s| !s.is_empty())
            {
                let nl = self.resolve_output_new_line(term)?;
                return Ok(crate::framing::decode_unparse_delimiter(first, &nl).into_owned());
            }
        }
        if text_number_rep == TextNumberRep::Zoned {
            self.core.schema.check_deferred_sde(term.id, false)?;
            let eff_st = simple_type.unwrap_or_else(|| val.simple_type());
            if matches!(
                eff_st,
                dfdl_core::infoset::DfdlSimpleType::Float
                    | dfdl_core::infoset::DfdlSimpleType::Double
            ) {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidZonedConfig,
                    &alloc::format!(
                        "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                        eff_st
                    ),
                ));
            }
            let decimal_signed = tf_opt.is_none_or(|t| t.decimal_signed);
            let eff_signed = dfdl_core::util::effective_binary_signed(eff_st, decimal_signed);
            let eff_enc = self.eff_encoding(term);
            let zoned_style = tf_opt.map(|t| t.text_zoned_sign_style).unwrap_or_default();
            let check_policy =
                tf_opt.map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy);
            let num_pat_opt = tf_opt.and_then(|t| t.text_number_pattern.as_deref());
            let compiled_pat_opt = tf_opt.and_then(|t| t.compiled_number_pattern.as_deref());
            dfdl_kernel::shared::numbers::validate_zoned_encoding(&eff_enc, zoned_style)?;
            if !eff_signed && check_policy == TextNumberCheckPolicy::Lax {
                if let Some(pat) = num_pat_opt {
                    if !pat.starts_with('+') && !pat.ends_with('+') {
                        return Err(DFDLError::sde_static(
                            dfdl_core::SdeKind::InvalidNumberPattern,
                            "Schema Definition Error: textNumberPattern must have '+' at the beginning or end for unsigned numbers with textNumberRep='zoned' when textNumberCheckPolicy='lax'",
                        ));
                    }
                }
            }
            let is_ebcdic = eff_enc == dfdl_core::encoding::EncodingKind::Ebcdic;
            return dfdl_kernel::shared::numbers::encode_zoned_number_with_compiled(
                val,
                compiled_pat_opt,
                num_pat_opt,
                zoned_style,
                is_ebcdic,
                eff_signed,
                dfdl_kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
            );
        }
        if let Some(special_str) = match val {
            DfdlValue::Float(f) if f.is_nan() => Some(String::from(
                tf_opt
                    .and_then(|t| t.text_standard_nan_rep.as_deref())
                    .unwrap_or("NaN"),
            )),
            DfdlValue::Double(d) if d.is_nan() => Some(String::from(
                tf_opt
                    .and_then(|t| t.text_standard_nan_rep.as_deref())
                    .unwrap_or("NaN"),
            )),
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
            _ => None,
        } {
            return Ok(special_str);
        }

        use dfdl_sir::semantic::DynamicPropertyKey;
        let dec_is_dyn = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextStandardDecimalSeparator);
        let grp_is_dyn = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextStandardGroupingSeparator);
        let exp_is_dyn = term
            .framing
            .dynamic_props
            .contains(DynamicPropertyKey::TextStandardExponentRep);
        let dec = if dec_is_dyn {
            let raw = self
                .eval_sir_string_prop_opt(
                    term,
                    DynamicPropertyKey::TextStandardDecimalSeparator,
                    None,
                )?
                .map(alloc::borrow::Cow::into_owned)
                .unwrap_or_default();
            dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                "textStandardDecimalSeparator",
                &raw,
                true,
            )?
        } else {
            String::from(tf_opt.map_or(".", |t| t.text_standard_decimal_separator.as_str()))
        };
        let grp = if grp_is_dyn {
            let raw = self
                .eval_sir_string_prop_opt(
                    term,
                    DynamicPropertyKey::TextStandardGroupingSeparator,
                    None,
                )?
                .map(alloc::borrow::Cow::into_owned)
                .unwrap_or_default();
            dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                "textStandardGroupingSeparator",
                &raw,
                true,
            )?
        } else {
            String::from(tf_opt.map_or(",", |t| t.text_standard_grouping_separator.as_str()))
        };
        let exp = if exp_is_dyn {
            let raw = self
                .eval_sir_string_prop_opt(term, DynamicPropertyKey::TextStandardExponentRep, None)?
                .map(alloc::borrow::Cow::into_owned)
                .unwrap_or_default();
            Some(
                dfdl_core::properties::entities::decode_and_validate_runtime_number_prop(
                    "textStandardExponentRep",
                    &raw,
                    false,
                )?,
            )
        } else {
            tf_opt
                .and_then(|t| t.text_standard_exponent_rep.as_deref())
                .map(String::from)
        };
        let static_extras = tf_opt.and_then(|t| t.static_extras.as_deref());
        let no_dyn_num_sep = !self.core.fused_telemetry.force_general_exec
            && !term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardDecimalSeparator)
            && !term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardGroupingSeparator)
            && !term
                .framing
                .dynamic_props
                .contains(DynamicPropertyKey::TextStandardExponentRep);
        if no_dyn_num_sep {
            if let Some(err) = static_extras.and_then(|e| e.static_number_sep_error.as_ref()) {
                return Err(err.to_dfdl_error());
            }
        }
        if !(no_dyn_num_sep && static_extras.is_some_and(|e| e.static_number_sep_validated)) {
            dfdl_sir::semantic::validate_runtime_text_standard_distinctness_for_term(
                self.core.schema,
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
        let dec_first = dfdl_kernel::shared::numbers::first_decimal_sep(&dec);
        Ok(
            dfdl_kernel::shared::numbers::format_text_number_with_compiled(
                val,
                tf_opt.and_then(|t| t.text_number_pattern.as_deref()),
                tf_opt.and_then(|t| t.compiled_number_pattern.as_deref()),
                &dec_first,
                &grp,
                exp.as_deref(),
                dfdl_kernel::shared::rounding::NumberRounding::from_text_format(tf_opt),
            ),
        )
    }

    /// Formats `xs:dateTime`, `xs:date`, and `xs:time` using explicit `calendarPattern` or implicit ISO.
    fn format_calendar_text(
        &mut self,
        val: &DfdlValue,
        term: &SemanticTerm,
        cal_opt: Option<&dfdl_sir::semantic::CalendarPlan>,
    ) -> DFDLResult<String> {
        let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
        let s_val = match val {
            DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf),
            DfdlValue::Date(d) => d.as_str_in(&mut cal_buf),
            DfdlValue::Time(t) => t.as_str_in(&mut cal_buf),
            _ => "",
        };
        if cal_opt.is_some_and(|c| {
            c.pattern_kind_explicit && c.pattern_raw.as_deref().is_none_or(str::is_empty)
        }) {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        if let Some(pat) = cal_opt
            .and_then(|c| c.pattern_raw.as_deref())
            .filter(|p| !p.is_empty())
        {
            let lang = match self
                .eval_sir_string_prop_opt(
                    term,
                    dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
                    cal_opt.and_then(|c| c.language.as_deref()),
                )?
                .map(alloc::borrow::Cow::into_owned)
            {
                Some(s) => {
                    let prevalidated = cal_opt.is_some_and(|c| {
                        c.static_locale_tz_validated && c.language.as_deref() == Some(s.as_str())
                    });
                    if !prevalidated {
                        dfdl_kernel::shared::calendar::validate_calendar_language_syntax(&s)?;
                    }
                    Some(s)
                }
                None => None,
            };
            let tz_owned = self
                .eval_sir_string_prop_opt(
                    term,
                    dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
                    cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
                )?
                .map(alloc::borrow::Cow::into_owned);
            dfdl_kernel::shared::calendar::format_calendar_with_compiled_opts(
                s_val,
                pat,
                &dfdl_kernel::shared::calendar::CalendarFormatOpts {
                    compiled_pattern_opt: cal_opt.and_then(|c| c.compiled_pattern.as_ref()),
                    lang_opt: lang.as_deref(),
                    tz_override_opt: tz_owned.as_deref(),
                    first_day_of_week: cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
                    days_in_first_week: cal_opt.map_or(1, |c| c.days_in_first_week),
                    observe_dst: cal_opt.is_none_or(|c| c.observe_dst),
                },
            )
        } else {
            implicit_calendar_string(s_val, val, cal_opt)
        }
    }

    /// Phase 2: Applies pre-encode string truncation (when enabled) and DFDL escape-scheme expansion.
    fn apply_text_pre_truncation_and_escaping(
        &mut self,
        s: &mut alloc::borrow::Cow<'_, str>,
        val: &DfdlValue,
        term: &SemanticTerm,
        opts: TextEscapeOpts<'_>,
    ) -> DFDLResult<()> {
        if opts.allow_truncate {
            if let Some(pre_trunc) = self.truncate_specified_string_before_encode(
                s,
                val,
                term,
                opts.eff_encoding,
                opts.sub_byte_cb,
            )? {
                *s = alloc::borrow::Cow::Owned(pre_trunc);
                return Ok(());
            }
        }
        if matches!(val, DfdlValue::String(_)) {
            if let Some(scheme) = term.escape_scheme(self.core.schema) {
                let use_active_delims = opts.eff_len_kind == LengthKind::Delimited;
                *s = alloc::borrow::Cow::Owned(self.apply_escape_scheme_with_delims(
                    s,
                    scheme,
                    use_active_delims,
                    Some(opts.eff_encoding),
                )?);
            }
        }
        Ok(())
    }
}

/// Bundled framing and truncation parameters for [`UnparserEngine::apply_text_pre_truncation_and_escaping`].
struct TextEscapeOpts<'e> {
    eff_encoding: &'e dfdl_core::encoding::EncodingKind,
    eff_len_kind: LengthKind,
    sub_byte_cb: Option<usize>,
    allow_truncate: bool,
}

/// Formats an integer, decimal, or numeric string value in non-decimal radix (2, 8, or 16).
fn format_non_decimal_integer_text(val: &DfdlValue, text_standard_base: u32) -> DFDLResult<String> {
    if let Some(n) = val.as_i128() {
        if n < 0 {
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::ValueOutOfRange,
                &alloc::format!(
                    "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                    n, text_standard_base
                ),
            ));
        }
        return Ok(match text_standard_base {
            2 => alloc::format!("{:b}", n),
            8 => alloc::format!("{:o}", n),
            16 => alloc::format!("{:x}", n),
            _ => alloc::string::ToString::to_string(val),
        });
    }
    if let DfdlValue::Decimal(dec_str) | DfdlValue::String(dec_str) = val {
        let trimmed = dec_str.trim();
        let unsigned = if let Some(neg_body) = trimmed.strip_prefix('-') {
            let (ni, nf) = neg_body.split_once('.').unwrap_or((neg_body, ""));
            if ni.is_empty() || !ni.bytes().all(|b| b == b'0') || !nf.bytes().all(|b| b == b'0') {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: Unable to unparse negative value {} when textStandardBase=\"{}\"",
                        trimmed, text_standard_base
                    ),
                ));
            }
            neg_body
        } else {
            trimmed.strip_prefix('+').unwrap_or(trimmed)
        };
        let int_digits = if let Some((i, f)) = unsigned.split_once('.') {
            if !f.bytes().all(|b| b == b'0') {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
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
        if int_digits.is_empty() || !int_digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::EncodingError,
                &alloc::format!(
                    "Unparse Error: Value {} is not a valid integer for textStandardBase=\"{}\"",
                    dec_str,
                    text_standard_base
                ),
            ));
        }
        return Ok(convert_big_dec_to_radix(int_digits, text_standard_base));
    }
    Ok(alloc::string::ToString::to_string(val))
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
#[cfg(test)]
pub(crate) fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    implicit_calendar_string_impl(s_val, val, cal_opt)
}

#[cfg(not(test))]
pub(super) fn implicit_calendar_string(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    implicit_calendar_string_impl(s_val, val, cal_opt)
}

fn implicit_calendar_string_impl(
    s_val: &str,
    val: &DfdlValue,
    cal_opt: Option<&CalendarPlan>,
) -> DFDLResult<String> {
    let s_val = s_val.trim();
    // Validate the schema's configured `calendarTimeZone` even if `s_val` carries no suffix.
    let tz_str = cal_opt.and_then(|c| c.time_zone.as_deref());
    if let Some(tz) = tz_str {
        if !cal_opt.is_some_and(|c| c.static_locale_tz_validated) {
            dfdl_kernel::shared::calendar::validate_calendar_time_zone(tz)?;
        }
    }
    // Extract `(year, month, day)` for DST offset lookup; `Time`-only values use a neutral date.
    let invalid_cal = |msg: &str| {
        DFDLError::unparse(
            dfdl_core::UnparseKind::InvalidCalendarValue,
            &alloc::format!("Unparse Error: Invalid calendar value '{}': {}", s_val, msg),
        )
    };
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
        let (Some(ys), Some(ms), Some(ds)) = (it.next(), it.next(), it.next()) else {
            return Err(invalid_cal("expected ISO date YYYY-MM-DD"));
        };
        let raw_y = ys
            .parse::<i64>()
            .map_err(|_| invalid_cal("invalid year component"))?;
        // Proleptic Gregorian year `0000` (1 BCE) is valid under ISO 8601 / XSD 1.1 / Daffodil.
        let y = if is_neg {
            raw_y
                .checked_neg()
                .ok_or_else(|| invalid_cal("year overflow"))?
        } else {
            raw_y
        };
        let m = ms
            .parse::<usize>()
            .map_err(|_| invalid_cal("invalid month component"))?;
        if !(1..=12).contains(&m) {
            return Err(invalid_cal("month out of range 1..=12"));
        }
        // Strip any trailing `Z` or `±HH:MM` timezone suffix attached directly to the day field.
        let d_no_z = ds.strip_suffix('Z').unwrap_or(ds);
        let d_clean = d_no_z
            .split_once('+')
            .or_else(|| d_no_z.split_once('-'))
            .map_or(d_no_z, |(dp, _)| dp);
        let d = d_clean
            .parse::<i64>()
            .map_err(|_| invalid_cal("invalid day component"))?;
        if !(1..=31).contains(&d) {
            return Err(invalid_cal("day out of range 1..=31"));
        }
        (y, m, d)
    } else {
        // Synthetic neutral date used solely for `xs:time` timezone lookup (`SF-12`).
        (2020, 1, 1)
    };
    // Extract `(hour, minute, second)` from `DateTime` strictly; `Date`/`Time`-only values
    // use noon `(12, 0, 0)` only when no dateTime time component applies (`SF-12`).
    let (h_dst, min_dst, sec_dst) = if matches!(val, DfdlValue::DateTime(_)) {
        let Some((_, t)) = s_val.split_once('T') else {
            return Err(invalid_cal("expected 'T' separator in xs:dateTime"));
        };
        if t.len() < 8 || t.as_bytes().get(2) != Some(&b':') || t.as_bytes().get(5) != Some(&b':') {
            return Err(invalid_cal("expected ISO time HH:MM:SS in xs:dateTime"));
        }
        let h = t
            .get(..2)
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| invalid_cal("invalid hour component"))?;
        let min = t
            .get(3..5)
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| invalid_cal("invalid minute component"))?;
        let sec = t
            .get(6..8)
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| invalid_cal("invalid second component"))?;
        let valid_midnight = h == 24 && min == 0 && sec == 0;
        if !valid_midnight && (h > 23 || min > 59 || sec > 59) {
            return Err(invalid_cal("time component out of range"));
        }
        (h, min, sec)
    } else {
        (12, 0, 0)
    };
    // Only apply DST when a date component is available to determine the calendar instant.
    let eff_observe_dst = cal_opt.is_none_or(|c| c.observe_dst) && has_date;
    // Resolve the schema timezone's offset (in minutes from UTC) via pre-parsed `CompiledTimeZone` (`Lot S4`).
    let schema_tz_off_opt = if let Some(cal) = cal_opt {
        if !matches!(
            cal.compiled_time_zone,
            dfdl_sir::semantic::CompiledTimeZone::None
        ) {
            dfdl_kernel::shared::calendar::effective_tz_offset_minutes_compiled(
                cal.compiled_time_zone,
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
        } else {
            tz_str.filter(|tz| !tz.is_empty()).and_then(|tz| {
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
            })
        }
    } else {
        None
    };
    if let Some(schema_tz_off) = schema_tz_off_opt {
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
