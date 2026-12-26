//! DFDL Annotation Parsing and Attribute Extractor.
//!
//! Extracts DFDL properties from XML attributes (short-form `dfdl:property="value"` on XSD
//! components and attribute-form on annotation elements such as `<dfdl:format>`,
//! `<dfdl:element>`, `<dfdl:sequence>`, `<dfdl:choice>`) as well as element-form
//! `<dfdl:property name="...">value</dfdl:property>` declarations.
//!
//! # Architecture Role
//!
//! This module acts as the lexical boundary between raw XML attribute/element slices from
//! `dfdl-xml` (`Attribute`) and the typed/string-backed `PropertyStore` in `dfdl-core`.
//! Before schema compilation resolves inheritance and format-reference (`ref`) chains, this
//! module enforces:
//! - XML namespace recognition for standard DFDL (`dfdl:`), extension (`dfdlx:`), and Apache
//!   Daffodil (`daf:`) namespaces, with prefix-only fallback when namespace URIs are absent.
//! - Property name allowlisting via `PropertyKey::parse` and legacy/annotation-only aliases.
//! - Short-form placement rules (forbidding `dfdl:*` properties on `xs:schema`,
//!   `xs:restriction`, and `xs:complexType`).
//! - DFDL XML Schema subset attribute allowlisting on XSD components (e.g. rejecting
//!   `minOccurs`/`maxOccurs` on `xs:sequence` and excluded XSD attributes like `blockDefault`).
//! - Early enumeration/facet checks for literal property values while skipping runtime
//!   DFDL expressions (`{ ... }`).
//!
//! # Key Invariants
//!
//! - Namespace declarations (`xmlns` and `xmlns:*`) are always ignored and never stored.
//! - When an attribute carries an explicit XML namespace URI (`Some(uri)`), namespace
//!   classification inspects the URI rather than the lexical prefix; prefix matching is only
//!   used when `namespace` is `None` or encoded literally in `local_name` (`"dfdl:foo"`).
//! - Both immediate (`defer_errors = false`) and deferred (`defer_errors = true`) diagnostic
//!   modes are supported so schema parsers can either fail fast or aggregate multiple errors.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XML Schema subset)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) (Annotation syntax)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property syntax)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`<dfdl:format>`)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`<dfdl:property>`)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

extern crate alloc;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::properties::{PropertyKey, PropertyNamespace};
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::Attribute;

/// Returns `true` if `s` is a valid XML `NCName` (non-empty, no colons/whitespace, valid start char).
///
/// Uses Rust's Unicode character predicates (`is_alphabetic` for the start character and
/// `is_alphanumeric` for continuation characters, plus `'_'`, `'-'`, `'.'`) as a
/// lightweight check that rejects empty strings, colons (`':'`), and whitespace.
///
/// # Arguments
///
/// * `s` - Candidate XML local name, element name, or DFDL identifier to validate.
///
/// # Returns
///
/// `true` when `s` is non-empty, starts with an alphabetic character or `'_'`, contains no
/// `':'` characters, and uses only alphanumeric characters or `'_'`, `'-'`, `'.'` thereafter.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (`NCName` production)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
pub(crate) fn is_valid_xml_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    // Reject empty strings immediately since an NCName requires at least one start character.
    let Some(first) = chars.next() else {
        return false;
    };
    // First character must be a valid NameStartChar (alphabetic or '_') and never ':'.
    if first == ':' || !(first.is_alphabetic() || first == '_') {
        return false;
    }
    // Subsequent characters may include digits, '-', and '.' in addition to alphabetic/'_'.
    chars.all(|c| c != ':' && (c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
}

/// Returns `true` if the resolved namespace URI or fallback prefix identifies the DFDL namespace.
///
/// Matches the normative OGF DFDL 1.0 namespace (`http://www.ogf.org/dfdl/dfdl-1.0/`) and
/// the legacy pre-standardization URI (`http://www.dfdl.org/7793`). When `ns` is `Some`,
/// classification is strictly URI-based regardless of lexical prefix; when `ns` is `None`,
/// it falls back to matching `prefix == Some("dfdl")`.
///
/// # Arguments
///
/// * `ns` - Resolved XML namespace URI if namespace processing was performed.
/// * `prefix` - Lexical XML prefix (used only when `ns` is `None`).
///
/// # Returns
///
/// `true` if the name belongs to a recognized core DFDL namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
pub(crate) fn is_dfdl_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        // Authoritative URI match when XML namespace resolution succeeded.
        Some(uri) => {
            uri == "http://www.ogf.org/dfdl/dfdl-1.0/" || uri == "http://www.dfdl.org/7793"
        }
        // Fallback for namespace-unaware attribute inputs or unit tests.
        None => prefix == Some("dfdl"),
    }
}

