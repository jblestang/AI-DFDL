//! Compile-time embedded Apache Daffodil general-format schemas.
//!
//! Separated from the `SchemaResolver` trait and in-memory adapters so `#![no_std]`
//! embedded XML assets stay isolated from resolver abstractions.

/// Compile-time embedded Apache Daffodil `DFDLGeneralFormat.dfdl.xsd` definition.
///
/// Defines `<dfdl:defineFormat name="GeneralFormat">` extending `GeneralFormatBase` with
/// `emptyElementParsePolicy="treatAsEmpty"`, allowing standard Daffodil schemas to compile in
/// `#![no_std]` environments without bundling external JAR or filesystem resources.
pub const BUILTIN_GENERAL_FORMAT_XSD: &str =
    include_str!("../../assets/DFDLGeneralFormat.dfdl.xsd");

/// Compile-time embedded Apache Daffodil `DFDLGeneralFormatBase.dfdl.xsd` definition.
///
/// Defines `<dfdl:defineFormat name="GeneralFormatBase">` supplying Daffodil's baseline default
/// DFDL property set (text encoding `US-ASCII`, `bigEndian`, `alignment="1"`, etc.).
pub const BUILTIN_GENERAL_FORMAT_BASE_XSD: &str =
    include_str!("../../assets/DFDLGeneralFormatBase.dfdl.xsd");

/// Resolves Apache Daffodil built-in `DFDLGeneralFormat*.dfdl.xsd` schema paths by suffix.
///
/// Matches classpath-style paths (such as `/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd`)
/// as well as bare filenames (`DFDLGeneralFormat.dfdl.xsd` / `DFDLGeneralFormatBase.dfdl.xsd`).
///
/// # Arguments
///
/// - `location`: `schemaLocation` string to inspect.
///
/// # Returns
///
/// `Some(xml)` pointing to `BUILTIN_GENERAL_FORMAT_XSD` or `BUILTIN_GENERAL_FORMAT_BASE_XSD`
/// when `location` ends with the corresponding filename, or `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`<dfdl:format>` and `<dfdl:defineFormat>`)
#[must_use]
pub fn resolve_builtin_schema(location: &str) -> Option<&'static str> {
    // Match `DFDLGeneralFormat.dfdl.xsd` before general fallback (must not match `*Base.dfdl.xsd`).
    if location.ends_with("DFDLGeneralFormat.dfdl.xsd") {
        Some(BUILTIN_GENERAL_FORMAT_XSD)
    // Match `DFDLGeneralFormatBase.dfdl.xsd` (included by `DFDLGeneralFormat.dfdl.xsd` or directly).
    } else if location.ends_with("DFDLGeneralFormatBase.dfdl.xsd") {
        Some(BUILTIN_GENERAL_FORMAT_BASE_XSD)
    } else {
        // Unrecognized location: caller should try custom resolvers or report unresolved schema.
        None
    }
}
