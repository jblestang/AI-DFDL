//! Parsing and static validation of DFDL model groups (`<xs:sequence>`, `<xs:choice>`,
//! `<xs:group>` definitions, and `<xs:group ref="...">` references).
//!
//! # Architecture Role
//!
//! This module implements the model-group methods on `SchemaCompiler` during the XML Schema
//! compilation pass, converting StAX-style `XmlEvent` streams from `XmlReader` into AST nodes
//! (`XsdSequence`, `XsdChoice`, and `XsdTerm::GroupRef`) and enforcing DFDL structural rules
//! before runtime schema compilation proceeds.
//!
//! # Key Invariants
//!
//! - **XSD Subset Enforcement**: Unsupported XML Schema constructs (`<xs:all>`, `<xs:any>`,
//!   `<xs:attribute>`, `<xs:attributeGroup>`, `<xs:anyAttribute>`) are rejected immediately with
//!   `DFDLErrorKind::SchemaDefinition`.
//! - **Single Model Group per Named Group**: A global `<xs:group name="...">` definition must
//!   contain exactly one `<xs:sequence>` or `<xs:choice>` and cannot embed a direct `<xs:group>`
//!   child or a top-level `dfdl:hiddenGroupRef` sequence.
//! - **Hidden Group Safety**: Sequences with `dfdl:hiddenGroupRef` cannot declare child terms,
//!   asserts, or discriminators, and all format properties other than `hiddenGroupRef` are
//!   stripped per DFDL-14-039R. Circular hidden-group references are caught by
//!   `check_hidden_group_cycles` prior to element defaultability/OVC checks in
//!   `validate_hidden_group_elements`.
//! - **Depth Bounding**: Recursive traversals in `can_term_produce_output_without_infoset` and
//!   `validate_hidden_group_elements` cap recursion at depth `16` to prevent stack overflow on
//!   unbounded or cyclic complex-type graphs.
//!
//! # AST Lowering & Validation Pipeline
//!
//! ```text
//! XmlReader events
//!   ├── <xs:group name="...">   ──▶ parse_group_definition()       ──▶ XsdSequence (or Choice wrapper)
//!   ├── <xs:sequence>           ──▶ parse_sequence_node()          ──▶ XsdSequence (+ hiddenGroupRef)
//!   ├── <xs:choice>             ──▶ parse_choice_node()            ──▶ XsdChoice (+ validate_choice_branches)
//!   └── <xs:group ref="...">    ──▶ parse_group_ref_node()         ──▶ XsdTerm::GroupRef
//!                                        │
//!                                        ▼ (for hidden groups)
//!                          check_hidden_group_cycles()
//!                                        │
//!                                        ▼
//!                          validate_hidden_group_elements()
//!                            └── can_term_produce_output_without_infoset()
//! ```
//!
//! # PropertyStore Metadata Flags
//!
//! Parsing populates several non-DFDL-property flags on `PropertyStore::meta_mut()` for
//! downstream compiler validation passes:
//! - `group_is_choice`: Marks a global `<xs:group>` wrapper `XsdSequence` whose sole member is
//!   an `XsdTerm::Choice`.
//! - `group_decl_annotation_warn`: Signals that a global `<xs:group>` declaration carried a
//!   direct `<xs:annotation>/<xs:appinfo>` element.
//! - `hidden_group_ref_attr`: Distinguishes attribute-form `dfdl:hiddenGroupRef` on
//!   `<xs:sequence>` from annotation-form `<dfdl:sequence hiddenGroupRef="..."/>`.
//! - `choice_bad_occurs`: Records offending `minOccurs` or `maxOccurs` attribute names on
//!   `<xs:choice>` for deferred schema-definition error reporting.
//!
//! # Namespace & QName Resolution Rules
//!
//! Group references (`<xs:group ref="...">` and `dfdl:hiddenGroupRef`) must resolve against
//! active `xmlns` declarations at the reference site. `resolve_ref_qname_strict` checks the
//! live `XmlReader` scope first and falls back to `PropertyStore::in_scope_namespaces` (using
//! reverse iteration so innermost shadowed declarations win). Prefixed references with no
//! binding fail immediately rather than silently degrading to unqualified names; unprefixed
//! references inherit the active default namespace if one is bound.
//!
//! # Hidden Group Rules
//!
//! Hidden groups (`dfdl:hiddenGroupRef` on `<xs:sequence>`) allow binary fields such as length
//! prefixes or framing delimiters to be parsed and unparsed without appearing in the DFDL
//! infoset. Because no infoset values are supplied during unparsing, DFDL §14.5 requires hidden
//! groups to be acyclic and every required leaf element inside them to carry either
//! `dfdl:outputValueCalc`, a schema `default`, or `nillable="true"` (locally or on its
//! referenced global element declaration).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD subset and occurrence constraints on groups)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Unsupported XSD constructs and model groups)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and properties)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups and `dfdl:hiddenGroupRef`)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups and branch rules)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Model group schema components)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use super::*;
use crate::annotation::extract_dfdl_attributes_for_element;
use crate::xsd_ast::{XsdChoice, XsdSequence, XsdTerm};