/// Returns `true` if the namespace URI or fallback prefix identifies a DFDLX extension namespace.
///
/// Recognizes both the OGF DFDL 1.0 extensions URI (`http://www.ogf.org/dfdl/dfdl-1.0/extensions`)
/// and Apache Daffodil's 2018 extension URN (`urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext`).
/// When `ns` is `None`, falls back to checking `prefix == Some("dfdlx")`.
///
/// # Arguments
///
/// * `ns` - Resolved XML namespace URI if available.
/// * `prefix` - Lexical XML prefix (used only when `ns` is `None`).
///
/// # Returns
///
/// `true` if the name belongs to a recognized `dfdlx:` extension namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
pub(crate) fn is_dfdlx_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        // Match OGF standard extensions URI or Daffodil's 2018 extension URN.
        Some(uri) => {
            uri == "http://www.ogf.org/dfdl/dfdl-1.0/extensions"
                || uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
        }
        // Fallback to lexical prefix when no namespace URI was bound.
        None => prefix == Some("dfdlx"),
    }
}

/// Returns `true` if the namespace URI or fallback prefix identifies an Apache Daffodil (`daf`) namespace.
///
/// Matches Daffodil's 2018 extension URN (`urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext`)
/// and internal URN (`urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int`). Note that the
/// `2018:ext` URN overlaps with `is_dfdlx_ns` because Daffodil schemas bind either `dfdlx:` or
/// `daf:` to it. When `ns` is `None`, falls back to `prefix == Some("daf")`.
///
/// # Arguments
///
/// * `ns` - Resolved XML namespace URI if available.
/// * `prefix` - Lexical XML prefix (used only when `ns` is `None`).
///
/// # Returns
///
/// `true` if the name belongs to a recognized Daffodil (`daf:`) namespace.
pub(crate) fn is_daf_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    match ns {
        // Daffodil uses both `:ext` and `:int` URNs under its 2018 namespace root.
        Some(uri) => {
            uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
                || uri == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:int"
        }
        // Fallback to lexical prefix when namespace resolution is unavailable.
        None => prefix == Some("daf"),
    }
}

/// Matches any recognized DFDL, DFDLX, or DAF namespace (falling back to prefix only when `ns.is_none()`).
///
/// Combines `is_dfdl_ns`, `is_dfdlx_ns`, and `is_daf_ns` into a single predicate to decide
/// whether an XML attribute should be parsed and validated as a DFDL property.
///
/// # Arguments
///
/// * `ns` - Resolved XML namespace URI if available.
/// * `prefix` - Lexical XML prefix (used only when `ns` is `None`).
///
/// # Returns
///
/// `true` if the attribute belongs to any supported DFDL or extension namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
pub(crate) fn is_any_dfdl_ns(ns: Option<&str>, prefix: Option<&str>) -> bool {
    is_dfdl_ns(ns, prefix) || is_dfdlx_ns(ns, prefix) || is_daf_ns(ns, prefix)
}

/// Returns `true` if `key` is a recognized OGF DFDL v1.0 property name (unprefixed).
///
/// Delegates to `PropertyKey::namespace` to accept `PropertyNamespace::Dfdl` and
/// `PropertyNamespace::DfdlOrExtension`, while explicitly accepting annotation-only and
/// legacy aliases (`ref`, `separatorPolicy`, `textNumberBase`). Extension-only keys
/// (`PropertyNamespace::Extension`) and XSD-internal keys (`PropertyNamespace::XsdInternal`)
/// return `false`.
///
/// # Arguments
///
/// * `key` - Unprefixed candidate DFDL property name.
///
/// # Returns
///
/// `true` if `key` is valid in the standard `dfdl:` namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
pub(crate) fn is_known_dfdl_property(key: &str) -> bool {
    // Allow `ref` (used by annotation elements like <dfdl:format ref="..."/>) and legacy aliases.
    matches!(key, "ref" | "separatorPolicy" | "textNumberBase")
        || matches!(
            PropertyKey::parse(key).map(|k| k.namespace()),
            Some(PropertyNamespace::Dfdl | PropertyNamespace::DfdlOrExtension)
        )
}

