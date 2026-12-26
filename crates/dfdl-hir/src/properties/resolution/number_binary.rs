//! DFDL §13.7–§13.8 binary numeric and floating-point property resolution.
//!
//! Resolves schema properties that govern how integers, decimals, and
//! floating-point numbers are encoded in binary representations:
//! - §13.7 (`binaryNumberRep`, `binaryDecimalVirtualPoint`,
//!   `binaryPackedSignCodes`, `binaryNumberCheckPolicy`)
//! - §13.8 (`binaryFloatRep`)
//!
//! # Architecture Role
//!
//! Called by the property-compilation pipeline (`PropertyStore::to_resolved_properties_with_limits`)
//! to produce `NumberBinaryProps`, which populates the binary numeric fields of
//! `ResolvedProperties`. Also exports `parse_binary_float_rep` for runtime
//! evaluation of dynamic `binaryFloatRep` DFDL expressions in both the parser
//! and unparser kernels.
//!
//! # Key Invariants
//!
//! - All invalid enum literals, non-integer virtual points, and malformed
//!   packed sign-code strings fail eagerly with `DFDLErrorKind::SchemaDefinition`.
//! - `binaryPackedSignCodes` is validated eagerly via `parse_packed_sign_codes`
//!   during resolution even though the raw string is preserved for downstream
//!   codecs.
//! - `binaryFloatRep` may be a static literal or a DFDL expression; when dynamic,
//!   `binary_float_rep` defaults to `BinaryFloatRep::Ieee` as a placeholder while
//!   `binary_float_rep_prop` retains the compiled `DfdlProp::Expression` AST.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Expression Syntax)
//! - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164) (Simple Type Binary Properties)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Properties Specific to Number with Binary Representation)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Packed Decimal Sign Codes)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Properties Specific to Float/Double with Binary Representation)

use alloc::string::String;

use crate::ir::{BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep, DfdlProp};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Parses a `dfdl:binaryFloatRep` literal string into a `BinaryFloatRep` variant.
///
/// Used both at schema-compilation time (via `DfdlProp::parse_with`) and at
/// runtime when evaluating a dynamic `binaryFloatRep` DFDL expression during
/// parsing or unparsing. Leading and trailing whitespace around the enum token
/// is trimmed before matching.
///
/// # Arguments
///
/// * `value` - Raw `binaryFloatRep` property value (`"ieee"` or `"ibm390Hex"`).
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

/// Intermediate resolved properties for DFDL §13.7–§13.8 binary numeric and
/// floating-point representations.
///
/// Produced by `resolve_number_binary` and unpacked into `ResolvedProperties`
/// so numeric/decimal codecs have validated defaults and compiled expressions.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Number with Binary Representation)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Float/Double with Binary Representation)
pub(super) struct NumberBinaryProps {
    /// Wire encoding for binary integers and decimals (`binary`, `packed`, `bcd`, or `ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// Virtual decimal point offset (`0` = no scaling; positive shifts the decimal point left on parse, negative scales up by `10^|n|`).
    pub binary_decimal_virtual_point: i32,
    /// Optional 4-token packed decimal sign-nibble specification (`"pos neg unsigned zero"`).
    pub binary_packed_sign_codes: Option<String>,
    /// Static or placeholder `binaryFloatRep` (`Ieee` when `binary_float_rep_prop` is a dynamic expression).
    pub binary_float_rep: BinaryFloatRep,
    /// Compiled DFDL expression AST when `binaryFloatRep` is dynamic (`None` for constant literals).
    pub binary_float_rep_prop: Option<DfdlProp<BinaryFloatRep>>,
    /// Validation strictness for packed/BCD sign nibbles and unsigned constraints (`lax` or `strict`).
    pub binary_number_check_policy: BinaryNumberCheckPolicy,
}