/// Resolves a `QName` reference (`dfdl:hiddenGroupRef` or `<xs:group ref="...">`) strictly
/// against in-scope namespace bindings, rejecting undeclared prefixes.
///
/// Resolution first consults the live `XmlReader` namespace stack and falls back to the
/// most recently recorded binding in `store` (if provided). Unprefixed names inherit the
/// active default namespace if one is bound; otherwise they produce a no-namespace local `QName`.
///
/// # Arguments
///
/// - `reader`: Active XML event reader holding live `xmlns` scope bindings.
/// - `store`: Optional `PropertyStore` containing captured in-scope namespaces for deferred
///   attribute resolution (such as annotation-form `hiddenGroupRef` parsed after element start).
/// - `raw`: Raw attribute value (trimmed internally before parsing prefix and local name).
/// - `context_label`: Human-readable label (e.g., `"hiddenGroupRef"` or `"group ref"`) included
///   in diagnostics when a prefix is unbound.
///
/// # Returns
///
/// A resolved `QName` carrying the matched namespace URI (if any), local name, and optional
/// original prefix.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `raw` specifies a namespace prefix that is not
/// bound in either `reader` or `store`.
///
/// # Edge Cases
///
/// - Leading and trailing XML attribute whitespace in `raw` is trimmed before splitting.
/// - Shadowed namespace prefixes are resolved to the innermost binding via reverse scan of
///   `store.in_scope_namespaces()`.
/// - Unprefixed QNames with no default namespace in scope become unqualified `QName::local`
///   values rather than failing.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
fn resolve_ref_qname_strict(
    reader: &XmlReader,
    store: Option<&PropertyStore>,
    raw: &str,
    context_label: &str,
) -> DFDLResult<QName> {
    // Trim surrounding XML attribute whitespace before splitting `prefix:local`.
    let parsed = QName::parse(raw.trim());
    if let Some(ref p) = parsed.prefix {
        // Prefer the live reader's namespace stack; fall back to the innermost matching
        // binding captured on `store` (reverse scan yields innermost shadowing scope).
        // Checking `reader` first ensures bindings declared directly on the current start
        // element are visible even before they are copied into a `PropertyStore`.
        let uri_opt = reader.resolve_prefix(p).or_else(|| {
            store.and_then(|s| {
                s.in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, u)| u.as_str())
            })
        });
        // Reject undeclared prefixes immediately instead of silently treating them as local.
        let Some(uri) = uri_opt else {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::General,
                &alloc::format!(
                    "Schema Definition Error: Undeclared namespace prefix '{}' in {} '{}'",
                    p,
                    context_label,
                    raw.trim()
                ),
            ));
        };
        // Preserve both the resolved namespace URI and the original lexical prefix.
        Ok(QName::with_namespace(
            uri,
            &parsed.local_name,
            Some(p.as_str()),
        ))
    } else if let Some(def_uri) = reader.resolve_default_ns().or_else(|| {
        // For unprefixed QNames, look up the innermost default namespace (`pfx == ""`) so
        // references to groups in the default target namespace resolve consistently.
        store.and_then(|s| {
            s.in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx.is_empty())
                .map(|(_, u)| u.as_str())
        })
    }) {
        // Preserve `prefix: None` when resolved via default namespace.
        Ok(QName::with_namespace(def_uri, &parsed.local_name, None))
    } else {
        // No prefix and no default namespace in scope: construct an unqualified local QName.
        // Downstream lookup will match no-namespace global groups.
        Ok(QName::local(&parsed.local_name))
    }
}