/// Returns `true` if `key` is a recognized `dfdlx:` or `daf:` extension property name.
///
/// Checks `PropertyKey::parse` for `PropertyNamespace::Extension` or
/// `PropertyNamespace::DfdlOrExtension` (e.g. `repType`, `alignmentKind`,
/// `choiceBranchKeyRanges`, `emptyElementParsePolicy`).
///
/// # Arguments
///
/// * `key` - Unprefixed candidate extension property name.
///
/// # Returns
///
/// `true` if `key` is valid as a DFDL extension property.
pub(crate) fn is_known_ext_property(key: &str) -> bool {
    matches!(
        PropertyKey::parse(key).map(|k| k.namespace()),
        Some(PropertyNamespace::Extension | PropertyNamespace::DfdlOrExtension)
    )
}

/// Validates that `key` is a recognized DFDL property (or extension property when `is_ext` is `true`).
///
/// When `is_ext` is `true`, both extension-namespaced and standard DFDL property names are
/// accepted; when `is_ext` is `false`, only standard DFDL property names (from
/// `is_known_dfdl_property`) pass. Unknown keys (including internal synthetic keys like
/// `__dfdl_element_ref` or XSD-only attributes like `minOccurs`) produce a
/// `SchemaDefinition` error.
///
/// # Arguments
///
/// * `key` - Unprefixed property name to validate.
/// * `is_ext` - `true` when the attribute was declared in a `dfdlx:` or `daf:` namespace.
/// * `errors` - Diagnostic accumulator used when `defer_errors` is `true`.
/// * `defer_errors` - When `true`, pushes errors into `errors` and returns `Ok(())`; when
///   `false`, returns `Err` immediately on the first unknown property.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `key` is unrecognized and `defer_errors` is `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
pub(crate) fn validate_known_property_name(
    key: &str,
    is_ext: bool,
    errors: &mut alloc::vec::Vec<alloc::string::String>,
    defer_errors: bool,
) -> DFDLResult<()> {
    // Extension namespaces may carry extension properties or standard DFDL properties.
    let valid = if is_ext {
        is_known_ext_property(key) || is_known_dfdl_property(key)
    } else {
        is_known_dfdl_property(key)
    };
    if !valid {
        let msg = alloc::format!("Schema Definition Error: Unknown DFDL property '{}'", key);
        if defer_errors {
            // Accumulate error for multi-error schema reporting without aborting extraction.
            errors.push(msg);
        } else {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    }
    Ok(())
}

/// Extracts DFDL properties from XML element attributes and sets them in a `PropertyStore`.
///
/// Intended for DFDL annotation elements (`<dfdl:format>`, `<dfdl:element>`,
/// `<dfdl:sequence>`, `<dfdl:choice>`, etc.) where unprefixed attributes are interpreted
/// as DFDL property names rather than XSD component attributes. Delegates to
/// `extract_dfdl_attributes_for_element` with `xsd_elem_name = None`.
///
/// # Arguments
///
/// * `attributes` - Slice of parsed XML attributes from the DFDL annotation element.
/// * `store` - Destination `PropertyStore` populated with validated properties.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any attribute has a foreign namespace, an
/// unknown DFDL property name, an empty `encoding`, or an invalid literal enumeration value.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
pub fn extract_dfdl_attributes(
    attributes: &[Attribute],
    store: &mut PropertyStore,
) -> DFDLResult<()> {
    extract_dfdl_attributes_for_element(attributes, store, None)
}

/// Extracts DFDL properties from XML element attributes and checks for valid attribute syntax on XSD components.
///
/// Convenience wrapper around `extract_dfdl_attributes_collecting` that operates in fail-fast
/// mode (`defer_errors = false`). When `xsd_elem_name` is `Some`, both short-form DFDL
/// attributes (`dfdl:*`) and XSD structural attributes are validated against the host
/// element's rules.
///
/// # Arguments
///
/// * `attributes` - Slice of parsed XML attributes on the element.
/// * `store` - Destination `PropertyStore` populated with extracted DFDL properties.
/// * `xsd_elem_name` - `Some(name)` when validating an XSD component (e.g. `"xs:element"`,
///   `"xs:schema"`), or `None` when validating a DFDL annotation element.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on the first invalid attribute, disallowed
/// short-form property placement, unknown property name, or invalid property value.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
pub fn extract_dfdl_attributes_for_element(
    attributes: &[Attribute],
    store: &mut PropertyStore,
    xsd_elem_name: Option<&str>,
) -> DFDLResult<()> {
    let mut dummy = alloc::vec::Vec::new();
    extract_dfdl_attributes_collecting(attributes, store, xsd_elem_name, &mut dummy, false)
}

/// Extracts DFDL properties while optionally accumulating XSD schema-validation errors into `errors`.
///
/// Processes every XML attribute in `attributes` according to the element context:
/// 1. Skips `xmlns` and `xmlns:*` namespace declarations.
/// 2. Attributes in a recognized DFDL/DFDLX/DAF namespace (resolved via `is_any_dfdl_ns` or
///    via literal `"dfdl:"`/`"dfdlx:"`/`"daf:"` prefix in `local_name`) are checked for valid
///    short-form host placement, validated against known property names, guarded against empty
///    `encoding`, checked for literal enumeration validity, and inserted into `store`.
/// 3. Non-DFDL attributes on an XSD component (`xsd_elem_name.is_some()`) are checked against
///    the DFDL XML Schema subset (including rejecting `minOccurs`/`maxOccurs` on `xs:sequence`
///    and rejecting unknown unprefixed attributes).
/// 4. Non-DFDL attributes on a DFDL annotation element (`xsd_elem_name.is_none()`) reject
///    foreign-namespace prefixes (anything other than `""` or `"xml"`), skip XSD-only
///    unprefixed attributes (except `"ref"`), and treat remaining unprefixed attributes as
///    attribute-form DFDL properties.
///
/// # Arguments
///
/// * `attributes` - Slice of parsed XML attributes to inspect.
/// * `store` - Destination `PropertyStore` receiving normalized property name/value pairs.
/// * `xsd_elem_name` - Optional XSD element tag name (`Some("xs:element")`, etc.) enabling
///   short-form placement checks and XSD attribute validation; `None` for DFDL annotation tags.
/// * `errors` - Output buffer receiving formatted `Schema Definition Error` strings when
///   `defer_errors` is `true`.
/// * `defer_errors` - Controls whether recoverable schema diagnostics are queued into `errors`
///   or returned immediately as `Err`. Note that some severe errors (such as empty `encoding`,
///   invalid `documentFinalTerminatorCanBeMissing`, `minOccurs`/`maxOccurs` on `xs:sequence`,
///   and foreign-namespace attributes on DFDL annotations) always fail immediately.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on immediate validation failures or if
/// `PropertyStore::set_property` rejects a property assignment.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`encoding`)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`alignmentUnits`)
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`byteOrder`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`documentFinalTerminatorCanBeMissing`)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarTimeZone`)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (`occursCountKind`)
pub fn extract_dfdl_attributes_collecting(
    attributes: &[Attribute],
    store: &mut PropertyStore,
    xsd_elem_name: Option<&str>,
    errors: &mut alloc::vec::Vec<alloc::string::String>,
    defer_errors: bool,
) -> DFDLResult<()> {
    // Validate literal enumeration/value constraints for select DFDL properties before storing.
    let check_dfdl_enum = |key: &str,
                           val: &str,
                           errs: &mut alloc::vec::Vec<alloc::string::String>|
     -> DFDLResult<()> {
        // Skip enum validation for dynamic `{ ... }` expressions, whose values are only known at runtime.
        let trimmed = match dfdl_core::expr::PropertySyntax::parse(val) {
            dfdl_core::expr::PropertySyntax::Expression(_) => return Ok(()),
            dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => u,
        };
        // `documentFinalTerminatorCanBeMissing` only accepts "yes" or "no" and always fails fast.
        if key == "documentFinalTerminatorCanBeMissing" && !matches!(trimmed, "yes" | "no") {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[yes, no]' for property 'documentFinalTerminatorCanBeMissing'",
                val
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
        // `calendarTimeZone` is an XSD token/zone identifier without embedded spaces.
        if key == "calendarTimeZone" && val.contains(' ') {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not valid with respect to its type, 'CalendarTimeZoneType'",
                val
            );
            if defer_errors {
                errs.push(msg);
                return Ok(());
            }
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidCalendarConfig,
                &msg,
            ));
        }
        // Remaining enum facet checks are only enforced here during deferred schema-collection passes.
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

        // Ignore XML namespace declarations (`xmlns="..."` and `xmlns:prefix="..."`).
        if prefix == "xmlns" || local == "xmlns" {
            continue;
        }

        if is_any_dfdl_ns(attr.name.namespace.as_deref(), attr.name.prefix) {
            // Short-form DFDL properties are prohibited on schema/restriction/complexType wrappers.
            if matches!(
                xsd_elem_name,
                Some(
                    "xs:schema"
                        | "xs:restriction"
                        | "restriction"
                        | "xs:complexType"
                        | "complexType"
                )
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    &msg,
                ));
            }
            // Legacy DFDL draft namespace (`7793`) allowed `assert`, `discriminator`, and `textPadChar`.
            let is_legacy_7793 = attr.name.namespace.as_deref() == Some("http://www.dfdl.org/7793");
            let is_ext = is_dfdlx_ns(attr.name.namespace.as_deref(), attr.name.prefix)
                || is_daf_ns(attr.name.namespace.as_deref(), attr.name.prefix);
            if !(is_legacy_7793 && matches!(local, "assert" | "discriminator" | "textPadChar")) {
                validate_known_property_name(local, is_ext, errors, defer_errors)?;
            }
            // DFDL §11.1: `encoding` must be a non-empty encoding name or expression.
            if local == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            // Flag deprecated/vendor `daf:parseUnparsePolicy` usage for schema diagnostics.
            if is_daf_ns(attr.name.namespace.as_deref(), attr.name.prefix)
                && local == "parseUnparsePolicy"
            {
                store.meta_mut().daf_parse_unparse_policy_warn = true;
            }
            // Map legacy `textPadChar` alias onto the canonical DFDL 1.0 `textStringPadCharacter` key.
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
            // Fallback branch when a namespace-unaware parser left `prefix:key` inside `local_name`.
            if matches!(
                xsd_elem_name,
                Some(
                    "xs:schema"
                        | "xs:restriction"
                        | "restriction"
                        | "xs:complexType"
                        | "complexType"
                )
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    &msg,
                ));
            }
            let is_ext = local.starts_with("dfdlx:") || local.starts_with("daf:");
            validate_known_property_name(key, is_ext, errors, defer_errors)?;
            // Reject empty `encoding` values before inserting into the store.
            if key == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: Property 'encoding' cannot be an empty string",
                ));
            }
            // Record Daffodil-prefixed `parseUnparsePolicy` for schema warning emission.
            if local.starts_with("daf:") && key == "parseUnparsePolicy" {
                store.meta_mut().daf_parse_unparse_policy_warn = true;
            }
            check_dfdl_enum(key, &attr.value, errors)?;
            store.set_property(key, &attr.value)?;
        } else if let Some(elem_name) = xsd_elem_name {
            // DFDL §5.1: `xs:sequence` cannot carry `minOccurs` or `maxOccurs` in the DFDL XSD subset.
            if elem_name == "xs:sequence"
                && matches!(local, "minOccurs" | "maxOccurs")
                && (prefix.is_empty() || prefix == "xs" || prefix == "xsd")
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' cannot appear in element 'xs:sequence'",
                    local
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Validate unprefixed XSD attributes against the host component's allowlist.
            if prefix.is_empty() && !is_allowed_xsd_attribute(elem_name, local) {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' is not allowed to appear in element '{}'",
                    local, elem_name
                );
                if defer_errors {
                    errors.push(msg);
                } else {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
        } else {
            // On DFDL annotation elements, foreign prefixes (other than `xml:`) are forbidden,
            // and standard `xml:*` attributes (`xml:lang`, `xml:space`) are ignored (`AUD-H10`).
            if prefix == "xml" {
                continue;
            }
            if !prefix.is_empty() {
                let msg = alloc::format!(
                    "Schema Definition Error: Foreign-namespace attribute '{}:{}' is not allowed on DFDL annotation element",
                    prefix, local
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                    &msg,
                ));
            }
            // On DFDL annotation elements (`<dfdl:format>`, etc.), do not skip arbitrary XSD
            // attributes (`minOccurs`, `nillable`, `name`, ...); only `ref` is permitted below
            // as a format-reference property (`AUD-018`).
            validate_known_property_name(local, false, errors, defer_errors)?;
            // Reject empty `encoding` values on annotation elements as well.
            if local == "encoding" && attr.value.trim().is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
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
/// Enforces the DFDL XML Schema subset per [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// and [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/):
/// - `<xs:schema>` permits `targetNamespace`, `elementFormDefault`, `attributeFormDefault`,
///   `version`, `id`, and `lang`, while excluding `blockDefault`, `finalDefault`, and `abstract`.
/// - Component-level elements (`xs:element`, `xs:sequence`, `xs:choice`, `xs:group`,
///   `xs:complexType`, `xs:simpleType`, `xs:restriction`, `xs:union`, `xs:include`,
///   `xs:import`, `xs:annotation`, `xs:appinfo`) allow only their standard XSD subset attributes.
/// - Any other element name falls back to `is_known_xsd_attribute`.
///
/// Note that although `minOccurs` and `maxOccurs` are listed under the shared
/// `xs:sequence`/`xs:choice` arm here, `extract_dfdl_attributes_collecting` rejects them
/// specifically on `"xs:sequence"` before reaching this helper.
///
/// # Arguments
///
/// * `elem_name` - XSD element name (with or without `xs:` prefix depending on caller).
/// * `attr_name` - Unprefixed attribute name being validated.
///
/// # Returns
///
/// `true` if `attr_name` is an allowed unprefixed attribute on `elem_name`.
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

/// Returns `true` if `name` is a recognized standard W3C XML Schema attribute name.
///
/// Used both as the fallback allowlist in `is_allowed_xsd_attribute` and to ignore
/// structural XSD attributes (other than `ref`) when extracting unprefixed attributes from
/// DFDL annotation elements.
///
/// # Arguments
///
/// * `name` - Unprefixed attribute name.
///
/// # Returns
///
/// `true` if `name` matches one of the 21 known XSD attributes in the DFDL schema subset.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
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

/// Parses an element-form `<dfdl:property name="...">value</dfdl:property>` declaration.
///
/// Validates that the required `name` attribute is present and not `"ref"` (per DFDL-7-016R,
/// `ref` may only appear as an attribute or in short form), then records the property and its
/// element text value in `store`.
///
/// # Arguments
///
/// * `name_attr` - Value of the `name` attribute on `<dfdl:property>`, or `None` if omitted.
/// * `value_text` - Text content of the `<dfdl:property>` element (raw property value).
/// * `store` - Destination `PropertyStore` updated with the parsed property.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `name_attr` is `None`, if `name_attr` is
/// `Some("ref")`, or if `PropertyStore::set_property` rejects the property.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
#[cfg(test)]
pub(crate) fn parse_property_element(
    name_attr: Option<&str>,
    value_text: &str,
    store: &mut PropertyStore,
) -> DFDLResult<()> {
    // `<dfdl:property>` requires a `name` attribute identifying the target DFDL property.
    let key = name_attr.ok_or_else(|| {
        DFDLError::sde_static(
            dfdl_core::SdeKind::InvalidPropertyValue,
            "Missing 'name' attribute in <dfdl:property>",
        )
    })?;
    // Per DFDL-7-016R, `ref` cannot be written in element form as `<dfdl:property name="ref">`.
    if key == "ref" {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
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
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::types::SourceLocation;
    use dfdl_xml::QNameRef;

    /// Builds a synthetic `Attribute` with `namespace: None` and a zero-offset `SourceLocation` for tests.
    ///
    /// # Arguments
    ///
    /// * `prefix` - Optional XML prefix (e.g. `Some("dfdl")`, `Some("xmlns")`, or `None`).
    /// * `local` - Local attribute name (or literal `"prefix:name"` for fallback-branch tests).
    /// * `val` - Raw attribute value string.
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

    /// Verifies attribute extraction from `dfdl`/`dfdlx`/`daf` prefixes, `xmlns` skipping, and element validation.
    ///
    /// Covers both resolved-prefix attributes and literal `"prefix:name"` local names, plus
    /// DFDL §5.1 Table 2 attribute allowlisting on `xs:schema` vs `xs:element`.
    #[test]
    fn test_extract_dfdl_attributes() {
        // Arrange: mix of xmlns declarations, prefixed attributes, literal-colon attributes, and an XSD attribute.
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

        // Act & Assert: valid element attributes populate the store while xmlns and `name` are accepted on `xs:element`.
        let mut store = PropertyStore::new();
        assert!(
            extract_dfdl_attributes_for_element(&attrs, &mut store, Some("xs:element")).is_ok()
        );
        assert_eq!(store.get_property("initiator"), Some("["));
        assert_eq!(store.get_property("terminator"), Some("]"));
        assert_eq!(store.get_property("repType"), Some("xs:int"));

        // On DFDL annotation elements (`xsd_elem_name = None`), XSD attributes like `name` are rejected (`AUD-018`).
        let mut store_none = PropertyStore::new();
        assert_eq!(
            extract_dfdl_attributes(&attrs, &mut store_none)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // With xsd_elem_name: invalid unknown attribute returns SchemaDefinition error.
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

        // Assert excluded XSD schema attributes are rejected as SchemaDefinition errors.
        for excluded in ["blockDefault", "finalDefault", "abstract"] {
            let mut st = PropertyStore::new();
            let err = extract_dfdl_attributes_for_element(
                &[make_attr(None, excluded, "all")],
                &mut st,
                Some("xs:schema"),
            );
            assert!(matches!(err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
        }

        // Assert `version` is rejected when placed on `xs:element`.
        let mut store_elem = PropertyStore::new();
        let elem_ver_err = extract_dfdl_attributes_for_element(
            &[make_attr(None, "version", "1.0")],
            &mut store_elem,
            Some("xs:element"),
        );
        assert!(matches!(elem_ver_err, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));
    }

    /// Verifies `parse_property_element` error handling and valid property setting.
    ///
    /// Tests missing `name` attribute, forbidden `name="ref"` per DFDL-7-016R, and valid
    /// `<dfdl:property>` insertion into `PropertyStore`.
    #[test]
    fn test_parse_property_element() {
        let mut store = PropertyStore::new();

        // Missing name attribute must yield a SchemaDefinition error.
        let err_missing = parse_property_element(None, "val", &mut store);
        assert!(matches!(err_missing, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Prohibited 'ref' name per DFDL-7-016R must yield a SchemaDefinition error.
        let err_ref = parse_property_element(Some("ref"), "val", &mut store);
        assert!(matches!(err_ref, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition));

        // Valid property setting stores the element value under the property key.
        assert!(parse_property_element(Some("separator"), ",", &mut store).is_ok());
        assert_eq!(store.get_property("separator"), Some(","));
    }

    /// Verifies `is_known_dfdl_property`, `is_known_ext_property`, and `validate_known_property_name`.
    ///
    /// Ensures standard/legacy DFDL keys, extension-only keys (`alignmentKind`,
    /// `choiceBranchKeyRanges`), XSD-internal keys (`minOccurs`, `maxOccurs`, `enumeration`),
    /// and internal synthetic keys (`__dfdl_element_ref`) are classified accurately under
    /// both standard and extension validation modes.
    #[test]
    fn test_escape_character_policy_and_internal_keys_validation() {
        // Assert standard, legacy, extension-only, and XSD-internal property classification.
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

        // Act & Assert: validate_known_property_name enforces standard vs extension allowlists.
        let mut errs = alloc::vec::Vec::new();
        assert!(
            validate_known_property_name("escapeCharacterPolicy", false, &mut errs, false).is_ok()
        );
        assert!(validate_known_property_name("minOccurs", false, &mut errs, false).is_err());
        assert!(validate_known_property_name("alignmentKind", false, &mut errs, false).is_err());
        assert!(validate_known_property_name("alignmentKind", true, &mut errs, false).is_ok());
        assert!(
            validate_known_property_name("__dfdl_element_ref", false, &mut errs, false).is_err()
        );
        assert!(
            validate_known_property_name("__dfdl_element_ref", true, &mut errs, false).is_err()
        );
    }
}
