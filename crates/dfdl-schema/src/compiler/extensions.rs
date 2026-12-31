//! Static rejection of proprietary DFDL extension namespaces and attributes.
//!
//! When [`SchemaCompiler::with_disallow_extensions`](crate::compiler::SchemaCompiler::with_disallow_extensions)
//! is enabled for strict OGF GFD.240 conformance audits (`AUD-04`, `AUD-H05`),
//! this module pre-scans raw XML schema documents (root and included/imported
//! modules) to reject `dfdlx:*` / `daf:*` elements, attributes, imports, and
//! `<dfdl:property name="dfdlx:...">` declarations before AST construction.
//!
//! # Key Invariants
//!
//! - Extension namespace URIs are reused directly from [`crate::annotation`]
//!   (`is_dfdlx_ns`, `is_daf_ns`) so namespace classification stays centralized.
//! - Lexical prefixes `"dfdlx"` and `"daf"` are also rejected even if bound to
//!   an arbitrary namespace URI, preserving strict `AUD-04` audit behavior.
//! - Zero dependency on `SchemaCompiler` state: only `XmlReaderLimits` is needed.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) (Extensions)

use alloc::format;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::SdeKind;
use dfdl_hir::properties::{PropertyKey, PropertyNamespace};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

/// Unprefixed Apache Daffodil extension attribute names rejected on strict audits.
const UNPREFIXED_EXTENSION_ATTRS: &[&str] = &[
    "repType",
    "repValues",
    "repValueRanges",
    "parseUnparsePolicy",
    "runtimeProperties",
    "choiceBranchKeyRanges",
    "inputTypeCalc",
    "outputTypeCalc",
    "objectKind",
    "alignmentKind",
    "choiceDispatchKeyKind",
    "choiceBranchKeyKind",
    "layerTransform",
    "layerLength",
    "layerLengthKind",
    "layerLengthUnits",
    "layerBoundaryMark",
    "layerEncoding",
];

/// Returns `true` when `ns` or `pfx` denotes a proprietary `dfdlx:` / `daf:` extension.
///
/// Reuses canonical URI checks from [`crate::annotation`] while still flagging
/// literal `"dfdlx"` / `"daf"` prefixes regardless of the bound namespace URI.
#[inline]
fn is_extension_ns(ns: Option<&str>, pfx: Option<&str>) -> bool {
    matches!(pfx, Some("dfdlx" | "daf"))
        || crate::annotation::is_dfdlx_ns(ns, None)
        || crate::annotation::is_daf_ns(ns, None)
}

/// Returns `true` when an unprefixed attribute name is a Daffodil extension property.
#[inline]
fn is_unprefixed_extension_attr(elem_local: &str, attr_local: &str) -> bool {
    // `direction` is a Daffodil extension only on `<dfdl:defineVariable>`.
    if elem_local == "defineVariable" && attr_local == "direction" {
        return true;
    }
    if matches!(
        PropertyKey::parse(attr_local).map(|k| k.namespace()),
        Some(PropertyNamespace::Extension)
    ) {
        return true;
    }
    UNPREFIXED_EXTENSION_ATTRS.contains(&attr_local)
}

/// Rejects proprietary `dfdlx:*` / `daf:*` extension elements, attributes,
/// `<dfdl:property name="dfdlx:...">`, built-in layer imports, and unprefixed
/// Daffodil extension attributes (`AUD-04`, `AUD-H05`).
///
/// Shared across root compilation and `<xs:include>` / `<xs:import>` loading.
///
/// # Arguments
///
/// - `schema_xml`: Raw UTF-8 XML text of the schema document to inspect.
/// - `limits`: Streaming XML reader bounds matching the enclosing compiler.
///
/// # Errors
///
/// Returns `DFDLError` with [`SdeKind::DisallowedExtension`] on the first
/// forbidden extension construct encountered.
pub(crate) fn check_disallowed_extensions_xml(
    schema_xml: &str,
    limits: XmlReaderLimits,
) -> DFDLResult<()> {
    let mut ext_reader = XmlReader::with_limits(schema_xml, limits);
    while let Ok(Some(ev)) = ext_reader.next_event() {
        let XmlEvent::StartElement {
            name, attributes, ..
        } = ev
        else {
            continue;
        };

        // Reject extension-namespaced elements directly.
        if is_extension_ns(name.namespace.as_deref(), name.prefix.as_deref()) {
            let msg = format!(
                "Schema Definition Error: Extension element '{}' is disallowed when disallow_extensions is enabled",
                name.local_name
            );
            return Err(DFDLError::sde(SdeKind::DisallowedExtension, &msg));
        }

        // Reject built-in extension/layer `<xs:import>` declarations (`AUD-H05`).
        if name.local_name == "import" {
            let imp_ns = attributes
                .iter()
                .find(|a| a.name.prefix.is_none() && a.name.local_name == "namespace")
                .map(|a| a.value.as_ref());
            let imp_loc = attributes
                .iter()
                .find(|a| a.name.prefix.is_none() && a.name.local_name == "schemaLocation")
                .map(|a| a.value.as_ref())
                .unwrap_or("");
            if imp_ns.is_some_and(|n| {
                n.starts_with("urn:org.apache.daffodil.layers.") || is_extension_ns(Some(n), None)
            }) || imp_loc.starts_with("/org/apache/daffodil/layers/xsd/")
            {
                return Err(DFDLError::sde(
                    SdeKind::DisallowedExtension,
                    "Schema Definition Error: Extension/layer xs:import is disallowed when disallow_extensions is enabled",
                ));
            }
        }

        for attr in &attributes {
            if is_extension_ns(attr.name.namespace.as_deref(), attr.name.prefix) {
                let msg = format!(
                    "Schema Definition Error: Extension attribute '{}' is disallowed when disallow_extensions is enabled",
                    attr.name.local_name
                );
                return Err(DFDLError::sde(SdeKind::DisallowedExtension, &msg));
            }
            // Reject `<dfdl:property name="dfdlx:...">` / custom-prefixed extension URIs (`AUD-H05`).
            if name.local_name == "property"
                && attr.name.prefix.is_none()
                && attr.name.local_name == "name"
            {
                if let Some((pfx, _)) = attr.value.split_once(':') {
                    let resolved = ext_reader.resolve_prefix(pfx);
                    if is_extension_ns(resolved, Some(pfx)) {
                        let msg = format!(
                            "Schema Definition Error: Extension property '{}' is disallowed when disallow_extensions is enabled",
                            attr.value
                        );
                        return Err(DFDLError::sde(SdeKind::DisallowedExtension, &msg));
                    }
                }
            }
            // Reject unprefixed Daffodil extension attributes (e.g. `direction="parseOnly"`).
            if attr.name.prefix.is_none()
                && is_unprefixed_extension_attr(name.local_name.as_str(), attr.name.local_name)
            {
                let msg = format!(
                    "Schema Definition Error: Extension attribute '{}' on '{}' is disallowed when disallow_extensions is enabled",
                    attr.name.local_name, name.local_name
                );
                return Err(DFDLError::sde(SdeKind::DisallowedExtension, &msg));
            }
        }
    }
    Ok(())
}