/// Resolves DFDL §13.7–§13.8 binary numeric and floating-point representation
/// properties from a schema component's `PropertyStore`.
///
/// Looks up each property locally on `store`, falling back to `parent` (scoping/default
/// format store) and then to the DFDL specification default when unset. Validates enum
/// literals, integer scaling factors, packed sign-code syntax, and expression syntax.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` for the element or simple type being resolved.
/// * `parent` - Optional inherited `PropertyStore` (enclosing group, format, or schema default).
///
/// # Returns
///
/// Populated `NumberBinaryProps` with validated static values and any dynamic
/// `binaryFloatRep` expression AST.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `binaryNumberRep` is not `"binary"`, `"packed"`, `"bcd"`, or `"ibm4690Packed"`.
/// - `binaryDecimalVirtualPoint` fails to parse as a signed 32-bit integer (`i32`).
/// - `binaryPackedSignCodes` is present but fails `parse_packed_sign_codes` validation.
/// - `binaryFloatRep` has an invalid literal, unterminated `{`, or invalid XPath expression.
/// - `binaryNumberCheckPolicy` is not `"lax"` or `"strict"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Expression Syntax)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Number with Binary Representation)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryPackedSignCodes`)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
pub(super) fn resolve_number_binary(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<NumberBinaryProps> {
    // §13.7: Resolve `binaryNumberRep` (defaults to "binary" two's-complement/unsigned).
    let bnr_str = store.resolve_property(parent, "binaryNumberRep", "binary");
    let binary_number_rep = match bnr_str {
        "binary" => BinaryNumberRep::Binary,
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        other => {
            // Surface any non-standard binaryNumberRep token as a schema definition error.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryNumberRep'. Must be 'binary', 'packed', 'bcd', or 'ibm4690Packed'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // §13.7: Resolve `binaryDecimalVirtualPoint` (defaults to 0; positive shifts decimal point left, negative scales up by 10^|n|).
    let bdvp_str = store.resolve_property(parent, "binaryDecimalVirtualPoint", "0");
    // Trim whitespace and require a signed integer (`xs:int` / `i32`); reject floats or non-numeric strings.
    let binary_decimal_virtual_point = bdvp_str.trim().parse::<i32>().map_err(|_| {
        DFDLError::sde(dfdl_types::SdeKind::IncompatiblePropertyForType,
            &alloc::format!(
                "Schema Definition Error: Invalid binaryDecimalVirtualPoint property '{}': must be an integer",
                bdvp_str
            ),
        )
    })?;

    // §13.7.1: Inherit optional `binaryPackedSignCodes` without injecting a synthetic default string.
    let binary_packed_sign_codes = store
        .get_property_or_inherited(PropertyKey::BinaryPackedSignCodes, parent)
        .map(String::from);
    // Validate the 4-token nibble specification eagerly at schema compilation time if specified.
    if let Some(ref codes) = binary_packed_sign_codes {
        let _ = dfdl_core::util::parse_packed_sign_codes(Some(codes))?;
    }

    // §13.8: `binaryFloatRep` supports DFDL expressions (`{ ... }`), defaulting to `"ieee"`.
    let bfr_str = store.resolve_property(parent, "binaryFloatRep", "ieee");
    let bfr_prop = DfdlProp::parse_with(bfr_str, parse_binary_float_rep)?;
    // Preserve dynamic expressions in `binary_float_rep_prop` while falling back to `Ieee` statically.
    let (binary_float_rep, binary_float_rep_prop) = match bfr_prop {
        DfdlProp::Constant(rep) => (rep, None),
        expr @ DfdlProp::Expression(_) => (BinaryFloatRep::Ieee, Some(expr)),
    };

    // §13.7: Resolve `binaryNumberCheckPolicy` (defaults to "lax" for permissive sign-nibble handling).
    let bncp_str = store.resolve_property(parent, "binaryNumberCheckPolicy", "lax");
    let binary_number_check_policy = match bncp_str {
        "lax" => BinaryNumberCheckPolicy::Lax,
        "strict" => BinaryNumberCheckPolicy::Strict,
        other => {
            // Reject unrecognized check policy values early during property resolution.
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'binaryNumberCheckPolicy'. Must be 'lax' or 'strict'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Bundle all validated §13.7–§13.8 binary numeric properties for `ResolvedProperties`.
    Ok(NumberBinaryProps {
        binary_number_rep,
        binary_decimal_virtual_point,
        binary_packed_sign_codes,
        binary_float_rep,
        binary_float_rep_prop,
        binary_number_check_policy,
    })
}
