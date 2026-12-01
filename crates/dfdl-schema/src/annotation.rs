//! DFDL Annotation Parsing and Attribute Extractor.
//!
//! Extracts DFDL properties from XML attributes (`dfdl:property="value"`) and
//! annotation elements (`<dfdl:format>`, `<dfdl:element>`, `<dfdl:property>`).

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_xml::Attribute;

/// Extracts DFDL properties from XML element attributes and sets them in a [`PropertyStore`].
pub fn extract_dfdl_attributes(
    attributes: &[Attribute],
    store: &mut PropertyStore,
) -> DFDLResult<()> {
    extract_dfdl_attributes_for_element(attributes, store, None)
}

/// Extracts DFDL properties from XML element attributes and checks for valid attribute syntax on XSD components.
pub fn extract_dfdl_attributes_for_element(
    attributes: &[Attribute],
    store: &mut PropertyStore,
    xsd_elem_name: Option<&str>,
) -> DFDLResult<()> {
    let mut dummy = alloc::vec::Vec::new();
    extract_dfdl_attributes_collecting(attributes, store, xsd_elem_name, &mut dummy, false)
}

/// Extracts DFDL properties while optionally accumulating XSD schema-validation errors into `errors`.
pub fn extract_dfdl_attributes_collecting(
    attributes: &[Attribute],
    store: &mut PropertyStore,
    xsd_elem_name: Option<&str>,
    errors: &mut alloc::vec::Vec<alloc::string::String>,
    defer_errors: bool,
) -> DFDLResult<()> {
    let check_dfdl_enum = |key: &str,
                           val: &str,
                           errs: &mut alloc::vec::Vec<alloc::string::String>|
     -> DFDLResult<()> {
        let trimmed = val.trim();
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            return Ok(());
        }
        if key == "documentFinalTerminatorCanBeMissing"
            && !matches!(trimmed, "yes" | "no" | "true" | "false")
        {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[yes, no]' for property 'documentFinalTerminatorCanBeMissing'",
                val
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if key == "calendarTimeZone" && val.contains(' ') {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not valid with respect to its type, 'CalendarTimeZoneType'",
                val
            );
            if defer_errors {
                errs.push(msg);
                return Ok(());
            }
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if !defer_errors {
            return Ok(());
        }
        let msg_opt = match key {
            "byteOrder" if !matches!(trimmed, "bigEndian" | "littleEndian") => Some(alloc::format!(
                "Schema Definition Error: Unknown value for byteOrder property: {}",
                val
            )),
            "occursCountKind"
                if !matches!(
                    trimmed,
                    "fixed" | "implicit" | "parsed" | "expression" | "stopValue"
                ) =>
            {
                Some(alloc::format!(
                    "Schema Definition Error: Unknown value for occursCountKind property: {}",
                    val
                ))
            }
            "alignmentUnits" if !matches!(trimmed, "bits" | "bytes") => Some(alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[bits, bytes]' (It must be a value from the enumeration). Unknown value for alignmentUnits property: {}",
                val, val
            )),
            _ => None,
        };
        if let Some(m) = msg_opt {
            errs.push(m);
        }
        Ok(())
    };

    for attr in attributes {
        let prefix = attr.name.prefix.unwrap_or("");
        let local = attr.name.local_name;

        if prefix == "xmlns" || local == "xmlns" {
            continue;
        }

        if prefix == "dfdl" || prefix == "dfdlx" || prefix == "daf" {
            if local == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            if prefix == "daf" && local == "parseUnparsePolicy" {
                let _ = store.set_property("__dfdl_daf_parse_unparse_policy_warn", "true");
            }
            check_dfdl_enum(local, &attr.value, errors)?;
            store.set_property(local, &attr.value)?;
        } else if let Some(key) = local
            .strip_prefix("dfdl:")
            .or_else(|| local.strip_prefix("dfdlx:"))
            .or_else(|| local.strip_prefix("daf:"))
        {
            if key == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            if local.starts_with("daf:") && key == "parseUnparsePolicy" {
                let _ = store.set_property("__dfdl_daf_parse_unparse_policy_warn", "true");
            }
            check_dfdl_enum(key, &attr.value, errors)?;
            store.set_property(key, &attr.value)?;
        } else if let Some(elem_name) = xsd_elem_name {
            if elem_name == "xs:sequence"
                && matches!(local, "minOccurs" | "maxOccurs")
                && (prefix.is_empty() || prefix == "xs" || prefix == "xsd")
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' cannot appear in element 'xs:sequence'",
                    local
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if prefix.is_empty() && !is_allowed_xsd_attribute(elem_name, local) {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' is not allowed to appear in element '{}'",
                    local, elem_name
                );
                if defer_errors {
                    errors.push(msg);
                } else {
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        } else {
            if prefix.is_empty() && is_known_xsd_attribute(local) && local != "ref" {
                continue;
            }
            if local == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            check_dfdl_enum(local, &attr.value, errors)?;
            store.set_property(local, &attr.value)?;
        }
    }
    Ok(())
}

