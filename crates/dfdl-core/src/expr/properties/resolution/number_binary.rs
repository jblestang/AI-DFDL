//! DFDL §13.7–§13.8: Properties Specific to Number with Binary Representation (§13.7)
//! and Properties Specific to Float/Double with Binary Representation (§13.8, e.g. `binaryFloatRep`).
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170).

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep, DfdlProp};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Parses `dfdl:binaryFloatRep` enum literals (`"ieee"` | `"ibm390Hex"`).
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

/// Intermediate resolved properties for §13.7–§13.8 Numeric & Float/Double Binary Representation.
pub(super) struct NumberBinaryProps {
    pub binary_number_rep: BinaryNumberRep,
    pub binary_decimal_virtual_point: i32,
    pub binary_packed_sign_codes: Option<String>,
    pub binary_float_rep: BinaryFloatRep,
    pub binary_float_rep_prop: Option<DfdlProp<BinaryFloatRep>>,
    pub binary_number_check_policy: BinaryNumberCheckPolicy,
}

/// Resolves §13.7–§13.8 binary numeric and floating-point representation properties.
pub(super) fn resolve_number_binary(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NumberBinaryProps> {
    let bnr_str = store.resolve_property(parent, "binaryNumberRep", "binary");
    let binary_number_rep = match bnr_str {
        "binary" => BinaryNumberRep::Binary,
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryNumberRep'. Must be 'binary', 'packed', 'bcd', or 'ibm4690Packed'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let bdvp_str = store.resolve_property(parent, "binaryDecimalVirtualPoint", "0");
    let binary_decimal_virtual_point = bdvp_str.trim().parse::<i32>().map_err(|_| {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Invalid binaryDecimalVirtualPoint property '{}': must be an integer",
                bdvp_str
            ),
        )
    })?;

    let binary_packed_sign_codes = store
        .get_property_or_inherited(PropertyKey::BinaryPackedSignCodes, parent)
        .map(String::from);
    if let Some(ref codes) = binary_packed_sign_codes {
        let _ = crate::util::parse_packed_sign_codes(Some(codes))?;
    }

    let bfr_str = store.resolve_property(parent, "binaryFloatRep", "ieee");
    let bfr_prop = DfdlProp::parse_with(bfr_str, parse_binary_float_rep)?;
    let (binary_float_rep, binary_float_rep_prop) = match bfr_prop {
        DfdlProp::Constant(rep) => (rep, None),
        expr @ DfdlProp::Expression(_) => (BinaryFloatRep::Ieee, Some(expr)),
    };

    let bncp_str = store.resolve_property(parent, "binaryNumberCheckPolicy", "lax");
    let binary_number_check_policy = match bncp_str {
        "lax" => BinaryNumberCheckPolicy::Lax,
        "strict" => BinaryNumberCheckPolicy::Strict,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryNumberCheckPolicy'. Must be 'lax' or 'strict'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    Ok(NumberBinaryProps {
        binary_number_rep,
        binary_decimal_virtual_point,
        binary_packed_sign_codes,
        binary_float_rep,
        binary_float_rep_prop,
        binary_number_check_policy,
    })
}
