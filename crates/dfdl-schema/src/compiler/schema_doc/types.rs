//! Top-level `<xs:complexType>` and `<xs:simpleType>` schema document parsing.
//!
//! This module implements the schema-document pass for named global type
//! definitions encountered directly beneath `<xs:schema>`. It is invoked by
//! `SchemaCompiler::parse_schema_document_internal` when the streaming
//! `XmlReader` enters a top-level `<xs:complexType>` or `<xs:simpleType>`
//! element.
//!
//! # Architecture Role & Invariants
//!
//! - **Named complex types** (`parse_top_level_complex_type`): enforces DFDL's
//!   restrictions on XML Schema complex types (forbidding `mixed="true"`,
//!   attribute declarations, `xs:all`, `xs:any`, `complexContent`,
//!   `simpleContent`, `extension`, and `restriction`), permits at most one
//!   model group (`<xs:sequence>`, `<xs:choice>`, or `<xs:group>`), and records
//!   each parsed definition in `schema.named_complex_types` (or
//!   `XsdType::EmptyComplex` when no model group is present).
//! - **Named simple types** (`parse_top_level_simple_type`): validates the
//!   `NCName` identifier and `QName` uniqueness, extracts short-form DFDL
//!   attributes and in-scope namespace bindings, delegates restriction/union
//!   body parsing to `parse_simple_type_body`, checks `dfdlx:repType`
//!   enumeration invariants, canonicalizes QName-valued properties
//!   (`escapeSchemeRef`, `ref`), and computes both `local_props` and
//!   `effective_props` (extended with `schema.global_format`).
//!
//! # Schema Compilation Pipeline
//!
//! ```text
//! <xs:schema> event loop (schema_doc/mod.rs)
//!   ├── <xs:complexType name="T"> ──▶ parse_top_level_complex_type
//!   │     ├── validates @name & rejects mixed / unsupported XSD constructs
//!   │     └── parses ≤1 model group (sequence | choice | group) ──▶ schema.named_complex_types
//!   └── <xs:simpleType name="S">  ──▶ parse_top_level_simple_type
//!         ├── extracts short-form DFDL attrs + namespace bindings
//!         ├── parse_simple_type_body (restriction | union | facets | annotations)
//!         └── resolves QNames & merges global_format ──▶ schema.named_simple_types
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Complex Types
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) — DFDL Annotations and Short-Form Properties
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) — Property Scoping Rules
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) — Structures
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Datatypes

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::extract_dfdl_attributes_for_element;
use crate::compiler::{is_xsd_element_name, ParseNodeContext, RepRangeOrVal, SchemaCompiler};
use crate::xsd_ast::{XsdSchema, XsdSequence, XsdType};

