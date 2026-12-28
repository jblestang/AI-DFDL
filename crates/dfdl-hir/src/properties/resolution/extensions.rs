//! DFDL Extensions (`dfdlx:`, `daf:`), `parseUnparsePolicy`, XSD Simple Type Facets, and Namespace Context.
//!
//! # Architecture Role
//!
//! Resolves Apache Daffodil / vendor extension properties (`dfdlx:repType`, `dfdlx:repValues`,
//! `dfdlx:layer` / `dfdlx:layerTransform`, `dfdlx:parseUnparsePolicy`, `daf:runtimeProperties`,
//! `dfdlx:objectKind`), XSD 1.0 simple type constraining facets (`SimpleTypeFacets`), and merged
//! XML namespace prefix bindings from a `PropertyStore` and an optional enclosing `parent` store.
//! Returns `ExtensionProps` to `to_resolved_properties_with_limits` in `resolution::mod`, which
//! uses `in_scope_namespaces` during Phase 2 expression compilation and packs extension flags
//! into `ColdExtProperties`.
//!
//! # Key Invariants
//!
//! - **Parse/Unparse Policy Compatibility**: `dfdlx:parseUnparsePolicy` defaults to `"both"`.
//!   When an enclosing `parent` explicitly sets `parseUnparsePolicy`, a child store cannot
//!   conflict with (`parseOnly` vs `unparseOnly`) or silently restrict a `"both"` parent.
//! - **Facet Pre-Compilation & Union Recursion**: `facets_from_store` pre-compiles `xs:pattern`
//!   regexes via `DfdlRegex::new_xsd_pattern`, preserves multiple pattern bindings across
//!   derivation levels in `extra_patterns`, recursively extracts `xs:union` member facets, and
//!   indexes numeric `repValue:<logical>` bindings into a sorted `(i64, String)` table for
//!   binary-search lookups.
//! - **Namespace Shadowing Order**: Local `in_scope_namespaces` entries take precedence over
//!   inherited `parent` bindings; parent prefixes are appended only when not already bound locally.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Restrictions)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Properties Specific to Simple Types)
//! - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/) (`dfdlx:repType`, `dfdlx:repValues`, `dfdlx:parseUnparsePolicy`, `dfdlx:objectKind`, `dfdlx:layer`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets and `xs:union`)

use alloc::string::String;
use alloc::vec::Vec;

use crate::ir::{ParseUnparsePolicy, SimpleTypeFacets};
use dfdl_infoset::value::DfdlSimpleType;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Intermediate resolved properties for DFDL extensions (`dfdlx:`, `daf:`), XSD facets,
/// and XML namespace context.
///
/// Aggregates extension flags, constraining facets, and namespace prefix bindings prior to
/// Phase 2 expression compilation and `ColdExtProperties` packing in `resolution::mod`.
pub(super) struct ExtensionProps {
    /// Effective `dfdlx:parseUnparsePolicy` (`Both`, `ParseOnly`, or `UnparseOnly`; defaults
    /// to `Both`), validated for compatibility against any explicit parent policy.
    pub parse_unparse_policy: ParseUnparsePolicy,
    /// XSD simple type constraining facets (`minInclusive`, `pattern`, `enumeration`,
    /// `length`, `totalDigits`, etc.) plus `dfdlx:repValues` tables and `xs:union` members.
    pub facets: SimpleTypeFacets,
    /// Optional local `dfdlx:repType` type reference string identifying the underlying binary
    /// or text representation simple type for enumeration-mapped types (`None` if unset).
    pub rep_type: Option<String>,
    /// Resolved `DfdlSimpleType` of `rep_type`; initialized to `None` here and populated later
    /// by the schema compiler once named simple-type references are linked.
    pub rep_simple_type: Option<DfdlSimpleType>,
    /// Optional `dfdlx:layer` (or legacy `dfdlx:layerTransform`) transform identifier attached
    /// directly to this component (`None` when no layer transform is configured).
    pub layer: Option<String>,
    /// Effective XML namespace `(prefix, uri)` bindings in scope for QName and XPath resolution,
    /// with local prefix bindings taking precedence over inherited parent bindings.
    pub in_scope_namespaces: Vec<(String, String)>,
    /// `true` when `daf:runtimeProperties` (local or inherited) contains the whitespace-separated
    /// token `"stringAsXml=true"`, signaling XML-fragment string handling.
    pub string_as_xml: bool,
    /// `true` when `dfdlx:objectKind` (local or inherited) equals `"bytes"`, marking an
    /// `xs:anyURI` element as an out-of-line binary blob rather than a URI string.
    pub is_blob: bool,
}

