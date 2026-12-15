//! DFDL Annotation Parsing and Attribute Extractor.
//!
//! Extracts DFDL properties from XML attributes (`dfdl:property="value"`) and
//! annotation elements (`<dfdl:format>`, `<dfdl:element>`, `<dfdl:property>`).
//!
//! Normative reference: [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070), [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090).

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::properties::{PropertyKey, PropertyNamespace};
use dfdl_core::expr::PropertyStore;
use dfdl_xml::Attribute;

/// Returns `true` if `s` is a valid XML `NCName` (non-empty, no colons/whitespace, valid start char).
pub(crate) fn is_valid_xml_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first == ':' || !(first.is_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c != ':' && (c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
}

/// Standard OGF and legacy internal DFDL namespace URIs.
pub(crate) fn is_dfdl_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        Some(uri) => {
            uri == "http://www.ogf.org/dfdl/dfdl-1.0/" || uri == "http://www.dfdl.org/7793"
        }
        None => prefix == Some("dfdl"),
    }
}

/// DFDLX extension namespace URIs (OGF extensions and Daffodil extensions).
pub(crate) fn is_dfdlx_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        Some(uri) => {
            uri == "http://www.ogf.org/dfdl/dfdl-1.0/extensions"
                || uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
        }
        None => prefix == Some("dfdlx"),
    }
}

/// Daffodil extension (`daf`) namespace URIs.
pub(crate) fn is_daf_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        Some(uri) => {
            uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
                || uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int"
        }
        None => prefix == Some("daf"),
    }
}

/// Matches any recognized DFDL, DFDLX, or DAF namespace (falling back to prefix only when `ns.is_none()`).
pub(crate) fn is_any_dfdl_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    is_dfdl_ns(ns, prefix) || is_dfdlx_ns(ns, prefix) || is_daf_ns(ns, prefix)
}

/// Returns `true` if `key` is a recognized OGF DFDL v1.0 property name (unprefixed),
/// delegating to [`PropertyKey::namespace`] plus annotation-only/legacy aliases (`ref`, `separatorPolicy`, `textNumberBase`).
pub(crate) fn is_known_dfdl_property(key: &str) -> bool {
    matches!(key, "ref" | "separatorPolicy" | "textNumberBase")
        || matches!(
            PropertyKey::parse(key).map(|k| k.namespace()),
            Some(PropertyNamespace::Dfdl | PropertyNamespace::DfdlOrExtension)
        )
}

/// Returns `true` if `key` is a recognized `dfdlx:` or `daf:` extension property name.
pub(crate) fn is_known_ext_property(key: &str) -> bool {
    matches!(
        PropertyKey::parse(key).map(|k| k.namespace()),
        Some(PropertyNamespace::Extension | PropertyNamespace::DfdlOrExtension)
    )
}