/// Model-group parsing and static validation methods on `SchemaCompiler`.
/// Parses a global `<xs:group name="...">` model-group definition after its opening
/// start tag has been consumed.
///
/// A valid DFDL named group wraps exactly one top-level `<xs:sequence>` or `<xs:choice>`
/// (represented uniformly in the AST as an `XsdSequence`, with `group_is_choice` metadata
/// flagged when the inner model group is a choice). Annotations placed directly on the
/// `<xs:group>` declaration are scanned for `<xs:appinfo>` children so downstream checks can
/// emit the required warning (`group_decl_annotation_warn`), since DFDL format annotations
/// belong on the inner sequence/choice or on referencing `<xs:group ref="...">` elements.
///
/// # Arguments
///
/// - `reader`: XML event stream positioned immediately inside `<xs:group name="...">`.
/// - `xsd_prefixes`: Prefixes bound to the W3C XML Schema namespace in the enclosing document.
/// - `target_namespace`: Effective `targetNamespace` URI of the current schema, if any.
/// - `element_form_default`: Whether local elements default to `qualified` (`true`).
///
/// # Returns
///
/// An `XsdSequence` representing the named group's body. For a choice-based group, the
/// returned sequence has a single `XsdTerm::Choice` member and `group_is_choice = true` in
/// its `PropertyStore` metadata.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - A direct `<xs:group>` child appears inside the global `<xs:group>` definition.
/// - An unsupported XSD construct (`xs:all`, `xs:any`, `xs:attribute`, `xs:attributeGroup`,
///   `xs:anyAttribute`) appears.
/// - Zero or more than one top-level model group (`<xs:sequence>` / `<xs:choice>`) is present.
/// - The inner `<xs:sequence>` specifies `dfdl:hiddenGroupRef` (prohibited on group definitions).
/// - Underlying XML parsing fails.
///
/// # Edge Cases
///
/// - Pure `<xs:documentation>` inside a direct `<xs:annotation>` does not trigger
///   `group_decl_annotation_warn`; only `<xs:appinfo>` in the XSD namespace does.
/// - Choice-based global groups are returned wrapped in a synthetic `XsdSequence` whose
///   metadata flag `group_is_choice` is `true` and whose `members` contains one
///   `XsdTerm::Choice`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(crate) fn parse_group_definition(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    xsd_prefixes: &[String],
    target_namespace: Option<&str>,
    element_form_default: bool,
) -> DFDLResult<XsdSequence> {
    // Placeholder sequence used either directly (for xs:sequence) or as a single-choice
    // container (for xs:choice).
    let mut group_seq = XsdSequence {
        members: Vec::new(),
        properties: PropertyStore::new(),
    };
    // Depth starts at 1 because the caller already consumed the opening `<xs:group>`.
    let mut depth: usize = 1;
    // Count of direct model groups (`xs:sequence` / `xs:choice`); must equal 1 at EOF.
    let mut model_group_count: usize = 0;
    // Tracks whether `<xs:annotation>/<xs:appinfo>` was placed on `<xs:group>` itself.
    let mut has_group_decl_annotation = false;
    // Stream child events until the balancing `</xs:group>` end tag lowers `depth` to 0.
    while let Some(event) = crate::compiler::next_schema_event(reader)? {
        match event {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                let local = name.local_name.as_str();
                if local == "group" {
                    // A direct `<xs:group>` inside a global group definition is invalid XSD/DFDL.
                    // Inner `<xs:group ref="...">` tags inside `<xs:sequence>` or `<xs:choice>` are
                    // consumed by `parse_sequence_node`/`parse_choice_node` and never reach here.
                    if depth == 1 && super::is_xsd_element_name(&name, xsd_prefixes) {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: Global xs:group definition cannot contain a direct xs:group child",
                        ));
                    }
                    depth = depth.saturating_add(1);
                } else if local == "annotation" && depth == 1 {
                    // Consume annotations directly attached to `<xs:group>` without treating
                    // them as annotations on the inner sequence/choice; flag `<xs:appinfo>` so
                    // a schema warning can be emitted later. Pure `<xs:documentation>` leaves
                    // `has_group_decl_annotation` false.
                    let mut ann_depth: usize = 1;
                    while let Some(ann_ev) = crate::compiler::next_schema_event(reader)? {
                        match ann_ev {
                            XmlEvent::StartElement {
                                name: ref ann_child,
                                ..
                            } => {
                                // Only direct `<xs:appinfo>` children (`ann_depth == 1`) count as
                                // DFDL group-declaration annotations.
                                if ann_depth == 1
                                    && ann_child.local_name == "appinfo"
                                    && super::is_xsd_element_name(ann_child, xsd_prefixes)
                                {
                                    has_group_decl_annotation = true;
                                }
                                ann_depth = ann_depth.saturating_add(1);
                            }
                            XmlEvent::EndElement { name: end_n, .. } if ann_depth > 0 => {
                                ann_depth = ann_depth.saturating_sub(1);
                                // Exit the annotation sub-loop once its balancing end tag closes.
                                if ann_depth == 0 && end_n.local_name == "annotation" {
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                } else if super::is_xsd_element_name(&name, xsd_prefixes)
                    && matches!(
                        local,
                        "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                    )
                {
                    // DFDL §5.2 excludes unordered XSD `all`, wildcards, and attribute constructs.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            local
                        ),
                    ));
                } else if local == "sequence" {
                    // Enforce the XSD/DFDL constraint of a single top-level model group.
                    if model_group_count > 0 {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: Global xs:group definition must contain exactly one model group (xs:sequence or xs:choice)",
                        ));
                    }
                    model_group_count = model_group_count.saturating_add(1);
                    // Thread enclosing schema namespace and qualification context into the sequence.
                    let node_ctx = super::ParseNodeContext {
                        xsd_prefixes,
                        target_namespace,
                        element_form_default,
                    };
                    // Parse the body `<xs:sequence>` recursively until its `</xs:sequence>` tag.
                    let seq = parse_sequence_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        node_ctx,
                    )?;
                    // Per DFDL §14.5, a named group's top-level sequence cannot itself be a
                    // `hiddenGroupRef`.
                    if seq.properties.get_property("hiddenGroupRef").is_some() {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: The model group of a group definition cannot be a sequence with dfdl:hiddenGroupRef",
                        ));
                    }
                    // Adopt the parsed sequence directly as the group's AST representation.
                    group_seq = seq;
                } else if local == "choice" {
                    // Enforce the XSD/DFDL constraint of a single top-level model group.
                    if model_group_count > 0 {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                            "Schema Definition Error: Global xs:group definition must contain exactly one model group (xs:sequence or xs:choice)",
                        ));
                    }
                    model_group_count = model_group_count.saturating_add(1);
                    // Parse the body `<xs:choice>` recursively until its `</xs:choice>` tag.
                    let choice = parse_choice_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        xsd_prefixes,
                        target_namespace,
                        element_form_default,
                    )?;
                    // Wrap the choice inside `group_seq` and mark `group_is_choice` so group
                    // instantiation preserves choice semantics.
                    group_seq.properties.meta_mut().group_is_choice = true;
                    group_seq.members.push(XsdTerm::Choice(choice));
                }
            }
            XmlEvent::EndElement { name, .. } if name.local_name == "group" => {
                // Decrement nesting depth and stop once the outer `<xs:group>` closes.
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    // Reject empty `<xs:group>` definitions lacking any sequence or choice.
    if model_group_count == 0 {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: Global xs:group definition cannot be empty; expected xs:sequence or xs:choice",
        ));
    }
    // Propagate the declaration-level appinfo flag for later warning emission; this must
    // happen after `group_seq = seq` so sequence-group properties do not overwrite the flag.
    if has_group_decl_annotation {
        group_seq.properties.meta_mut().group_decl_annotation_warn = true;
    }
    Ok(group_seq)
}

