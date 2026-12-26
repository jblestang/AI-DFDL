//! Pure string parsers and pattern validators for DFDL properties.
//!
//! Extracted from `properties::resolution` so runtime engines and `dfdl-core` can validate
//! dynamic property expression results (`dfdl:byteOrder`, `dfdl:binaryFloatRep`,
//! `dfdl:binaryCalendarPattern`) without depending on compile-time `PropertyStore` or HIR.

use dfdl_io::io::ByteOrder;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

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
    let mut token_count = 0usize;
    for tok in nil_val.split_whitespace() {
        token_count = token_count.saturating_add(1);
        if token_count > 1 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:nilKind='literalCharacter' requires a single literal character in dfdl:nilValue",
            ));
        }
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
    if token_count == 0 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: nilKind='literalCharacter' nilValue must have length of exactly 1 character.",
        ));
    }
    Ok(())
}

/// Input parameters for [`validate_text_standard_distinctness`].
pub struct TextStandardDistinctness<'a> {
    /// Optional `(value, is_explicit)` pair for `textStandardDecimalSeparator`.
    pub dec_sep: Option<(&'a str, bool)>,
    /// Optional `(value, is_explicit)` pair for `textStandardGroupingSeparator`.
    pub grp_sep: Option<(&'a str, bool)>,
    /// Optional `(value, is_explicit)` pair for `textStandardExponentRep`.
    pub exp_rep: Option<(&'a str, bool)>,
    /// Optional `textStandardNaNRep` literal.
    pub nan_rep: Option<&'a str>,
    /// Optional `textStandardInfinityRep` literal.
    pub inf_rep: Option<&'a str>,
    /// Decoded `textStandardZeroRep` literals.
    pub zero_reps: &'a [alloc::string::String],
    /// Whether comparisons ignore ASCII/Unicode case.
    pub ignore_case: bool,
}

/// Validates mutual distinctness across explicit `textStandard*` separator and special-value
/// representation properties (DFDL 1.0 §13.6.2).
pub fn validate_text_standard_distinctness(args: &TextStandardDistinctness<'_>) -> DFDLResult<()> {
    let TextStandardDistinctness {
        dec_sep,
        grp_sep,
        exp_rep,
        nan_rep,
        inf_rep,
        zero_reps,
        ignore_case,
    } = *args;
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
