//! Simple-type base resolution, facet validation, and anonymous/named body parsing.

use super::*;
use super::{
    parse_and_validate_enumeration_rep_attributes, SimpleTypeBodyArgs, SimpleTypeBodyResult,
};
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{XmlEvent, XmlReader};

use super::facets::resolve_named_simple_base_in_slice;

/// Parses the inner body of an `<xs:simpleType>` (inline or top-level) up to its closing `</xs:simpleType>`.
///
/// Tracks XML element nesting depth starting at `1` (inside `<xs:simpleType>`) so
/// direct child declarations (`depth == 2`: `<xs:restriction>`, `<xs:union>`,
/// `<xs:annotation>`) and nested union member types (`depth == 3`: `<xs:simpleType>`
/// inside `<xs:union>`) are routed to the appropriate `PropertyStore` without bleeding
/// member facets onto the outer type.
///
/// # Depth & Routing Model
///
/// ```text
/// depth = 1: <xs:simpleType>
///   ├─► depth = 2: <xs:restriction base="...">  (in_direct_restriction = true)
///   │     └─► depth = 3: facets -> outer `props` (with dfdlx:repValues validation)
///   ├─► depth = 2: <xs:union memberTypes="..."> (in_union = true)
///   │     └─► depth = 3: <xs:simpleType>        (allocates `union_member_store`)
///   │           └─► depth = 4: <xs:restriction> + facets -> `union_member_store`
///   └─► depth = 2/3: <xs:annotation>/<xs:appinfo>/<dfdl:format> -> `parse_annotation_container`
/// ```
///
/// # Union Resolution Semantics
///
/// For `<xs:union memberTypes="...">` and inline `<xs:simpleType>` union
/// members:
/// - When `named_simple_types` is `Some(...)` (top-level global simple types),
///   named member references are resolved immediately via
///   `resolve_named_simple_base_in_slice`, or recorded in
///   `PropertyStoreMeta::union_member_base` if forward-declared.
/// - Inline `<xs:simpleType>` union members accumulate their own facets and
///   enumerations in a temporary `union_member_store` committed via
///   `PropertyStore::add_union_member` on `</xs:simpleType>`.
///
/// # Arguments
///
/// - `reader`: Streaming `XmlReader` positioned immediately after `<xs:simpleType ...>`.
/// - `args`: Mutable `SimpleTypeBodyArgs` holding the target `PropertyStore`, optional
///   global simple-type slice, annotation validation outputs, and `seen_rep_items` tracker.
///
/// # Returns
///
/// Returns a `SimpleTypeBodyResult` summarizing the resolved `XsdType`, raw
/// `base` attribute string (if any), and whether a type definition was found.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on unsupported XSD constructs
/// (`list`, `whiteSpace`, `complexContent`, etc.), whitespace-padded or unknown
/// built-in `<xs:restriction base="...">` QNames, or invalid `dfdlx:repValues` /
/// `dfdlx:repValueRanges` attributes on `<xs:enumeration>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.1.2.3 unions and §4.3 facets)
pub(crate) fn parse_simple_type_body(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    args: SimpleTypeBodyArgs<'_>,
) -> DFDLResult<SimpleTypeBodyResult> {
    // Unpack `SimpleTypeBodyArgs` fields into local bindings for clarity inside the event loop.
    let SimpleTypeBodyArgs {
        ctx,
        props,
        named_simple_types,
        validation_errors,
        owner_name,
        st_has_fmt,
        rest_has_fmt,
        seen_rep_items,
    } = args;
    let super::ParseNodeContext { xsd_prefixes, .. } = ctx;
    // Default fallback type until a `<xs:restriction>` or `<xs:union>` resolves it.
    let mut xsd_type = XsdType::Simple(DfdlSimpleType::String);
    // Captures the raw `@base` QName string from `<xs:restriction>`.
    let mut base_type_name: Option<String> = None;
    // Set to `true` once `<xs:restriction base="...">` or `<xs:union>` determines a concrete type.
    let mut has_type_def = false;

    // `depth == 1` represents being directly inside `<xs:simpleType>`.
    let mut depth: usize = 1;
    // True while inside `<xs:simpleType>/<xs:restriction>` (as opposed to a union member restriction).
    let mut in_direct_restriction = false;
    // True while inside `<xs:simpleType>/<xs:union>`.
    let mut in_union = false;
    // Isolated store used while parsing an inline `<xs:simpleType>` inside `<xs:union>`.
    let mut union_member_store: Option<PropertyStore> = None;

    // Stream child XML events until `depth` drops back to 0 on the matching `</xs:simpleType>`.
    while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
        match sub_ev {
            XmlEvent::StartElement {
                name: ref child_name,
                ref attributes,
                ..
            } => {
                // Increment nesting depth for every opened child element.
                depth = depth.saturating_add(1);
                let child_local = child_name.local_name.as_str();
                // Extract short-form DFDL attributes and namespace bindings from direct children
                // (`<xs:restriction>`, `<xs:union>`, etc.) other than annotation containers.
                if depth == 2 {
                    // Annotation containers (`annotation`, `appinfo`, `format`) are parsed recursively below,
                    // whereas `<xs:restriction>` and `<xs:union>` carry short-form attributes on their start tags.
                    if !matches!(child_local, "annotation" | "appinfo" | "format") {
                        // Map `<xs:restriction>` to its canonical component key for attribute scoping checks.
                        let comp_tag = if child_local == "restriction" {
                            "xs:restriction"
                        } else {
                            child_local
                        };
                        extract_dfdl_attributes_for_element(attributes, props, Some(comp_tag))?;
                    }
                    // Merge any `xmlns:*` declarations on the child tag into the simpleType's namespace map.
                    props.update_namespaces(
                        &reader
                            .try_current_element_namespace_bindings()
                            .map_err(crate::xml_error_to_dfdl)?,
                    )?;
                }
                // Reject XML Schema constructs outside the DFDL 1.0 schema subset (§5).
                if super::is_xsd_element_name(child_name, xsd_prefixes)
                    && matches!(
                        child_local,
                        // Attribute declarations and wildcards have no infoset representation in DFDL.
                        "attribute"
                            | "attributeGroup"
                            | "anyAttribute"
                            // Unordered (`all`) and wildcard (`any`) model groups are excluded from DFDL 1.0.
                            | "all"
                            | "any"
                            // Simple `xs:list` and complex/simple derivation tags are not in the DFDL subset.
                            | "list"
                            | "complexContent"
                            | "simpleContent"
                            | "extension"
                            // `xs:whiteSpace` facet, notations, redefines, and XSD identity constraints.
                            | "whiteSpace"
                            | "notation"
                            | "redefine"
                            | "unique"
                            | "key"
                            | "keyref"
                            | "selector"
                            | "field"
                    )
                {
                    // Surface an immediate Schema Definition Error naming the unsupported `xs:` tag.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            child_local
                        ),
                    ));
                }
                if depth == 2 && child_local == "union" {
                    // Entered `<xs:union>`; inspect optional whitespace-separated `@memberTypes`.
                    in_union = true;
                    if let Some(member_types) = attributes
                        .iter()
                        .find(|a| a.name.local_name == "memberTypes")
                        .map(|a| &a.value[..])
                    {
                        // Preserve the full `memberTypes` list on metadata for union lowering.
                        props.meta_mut().union_member_types = Some(String::from(member_types));
                        // Use the first listed member type as the representative AST type for the union.
                        if let Some(first_type) = member_types.split_whitespace().next() {
                            // Resolve the first member QName in the current `<xs:union>` XML scope.
                            let (parsed_type, _) =
                                crate::compiler::elements::type_names::parse_xsd_type_name_in_scope(
                                    reader,
                                    first_type,
                                    xsd_prefixes,
                                );
                            match parsed_type {
                                // First member is a built-in XSD simple type.
                                XsdType::Simple(p) => {
                                    xsd_type = XsdType::Simple(p);
                                    has_type_def = true;
                                }
                                // First member is a named schema type; resolve through prior global simple types.
                                XsdType::Complex(ref q) => {
                                    // Attempt immediate lookup through prior named simple types; if
                                    // forward-referenced, record `union_member_base` for lowering.
                                    if let Some(nsts) = named_simple_types {
                                        let resolved =
                                            resolve_named_simple_base_in_slice(nsts, reader, q);
                                        if resolved.is_none() {
                                            // Defer resolution of forward-declared union member type to lowering.
                                            props.meta_mut().union_member_base =
                                                Some(String::from(first_type));
                                        }
                                        // Fall back to `String` temporarily when the named base is forward-declared.
                                        xsd_type = resolved
                                            .unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                        has_type_def = true;
                                    }
                                }
                                // Any other resolved `XsdType` variant is stored verbatim.
                                other => {
                                    xsd_type = other;
                                    has_type_def = true;
                                }
                            }
                        }
                    }
                } else if in_union && depth == 3 && child_local == "simpleType" {
                    // Start collecting facets/enumerations for an inline union member into its own store.
                    // Snapshot all in-scope XML namespaces so member facets/patterns resolve prefixes properly.
                    let mut ms = PropertyStore::new();
                    ms.update_namespaces(&reader.in_scope_namespace_bindings())?;
                    union_member_store = Some(ms);
                } else if depth == 2 && child_local == "restriction" {
                    // Direct `<xs:restriction>` under `<xs:simpleType>`: resolve `@base`.
                    in_direct_restriction = true;
                    if let Some(base) = attributes
                        .iter()
                        .find(|a| a.name.local_name == "base")
                        .map(|a| &a.value[..])
                    {
                        // Leading or trailing whitespace in `@base` is invalid for an xs:QName reference.
                        if base.starts_with(char::is_whitespace)
                            || base.ends_with(char::is_whitespace)
                        {
                            // Reject whitespace-padded QNames instead of silently trimming them.
                            let msg = alloc::format!(
                                "Schema Definition Error: Failed to resolve base property reference for xs:restriction: '{}'",
                                base
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidFacetRestriction,
                                &msg,
                            ));
                        }
                        // Classify `@base` as built-in XSD simple type or named schema type.
                        let (parsed_st_type, is_xsd) =
                            crate::compiler::elements::type_names::parse_xsd_type_name_in_scope(
                                reader,
                                base,
                                xsd_prefixes,
                            );
                        // Preserve exact XSD subtype flags for downstream facet validation.
                        if is_xsd {
                            let local_base = base.split_once(':').map_or(base, |(_, l)| l);
                            // Track raw numeric type (`decimal`/`integer`/`nonNegativeInteger`) for facet checks.
                            if matches!(local_base, "decimal" | "integer" | "nonNegativeInteger") {
                                props.meta_mut().xsd_raw_type = Some(String::from(local_base));
                            } else if local_base == "anyURI" {
                                // Preserve URI type flag for runtime validation.
                                props.meta_mut().xsd_any_uri = true;
                            }
                        }
                        // Built-in `xs:*` names that did not map to a DFDL simple type are unknown XSD bases.
                        if is_xsd && matches!(parsed_st_type, XsdType::Complex(_)) {
                            // E.g. `xs:duration` or `xs:nonExistent` is not in the DFDL simple type set.
                            let msg = alloc::format!(
                                "Schema Definition Error: Unknown base type for xs:restriction: '{}'",
                                base
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidFacetRestriction,
                                &msg,
                            ));
                        }
                        // Store resolved base type and raw QName string.
                        xsd_type = parsed_st_type;
                        base_type_name = Some(String::from(base));
                        has_type_def = true;
                    } else {
                        // Defer missing-base SDE until after facet validation in pre-resolution.
                        props.meta_mut().restriction_missing_base = true;
                    }
                } else if in_union && child_local == "restriction" {
                    // `<xs:restriction>` inside an inline `<xs:simpleType>` member of `<xs:union>`.
                    if let Some(base) = attributes
                        .iter()
                        .find(|a| a.name.local_name == "base")
                        .map(|a| &a.value[..])
                    {
                        // Resolve the member restriction's `@base` QName against in-scope namespaces.
                        let (parsed, _) =
                            crate::compiler::elements::type_names::parse_xsd_type_name_in_scope(
                                reader,
                                base,
                                xsd_prefixes,
                            );
                        match parsed {
                            // Built-in simple base: adopt it if global lookup is enabled or no type is set yet.
                            XsdType::Simple(p) => {
                                if named_simple_types.is_some() || !has_type_def {
                                    xsd_type = XsdType::Simple(p);
                                    has_type_def = true;
                                }
                            }
                            XsdType::Complex(ref q) => {
                                // Resolve named member base if global simple types are available.
                                if let Some(nsts) = named_simple_types {
                                    let resolved =
                                        resolve_named_simple_base_in_slice(nsts, reader, q);
                                    // Only record `union_member_base` for the first unresolved member reference.
                                    if resolved.is_none()
                                        && props.meta().union_member_base.is_none()
                                    {
                                        props.meta_mut().union_member_base =
                                            Some(String::from(base));
                                    }
                                    // Temporarily fall back to `String` when forward-referenced.
                                    xsd_type =
                                        resolved.unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                    has_type_def = true;
                                }
                            }
                            // Non-simple member types are ignored in simple union base selection.
                            _ => {}
                        }
                        // Keep the first discovered base name as representative for error messages.
                        if base_type_name.is_none() {
                            base_type_name = Some(String::from(base));
                        }
                    }
                } else if (in_direct_restriction || union_member_store.is_some())
                    && matches!(
                        child_local,
                        // Value-space ordering bounds.
                        "minInclusive"
                            | "maxInclusive"
                            | "minExclusive"
                            | "maxExclusive"
                            // Lexical regex and discrete enumeration facets.
                            | "pattern"
                            | "enumeration"
                            // String/hexBinary character-or-byte length bounds.
                            | "minLength"
                            | "maxLength"
                            // Decimal precision and scale facets.
                            | "totalDigits"
                            | "fractionDigits"
                            // Exact string/hexBinary length (normalized to `xsdLength`).
                            | "length"
                    )
                {
                    // Constraining facet child inside `<xs:restriction>`: extract `@value` and
                    // record it on the inline union member store (if inside a union) or `props`.
                    if let Some(val) = attributes
                        .iter()
                        .find(|a| a.name.local_name == "value")
                        .map(|a| &a.value[..])
                    {
                        // Union member facets stay isolated in `union_member_store` until `</xs:simpleType>`.
                        let is_inline_union_member = union_member_store.is_some();
                        // Select either the active union-member store or the enclosing simpleType store.
                        let target_store = union_member_store.as_mut().unwrap_or(props);
                        if child_local == "enumeration" {
                            // Append allowed enumeration lexical value to the active store.
                            target_store.add_enumeration(val)?;
                            // Validate and register `dfdlx:repValues` / `dfdlx:repValueRanges` on top-level/element enums.
                            // Inline union members do not participate in `dfdlx:repType` enum representation mapping.
                            if !is_inline_union_member {
                                parse_and_validate_enumeration_rep_attributes(
                                    attributes,
                                    val,
                                    target_store,
                                    seen_rep_items,
                                )?;
                            }
                        } else if child_local == "pattern" {
                            // Combine multiple `<xs:pattern>` siblings within a single restriction via regex OR (`|`).
                            // Wrapping each branch in parentheses preserves operator precedence across alternations.
                            let combined = match target_store.get_property("pattern") {
                                Some(prev) => alloc::format!("({})|({})", prev, val),
                                None => String::from(val),
                            };
                            // Persist combined regex pattern on the store (ignoring redundant return status).
                            target_store.set_property("pattern", &combined)?;
                        } else {
                            // Map XSD `length` facet to `xsdLength` so it does not collide with `dfdl:length`.
                            let prop_name = if child_local == "length" {
                                "xsdLength"
                            } else {
                                child_local
                            };
                            // Record scalar facet (`minInclusive`, `maxLength`, `totalDigits`, etc.) on the store.
                            target_store.set_property(prop_name, val)?;
                        }
                    }
                } else if matches!(child_local, "annotation" | "appinfo" | "format") {
                    // Delegate annotation container parsing; `parse_annotation_container` consumes
                    // the matching closing tag, so decrement `depth` back afterward.
                    // Simple types cannot define global variables, formats, or escape schemes, so use dummy sinks.
                    let mut dummy_vars = Vec::new();
                    let mut dummy_fmts = Vec::new();
                    let mut dummy_schemes = Vec::new();
                    // Attribute format annotations to `xs:restriction` when directly inside one, else `xs:simpleType`.
                    let (annot_comp, comp_has_fmt): (Option<&str>, &mut bool) =
                        if in_direct_restriction {
                            (Some("xs:restriction"), rest_has_fmt)
                        } else {
                            (Some("xs:simpleType"), st_has_fmt)
                        };
                    // Bind annotation output targets to `props` so `dfdl:format` properties attach to the type.
                    let mut targets = super::AnnotationParseTargets {
                        // Target property store for the simple type / restriction.
                        store: props,
                        // Unused global declaration sinks.
                        defined_vars: &mut dummy_vars,
                        defined_formats: &mut dummy_fmts,
                        defined_escape_schemes: &mut dummy_schemes,
                        // Forward validation diagnostics to caller's error accumulator.
                        validation_errors,
                        // Track whether `<dfdl:format>` appeared at simpleType vs restriction scope.
                        has_format_annotation: comp_has_fmt,
                        owner_name,
                    };
                    crate::compiler::annotations::parse_annotation_container(
                        missing_property_policy,
                        reader,
                        child_local,
                        &mut targets,
                        annot_comp,
                        ctx,
                    )?;
                    // Balance `depth` since `parse_annotation_container` consumed this container's end tag.
                    depth = depth.saturating_sub(1);
                }
            }
            XmlEvent::EndElement {
                name: ref end_n, ..
            } => {
                // Decrement depth on every closing tag inside `<xs:simpleType>`.
                depth = depth.saturating_sub(1);
                // Depth reaching 0 means we just consumed the closing `</xs:simpleType>`.
                if depth == 0 {
                    break;
                }
                if end_n.local_name == "restriction" && depth == 1 {
                    // Exited direct `<xs:restriction>` back into `<xs:simpleType>`.
                    in_direct_restriction = false;
                } else if end_n.local_name == "simpleType" && depth == 2 && in_union {
                    // Commit the completed inline union member store to the parent union property store.
                    if let Some(ms) = union_member_store.take() {
                        props.try_add_union_member(ms)?;
                    }
                } else if end_n.local_name == "union" && depth == 1 {
                    // Exited `<xs:union>` back into `<xs:simpleType>`.
                    in_union = false;
                }
            }
            // Ignore text, whitespace, and comments inside `<xs:simpleType>`.
            _ => {}
        }
    }

    // Return the parsed simple-type summary to `parse_element_node` or global simple-type parser.
    Ok(SimpleTypeBodyResult {
        // Resolved simple primitive or named base type.
        xsd_type,
        // Raw `@base` QName string from `<xs:restriction>` if present.
        base_type_name,
        // True when a concrete restriction base or union member established a type definition.
        has_type_def,
    })
}