/// Parses an `<xs:sequence>` model group after its opening start tag has been consumed.
///
/// Extracts inline DFDL sequence attributes and in-scope namespace bindings, parses child
/// terms (`<xs:element>`, nested `<xs:sequence>`, `<xs:choice>`, `<xs:group>`) as well as
/// `<xs:annotation>` / `<xs:appinfo>` blocks, and enforces DFDL sequence invariants:
/// - Supports `dfdl:hiddenGroupRef` in either attribute form on `<xs:sequence>` or
///   annotation form (`<dfdl:sequence hiddenGroupRef="...">`), synthesizing a single
///   `XsdTerm::GroupRef` marked with `is_hidden_group = "true"`.
/// - Rejects empty `hiddenGroupRef` QNames, child elements/groups on hidden-group sequences,
///   DFDL `assert`/`discriminator` statements on hidden-group sequences, and strips all other
///   DFDL format properties on hidden-group sequences per DFDL-14-039R.
/// - Rejects empty unordered sequences (`dfdl:sequenceKind="unordered"` with no members).
/// - Rejects unsupported XSD constructs (`xs:all`, `xs:any`, `xs:attribute`,
///   `xs:attributeGroup`, `xs:anyAttribute`).
///
/// # Arguments
///
/// - `reader`: XML event stream positioned immediately inside `<xs:sequence>`.
/// - `attributes`: Attributes from the opening `<xs:sequence>` tag.
/// - `ctx`: Shared schema parsing context (`xsd_prefixes`, `target_namespace`,
///   `element_form_default`).
///
/// # Returns
///
/// The parsed `XsdSequence` containing its child `members` and `PropertyStore`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` for invalid `hiddenGroupRef` usage,
/// unsupported XSD constructs, empty unordered sequences, undeclared QName prefixes, or
/// malformed child elements/annotations.
///
/// # Edge Cases
///
/// - When `dfdl:hiddenGroupRef` appears as an attribute on `<xs:sequence>`, its synthetic
///   `XsdTerm::GroupRef` is pushed before child parsing so any subsequent child element or
///   group increases `members.len()` above `1` and triggers the DFDL §14.5 child error.
/// - When `hiddenGroupRef` appears inside `<xs:annotation>/<xs:appinfo>/<dfdl:sequence>`,
///   the `hidden_group_ref_attr` flag is `false`, so resolution runs post-loop and rejects
///   any non-empty `members` vector.
/// - Assertions and discriminators are rejected before DFDL-14-039R strips non-`hiddenGroupRef`
///   format properties, ensuring invalid DFDL statements on hidden sequences are never
///   silently dropped.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(crate) fn parse_sequence_node(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    attributes: &[Attribute],
    ctx: super::ParseNodeContext<'_>,
) -> DFDLResult<XsdSequence> {
    // Destructure the shared node context for local forwarding into child parsers.
    let super::ParseNodeContext {
        xsd_prefixes,
        target_namespace,
        element_form_default,
    } = ctx;
    // Initialize an empty property store for this `<xs:sequence>`.
    let mut seq_props = PropertyStore::new();
    // Extract DFDL short-form attributes directly on `<xs:sequence>`.
    extract_dfdl_attributes_for_element(attributes, &mut seq_props, Some("xs:sequence"))?;
    // Snapshot in-scope `xmlns` bindings before child events mutate the reader's scope
    // stack, so annotation-form QNames can still resolve after `</xs:sequence>`.
    seq_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
    let mut members = Vec::new();

    // Attribute-form `dfdl:hiddenGroupRef`: handle upfront so namespace resolution uses the
    // live reader state at the `<xs:sequence>` start tag. Setting `hidden_group_ref_attr`
    // prevents the post-loop annotation handler from re-processing the same property.
    if let Some(hgr) = attributes
        .iter()
        .find(|a| a.name.local_name == "hiddenGroupRef")
        .map(|a| &a.value[..])
    {
        // Empty QName strings are invalid for `hiddenGroupRef`.
        if hgr.trim().is_empty() {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Cannot be empty string QName for hiddenGroupRef",
            ));
        }
        // Resolve the referenced group QName strictly against live/stored bindings.
        let g_qname = resolve_ref_qname_strict(reader, Some(&seq_props), hgr, "hiddenGroupRef")?;
        // Synthesize an `XsdTerm::GroupRef` flagged as a hidden group; `members.len()` is 1.
        // Later, `check_hidden_group_cycles` keys off `is_hidden_group` to start DFS.
        let mut hg_props = PropertyStore::new();
        hg_props.set_property("is_hidden_group", "true")?;
        members.push(XsdTerm::GroupRef(g_qname, hg_props));
        // Normalize stored `hiddenGroupRef` value and record attribute-form provenance.
        seq_props.set_property("hiddenGroupRef", hgr.trim())?;
        seq_props.meta_mut().hidden_group_ref_attr = true;
    }

    // Consume child elements and annotations until the matching `</xs:sequence>` end tag.
    while let Some(event) = crate::compiler::next_schema_event(reader)? {
        match event {
            XmlEvent::StartElement {
                name,
                attributes,
                location,
            } => {
                let local = name.local_name.as_str();
                if local == "element" {
                    // Parse child element declaration/reference (`is_top_level = false`).
                    // Any explicit child element here will fail validation if `hiddenGroupRef`
                    // is also active on this sequence.
                    let elem = crate::compiler::elements::parse_element_node(
                        missing_property_policy,
                        reader,
                        &name,
                        &attributes,
                        location,
                        ctx,
                        false,
                    )?;
                    members.push(XsdTerm::Element(elem));
                } else if super::is_xsd_element_name(&name, xsd_prefixes)
                    && matches!(
                        local,
                        "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                    )
                {
                    // Reject unsupported XML Schema constructs within a sequence per DFDL §5.2.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            local
                        ),
                    ));
                } else if local == "sequence" {
                    // Recursively parse nested `<xs:sequence>` using the same schema context.
                    let seq =
                        parse_sequence_node(missing_property_policy, reader, &attributes, ctx)?;
                    members.push(XsdTerm::Sequence(seq));
                } else if local == "choice" {
                    // Recursively parse nested `<xs:choice>` branch container.
                    let choice = parse_choice_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        xsd_prefixes,
                        target_namespace,
                        element_form_default,
                    )?;
                    members.push(XsdTerm::Choice(choice));
                } else if local == "group" {
                    // Parse model group reference `<xs:group ref="...">` inside the sequence.
                    let group_term = parse_group_ref_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        xsd_prefixes,
                    )?;
                    members.push(group_term);
                } else if super::is_xsd_element_name(&name, xsd_prefixes)
                    && matches!(
                        local,
                        "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                    )
                {
                    // Guard against unsupported XSD constructs if reached after group branches.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            local
                        ),
                    ));
                } else if (local == "annotation" || local == "appinfo")
                    && super::is_xsd_element_name(&name, xsd_prefixes)
                {
                    // Skip non-DFDL `<xs:appinfo>` blocks without parsing their contents.
                    if local == "appinfo"
                        && !crate::compiler::annotations::appinfo_source_is_dfdl(
                            &attributes,
                            &mut seq_props,
                        )
                    {
                        crate::compiler::annotations::skip_element_subtree(reader, local)?;
                        continue;
                    }
                    // Sequence annotations cannot declare schema-level variables, formats, or
                    // escape schemes; only `seq_props` (properties/asserts/discriminators) is
                    // retained while the auxiliary target vectors remain local and discarded.
                    let mut dummy_defs = Vec::new();
                    let mut dummy_fmts = Vec::new();
                    let mut dummy_schemes = Vec::new();
                    let mut dummy_val_errs = Vec::new();
                    let mut seq_has_fmt = false;
                    // Bind `seq_props` as the sole persistent destination for sequence annotations.
                    let mut targets = super::AnnotationParseTargets {
                        store: &mut seq_props,
                        defined_vars: &mut dummy_defs,
                        defined_formats: &mut dummy_fmts,
                        defined_escape_schemes: &mut dummy_schemes,
                        validation_errors: &mut dummy_val_errs,
                        has_format_annotation: &mut seq_has_fmt,
                        owner_name: None,
                    };
                    // Delegate `<xs:annotation>` / `<xs:appinfo>` parsing with host tag `"xs:sequence"`.
                    crate::compiler::annotations::parse_annotation_container(
                        missing_property_policy,
                        reader,
                        local,
                        &mut targets,
                        Some("xs:sequence"),
                        ctx,
                    )?;
                } else if crate::annotation::is_any_dfdl_ns(
                    name.namespace.as_deref(),
                    name.prefix.as_deref(),
                ) {
                    // OGF GFD.240 §6.2: DFDL annotations inside `<xs:sequence>` must be wrapped
                    // in `<xs:annotation><xs:appinfo>` (`AUD-018`).
                    let msg = alloc::format!(
                        "Schema Definition Error: Bare <dfdl:{}> is not allowed directly under <xs:sequence>; wrap it in <xs:annotation><xs:appinfo>",
                        local
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Stop once the balancing `</xs:sequence>` closes this model group.
            XmlEvent::EndElement { name, .. } if name.local_name == "sequence" => break,
            _ => {}
        }
    }

    // Annotation-form `hiddenGroupRef` (`<dfdl:sequence hiddenGroupRef="..."/>`): resolve
    // after child events are read, ensuring no explicit child terms were declared.
    // Skipped when `hidden_group_ref_attr` is true (already handled at start tag).
    if !seq_props.meta().hidden_group_ref_attr {
        if let Some(hg_val) = seq_props.get_property("hiddenGroupRef").map(String::from) {
            let hg_trimmed = hg_val.trim();
            // Reject whitespace-only or empty QName strings.
            if hg_trimmed.is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                    "Schema Definition Error: Cannot be empty string QName for hiddenGroupRef",
                ));
            }
            // A sequence carrying `hiddenGroupRef` must not contain explicit child terms.
            if !members.is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::IncompatiblePropertyForType,
                    "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
                ));
            }
            // Resolve against stored sequence namespaces since the reader has already exited
            // `<xs:annotation>`.
            let g_qname =
                resolve_ref_qname_strict(reader, Some(&seq_props), hg_trimmed, "hiddenGroupRef")?;
            // Synthesize the hidden `GroupRef` term and record normalized property value.
            let mut hg_props = PropertyStore::new();
            hg_props.set_property("is_hidden_group", "true")?;
            members.push(XsdTerm::GroupRef(g_qname, hg_props));
            seq_props.set_property("hiddenGroupRef", hg_trimmed)?;
        }
    }

    // Enforce DFDL §14.5 restrictions on sequences with `dfdl:hiddenGroupRef` regardless of
    // whether it came from an attribute or annotation.
    if seq_props.get_property("hiddenGroupRef").is_some() {
        // Hidden-group sequences cannot attach DFDL assertions, discriminators, or variable statements (`AUD-H10`).
        if !seq_props.asserts().is_empty()
            || !seq_props.set_variables().is_empty()
            || !seq_props.new_variable_instances().is_empty()
            || seq_props.discriminator_count > 0
            || seq_props.get_property("discriminator").is_some()
            || seq_props.get_property("dfdl:discriminator").is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::IncompatiblePropertyForType,
                "Schema Definition Error: A sequence with dfdl:hiddenGroupRef cannot have DFDL statements (assert/discriminator/setVariable/newVariableInstance)",
            ));
        }
        // DFDL-14-039R: all other DFDL format properties on an xs:sequence with
        // dfdl:hiddenGroupRef are ignored.
        // Collect non-`hiddenGroupRef` keys first to avoid borrowing `seq_props` across mutation.
        let keys_to_remove: Vec<String> = seq_props
            .bindings()
            .iter()
            .map(|b| String::from(b.key.as_str()))
            .filter(|k| k != "hiddenGroupRef")
            .collect();
        // Remove each ignored property binding from `seq_props`.
        for k in keys_to_remove {
            seq_props.remove_property(&k);
        }
    }

    // Attribute-form `hiddenGroupRef` already pushed 1 synthetic `GroupRef`; any additional
    // parsed child term makes `members.len() > 1`, which violates DFDL §14.5.
    if seq_props.get_property("hiddenGroupRef").is_some() && members.len() > 1 {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::IncompatiblePropertyForType,
            "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
        ));
    }

    // Per DFDL §14.3, an unordered sequence must have at least one member.
    if seq_props.get_property("sequenceKind") == Some("unordered") && members.is_empty() {
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::IncompatiblePropertyForType,
            "Schema Definition Error: Unordered sequences must not be empty",
        ));
    }

    // Return the constructed sequence AST node with its resolved members and properties.
    Ok(XsdSequence {
        members,
        properties: seq_props,
    })
}