/// Checks whether an unprefixed XSD attribute is permitted on `elem_name`.
///
/// Per W3C XML Schema 1.0 Part 1 §3.15.2, `version`, `blockDefault`, and `finalDefault`
/// are valid unprefixed attributes on `<xs:schema>`, whereas component-level elements
/// (`xs:element`, `xs:sequence`, `xs:choice`, `xs:group`) only allow standard XSD
/// component attributes.
fn is_allowed_xsd_attribute(elem_name: &str, attr_name: &str) -> bool {
    is_known_xsd_attribute(attr_name)
        || (elem_name == "xs:schema"
            && matches!(attr_name, "version" | "blockDefault" | "finalDefault"))
}

fn is_known_xsd_attribute(name: &str) -> bool {
    matches!(
        name,
        "name"
            | "type"
            | "ref"
            | "minOccurs"
            | "maxOccurs"
            | "nillable"
            | "default"
            | "fixed"
            | "form"
            | "block"
            | "final"
            | "abstract"
            | "substitutionGroup"
            | "schemaLocation"
            | "namespace"
            | "processContents"
            | "elementFormDefault"
            | "attributeFormDefault"
            | "targetNamespace"
            | "base"
            | "id"
            | "use"
            | "itemType"
            | "memberTypes"
            | "mixed"
            | "value"
            | "source"
            | "test"
            | "testKind"
            | "message"
            | "testPattern"
    )
}

/// Parses a `<dfdl:property name="..." ...>` string value.
pub fn parse_property_element(
    name_attr: Option<&str>,
    value_text: &str,
    store: &mut PropertyStore,
) -> DFDLResult<()> {
    let key = name_attr.ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Missing 'name' attribute in <dfdl:property>",
        )
    })?;
    if key == "ref" {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: 'ref' is not a valid value for dfdl:property name. The ref property may only be specified as an attribute or in short form (DFDL-7-016R).",
        ));
    }
    store.set_property(key, value_text)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use alloc::borrow::Cow;
    use dfdl_core::types::SourceLocation;
    use dfdl_xml::QNameRef;

    fn make_attr<'a>(prefix: Option<&'a str>, local: &'a str, val: &'a str) -> Attribute<'a> {
        Attribute {
            name: QNameRef {
                prefix,
                local_name: local,
                namespace: None,
            },
            value: Cow::Borrowed(val),
            location: SourceLocation::at_offset(0),
        }
    }

    /// Verifies attribute extraction from dfdl/dfdlx/daf prefixes, xmlns skipping, and element validation.
    #[test]
    fn test_extract_dfdl_attributes() {
        let attrs = alloc::vec![
            make_attr(Some("xmlns"), "dfdl", "http://example.com"),
            make_attr(None, "xmlns", "http://example.com"),
            make_attr(Some("dfdl"), "initiator", "["),
            make_attr(Some("dfdlx"), "repType", "xs:int"),
            make_attr(Some("daf"), "suppressSchemaDefinitionWarnings", "all"),
            make_attr(None, "dfdl:terminator", "]"),
            make_attr(None, "dfdlx:choiceBranchKey", "1"),
            make_attr(None, "daf:parseUnparsePolicy", "parseOnly"),
            make_attr(None, "name", "myElem"),
        ];

        let mut store = PropertyStore::new();
        assert!(extract_dfdl_attributes(&attrs, &mut store).is_ok());
        assert_eq!(store.get_property("initiator"), Some("["));
        assert_eq!(store.get_property("terminator"), Some("]"));
        assert_eq!(store.get_property("repType"), Some("xs:int"));

        // With xsd_elem_name: invalid unknown attribute returns error
        let bad_attrs = alloc::vec![make_attr(None, "unauthorizedAttr", "val")];
        let mut store_bad = PropertyStore::new();
        let err = extract_dfdl_attributes_for_element(&bad_attrs, &mut store_bad, Some("element"));
        assert!(matches!(err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // W3C XSD 1.0 §3.15.2: 'version', 'blockDefault', and 'finalDefault' are valid on xs:schema
        // without leaking into DFDL PropertyStore, and rejected on xs:element.
        let schema_attrs = alloc::vec![
            make_attr(None, "version", "1.0"),
            make_attr(None, "blockDefault", "#all"),
            make_attr(None, "finalDefault", "restriction"),
        ];
        let mut store_schema = PropertyStore::new();
        assert!(extract_dfdl_attributes_for_element(
            &schema_attrs,
            &mut store_schema,
            Some("xs:schema"),
        )
        .is_ok());
        assert!(store_schema.get_property("version").is_none());

        let mut store_elem = PropertyStore::new();
        let elem_ver_err = extract_dfdl_attributes_for_element(
            &[make_attr(None, "version", "1.0")],
            &mut store_elem,
            Some("xs:element"),
        );
        assert!(matches!(elem_ver_err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies parse_property_element error handling and valid property setting.
    #[test]
    fn test_parse_property_element() {
        let mut store = PropertyStore::new();

        // Missing name attribute
        let err_missing = parse_property_element(None, "val", &mut store);
        assert!(matches!(err_missing, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Prohibited 'ref' name per DFDL-7-016R
        let err_ref = parse_property_element(Some("ref"), "val", &mut store);
        assert!(matches!(err_ref, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Valid property setting
        assert!(parse_property_element(Some("separator"), ",", &mut store).is_ok());
        assert_eq!(store.get_property("separator"), Some(","));
    }
}

