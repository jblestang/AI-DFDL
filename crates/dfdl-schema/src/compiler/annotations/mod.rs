//! DFDL annotation container traversal, property parsing, and term validation.
//!
//! This module serves as the root coordinator for compiling DFDL 1.0 annotations
//! embedded inside XML Schema (`<xs:annotation>` / `<xs:appinfo>`) nodes. It
//! routes annotation elements to specialized submodules while directly owning
//! container traversal, `<xs:appinfo>` source filtering, `<dfdl:property>`
//! element parsing, attribute allowlist checks, and component-level
//! assertion/variable consistency validation.
//!
//! # Architecture
//!
//! - `assertions`: Parses `<dfdl:assert>` and `<dfdl:discriminator>`
//!   test expressions, patterns, failure types, and failure messages.
//! - `escape_scheme`: Parses `<dfdl:defineEscapeScheme>` and
//!   nested `<dfdl:escapeScheme>` definitions into `PropertyStore` entries.
//! - `format`: Parses `<dfdl:defineFormat>`, `<dfdl:format>`, and
//!   component-scoped format annotations (`<dfdl:element>`, `<dfdl:sequence>`,
//!   `<dfdl:choice>`, `<dfdl:group>`, `<dfdl:simpleType>`).
//! - `variables`: Parses `<dfdl:defineVariable>`,
//!   `<dfdl:setVariable>`, and `<dfdl:newVariableInstance>`, and resolves
//!   QName-valued DFDL properties against in-scope XML namespace bindings.
//!
//! # Key Invariants
//!
//! - Only `<xs:appinfo>` elements with a recognized DFDL `source` URI are
//!   parsed as DFDL annotations; non-DFDL `<xs:appinfo>` blocks and
//!   `<xs:documentation>` subtrees are skipped verbatim.
//! - Format properties inside `<dfdl:property>` elements inherit `dfdlx:` / `daf:`
//!   extension classification either from an explicit prefix in `@name` or from
//!   the enclosing element's namespace when `@name` is unprefixed.
//! - Schema Definition Errors on `<xs:schema>` fail fast immediately, whereas
//!   invalid annotation placements on nested XSD components validate attribute
//!   facets first, skip the offending subtree, and record deferred schema errors
//!   in `PropertyStore` so downstream compilation reports complete diagnostics.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) —
//!   DFDL Annotations in XML Schema
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) —
//!   DFDL Annotation Elements and Placement Rules (Table 10)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) —
//!   Syntax of DFDL Annotations (Short, Long, and Element Forms)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) —
//!   `<xs:appinfo source="...">` Selection
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
//!   DFDL Annotation Element Syntax and Attribute Rules
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) —
//!   `dfdl:assert` and `dfdl:discriminator`
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) —
//!   `dfdl:defineFormat` and `dfdl:format`
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) —
//!   `dfdl:defineEscapeScheme`
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) —
//!   `dfdl:defineVariable`, `dfdl:newVariableInstance`, and `dfdl:setVariable`

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::{extract_dfdl_attributes, is_any_dfdl_ns, is_dfdl_ns};
use crate::compiler::MissingPropertyPolicy;

/// Parsing for `<dfdl:assert>` and `<dfdl:discriminator>` annotations.
mod assertions;
/// Shared stateless annotation parsing helpers (acyclic leaf module).
pub(crate) mod common;
/// Parsing for `<dfdl:defineEscapeScheme>` and `<dfdl:escapeScheme>` annotations.
mod escape_scheme;
/// Parsing for `<dfdl:format>`, `<dfdl:defineFormat>`, and component format annotations.
mod format;
/// Parsing for DFDL variable annotations.
mod variables;