/// Parses an `<xs:choice>` model group after its opening start tag has been consumed.
///
/// Records `minOccurs` / `maxOccurs` attribute occurrences in `choice_bad_occurs` metadata
/// for downstream DFDL §5.1 validation, extracts inline DFDL choice properties, captures
/// in-scope namespace bindings, and collects direct branch terms (`<xs:element>`,
/// `<xs:sequence>`, `<xs:choice>`, `<xs:group>`) as well as `<xs:annotation>` /
/// `<xs:appinfo>` properties.
///
/// # Arguments
///
/// - `reader`: XML event stream positioned immediately inside `<xs:choice>`.
/// - `attributes`: Attributes from the opening `<xs:choice>` tag.
/// - `xsd_prefixes`: Prefixes bound to the W3C XML Schema namespace.
/// - `target_namespace`: Effective `targetNamespace` URI of the enclosing schema.
/// - `element_form_default`: Whether local elements default to `qualified`.
///
/// # Returns
///
/// The parsed `XsdChoice` holding its candidate branch `options` and `PropertyStore`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if an unsupported XSD construct (`xs:all`,
/// `xs:any`, `xs:attribute`, `xs:attributeGroup`, `xs:anyAttribute`) appears or if any child
/// branch or annotation fails to parse.
///
/// # Edge Cases
///
/// - DFDL §5.1 prohibits `minOccurs` and `maxOccurs` on `<xs:choice>`; rather than rejecting
///   them immediately here, their attribute name is saved in `choice_bad_occurs` metadata so
///   parent validation passes can emit context-rich diagnostics.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
pub(crate) fn parse_choice_node(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    attributes: &[Attribute],
    xsd_prefixes: &[String],
    target_namespace: Option<&str>,
    element_form_default: bool,
) -> DFDLResult<XsdChoice> {
    let mut choice_props = PropertyStore::new();
    // Flag occurrence attributes on `<xs:choice>` so downstream checks can enforce DFDL §5.1
    // (storing the attribute name rather than failing here preserves parser-pass diagnostics).
    for attr in attributes {
        if matches!(attr.name.local_name, "minOccurs" | "maxOccurs") {
            choice_props.meta_mut().choice_bad_occurs = Some(String::from(attr.name.local_name));
        }
    }
    // Extract DFDL short-form attributes and snapshot active namespace bindings before reading
    // nested children.
    extract_dfdl_attributes_for_element(attributes, &mut choice_props, Some("xs:choice"))?;
    choice_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
    let mut options = Vec::new();

    // Parse choice branches and annotations until the matching `</xs:choice>` end tag.
    while let Some(event) = crate::compiler::next_schema_event(reader)? {
        match event {
            XmlEvent::StartElement {
                name,
                attributes,
                location,
            } => {
                let local = name.local_name.as_str();
                // Reconstruct `ParseNodeContext` from parameters for recursive branch calls.
                let node_ctx = super::ParseNodeContext {
                    xsd_prefixes,
                    target_namespace,
                    element_form_default,
                };
                if local == "element" {
                    // Parse branch element (`is_top_level = false`).
                    let elem = crate::compiler::elements::parse_element_node(
                        missing_property_policy,
                        reader,
                        &name,
                        &attributes,
                        location,
                        node_ctx,
                        false,
                    )?;
                    options.push(XsdTerm::Element(elem));
                } else if super::is_xsd_element_name(&name, xsd_prefixes)
                    && matches!(
                        local,
                        "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                    )
                {
                    // Reject unsupported XML Schema constructs within `<xs:choice>` per DFDL §5.2.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            local
                        ),
                    ));
                } else if local == "sequence" {
                    // Parse nested sequence branch inside the choice.
                    let seq = parse_sequence_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        node_ctx,
                    )?;
                    options.push(XsdTerm::Sequence(seq));
                } else if local == "choice" {
                    // Parse nested choice branch inside the choice.
                    let choice = parse_choice_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        xsd_prefixes,
                        target_namespace,
                        element_form_default,
                    )?;
                    options.push(XsdTerm::Choice(choice));
                } else if local == "group" {
                    // Parse `<xs:group ref="...">` branch inside the choice.
                    let group_term = parse_group_ref_node(
                        missing_property_policy,
                        reader,
                        &attributes,
                        xsd_prefixes,
                    )?;
                    options.push(group_term);
                } else if super::is_xsd_element_name(&name, xsd_prefixes)
                    && matches!(
                        local,
                        "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                    )
                {
                    // Guard against unsupported XSD constructs after group branch checks.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                            local
                        ),
                    ));
                } else if (local == "annotation" || local == "appinfo")
                    && super::is_xsd_element_name(&name, xsd_prefixes)
                {
                    // Skip non-DFDL `<xs:appinfo>` blocks without parsing their contents.
                    if local == "appinfo"
                        && !crate::compiler::annotations::appinfo_source_is_dfdl(
                            &attributes,
                            &mut choice_props,
                        )
                    {
                        crate::compiler::annotations::skip_element_subtree(reader, local)?;
                        continue;
                    }
                    // Choice annotations populate `choice_props` (properties, choiceBranchKey,
                    // asserts, discriminators); top-level definition lists are unused here.
                    let mut dummy_defs = Vec::new();
                    let mut dummy_fmts = Vec::new();
                    let mut dummy_schemes = Vec::new();
                    let mut dummy_val_errs = Vec::new();
                    let mut choice_has_fmt = false;
                    let mut targets = super::AnnotationParseTargets {
                        store: &mut choice_props,
                        defined_vars: &mut dummy_defs,
                        defined_formats: &mut dummy_fmts,
                        defined_escape_schemes: &mut dummy_schemes,
                        validation_errors: &mut dummy_val_errs,
                        has_format_annotation: &mut choice_has_fmt,
                        owner_name: None,
                    };
                    crate::compiler::annotations::parse_annotation_container(
                        missing_property_policy,
                        reader,
                        local,
                        &mut targets,
                        Some("xs:choice"),
                        node_ctx,
                    )?;
                } else if crate::annotation::is_any_dfdl_ns(
                    name.namespace.as_deref(),
                    name.prefix.as_deref(),
                ) {
                    // OGF GFD.240 §6.2: DFDL annotations inside `<xs:choice>` must be wrapped
                    // in `<xs:annotation><xs:appinfo>` (`AUD-018`).
                    let msg = alloc::format!(
                        "Schema Definition Error: Bare <dfdl:{}> is not allowed directly under <xs:choice>; wrap it in <xs:annotation><xs:appinfo>",
                        local
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Stop once the balancing `</xs:choice>` closes this model group.
            XmlEvent::EndElement { name, .. } if name.local_name == "choice" => break,
            _ => {}
        }
    }

    // Return the constructed choice AST node with its candidate branches and properties.
    Ok(XsdChoice {
        options,
        properties: choice_props,
    })
}