/// Parses an unsigned integer XSD facet value strictly, rejecting malformed or negative input.
fn parse_facet_usize(key: &str, value: &str) -> DFDLResult<usize> {
    value.trim().parse::<usize>().map_err(|err| {
        DFDLError::sde(
            dfdl_types::SdeKind::InvalidFacetRestriction,
            &alloc::format!(
                "Schema Definition Error: Invalid value '{}' for facet '{}': {}",
                value,
                key,
                err
            ),
        )
    })
}

/// Recursively converts XSD constraining facets, `dfdlx:repValues` mappings, and `xs:union`
/// member stores from a `PropertyStore` into a `SimpleTypeFacets` bundle.
///
/// Extracts range bounds, pre-compiles `xs:pattern` XSD regular expressions, parses length and
/// decimal-digit integer facets, builds both string and sorted numeric `repValues` lookup tables,
/// and recurses into any `xs:union` member stores.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` holding facet bindings and optional union member stores.
///
/// # Returns
///
/// A populated `SimpleTypeFacets` struct ready for runtime validation and `repType` translation.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Facets)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/) (`dfdlx:repValues`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets and `xs:union`)
fn facets_from_store(store: &PropertyStore) -> DFDLResult<SimpleTypeFacets> {
    // Collect all `pattern` bindings on this store; the first becomes `pattern` / `compiled_pattern`,
    // while additional derivation-level patterns are retained in `extra_patterns` (AND-ed).
    let mut pattern_iter = store
        .bindings
        .iter()
        .filter(|b| b.key == "pattern")
        .map(|b| b.value.as_str());
    let primary_pattern = pattern_iter.next().map(String::from);
    // Pre-compile the primary XSD regex; defer only `DisallowedConstruct` to runtime (`SF-05`).
    let compiled_pattern = match primary_pattern.as_deref() {
        Some(pat) => {
            dfdl_core::pattern::compile_xsd_pattern_or_defer(pat)?.map(alloc::sync::Arc::new)
        }
        None => None,
    };
    // Pre-compile any additional `pattern` facets into a compact boxed slice.
    let mut extra_vec = Vec::new();
    for pat in pattern_iter {
        let compiled =
            dfdl_core::pattern::compile_xsd_pattern_or_defer(pat)?.map(alloc::sync::Arc::new);
        extra_vec.push((String::from(pat), compiled));
    }
    let extra_patterns: alloc::boxed::Box<
        [(
            String,
            Option<alloc::sync::Arc<dfdl_core::pattern::DfdlRegex>>,
        )],
    > = extra_vec.into_boxed_slice();
    // Parse string/hexBinary length bounds strictly (`SF-13`).
    let min_length = store
        .get_property("minLength")
        .map(|s| parse_facet_usize("minLength", s))
        .transpose()?;
    let max_length = store
        .get_property("maxLength")
        .map(|s| parse_facet_usize("maxLength", s))
        .transpose()?;
    // Support both `xsdLength` (canonical key) and `facetLength` (legacy alias) for `xs:length`.
    let length = store
        .get_property_or_alternative("xsdLength", "facetLength")
        .map(|s| parse_facet_usize("length", s))
        .transpose()?;
    // Parse decimal digit precision limits (`xs:totalDigits` and `xs:fractionDigits`).
    let total_digits = store
        .get_property("totalDigits")
        .map(|s| parse_facet_usize("totalDigits", s))
        .transpose()?;
    let fraction_digits = store
        .get_property("fractionDigits")
        .map(|s| parse_facet_usize("fractionDigits", s))
        .transpose()?;
    // Recursively convert every `xs:union` member store into nested `SimpleTypeFacets`.
    let mut union_members = Vec::with_capacity(store.union_members().len());
    for member in store.union_members() {
        union_members.push(facets_from_store(member)?);
    }
    Ok(SimpleTypeFacets {
        // Range facets stay as raw schema strings to avoid precision loss across numeric/calendar types.
        min_inclusive: store.get_property("minInclusive").map(String::from),
        max_inclusive: store.get_property("maxInclusive").map(String::from),
        min_exclusive: store.get_property("minExclusive").map(String::from),
        max_exclusive: store.get_property("maxExclusive").map(String::from),
        pattern: primary_pattern,
        compiled_pattern,
        extra_patterns,
        // Collect all `xs:enumeration` allowed value literals in schema order.
        enumeration: store
            .bindings
            .iter()
            .filter(|b| b.key == "enumeration")
            .map(|b| b.value.clone())
            .collect(),
        min_length,
        max_length,
        length,
        total_digits,
        fraction_digits,
        // Extract `repValue:<logical>` bindings into `(logical_value, wire_rep_string)` pairs.
        rep_values: store
            .bindings
            .iter()
            .filter_map(|b| {
                b.key
                    .strip_prefix("repValue:")
                    .map(|k| (String::from(k), b.value.clone()))
            })
            .collect(),
        // Build a sorted `(wire_i64, logical_value)` lookup table for O(log N) integer `repType` decoding.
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
            // Sort by integer wire value so callers can binary-search without string allocation.
            num_vals.sort_by_key(|(n, _)| *n);
            num_vals
        },
        union_members,
        compiled_cache: None,
    })
}

