//! Pure string parsers and pattern validators for DFDL properties.
//!
//! Extracted from `properties::resolution` so runtime engines and `dfdl-core` can validate
//! dynamic property expression results (`dfdl:byteOrder`, `dfdl:binaryFloatRep`,
//! `dfdl:binaryCalendarPattern`) without depending on compile-time `PropertyStore` or HIR.

use dfdl_io::io::ByteOrder;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use crate::infoset::DfdlSimpleType;
use crate::schema::common::CompiledCalendarPattern;
use crate::schema::types::BinaryFloatRep;

/// Parses a `dfdl:byteOrder` string literal or evaluated expression result.
///
/// # Arguments
///
/// - `value`: Raw property string (`"bigEndian"` or `"littleEndian"`).
///
/// # Returns
///
/// The parsed [`ByteOrder`] value.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `value.trim()` is not `"bigEndian"` or
/// `"littleEndian"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
pub fn parse_byte_order(value: &str) -> DFDLResult<ByteOrder> {
    // Trim whitespace so both schema attribute literals and evaluated XPath strings match cleanly.
    match value.trim() {
        // Network / big-endian byte order (most significant byte first).
        "bigEndian" => Ok(ByteOrder::BigEndian),
        // Little-endian byte order (least significant byte first).
        "littleEndian" => Ok(ByteOrder::LittleEndian),
        // Any other token violates the DFDL byteOrder enumeration facet.
        other => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Unknown value for byteOrder property: {}",
                other
            ),
        )),
    }
}

