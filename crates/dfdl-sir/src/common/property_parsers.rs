//! Pure property string parsers whose return or validation types belong to `schema`.
//!
//! Hosted under `schema::common` rather than `expr::properties` so `expr` remains strictly
//! below `schema` with zero `expr <-> schema` dependency cycle.

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use crate::types::BinaryFloatRep;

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
    match value.trim() {
        "ieee" => Ok(BinaryFloatRep::Ieee),
        "ibm390Hex" => Ok(BinaryFloatRep::Ibm390Hex),
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryFloatRep'. Must be 'ieee' or 'ibm390Hex'.",
                other
            );
            Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
        }
    }
}