// Top-level `<xs:complexType>` and `<xs:simpleType>` parsers for `SchemaCompiler`.
impl SchemaCompiler<'_> {
    /// Parses a named top-level `<xs:complexType>` definition into `schema.named_complex_types`.
    ///
    /// Consumes XML events from `reader` starting immediately after the opening
    /// `<xs:complexType>` start tag and stopping at its matching `</xs:complexType>`
    /// end tag. Enforces DFDL's XML Schema subset rules, extracts and validates any
    /// attributes on `<xs:complexType>`, skips nested `<xs:annotation>` blocks, and
    /// delegates a single `<xs:sequence>`, `<xs:choice>`, or `<xs:group>` child to
    /// the corresponding node parser.
    ///
    /// # Arguments
    ///
    /// * `reader` — Streaming XML reader positioned right after `<xs:complexType>`.
    /// * `schema` — Target `XsdSchema` whose `named_complex_types` vector receives
    ///   the `(QName, XsdType)` pair, and whose `target_namespace`, `xsd_prefixes`,
    ///   and `element_form_default` govern QName construction and child parsing.
    /// * `attributes` — Raw XML attributes from the `<xs:complexType>` start tag.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the matching `</xs:complexType>` end tag is consumed and the
    /// parsed definition is appended to `schema.named_complex_types`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - `mixed="true"` or `mixed="1"` is present on `<xs:complexType>`,
    /// - DFDL attributes on `<xs:complexType>` fail validation,
    /// - `@name` is missing, whitespace-only, or not a valid XML `NCName`,
    /// - a complex type with the same `QName` already exists in `schema`,
    /// - an unsupported XSD construct (`xs:all`, `xs:attribute`,
    ///   `xs:attributeGroup`, `xs:anyAttribute`, `xs:any`, `xs:complexContent`,
    ///   `xs:simpleContent`, `xs:extension`, `xs:restriction`) appears, or
    /// - more than one model group (`sequence`, `choice`, or `group`) is present.
    ///
    /// Also propagates XML reader errors and child model-group parsing errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    pub(super) fn parse_top_level_complex_type(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // DFDL forbids mixed content on complex types; reject unprefixed `mixed="true"` or `"1"`.
        // XML Schema defines `mixed` as an unnamespaced attribute on `<xs:complexType>`, so only
        // attributes with `prefix.is_none()` are inspected.
        if attributes.iter().any(|a| {
            a.name.prefix.is_none()
                && a.name.local_name == "mixed"
                && matches!(a.value.trim(), "true" | "1")
        }) {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: mixed=\"true\" is not supported on xs:complexType in DFDL",
            ));
        }
        // Validate any DFDL-namespaced attributes against `xs:complexType` (complex types do not
        // carry DFDL format properties themselves, so a throwaway `PropertyStore` suffices).
        let mut ct_dummy = PropertyStore::new();
        extract_dfdl_attributes_for_element(attributes, &mut ct_dummy, Some("xs:complexType"))?;
        // Top-level `<xs:complexType>` definitions must have a non-empty `@name` attribute.
        let Some(ct_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Top-level xs:complexType requires a 'name' attribute",
            ));
        };
        // Ensure `@name` conforms to XML `NCName` lexical rules (no colons or invalid characters).
        if !crate::annotation::is_valid_xml_ncname(ct_name) {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::MalformedSchemaXml,
                &alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:complexType/@name",
                    ct_name
                ),
            ));
        }
        // Bind the type name to the enclosing schema's `targetNamespace` when present.
        // The lexical prefix is omitted (`None`) so top-level lookup matches canonical `(ns, local_name)`.
        let ct_qname = match schema.target_namespace.as_deref() {
            Some(ns) => QName::with_namespace(ns, ct_name, None),
            None => QName::local(ct_name),
        };
        // Reject duplicate top-level complex type definitions sharing the same `QName`.
        if schema
            .named_complex_types
            .iter()
            .any(|(n, _)| n == &ct_qname)
        {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for name: {}",
                ct_qname.local_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        }
        // Track whether a model group child (`sequence`, `choice`, or `group`) has been parsed,
        // and maintain nesting depth inside `<xs:annotation>` blocks so inner tags are ignored.
        let mut found_model_group = false;
        let mut ct_ann_depth: usize = 0;
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref child_name,
                    ref attributes,
                    ..
                } => {
                    // Check both local name and XSD namespace prefix so non-XSD foreign elements are
                    // neither rejected as unsupported XSD constructs nor misread as model groups.
                    let child_local = child_name.local_name.as_str();
                    let child_is_xsd = is_xsd_element_name(child_name, &schema.xsd_prefixes);
                    // Inside `<xs:complexType><xs:annotation>`, reject misplaced DFDL annotations
                    // per GFD.240 §6.2 Table 10 while continuing to skip `<xs:documentation>` (`AUD-08`).
                    if ct_ann_depth > 0 {
                        if crate::annotation::is_dfdl_ns(
                            child_name.namespace.as_deref(),
                            child_name.prefix.as_deref(),
                        ) {
                            let msg = alloc::format!(
                                "Schema Definition Error: DFDL annotation dfdl:{} is not allowed on xs:complexType",
                                child_local
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                &msg,
                            ));
                        }
                        ct_ann_depth = ct_ann_depth.saturating_add(1);
                        continue;
                    }
                    // Enter an `<xs:annotation>` subtree at depth 1 (documentation/appinfo are skipped here).
                    if child_local == "annotation" && child_is_xsd {
                        ct_ann_depth = 1;
                        continue;
                    }
                    // Reject XML Schema constructs excluded from the DFDL 1.0 schema subset.
                    if child_is_xsd
                        && matches!(
                            child_local,
                            "all"
                                | "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                | "any"
                                | "complexContent"
                                | "simpleContent"
                                | "extension"
                                | "restriction"
                        )
                    {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidFacetRestriction,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                child_local
                            ),
                        ));
                    }
                    // Handle the single permitted model-group child (`sequence`, `choice`, or `group`).
                    if child_is_xsd && matches!(child_local, "sequence" | "choice" | "group") {
                        // XML Schema allows at most one top-level content model particle per complexType.
                        if found_model_group {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                                &alloc::format!(
                                    "Schema Definition Error: xs:complexType '{}' may contain at most one model group",
                                    ct_qname.local_name
                                ),
                            ));
                        }
                        if child_local == "sequence" {
                            // Parse `<xs:sequence>` as an inline sequence model group, propagating the
                            // schema's namespace prefixes and `elementFormDefault` to nested elements.
                            let node_ctx = ParseNodeContext {
                                xsd_prefixes: &schema.xsd_prefixes,
                                target_namespace: schema.target_namespace.as_deref(),
                                element_form_default: schema.element_form_default,
                            };
                            let seq = self.parse_sequence_node(reader, attributes, node_ctx)?;
                            schema
                                .named_complex_types
                                .push((ct_qname.clone(), XsdType::InlineSequence(seq)));
                        } else if child_local == "choice" {
                            // Parse `<xs:choice>` as an inline choice model group.
                            let choice = self.parse_choice_node(
                                reader,
                                attributes,
                                &schema.xsd_prefixes,
                                schema.target_namespace.as_deref(),
                                schema.element_form_default,
                            )?;
                            schema
                                .named_complex_types
                                .push((ct_qname.clone(), XsdType::InlineChoice(choice)));
                        } else {
                            // Parse `<xs:group ref="..."/>` and wrap it in a single-member synthetic
                            // `XsdSequence` so downstream lowering sees a uniform `InlineSequence`.
                            // The wrapper's `PropertyStore` stays empty because any properties on the
                            // `<xs:group>` reference belong to `group_term` itself.
                            let group_term = self.parse_group_ref_node(
                                reader,
                                attributes,
                                &schema.xsd_prefixes,
                            )?;
                            let seq = XsdSequence {
                                members: alloc::vec![group_term],
                                properties: PropertyStore::new(),
                            };
                            schema
                                .named_complex_types
                                .push((ct_qname.clone(), XsdType::InlineSequence(seq)));
                        }
                        // Record that a model group has been consumed so any second sibling group errors.
                        found_model_group = true;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    // Unwind annotation depth before checking for the enclosing `</xs:complexType>`.
                    // Only depth `0` belongs to `<xs:complexType>` itself; matching prefix+local
                    // name ensures a non-XSD `<complexType>` tag cannot terminate parsing early.
                    if ct_ann_depth > 0 {
                        ct_ann_depth = ct_ann_depth.saturating_sub(1);
                    } else if end_n.local_name == "complexType"
                        && is_xsd_element_name(end_n, &schema.xsd_prefixes)
                    {
                        // Reached the matching closing tag of this `<xs:complexType>`.
                        break;
                    }
                }
                // Ignore text/whitespace, comments, and processing instructions between particles.
                _ => {}
            }
        }
        // An `<xs:complexType>` with no model group (empty or annotation-only) lowers as `EmptyComplex`.
        // Handling this after the event loop covers both `<xs:complexType name="T"/>` and explicit
        // `<xs:complexType name="T"></xs:complexType>` uniformly.
        if !found_model_group {
            schema
                .named_complex_types
                .push((ct_qname.clone(), XsdType::EmptyComplex));
        }
        Ok(())
    }

    /// Parses a named top-level `<xs:simpleType>` definition (restriction, union, facets, format) into `schema`.
    ///
    /// Consumes events from `reader` until the matching `</xs:simpleType>` end tag,
    /// validates `@name` and `QName` uniqueness, extracts short-form DFDL attributes
    /// and in-scope XML namespace bindings, parses the `<xs:restriction>` or
    /// `<xs:union>` body via `parse_simple_type_body`, checks `dfdlx:repType`
    /// enumeration requirements, resolves QName-valued properties (`escapeSchemeRef`,
    /// `ref`), and computes both `local_props` and `effective_props` (merging defaults
    /// from `schema.global_format`).
    ///
    /// # Arguments
    ///
    /// * `reader` — Streaming XML reader positioned right after `<xs:simpleType>`.
    /// * `schema` — Target `XsdSchema` receiving the `XsdNamedSimpleType` entry in
    ///   `schema.named_simple_types`, plus any deferred validation diagnostics in
    ///   `schema.validation_errors`.
    /// * `attributes` — Raw XML attributes from the `<xs:simpleType>` start tag.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the simple type is completely parsed and registered in
    /// `schema.named_simple_types`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - `@name` is missing, whitespace-only, or not a valid XML `NCName`,
    /// - a simple type with the same `QName` is already defined in `schema`,
    /// - short-form DFDL attributes on `<xs:simpleType>` are invalid,
    /// - `dfdlx:repType` is specified without `dfdlx:repValues`/`dfdlx:repValueRanges`
    ///   and without any `<xs:enumeration>` facet, or
    /// - merging `schema.global_format` via `try_extend` detects a property error.
    ///
    /// Also propagates XML reader and `parse_simple_type_body` errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn parse_top_level_simple_type(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // Require a non-empty `@name` on every top-level `<xs:simpleType>`.
        let Some(st_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::MalformedSchemaXml,
                "Schema Definition Error: Top-level xs:simpleType requires a 'name' attribute",
            ));
        };
        // Track whether a `<dfdl:simpleType>` / `<dfdl:format>` annotation was seen directly on
        // `<xs:simpleType>` or on its `<xs:restriction>` child to enforce at-most-one semantics.
        let mut st_has_fmt = false;
        let mut rest_has_fmt = false;
        // Explicit non-empty guard pairing with the `.filter(|n| !n.is_empty())` check above.
        if !st_name.is_empty() {
            // Verify `@name` is a valid XML `NCName`.
            if !crate::annotation::is_valid_xml_ncname(st_name) {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Invalid NCName '{}' for xs:simpleType/@name",
                        st_name
                    ),
                ));
            }
            // Qualify the simple type name with `schema.target_namespace` if one is declared.
            let st_qname = match schema.target_namespace.as_deref() {
                Some(ns) => QName::with_namespace(ns, st_name, None),
                None => QName::local(st_name),
            };
            // Reject duplicate top-level `<xs:simpleType>` definitions with the same `QName`.
            if schema
                .named_simple_types
                .iter()
                .any(|st| st.name == st_qname)
            {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for name: {}",
                    st_qname.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // Extract short-form DFDL attributes directly on `<xs:simpleType>` and snapshot the
            // active XML namespace prefix bindings for QName/XPath resolution.
            let mut st_props = PropertyStore::new();
            extract_dfdl_attributes_for_element(attributes, &mut st_props, Some("xs:simpleType"))?;
            st_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
            // Accumulate parsed `dfdlx:repValues` / `dfdlx:repValueRanges` entries across enums
            // to validate uniqueness/non-overlap and detect whether representation values exist.
            let mut seen_rep_items: Vec<(String, RepRangeOrVal)> = Vec::new();
            let node_ctx = ParseNodeContext {
                xsd_prefixes: &schema.xsd_prefixes,
                target_namespace: schema.target_namespace.as_deref(),
                element_form_default: schema.element_form_default,
            };
            // Parse the `<xs:simpleType>` body (`<xs:annotation>`, `<xs:restriction>`, `<xs:union>`).
            // - `named_simple_types`: lets restriction/union bodies resolve earlier global simple types.
            // - `validation_errors`: collects non-fatal diagnostics without aborting the document pass.
            // - `owner_name`: `None` because this is a named global type rather than an element.
            let body_res = self.parse_simple_type_body(
                reader,
                crate::compiler::elements::SimpleTypeBodyArgs {
                    ctx: node_ctx,
                    props: &mut st_props,
                    named_simple_types: Some(&schema.named_simple_types),
                    validation_errors: &mut schema.validation_errors,
                    owner_name: None,
                    st_has_fmt: &mut st_has_fmt,
                    rest_has_fmt: &mut rest_has_fmt,
                    seen_rep_items: &mut seen_rep_items,
                },
            )?;
            let st_type = body_res.xsd_type;
            // Daffodil `dfdlx:repType` enum types without explicit `repValues`/`repValueRanges`
            // must still define at least one `<xs:enumeration>` and are flagged for downstream
            // representation-value checking (`needs_rep_values`) during schema lowering.
            let rep_type_opt = st_props
                .get_property(dfdl_core::expr::PropertyKey::RepType)
                .map(alloc::string::String::from);
            if let Some(ref rep_name) = rep_type_opt {
                if seen_rep_items.is_empty() {
                    let has_enums = st_props.bindings().iter().any(|b| b.key == "enumeration");
                    if !has_enums {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidFacetRestriction,
                            "Schema Definition Error: A type with dfdlx:repType must define at least one enumeration.",
                        ));
                    }
                    st_props.meta_mut().needs_rep_values = Some(String::from(rep_name));
                }
            }
            // Canonicalize `escapeSchemeRef` and `ref` QNames to `{namespace}local` Clark notation
            // and refresh in-scope namespace bindings on `st_props` before cloning `effective_props`.
            Self::resolve_qname_properties(reader, &mut st_props)?;
            st_props.add_namespaces(&reader.in_scope_namespace_bindings())?;
            // Keep `local_props` unmerged for derivation-chain and element-scoping precedence (DFDL
            // §8.1), while precomputing `effective_props` by filling unset keys from `global_format`.
            // `try_extend` only populates keys absent from `effective_props` and preserves local
            // overrides.
            let mut effective_props = st_props.clone();
            effective_props.try_extend(&schema.global_format)?;
            // Register the completed `XsdNamedSimpleType` in declaration order so later types in
            // the same schema document can reference it via `<xs:restriction>` or `<xs:union>`.
            schema
                .named_simple_types
                .push(crate::xsd_ast::XsdNamedSimpleType {
                    name: st_qname,
                    xsd_type: st_type,
                    local_props: st_props,
                    effective_props,
                });
        }
        Ok(())
    }
}