/// Parses an `<xs:group ref="...">` model group reference after its opening start tag has
/// been consumed.
///
/// Extracts DFDL properties attached to `<xs:group>`, verifies that any unprefixed
/// `minOccurs` or `maxOccurs` attributes equal `"1"` per DFDL §5.1, resolves the mandatory
/// `ref` QName strictly against active namespace bindings, and parses any nested DFDL
/// `<xs:annotation>` / `<xs:appinfo>` blocks up to the closing `</xs:group>`.
///
/// # Arguments
///
/// - `reader`: XML event stream positioned immediately inside `<xs:group ref="...">`.
/// - `attributes`: Attributes from the opening `<xs:group>` start tag.
/// - `xsd_prefixes`: Prefixes bound to the W3C XML Schema namespace.
///
/// # Returns
///
/// An `XsdTerm::GroupRef(qname, group_props)` representing the unresolved reference and its
/// local format properties.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - Unprefixed `minOccurs` or `maxOccurs` is present with a value other than `"1"`.
/// - The required `ref` attribute is missing.
/// - The `ref` QName uses an undeclared namespace prefix.
/// - Nested DFDL annotation parsing fails.
///
/// # Edge Cases
///
/// - Only unprefixed `minOccurs` and `maxOccurs` attributes (`attr.name.prefix.is_none()`)
///   are checked against `"1"`; prefixed extension attributes are left intact.
/// - Even when `minOccurs="1"` or `maxOccurs="1"` is explicitly written, it is accepted
///   without error per DFDL §5.1.
/// - Non-DFDL `<xs:appinfo>` blocks inside `<xs:group>` are skipped via
///   `skip_element_subtree` so third-party tool metadata does not pollute `group_props`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
pub(crate) fn parse_group_ref_node(
    missing_property_policy: MissingPropertyPolicy,
    reader: &mut XmlReader,
    attributes: &[Attribute],
    xsd_prefixes: &[String],
) -> DFDLResult<XsdTerm> {
    // Initialize property store for this group reference instance.
    let mut group_props = PropertyStore::new();
    // Extract DFDL short-form attributes attached directly to `<xs:group>`.
    extract_dfdl_attributes_for_element(attributes, &mut group_props, Some("xs:group"))?;
    // Per DFDL §5.1, model-group references are non-repeating: only `"1"` is valid for
    // unprefixed XSD `minOccurs` and `maxOccurs` attributes.
    for attr in attributes {
        let loc = attr.name.local_name;
        // Trim whitespace around `"1"` to match XML Schema integer lexical whitespace rules.
        if attr.name.prefix.is_none()
            && (loc == "minOccurs" || loc == "maxOccurs")
            && attr.value.trim() != "1"
        {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidAnnotationPlacement,
                &alloc::format!(
                    "Schema Definition Error: Attribute '{}=\"{}\"' is not allowed on xs:group reference (only '1' is permitted per DFDL §5.1)",
                    loc,
                    attr.value.trim()
                ),
            ));
        }
    }
    // Snapshot in-scope namespaces for downstream property/QName resolution.
    group_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
    // Locate the mandatory `ref` attribute identifying the target global `<xs:group>`.
    let ref_val = attributes
        .iter()
        .find(|a| a.name.local_name == "ref")
        .map(|a| &a.value[..])
        .ok_or_else(|| {
            DFDLError::sde_static(
                dfdl_core::SdeKind::General,
                "Schema Definition Error: xs:group reference must have a 'ref' attribute",
            )
        })?;
    // Resolve the `ref` QName strictly so undeclared prefixes fail at compile time.
    let qname = resolve_ref_qname_strict(reader, Some(&group_props), ref_val, "group ref")?;

    // Drain nested annotations (if any) until the matching `</xs:group>` end tag.
    while let Some(event) = crate::compiler::next_schema_event(reader)? {
        match event {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                let local = name.local_name.as_str();
                if (local == "annotation" || local == "appinfo")
                    && super::is_xsd_element_name(&name, xsd_prefixes)
                {
                    // Skip non-DFDL `<xs:appinfo>` blocks.
                    if local == "appinfo"
                        && !crate::compiler::annotations::appinfo_source_is_dfdl(
                            &attributes,
                            &mut group_props,
                        )
                    {
                        crate::compiler::annotations::skip_element_subtree(reader, local)?;
                        continue;
                    }
                    // Group-reference annotations populate `group_props`; discard unused
                    // top-level definition buckets.
                    let mut dummy_defs = Vec::new();
                    let mut dummy_fmts = Vec::new();
                    let mut dummy_schemes = Vec::new();
                    let mut dummy_val_errs = Vec::new();
                    let mut grp_has_fmt = false;
                    let mut targets = super::AnnotationParseTargets {
                        store: &mut group_props,
                        defined_vars: &mut dummy_defs,
                        defined_formats: &mut dummy_fmts,
                        defined_escape_schemes: &mut dummy_schemes,
                        validation_errors: &mut dummy_val_errs,
                        has_format_annotation: &mut grp_has_fmt,
                        owner_name: None,
                    };
                    // `target_namespace` and `element_form_default` are unused inside `<xs:group>`
                    // annotations because group references cannot contain child element declarations.
                    let node_ctx = super::ParseNodeContext {
                        xsd_prefixes,
                        target_namespace: None,
                        element_form_default: false,
                    };
                    crate::compiler::annotations::parse_annotation_container(
                        missing_property_policy,
                        reader,
                        local,
                        &mut targets,
                        Some("xs:group"),
                        node_ctx,
                    )?;
                }
            }
            // Stop once the balancing `</xs:group>` closes this reference.
            XmlEvent::EndElement { name, .. } if name.local_name == "group" => break,
            _ => {}
        }
    }

    // Return the unresolved `GroupRef` paired with its reference-site format properties.
    Ok(XsdTerm::GroupRef(qname, group_props))
}

mod validation;
pub(crate) use self::validation::{
    check_hidden_group_cycles, validate_choice_branches, validate_hidden_group_elements,
};
