//! Pure property string parsers whose return or validation types belong to `schema`.
//!
//! Hosted under `schema::common` rather than `expr::properties` so `expr` remains strictly
//! below `schema` with zero `expr <-> schema` dependency cycle.

use dfdl_types::error::{DFDLError, DFDLResult};

use crate::common::CompiledCalendarPattern;
use crate::types::BinaryFloatRep;
use dfdl_infoset::DfdlSimpleType;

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
            Err(DFDLError::sde(
                dfdl_types::SdeKind::IncompatiblePropertyForType,
                &msg,
            ))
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
    CompiledCalendarPattern::parse_lenient(pat).validate_binary_tokens(simple_type, rep_name)?;
    // Stage 2: Enforce full DFDL §13.11.1 pattern compilation and `simple_type` field rules.
    CompiledCalendarPattern::compile(pat, Some(simple_type))?;
    Ok(())
}
