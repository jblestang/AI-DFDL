//! Text parsing, framing coordination, and scalar decoding for the DFDL parser engine.
//!
//! This module serves as the entry point for parsing text-represented simple elements
//! inside `ParserEngine`. It coordinates two sequential stages:
//! 1. **Payload Extraction (`read_payload`)**: Verifies mandatory charset alignment,
//!    frames bounded (`explicit`, `prefixed`, `pattern`, `endOfParent`, faceted `implicit`)
//!    or delimited fields, handles `escapeBlock` / `escapeCharacter` schemes (`escape`)
//!    and delimiter lookahead (`delim_scan`), and decodes bytes or sub-byte codes to UTF-8.
//! 2. **Scalar Decoding (`parse_scalar`, `zoned`)**: Trims padding according to
//!    `dfdl:textTrimKind` and the type-specific pad character from `pad_char_for_type`,
//!    evaluates dynamic DFDL properties, and converts the text into a typed `DfdlValue`.
//!
//! # Key Invariants
//!
//! - **Single-pass trimming**: `read_text_payload` reports `already_trimmed` so
//!   `decode_text_scalar_value_with_plan` never strips pad characters that were already
//!   trimmed at the raw-byte level or protected by an escape scheme.
//! - **Type-specific pad precedence**: Numeric, calendar, and boolean types check their
//!   specialized pad property before falling back to `textStringPadCharacter` (`" "`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Calculations)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types with Text Representation)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties Common to Text Simple Types)

mod delim_scan;
mod escape;
mod parse_scalar;
mod read_payload;
mod zoned;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm};

use super::ParserEngine;

/// Selects the effective text pad character property for `simple_type`.
///
/// Looks up the type-specific pad character property on `term` (numeric, calendar, or
/// boolean) and falls back to `textStringPadCharacter` (`TextFormatPlan::text_pad_char`),
/// defaulting to `" "` if `term` has no attached text format plan.
///
/// # Arguments
///
/// - `simple_type`: Logical XSD simple type (`DfdlSimpleType`) driving property selection.
/// - `schema`: Compiled `SemanticSchema` owning the format and calendar property tables.
/// - `term`: `SemanticTerm` whose pre-resolved `TextFormatPlan` and `CalendarPlan` are queried.
///
/// # Returns
///
/// Borrowed pad specification `&'s str` valid for the lifetime of `schema`. Depending on the
/// schema definition, this may be a decoded Unicode string or an unresolved raw-byte entity
/// such as `"%#r00;"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding and Trimming)
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`dfdl:textStringPadCharacter`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberPadCharacter`)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:textCalendarPadCharacter`)
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:textBooleanPadCharacter`)
#[inline]
pub(super) fn pad_char_for_type<'s>(
    simple_type: DfdlSimpleType,
    schema: &'s SemanticSchema,
    term: &SemanticTerm,
) -> &'s str {
    // Resolve the generic text pad character (`textStringPadCharacter`, default `" "`) as fallback.
    let tf = term.text_format(schema);
    let fallback = tf.map_or(" ", |t| t.text_pad_char.as_str());
    // Dispatch by simple-type family so each XSD category honors its dedicated DFDL pad property.
    if simple_type.is_numeric() {
        // Numeric types (`xs:int`, `xs:decimal`, `xs:float`, etc.) prefer `textNumberPadCharacter`.
        tf.and_then(|t| t.text_number_pad_character.as_deref())
            .unwrap_or(fallback)
    } else if matches!(
        simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
    ) {
        // Calendar types query the separate `CalendarPlan` for `textCalendarPadCharacter`.
        term.calendar_plan(schema)
            .and_then(|c| c.text_calendar_pad_character.as_deref())
            .unwrap_or(fallback)
    } else if simple_type == DfdlSimpleType::Boolean {
        // Boolean elements check `textBooleanPadCharacter` before falling back.
        tf.and_then(|t| t.text_boolean_pad_character.as_deref())
            .unwrap_or(fallback)
    } else {
        // String, hexBinary, and remaining types use `textStringPadCharacter` directly.
        fallback
    }
}

/// Returns the pre-decoded [`DecodedPadChar`](dfdl_sir::semantic::DecodedPadChar) for
/// `simple_type` when available in SIR, avoiding runtime entity parsing.
#[inline]
pub(super) fn decoded_pad_char_for_type(
    simple_type: DfdlSimpleType,
    schema: &SemanticSchema,
    term: &SemanticTerm,
) -> Option<dfdl_sir::semantic::DecodedPadChar> {
    let tf = term.text_format(schema);
    let fallback = tf.map_or(Some(dfdl_sir::semantic::DecodedPadChar::Char(' ')), |t| {
        t.text_pad_char_decoded
    });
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
        term.calendar_plan(schema)
            .and_then(|c| {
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

impl<'a> ParserEngine<'a> {
    /// Parses a text scalar value using a precomputed `PhysicalCodecPlan`.
    ///
    /// Executes the two-phase text parsing pipeline on the current bit-stream position:
    /// first extracting and decoding the raw payload via `read_text_payload`, and then
    /// trimming and parsing the scalar via `decode_text_scalar_value_with_plan`.
    ///
    /// # Arguments
    ///
    /// - `plan`: Precomputed `PhysicalCodecPlan` (including `RepType` wrappers) specifying
    ///   trimming mode and target wire decoder.
    /// - `simple_type`: Logical XSD `DfdlSimpleType` of the element being parsed.
    /// - `term`: `SemanticTerm` describing framing, delimiters, escape scheme, and text format.
    /// - `dynamic_len`: Optional pre-evaluated length in the element's `dfdl:lengthUnits`
    ///   (bits, bytes, or characters) for bounded length kinds (`explicit`, `prefixed`,
    ///   `pattern`, or faceted `implicit`).
    /// - `builder`: Current `InfosetBuilder` used when evaluating runtime DFDL expressions.
    /// - `elem_name`: Optional element name attached to parse diagnostics.
    ///
    /// # Returns
    ///
    /// A `DFDLResult<DfdlValue>` containing the parsed scalar value on success.
    ///
    /// # Errors
    ///
    /// Propagates framing, alignment, character-decoding, escape-scheme, schema-definition,
    /// or lexical value-conversion `DFDLError` failures from either stage.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Calculations)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types with Text Representation)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text Representation Properties)
    pub(crate) fn parse_text_value_with_plan(
        &mut self,
        plan: &dfdl_sir::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        // Stage 1: Frame, unescape, and decode the text payload into UTF-8 plus raw bytes.
        let (raw_val_string, bytes, already_trimmed): (String, Vec<u8>, bool) =
            self.read_text_payload(simple_type, term, dynamic_len, builder, elem_name)?;
        // Stage 2: Apply remaining pad trimming and convert the text payload into `DfdlValue`.
        self.decode_text_scalar_value_with_plan(
            plan,
            simple_type,
            term,
            parse_scalar::TextScalarPayload {
                raw_val_string,
                bytes,
                already_trimmed,
            },
            builder,
            elem_name,
        )
    }
}
