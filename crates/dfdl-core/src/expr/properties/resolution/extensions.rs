//! DFDL Extensions (`dfdlx:`, `daf:`), `parseUnparsePolicy`, XSD Simple Type Facets, and Namespace Context.
//!
//! Normative reference: [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::DfdlSimpleType;
use crate::schema::ir::{ParseUnparsePolicy, SimpleTypeFacets};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for extensions (`dfdlx:`, `daf:`) and XSD facets.
pub(super) struct ExtensionProps {
    pub parse_unparse_policy: ParseUnparsePolicy,
    pub facets: SimpleTypeFacets,
    pub rep_type: Option<String>,
    pub rep_simple_type: Option<DfdlSimpleType>,
    pub layer: Option<String>,
    pub in_scope_namespaces: Vec<(String, String)>,
    pub string_as_xml: bool,
    pub is_blob: bool,
}

/// Recursively converts XSD facets and `xs:union` members from a [`PropertyStore`].
fn facets_from_store(store: &PropertyStore) -> SimpleTypeFacets {
    let mut pattern_iter = store
        .bindings
        .iter()
        .filter(|b| b.key == "pattern")
        .map(|b| b.value.as_str());
    let primary_pattern = pattern_iter.next().map(String::from);
    let compiled_pattern = primary_pattern.as_deref().and_then(|pat| {
        crate::pattern::DfdlRegex::new_xsd_pattern(pat)
            .ok()
            .map(alloc::sync::Arc::new)
    });
    let extra_patterns: alloc::boxed::Box<
        [(String, Option<alloc::sync::Arc<crate::pattern::DfdlRegex>>)],
    > = pattern_iter
        .map(|pat| {
            let compiled = crate::pattern::DfdlRegex::new_xsd_pattern(pat)
                .ok()
                .map(alloc::sync::Arc::new);
            (String::from(pat), compiled)
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    SimpleTypeFacets {
        min_inclusive: store.get_property("minInclusive").map(String::from),
        max_inclusive: store.get_property("maxInclusive").map(String::from),
        min_exclusive: store.get_property("minExclusive").map(String::from),
        max_exclusive: store.get_property("maxExclusive").map(String::from),
        pattern: primary_pattern,
        compiled_pattern,
        extra_patterns,
        enumeration: store
            .bindings
            .iter()
            .filter(|b| b.key == "enumeration")
            .map(|b| b.value.clone())
            .collect(),
        min_length: store.get_property("minLength").and_then(|s| s.parse().ok()),
        max_length: store.get_property("maxLength").and_then(|s| s.parse().ok()),
        length: store
            .get_property_or_alternative("xsdLength", "facetLength")
            .and_then(|s| s.parse().ok()),
        total_digits: store
            .get_property("totalDigits")
            .and_then(|s| s.parse().ok()),
        fraction_digits: store
            .get_property("fractionDigits")
            .and_then(|s| s.parse().ok()),
        rep_values: store
            .bindings
            .iter()
            .filter_map(|b| {
                b.key
                    .strip_prefix("repValue:")
                    .map(|k| (String::from(k), b.value.clone()))
            })
            .collect(),
        rep_values_numeric: {
            let mut num_vals: Vec<(i64, String)> = store
                .bindings
                .iter()
                .filter_map(|b| {
                    b.key.strip_prefix("repValue:").and_then(|k| {
                        b.value
                            .trim()
                            .parse::<i64>()
                            .ok()
                            .map(|num| (num, String::from(k)))
                    })
                })
                .collect();
            num_vals.sort_by_key(|(n, _)| *n);
            num_vals
        },
        union_members: store.union_members().iter().map(facets_from_store).collect(),
    }
}

/// Resolves XSD facets, `parseUnparsePolicy` (with parent compatibility check),
/// `dfdlx:repType`, layers, and in-scope XML namespaces.
pub(super) fn resolve_extensions(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<ExtensionProps> {
    let facets = facets_from_store(store);

    let pup_str = store.resolve_property(parent, PropertyKey::ParseUnparsePolicy, "both");
    let parse_unparse_policy = match pup_str {
        "both" => ParseUnparsePolicy::Both,
        "parseOnly" => ParseUnparsePolicy::ParseOnly,
        "unparseOnly" => ParseUnparsePolicy::UnparseOnly,
        _ => {
            let msg = alloc::format!("Schema Definition Error: Invalid parseUnparsePolicy '{}'", pup_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    if let Some(p) = parent {
        let parent_pup = p.get_property("parseUnparsePolicy");
        if let Some(p_policy) = parent_pup {
            if (p_policy == "both" && (pup_str == "parseOnly" || pup_str == "unparseOnly"))
                || (p_policy == "parseOnly" && pup_str == "unparseOnly")
                || (p_policy == "unparseOnly" && pup_str == "parseOnly")
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Incompatible parseUnparsePolicy: parent is '{}' and child is '{}'",
                    p_policy, pup_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    let mut effective_ns: Vec<(String, String)> = store.in_scope_namespaces.clone();
    if let Some(p) = parent {
        for (pfx, uri) in &p.in_scope_namespaces {
            if !effective_ns.iter().any(|(ep, _)| ep == pfx) {
                effective_ns.push((pfx.clone(), uri.clone()));
            }
        }
    }

    Ok(ExtensionProps {
        parse_unparse_policy,
        facets,
        rep_type: store.get_property("repType").map(String::from),
        rep_simple_type: None,
        layer: store
            .get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform)
            .map(String::from),
        in_scope_namespaces: effective_ns,
        string_as_xml: store
            .get_property_or_inherited(PropertyKey::RuntimeProperties, parent)
            .is_some_and(|p| p.split_whitespace().any(|tok| tok == "stringAsXml=true")),
        is_blob: store
            .get_property_or_inherited(PropertyKey::ObjectKind, parent)
            .is_some_and(|ok| ok == "bytes"),
    })
}