/// Parses a `dfdl:binaryFloatRep` string literal or evaluated expression result.
///
/// # Arguments
///
/// - `value`: Raw property string (`"ieee"` or `"ibm390Hex"`).
///
/// # Returns
///
/// `Ok(BinaryFloatRep::Ieee)` for `"ieee"` or `Ok(BinaryFloatRep::Ibm390Hex)` for
/// `"ibm390Hex"`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `value.trim()` is not one of the
/// two supported DFDL enum literals.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
pub fn parse_binary_float_rep(value: &str) -> DFDLResult<BinaryFloatRep> {
    // Trim surrounding XML attribute whitespace before matching exact case-sensitive tokens.
    match value.trim() {
        "ieee" => Ok(BinaryFloatRep::Ieee),
        "ibm390Hex" => Ok(BinaryFloatRep::Ibm390Hex),
        other => {
            // Reject unrecognized float representations as static/dynamic schema definition errors.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryFloatRep'. Must be 'ieee' or 'ibm390Hex'.",
                other
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}

/// Validates a `dfdl:calendarPattern` for binary calendar representations (`bcd`, `packed`, etc.).
///
/// # Arguments
///
/// * `pat` - Calendar pattern string to validate.
/// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
/// * `rep_name` - Human-readable `binaryCalendarRep` token for error diagnostics.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `pat` contains non-digit-producing tokens
/// (such as month names, weekdays, or zone names), invalid pattern syntax, or fields
/// disallowed for `simple_type`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (DFDL Calendar Pattern)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Properties Specific to Calendar with Binary Representation)
pub fn validate_binary_calendar_pattern(
    pat: &str,
    simple_type: DfdlSimpleType,
    rep_name: &str,
) -> DFDLResult<()> {
    // Stage 1: Verify that all tokens yield digits compatible with BCD/packed binary formats.
    CompiledCalendarPattern::parse_lenient(pat)
        .validate_binary_tokens(simple_type, rep_name)?;
    // Stage 2: Enforce full DFDL §13.11.1 pattern compilation and `simple_type` field rules.
    CompiledCalendarPattern::compile(pat, Some(simple_type))?;
    Ok(())
}

/// Validates `dfdl:nilValue` when `dfdl:nilKind="logicalValue"` (DFDL 1.0 §13.15).
pub fn validate_logical_value_nil_value(nil_val: &str) -> DFDLResult<()> {
    if nil_val.trim().is_empty() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilKind='logicalValue' nilValue cannot be empty. When empty string is desired, %ES; must be used.",
        ));
    }
    for token in super::entity_parser::parse_entity_tokens(nil_val) {
        match token {
            super::entity_parser::RawEntityToken::RawByte { raw_body, .. } => {
                let msg = alloc::format!(
                    "Schema Definition Error: logicalValue nilValue contains disallowed entity '%{};'",
                    raw_body
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            super::entity_parser::RawEntityToken::Named(ent)
                if matches!(ent, "WSP*" | "WSP+" | "WSP" | "NL")
                    || ent.starts_with("#r")
                    || ent.starts_with("#R") =>
            {
                let msg = alloc::format!(
                    "Schema Definition Error: logicalValue nilValue contains disallowed entity '%{};'",
                    ent
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Validates `dfdl:nilValue` when `dfdl:nilKind="literalCharacter"` (DFDL 1.0 §13.15).
pub fn validate_literal_character_nil_value(nil_val: &str) -> DFDLResult<()> {
    let mut saw_token = false;
    for tok in nil_val.split_whitespace() {
        saw_token = true;
        for token in super::entity_parser::parse_entity_tokens(tok) {
            if let super::entity_parser::RawEntityToken::Named(ent) = token {
                if matches!(ent, "WSP*" | "WSP+" | "WSP" | "NL" | "ES") {
                    let msg = alloc::format!(
                        "Schema Definition Error: literalCharacter nilValue contains disallowed entity '%{};'",
                        ent
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
        let decoded = super::entities::decode_dfdl_character_entities(tok);
        if decoded.chars().count() != 1 {
            let msg = alloc::format!(
                "Schema Definition Error: literalCharacter nilValue '{}' must have length of exactly 1 character",
                tok
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    if !saw_token {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilKind='literalCharacter' nilValue must have length of exactly 1 character.",
        ));
    }
    Ok(())
}

/// Validates mutual distinctness across explicit `textStandard*` separator and special-value
/// representation properties (DFDL 1.0 §13.6.2).
#[allow(clippy::too_many_arguments)]
pub fn validate_text_standard_distinctness(
    dec_sep: Option<(&str, bool)>,
    grp_sep: Option<(&str, bool)>,
    exp_rep: Option<(&str, bool)>,
    nan_rep: Option<&str>,
    inf_rep: Option<&str>,
    zero_reps: &[alloc::string::String],
    ignore_case: bool,
) -> DFDLResult<()> {
    let mut vals: alloc::vec::Vec<(&str, &str, bool)> = alloc::vec::Vec::new();
    if let Some((v, exp)) = dec_sep {
        if !v.is_empty() {
            vals.push(("textStandardDecimalSeparator", v, exp));
        }
    }
    if let Some((v, exp)) = grp_sep {
        if !v.is_empty() {
            vals.push(("textStandardGroupingSeparator", v, exp));
        }
    }
    if let Some((v, exp)) = exp_rep {
        if !v.is_empty() {
            vals.push(("textStandardExponentRep", v, exp));
        }
    }
    if let Some(nan) = nan_rep {
        if !nan.is_empty() {
            vals.push(("textStandardNaNRep", nan, true));
        }
    }
    if let Some(inf) = inf_rep {
        if !inf.is_empty() {
            vals.push(("textStandardInfinityRep", inf, true));
        }
    }
    for zr in zero_reps {
        if !zr.is_empty() {
            vals.push(("textStandardZeroRep", zr.as_str(), true));
        }
    }
    for (idx1, &(name1, val1, exp1)) in vals.iter().enumerate() {
        for &(name2, val2, exp2) in vals.iter().skip(idx1.saturating_add(1)) {
            if !exp1 || !exp2 {
                continue;
            }
            let same = if ignore_case {
                super::entities::eq_ignore_case(val1, val2)
            } else {
                val1 == val2
            };
            if name1 != name2 && same {
                let msg = alloc::format!(
                    "Schema Definition Error: Non-distinct property values for textStandardDecimalSeparator, textStandardGroupingSeparator, textStandardExponentRep, textStandardInfinityRep, textStandardNaNRep, textStandardZeroRep ('{}' and '{}' both have value '{}')",
                    name1, name2, val1
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    Ok(())
}
