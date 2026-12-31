//! Runtime validation and decoding for text number and text boolean DFDL properties.

extern crate alloc;
use alloc::string::String;

use super::codec::{decode_dfdl_character_entities, eq_ignore_case};
use super::validate::validate_dfdl_property_entities_evaluated;
use crate::error::{DFDLError, DFDLResult};

/// Validates and decodes an already-evaluated runtime DFDL number separator or exponent property.
///
/// Runs `validate_dfdl_property_entities_evaluated` on `raw`, decodes DFDL character entities,
/// and optionally enforces that the decoded string contains exactly one Unicode scalar character
/// (used for `textStandardDecimalSeparator` and `textStandardGroupingSeparator`).
///
/// # Arguments
/// - `prop_name`: Name of the DFDL text number property being resolved.
/// - `raw`: Evaluated literal property string.
/// - `require_single_char`: When `true`, rejects decoded strings whose `chars().count() != 1`.
///
/// # Returns
/// The decoded property `String`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if entity validation fails or `require_single_char`
/// is violated.
///
/// # Normative References
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
pub fn decode_and_validate_runtime_number_prop(
    prop_name: &str,
    raw: &str,
    require_single_char: bool,
) -> DFDLResult<String> {
    // Validate entity syntax and property-specific character-class restrictions first.
    validate_dfdl_property_entities_evaluated(prop_name, raw)?;
    let decoded = decode_dfdl_character_entities(raw);
    // Enforce single-character length when validating decimal or grouping separators.
    if require_single_char && decoded.chars().count() != 1 {
        let reason = if decoded.is_empty() {
            "cannot be empty"
        } else {
            "cannot have more than one character"
        };
        let msg = alloc::format!(
            "Schema Definition Error: Length of string must be exactly 1 character ({}) for {}, got '{}'",
            reason, prop_name, raw
        );
        return Err(DFDLError::sde(
            crate::SdeKind::IncompatiblePropertyForType,
            &msg,
        ));
    }
    Ok(decoded)
}

/// Validates and decodes `textBooleanTrueRep` and `textBooleanFalseRep` token lists (DFDL §13.9).
///
/// Performs the full §13.9 validation pipeline:
/// 1. Ensures both `true_raw` and `false_raw` are defined (`Some`).
/// 2. Validates DFDL entities in each literal (forbidding character classes and raw bytes).
/// 3. Splits each property on whitespace, decodes DFDL entities per token, and verifies neither
///    list is empty after decoding.
/// 4. Rejects any token appearing in both lists (honoring `ignore_case`).
/// 5. When `enforce_equal_length` is `true`, verifies all true and false tokens have identical
///    length measured either in Unicode characters (`length_in_chars == true`) or in encoded
///    bytes under `encoding` (`length_in_chars == false`).
///
/// # Arguments
/// - `true_raw`: Optional raw string for `dfdl:textBooleanTrueRep`.
/// - `false_raw`: Optional raw string for `dfdl:textBooleanFalseRep`.
/// - `ignore_case`: Whether token overlap comparison ignores case (`dfdl:ignoreCase="yes"`).
/// - `enforce_equal_length`: Whether fixed-length framing requires all tokens to have equal length.
/// - `length_in_chars`: `true` for `dfdl:lengthUnits="characters"`, `false` for `"bytes"`.
/// - `encoding`: Character encoding used to measure byte length when `length_in_chars` is `false`.
///
/// # Returns
/// A `(true_tokens, false_tokens)` tuple of decoded non-empty `Vec<String>` token lists.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if either property is undefined, invalid, empty,
/// shares a token with the opposite list, or violates the equal-length constraint.
///
/// # Normative References
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171)
pub fn validate_and_decode_text_boolean_reps(
    true_raw: Option<&str>,
    false_raw: Option<&str>,
    ignore_case: bool,
    enforce_equal_length: bool,
    length_in_chars: bool,
    encoding: &crate::encoding::EncodingKind,
) -> DFDLResult<(alloc::vec::Vec<String>, alloc::vec::Vec<String>)> {
    // Require both `textBooleanTrueRep` and `textBooleanFalseRep` to be defined.
    let tr = true_raw.ok_or_else(|| {
        DFDLError::sde_static(
            crate::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Property textBooleanTrueRep is not defined.",
        )
    })?;
    let fr = false_raw.ok_or_else(|| {
        DFDLError::sde_static(
            crate::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Property textBooleanFalseRep is not defined.",
        )
    })?;
    // Validate DFDL entities in both properties (character classes and raw bytes are forbidden).
    validate_dfdl_property_entities_evaluated("textBooleanTrueRep", tr)?;
    validate_dfdl_property_entities_evaluated("textBooleanFalseRep", fr)?;

    // Split on whitespace, decode DFDL entities per alternative, and drop empty results.
    let tr_tokens: alloc::vec::Vec<String> = tr
        .split_whitespace()
        .map(decode_dfdl_character_entities)
        .filter(|s| !s.is_empty())
        .collect();
    if tr_tokens.is_empty() {
        return Err(DFDLError::sde_static(
            crate::SdeKind::EmptyNonEmptyStringLiteral,
            "Schema Definition Error: dfdl:textBooleanTrueRep cannot be empty",
        ));
    }
    let fr_tokens: alloc::vec::Vec<String> = fr
        .split_whitespace()
        .map(decode_dfdl_character_entities)
        .filter(|s| !s.is_empty())
        .collect();
    if fr_tokens.is_empty() {
        return Err(DFDLError::sde_static(
            crate::SdeKind::EmptyNonEmptyStringLiteral,
            "Schema Definition Error: dfdl:textBooleanFalseRep cannot be empty",
        ));
    }
    // Disallow overlapping tokens between true and false lists (case-sensitive or insensitive).
    for t_tok in &tr_tokens {
        for f_tok in &fr_tokens {
            let overlap = if ignore_case {
                eq_ignore_case(t_tok, f_tok)
            } else {
                t_tok == f_tok
            };
            if overlap {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep cannot contain identical token '{}'",
                    t_tok
                );
                return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
            }
        }
    }
    // Enforce equal token lengths in characters or encoded bytes for unpadded/untrimmed fixed-length elements.
    if enforce_equal_length {
        // Measure token length in Unicode scalar count or encoded byte length per `dfdl:lengthUnits`.
        let measure = |tok: &str| -> DFDLResult<usize> {
            if length_in_chars {
                Ok(tok.chars().count())
            } else {
                Ok(encoding
                    .try_encode_text_string(tok)
                    .map_err(crate::encoding::encoding_error_to_dfdl)?
                    .len())
            }
        };
        // Compare every token across both true and false lists against the first true token's length.
        if let Some(first_tok) = tr_tokens.first() {
            let first_len = measure(first_tok)?;
            for tok in tr_tokens.iter().chain(fr_tokens.iter()) {
                if measure(tok)? != first_len {
                    return Err(DFDLError::sde_static(
                        crate::SdeKind::ExpressionSyntax,
                        "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep must have the same length",
                    ));
                }
            }
        }
    }
    Ok((tr_tokens, fr_tokens))
}