/// Validates that `key` is a recognized DFDL property (or extension property when `is_ext` is true).
pub(crate) fn validate_known_property_name(
    key: &str,
    is_ext: bool,
    errors: &mut alloc::vec::Vec<alloc::string::String>,
    defer_errors: bool,
) -> DFDLResult<()> {
    let valid = if is_ext {
        is_known_ext_property(key) || is_known_dfdl_property(key)
    } else {
        is_known_dfdl_property(key)
    };
    if !valid {
        let msg = alloc::format!("Schema Definition Error: Unknown DFDL property '{}'", key);
        if defer_errors {
            errors.push(msg);
        } else {
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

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
        let trimmed = match dfdl_core::expr::PropertySyntax::parse(val) {
            dfdl_core::expr::PropertySyntax::Expression(_) => return Ok(()),
            dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => u,
        };
        if key == "documentFinalTerminatorCanBeMissing" && !matches!(trimmed, "yes" | "no") {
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

        if is_any_dfdl_ns(attr.name.namespace.as_deref(), attr.name.prefix) {
            if matches!(
                xsd_elem_name,
                Some("xs:schema" | "xs:restriction" | "restriction" | "xs:complexType" | "complexType")
            ) {
                let msg = alloc::format!(
                    "Schema Definition Error: Short-form DFDL property '{}' is not allowed on '{}'",
                    local,
                    xsd_elem_name.unwrap_or("")
                );
                if defer_errors && xsd_elem_name == Some("xs:schema") {
                    errors.push(msg);
                    continue;
                }
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let is_legacy_7793 = attr.name.namespace.as_deref() == Some("http://www.dfdl.org/7793");
            let is_ext = is_dfdlx_ns(attr.name.namespace.as_deref(), attr.name.prefix)
                || is_daf_ns(attr.name.namespace.as_deref(), attr.name.prefix);
            if !(is_legacy_7793 && matches!(local, "assert" | "discriminator" | "textPadChar")) {
                validate_known_property_name(local, is_ext, errors, defer_errors)?;
            }
            if local == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            if is_daf_ns(attr.name.namespace.as_deref(), attr.name.prefix) && local == "parseUnparsePolicy" {
                store.meta_mut().daf_parse_unparse_policy_warn = true;
            }
            let normalized_local = if is_legacy_7793 && local == "textPadChar" {
                "textStringPadCharacter"
            } else {
                local
            };
            check_dfdl_enum(normalized_local, &attr.value, errors)?;
            store.set_property(normalized_local, &attr.value)?;
        } else if let Some(key) = local
            .strip_prefix("dfdl:")
            .or_else(|| local.strip_prefix("dfdlx:"))
            .or_else(|| local.strip_prefix("daf:"))
        {
            if matches!(
                xsd_elem_name,
                Some("xs:schema" | "xs:restriction" | "restriction" | "xs:complexType" | "complexType")
            ) {
                let msg = alloc::format!(
                    "Schema Definition Error: Short-form DFDL property '{}' is not allowed on '{}'",
                    key,
                    xsd_elem_name.unwrap_or("")
                );
                if defer_errors && xsd_elem_name == Some("xs:schema") {
                    errors.push(msg);
                    continue;
                }
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let is_ext = local.starts_with("dfdlx:") || local.starts_with("daf:");
            validate_known_property_name(key, is_ext, errors, defer_errors)?;
            if key == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            if local.starts_with("daf:") && key == "parseUnparsePolicy" {
                store.meta_mut().daf_parse_unparse_policy_warn = true;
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
            if !prefix.is_empty() && prefix != "xml" {
                let msg = alloc::format!(
                    "Schema Definition Error: Foreign-namespace attribute '{}:{}' is not allowed on DFDL annotation element",
                    prefix, local
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if prefix.is_empty() && is_known_xsd_attribute(local) && local != "ref" {
                continue;
            }
            validate_known_property_name(local, false, errors, defer_errors)?;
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
    match elem_name {
        "xs:schema" => matches!(
            attr_name,
            "targetNamespace"
                | "elementFormDefault"
                | "attributeFormDefault"
                | "version"
                | "id"
                | "lang"
        ),
        "xs:element" | "element" => matches!(
            attr_name,
            "name"
                | "ref"
                | "type"
                | "minOccurs"
                | "maxOccurs"
                | "nillable"
                | "default"
                | "fixed"
                | "form"
                | "id"
        ),
        "xs:sequence" | "sequence" | "xs:choice" | "choice" => {
            matches!(attr_name, "id" | "minOccurs" | "maxOccurs")
        }
        "xs:group" | "group" => {
            matches!(attr_name, "name" | "ref" | "minOccurs" | "maxOccurs" | "id")
        }
        "xs:complexType" | "complexType" => matches!(attr_name, "name" | "mixed" | "id"),
        "xs:simpleType" | "simpleType" => matches!(attr_name, "name" | "id"),
        "xs:restriction" | "restriction" => matches!(attr_name, "base" | "id"),
        "xs:union" | "union" => matches!(attr_name, "memberTypes" | "id"),
        "xs:include" | "include" => matches!(attr_name, "schemaLocation" | "id"),
        "xs:import" | "import" => matches!(attr_name, "namespace" | "schemaLocation" | "id"),
        "xs:annotation" | "annotation" => attr_name == "id",
        "xs:appinfo" | "appinfo" => matches!(attr_name, "source" | "id"),
        _ => is_known_xsd_attribute(attr_name),
    }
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
            | "schemaLocation"
            | "namespace"
            | "elementFormDefault"
            | "attributeFormDefault"
            | "targetNamespace"
            | "base"
            | "id"
            | "itemType"
            | "memberTypes"
            | "mixed"
            | "value"
            | "source"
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

        // DFDL §5.1 Table 2: 'version' is permitted on xs:schema (not on xs:element),
        // while excluded W3C XSD attributes (blockDefault, finalDefault, abstract) are rejected.
        let schema_attrs = alloc::vec![make_attr(None, "version", "1.0")];
        let mut store_schema = PropertyStore::new();
        assert!(extract_dfdl_attributes_for_element(
            &schema_attrs,
            &mut store_schema,
            Some("xs:schema"),
        )
        .is_ok());
        assert!(store_schema.get_property("version").is_none());

        for excluded in ["blockDefault", "finalDefault", "abstract"] {
            let mut st = PropertyStore::new();
            let err = extract_dfdl_attributes_for_element(
                &[make_attr(None, excluded, "all")],
                &mut st,
                Some("xs:schema"),
            );
            assert!(matches!(err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
        }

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

    #[test]
    fn test_escape_character_policy_and_internal_keys_validation() {
        assert!(is_known_dfdl_property("escapeCharacterPolicy"));
        assert!(is_known_dfdl_property("separatorPolicy"));
        assert!(is_known_dfdl_property("textNumberBase"));
        assert!(is_known_dfdl_property("ref"));
        assert!(!is_known_dfdl_property("alignmentKind"));
        assert!(is_known_ext_property("alignmentKind"));
        assert!(is_known_ext_property("choiceBranchKeyRanges"));
        assert!(!is_known_dfdl_property("minOccurs"));
        assert!(!is_known_dfdl_property("maxOccurs"));
        assert!(!is_known_dfdl_property("enumeration"));

        let mut errs = alloc::vec::Vec::new();
        assert!(validate_known_property_name("escapeCharacterPolicy", false, &mut errs, false).is_ok());
        assert!(validate_known_property_name("minOccurs", false, &mut errs, false).is_err());
        assert!(validate_known_property_name("alignmentKind", false, &mut errs, false).is_err());
        assert!(validate_known_property_name("alignmentKind", true, &mut errs, false).is_ok());
        assert!(validate_known_property_name("__dfdl_element_ref", false, &mut errs, false).is_err());
        assert!(validate_known_property_name("__dfdl_element_ref", true, &mut errs, false).is_err());
    }
}