use self::common::COMPONENT_TAGS_WITH_SHORT_FORM;
pub(crate) use self::common::{
    appinfo_source_is_dfdl, parse_dfdl_property_element, reject_dfdl_prefixed_attrs,
    resolve_qname_properties, skip_element_subtree, validate_term_assertions,
};
pub(crate) use self::assertions::parse_assert_like_attributes;
pub(crate) use self::escape_scheme::{
    parse_define_escape_scheme_element, resolve_escape_scheme_ref,
    validate_escape_delimiter_conflict,
};
pub(crate) use self::format::{
    parse_define_format_element, resolve_ref_formats, resolve_ref_formats_bounded,
};
pub(crate) use self::variables::parse_define_variable_element;

/// Recursively parses an `<xs:annotation>` or `<xs:appinfo>` container
/// element and dispatches all child DFDL annotations.
///
/// Consumes XML events from `reader` until the matching `EndElement` for
/// `container_tag` (`"annotation"` or `"appinfo"`) is encountered. Tracks
/// enclosing format annotation context (`enclosing_annotation`,
/// `format_local_keys`) and per-annotation variable reference uniqueness
/// (`set_refs`, `nvi_refs`) across sibling children.
///
/// # Arguments
///
/// * `reader` - Streaming XML event reader positioned just inside
///   `container_tag`.
/// * `container_tag` - Local name of the container element whose `EndElement`
///   terminates this loop (typically `"annotation"` or `"appinfo"`).
/// * `targets` - Mutable `AnnotationParseTargets` collecting compiled
///   properties, variable definitions, named formats, escape schemes, and
///   validation diagnostics for the host component.
/// * `component_tag` - Qualified tag name of the host XSD component (e.g.,
///   `Some("xs:schema")`, `Some("xs:element")`, `Some("xs:complexType")`),
///   used to enforce DFDL Table 10 placement rules.
/// * `ctx` - Shared `ParseNodeContext` providing XSD namespace prefixes and
///   the document's `targetNamespace`.
///
/// # Placement & Error-Handling Policy
///
/// - `<xs:documentation>` subtrees are skipped unconditionally.
/// - `<xs:appinfo>` blocks are recursed into only when
///   `appinfo_source_is_dfdl` returns `true`; non-DFDL appinfo subtrees are
///   skipped.
/// - On `xs:complexType` and `xs:restriction`, only `dfdl:setVariable` and
///   `dfdl:newVariableInstance` are parsed; other DFDL annotations are
///   skipped (while setting `has_format_annotation = true` on `xs:complexType`).
/// - On `xs:schema`, invalid annotation placements return an immediate
///   `SchemaDefinition` error; on nested components, attribute facets are
///   pre-validated, the invalid subtree is skipped, and the error is deferred
///   into `store`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on unknown XSD/DFDL or foreign
/// elements inside annotations, immediate schema-level placement violations,
/// or errors propagated from submodule annotation handlers.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) —
///   XML Schema `<xs:annotation>` and `<xs:appinfo>` nesting
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) —
///   Annotation-to-component placement rules (Table 10)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) —
///   `<xs:appinfo source="...">` filtering
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) —
///   Format annotation and `<dfdl:property>` rules
pub(crate) fn parse_annotation_container(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    container_tag: &str,
    targets: &mut super::AnnotationParseTargets<'_>,
    component_tag: Option<&str>,
    ctx: super::ParseNodeContext<'_>,
) -> DFDLResult<()> {
    let super::AnnotationParseTargets {
        store,
        defined_vars,
        defined_formats,
        defined_escape_schemes,
        validation_errors,
        has_format_annotation,
        owner_name,
    } = targets;
    let super::ParseNodeContext {
        xsd_prefixes,
        target_namespace,
        element_form_default: _,
    } = ctx;
    // Tracks the active enclosing format annotation tag (e.g., `"format"`, `"element"`)
    // so `<dfdl:property>` knows whether it appears in a legal parent and can
    // reset cleanly when that annotation's `EndElement` arrives.
    let mut enclosing_annotation: Option<String> = None;
    // Property keys seen within the active `<dfdl:format>` element (attribute
    // form plus child `<dfdl:property>` elements) to catch duplicates.
    let mut format_local_keys: Vec<String> = Vec::new();
    // Variable QNames already bound by `setVariable` / `newVariableInstance` in this annotation.
    let mut set_refs: Vec<(Option<dfdl_core::Namespace>, String)> = Vec::new();
    let mut nvi_refs: Vec<(Option<dfdl_core::Namespace>, String)> = Vec::new();
    while let Some(event) = crate::compiler::next_schema_event(reader)? {
        match event {
            XmlEvent::StartElement {
                name,
                attributes,
                location,
            } => {
                // Refresh `store`'s namespace table on every element entry so QName
                // properties and expressions see namespaces declared on annotations.
                store.update_namespaces(
                    &reader
                        .try_current_element_namespace_bindings()
                        .map_err(crate::xml_error_to_dfdl)?,
                )?;
                let local = name.local_name.as_str();
                // Recognize XSD `<xs:annotation>` / `<xs:appinfo>` even when written
                // unprefixed inside a schema whose `targetNamespace` equals the XSD NS.
                let is_xsd = super::is_xsd_element_name(&name, xsd_prefixes)
                    || (name.prefix.is_none()
                        && name.namespace.as_deref() == target_namespace
                        && matches!(local, "appinfo" | "annotation"));
                let is_dfdl = is_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());
                let is_any_dfdl =
                    is_any_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());

                // Ignore human-readable `<xs:documentation>` subtrees completely.
                if is_xsd && local == "documentation" {
                    common::skip_element_subtree(reader, local)?;
                    continue;
                }
                // Reject any XSD element inside an annotation container other than
                // `<xs:appinfo>` or nested `<xs:annotation>`.
                if is_xsd && local != "appinfo" && local != "annotation" {
                    let prefix = name.prefix.as_deref().unwrap_or("xs");
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid dfdl annotation: {}:{}",
                        prefix,
                        local
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Reject elements from foreign (non-XSD, non-DFDL) namespaces inside
                // a validated DFDL `<xs:appinfo>` or `<xs:annotation>` container.
                if !is_xsd && !is_any_dfdl {
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid element '{}' in DFDL annotation",
                        local
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // OGF GFD.240 §6.2 Table 10: `<dfdl:setVariable>` and `<dfdl:newVariableInstance>`
                // are forbidden on `xs:complexType`/`xs:restriction`; non-variable DFDL annotations on
                // `xs:restriction` are rejected under `StrictDfdl10` (`AUD-H10`, compat preserves legacy TDML).
                if matches!(component_tag, Some("xs:complexType" | "xs:restriction"))
                    && (is_dfdl || is_any_dfdl)
                {
                    let strict_illegal = matches!(
                        missing_property_policy,
                        crate::MissingPropertyPolicy::StrictDfdl10
                    );
                    if strict_illegal || matches!(local, "setVariable" | "newVariableInstance")
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: <dfdl:{}> is not allowed on {}",
                            local,
                            component_tag.unwrap_or("component")
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidAnnotationPlacement,
                            &msg,
                        ));
                    }
                    if component_tag == Some("xs:complexType") {
                        **has_format_annotation = true;
                    }
                    common::skip_element_subtree(reader, local)?;
                    continue;
                }
                // Enforce DFDL §6.2 Table 10 mapping between annotation elements
                // and their permitted host XSD component tags.
                if is_dfdl
                    && matches!(
                        local,
                        "element"
                            | "sequence"
                            | "choice"
                            | "group"
                            | "simpleType"
                            | "format"
                            | "defineFormat"
                            | "defineEscapeScheme"
                            | "defineVariable"
                    )
                {
                    let expected_comp = match local {
                        "element" => Some("xs:element"),
                        "sequence" => Some("xs:sequence"),
                        "choice" => Some("xs:choice"),
                        "group" => Some("xs:group"),
                        "simpleType" => Some("xs:simpleType"),
                        "format" | "defineFormat" | "defineEscapeScheme" | "defineVariable" => {
                            Some("xs:schema")
                        }
                        _ => None,
                    };
                    if let Some(exp) = expected_comp {
                        if component_tag != Some(exp) {
                            // Emit a specialized hint when model-group annotations
                            // (`sequence`/`choice`/`group`) are misplaced on `xs:element`.
                            let msg = if component_tag == Some("xs:element")
                                && matches!(local, "sequence" | "choice" | "group")
                            {
                                alloc::format!(
                                    "Schema Definition Error: DFDL annotation type dfdl:{} expected dfdl:element for {}",
                                    local,
                                    owner_name.unwrap_or("element")
                                )
                            } else {
                                alloc::format!(
                                    "Schema Definition Error: DFDL annotation dfdl:{} may only be used on {}",
                                    local, exp
                                )
                            };
                            // Schema-level misplacements fail immediately; component-level
                            // misplacements defer the error after draining the subtree.
                            if component_tag == Some("xs:schema") {
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                    &msg,
                                ));
                            }
                            // Validate attribute facets before reporting Table 10 placement
                            // so lexical/facet errors surface when both are present.
                            if matches!(
                                local,
                                "element"
                                    | "sequence"
                                    | "choice"
                                    | "group"
                                    | "simpleType"
                                    | "format"
                            ) {
                                let mut tmp_store = PropertyStore::new();
                                if let Err(attr_err) =
                                    extract_dfdl_attributes(&attributes, &mut tmp_store)
                                        .and_then(|()| tmp_store.validate_property_entities())
                                {
                                    store.add_deferred_schema_error(&alloc::format!(
                                        "{}", attr_err
                                    ))?;
                                }
                            }
                            common::skip_element_subtree(reader, local)?;
                            store.add_deferred_schema_error(&msg)?;
                            continue;
                        }
                    }
                }
                // Dispatch each recognized DFDL annotation element to its handler.
                if is_dfdl
                    && matches!(
                        local,
                        "element" | "sequence" | "choice" | "format" | "simpleType" | "group"
                    )
                {
                    // Format-bearing annotations (`dfdl:format`, `dfdl:element`, etc.).
                    let mut fmt_state = format::FormatAnnotationState {
                        has_format_annotation,
                        enclosing_annotation: &mut enclosing_annotation,
                        format_local_keys: &mut format_local_keys,
                    };
                    format::handle_format_annotation_element(
                        reader,
                        local,
                        &attributes,
                        store,
                        component_tag,
                        &mut fmt_state,
                    )?;
                } else if is_dfdl && local == "setVariable" {
                    // Variable assignment (`dfdl:setVariable`) on terms or schema components.
                    variables::handle_set_variable_element(
                        reader,
                        local,
                        &attributes,
                        location,
                        store,
                        component_tag,
                        &mut set_refs,
                    )?;
                } else if is_dfdl && local == "assert" {
                    // Assertions are only legal on components supporting short-form terms.
                    if !component_tag
                        .is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c))
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:assert is not allowed on {}",
                            component_tag.unwrap_or("this component")
                        );
                        if component_tag == Some("xs:schema") {
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                &msg,
                            ));
                        }
                        common::skip_element_subtree(reader, local)?;
                        store.add_deferred_schema_error(&msg)?;
                        continue;
                    }
                    assertions::parse_assert_like_attributes(reader, &attributes, store, false)?;
                } else if is_dfdl && local == "discriminator" {
                    // Discriminators share the same component placement restrictions as assertions.
                    if !component_tag
                        .is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c))
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:discriminator is not allowed on {}",
                            component_tag.unwrap_or("this component")
                        );
                        if component_tag == Some("xs:schema") {
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                &msg,
                            ));
                        }
                        common::skip_element_subtree(reader, local)?;
                        store.add_deferred_schema_error(&msg)?;
                        continue;
                    }
                    assertions::parse_assert_like_attributes(reader, &attributes, store, true)?;
                } else if is_any_dfdl && local == "property" {
                    // `<dfdl:property>` must be nested inside an active format annotation,
                    // never directly under `<xs:appinfo>`.
                    if enclosing_annotation.is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: The dfdl:property annotation element is not allowed directly under xs:appinfo in '{}'",
                            component_tag.unwrap_or("unknown")
                        );
                        if component_tag == Some("xs:schema") {
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                &msg,
                            ));
                        }
                        // Consume the body of the misplaced `<dfdl:property>` before continuing.
                        let _ = common::read_annotation_inner_text_static(reader, "property")?;
                        store.add_deferred_schema_error(&msg)?;
                        continue;
                    }
                    // Check for short-form conflicts only when the host component allows short form.
                    let short_check =
                        component_tag.filter(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(c));
                    common::parse_dfdl_property_element(
                        reader,
                        &name,
                        &attributes,
                        store,
                        Some(&mut format_local_keys),
                        component_tag == Some("xs:schema"),
                        short_check,
                    )?;
                } else if is_dfdl && local == "defineVariable" {
                    // Schema-level variable declaration (`dfdl:defineVariable`).
                    variables::parse_define_variable_element(
                        reader,
                        &attributes,
                        xsd_prefixes,
                        defined_vars,
                        target_namespace,
                        store,
                    )?;
                } else if is_dfdl && local == "newVariableInstance" {
                    // Scoped variable instance (`dfdl:newVariableInstance`).
                    variables::handle_new_variable_instance_element(
                        reader,
                        local,
                        &attributes,
                        location,
                        store,
                        component_tag,
                        &mut nvi_refs,
                    )?;
                } else if is_dfdl && local == "defineFormat" {
                    // Named reusable format definition (`dfdl:defineFormat`).
                    format::parse_define_format_element(
                        reader,
                        &attributes,
                        defined_formats,
                        target_namespace,
                        validation_errors,
                    )?;
                } else if is_dfdl && local == "defineEscapeScheme" {
                    // Named reusable escape scheme definition (`dfdl:defineEscapeScheme`).
                    escape_scheme::parse_define_escape_scheme_element(
                        reader,
                        &attributes,
                        defined_escape_schemes,
                        target_namespace,
                    )?;
                } else if is_xsd && local == "appinfo" {
                    // Recurse into `<xs:appinfo>` only when its `source` identifies DFDL.
                    let is_valid_dfdl_source = common::appinfo_source_is_dfdl(&attributes, store);
                    if is_valid_dfdl_source {
                        let mut sub_targets = super::AnnotationParseTargets {
                            store,
                            defined_vars,
                            defined_formats,
                            defined_escape_schemes,
                            validation_errors,
                            has_format_annotation,
                            owner_name: *owner_name,
                        };
                        parse_annotation_container(
    missing_property_policy,
                            reader,
                            local,
                            &mut sub_targets,
                            component_tag,
                            ctx,
                        )?;
                    } else {
                        // Skip third-party or missing-source `<xs:appinfo>` subtrees untouched.
                        common::skip_element_subtree(reader, local)?;
                    }
                } else if is_xsd && local == "annotation" {
                    // Nested `<xs:annotation>` delegates recursively while sharing `targets`.
                    let mut sub_targets = super::AnnotationParseTargets {
                        store,
                        defined_vars,
                        defined_formats,
                        defined_escape_schemes,
                        validation_errors,
                        has_format_annotation,
                        owner_name: *owner_name,
                    };
                    parse_annotation_container(
    missing_property_policy,
                        reader,
                        local,
                        &mut sub_targets,
                        component_tag,
                        ctx,
                    )?;
                } else if is_dfdl {
                    // Fail on unrecognized elements in the standard DFDL namespace.
                    let msg = alloc::format!(
                        "Schema Definition Error: Unknown DFDL annotation element 'dfdl:{}'",
                        local
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            XmlEvent::EndElement { name, .. } => {
                // Clear the active format annotation marker when its closing tag arrives.
                if let Some(ref enc) = enclosing_annotation {
                    if enc == &name.local_name {
                        enclosing_annotation = None;
                    }
                }
                // Exit the recursive loop once the enclosing container tag closes.
                if name.local_name == container_tag {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
