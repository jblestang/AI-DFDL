//! DFDL §13.7–§13.8: Properties Specific to Number with Binary Representation (§13.7)
//! and Properties Specific to Float/Double with Binary Representation (§13.8, e.g. `binaryFloatRep`).

use alloc::string::String;

use crate::schema::ir::BinaryNumberRep;

use super::super::store::PropertyStore;

/// Intermediate resolved properties for §13.7–§13.8 Numeric & Float/Double Binary Representation.
pub(super) struct NumberBinaryProps {
    pub binary_number_rep: BinaryNumberRep,
    pub binary_decimal_virtual_point: i32,
    pub binary_packed_sign_codes: Option<String>,
}

/// Resolves §13.7 binary numeric representation properties.
pub(super) fn resolve_number_binary(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> NumberBinaryProps {
    let binary_number_rep = match store.resolve_property(parent, "binaryNumberRep", "binary") {
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        _ => BinaryNumberRep::Binary,
    };

    let binary_decimal_virtual_point = store
        .resolve_property(parent, "binaryDecimalVirtualPoint", "0")
        .parse::<i32>()
        .unwrap_or(0);

    let binary_packed_sign_codes = store
        .get_property("binaryPackedSignCodes")
        .or_else(|| parent.and_then(|p| p.get_property("binaryPackedSignCodes")))
        .map(String::from);

    NumberBinaryProps {
        binary_number_rep,
        binary_decimal_virtual_point,
        binary_packed_sign_codes,
    }
}