/// Resolves XSD constraining facets, `dfdlx:parseUnparsePolicy` (with parent compatibility
/// checks), `dfdlx:repType`, `dfdlx:layer`, `daf:runtimeProperties`, `dfdlx:objectKind`, and
/// merged in-scope XML namespaces.
///
/// # Arguments
///
/// * `store` - Local `PropertyStore` for the schema component being resolved.
/// * `parent` - Optional enclosing or default-format `PropertyStore` providing inheritable
///   settings (`parseUnparsePolicy`, `runtimeProperties`, `objectKind`) and fallback XML prefixes.
///
/// # Returns
///
/// `Ok(ExtensionProps)` containing the resolved facets, extension flags, and merged namespace list.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `parseUnparsePolicy` is not `"both"`, `"parseOnly"`, or `"unparseOnly"`.
/// - An explicit `parent` `parseUnparsePolicy` conflicts with the effective child policy
///   (`"both"` vs. `"parseOnly"`/`"unparseOnly"`, or `"parseOnly"` vs. `"unparseOnly"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Restrictions)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Properties Specific to Simple Types)
/// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/) (`dfdlx:parseUnparsePolicy`, `dfdlx:repType`, `dfdlx:layer`, `dfdlx:objectKind`)
pub(super) fn resolve_extensions(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<ExtensionProps> {
    // Extract XSD facets and `dfdlx:repValues` from the local store (facets do not inherit).
    let facets = facets_from_store(store)?;

    // Resolve `dfdlx:parseUnparsePolicy` along local -> parent -> `"both"`.
    let pup_str = store.resolve_property(parent, PropertyKey::ParseUnparsePolicy, "both");
    let parse_unparse_policy = match pup_str {
        "both" => ParseUnparsePolicy::Both,
        "parseOnly" => ParseUnparsePolicy::ParseOnly,
        "unparseOnly" => ParseUnparsePolicy::UnparseOnly,
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid parseUnparsePolicy '{}'",
                pup_str
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Enforce parent/child `parseUnparsePolicy` compatibility when the parent explicitly sets one:
    // a `"both"` parent cannot contain `"parseOnly"`/`"unparseOnly"` children, and opposing policies conflict.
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
                return Err(DFDLError::sde(dfdl_types::SdeKind::General, &msg));
            }
        }
    }

    // Merge XML namespace bindings, letting local prefix declarations shadow parent declarations.
    let mut effective_ns: Vec<(String, String)> = store.in_scope_namespaces.clone();
    if let Some(p) = parent {
        for (pfx, uri) in &p.in_scope_namespaces {
            if !effective_ns.iter().any(|(ep, _)| ep == pfx) {
                effective_ns.push((pfx.clone(), uri.clone()));
            }
        }
    }

    // Assemble `ExtensionProps`; `rep_simple_type` is populated later after global type linking.
    Ok(ExtensionProps {
        parse_unparse_policy,
        facets,
        // `dfdlx:repType` applies locally to the simple type defining it.
        rep_type: store.get_property("repType").map(String::from),
        rep_simple_type: None,
        // Prefer `dfdlx:layer`, falling back to legacy `dfdlx:layerTransform`.
        layer: store
            .get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform)
            .map(String::from),
        in_scope_namespaces: effective_ns,
        // Scan whitespace-delimited `daf:runtimeProperties` tokens for `stringAsXml=true`.
        string_as_xml: store
            .get_property_or_inherited(PropertyKey::RuntimeProperties, parent)
            .is_some_and(|p| p.split_whitespace().any(|tok| tok == "stringAsXml=true")),
        // Check inherited `dfdlx:objectKind` for out-of-line `"bytes"` blob representation.
        is_blob: store
            .get_property_or_inherited(PropertyKey::ObjectKind, parent)
            .is_some_and(|ok| ok == "bytes"),
    })
}
