//! Schema document parsing, includes, imports, and URI location resolution.
//!
//! # Architecture Role
//!
//! Serves as the entry-point XML event parser for `<xs:schema>` documents inside
//! `SchemaCompiler`, bridging `XmlReader` events into the `XsdSchema` AST. It
//! coordinates root attribute/namespace extraction, top-level XSD component
//! parsing (`<xs:element>`, `<xs:group>`, `<xs:complexType>`, `<xs:simpleType>`),
//! schema composition (`<xs:import>`, `<xs:include>`), global DFDL annotations,
//! document-scoped format metadata stamping, and lookup index construction.
//!
//! Submodules handle specialized stages:
//! - `imports`: RFC 3986 path normalization, `<xs:include>` / `<xs:import>`
//!   cycle deduplication, non-DFDL schema tolerance, built-in layer fallbacks,
//!   and chameleon namespace adoption.
//! - `types`: Top-level `<xs:complexType>` and `<xs:simpleType>` parsing.
//!
//! ```text
//! XmlReader (<xs:schema> event stream)
//!   ├── Root <xs:schema>  ──▶ parse_schema_root_attrs
//!   ├── Top-level XSD     ──▶ element / group / complexType / simpleType
//!   ├── Composition       ──▶ parse_schema_import_or_include (in `imports`)
//!   ├── DFDL annotations  ──▶ format / defineFormat / defineVariable /
//!   │                         defineEscapeScheme / escapeScheme / appinfo
//!   └── Post-parse        ──▶ stamp_schema_doc_metadata ─▶ validation check ─▶ rebuild_indices
//! ```
//!
//! # Key Invariants
//!
//! - **Root element enforcement**: The first start element in the stream must be
//!   `schema` in the W3C XML Schema namespace (`http://www.w3.org/2001/XMLSchema`);
//!   any other root element raises `DFDLErrorKind::SchemaDefinition`.
//! - **Singleton `<dfdl:format>` per document**: At most one schema-level
//!   `<dfdl:format>` annotation is allowed per `<xs:schema>` (`DFDL-7-015R`),
//!   enforced via `schema.has_schema_format`.
//! - **Document-scoped format isolation**: `stamp_schema_doc_metadata` assigns
//!   each parsed document a synthetic `doc_key` (`__doc:__root__` or
//!   `__doc:<location>`) and resolves its `global_format` into
//!   `schema.doc_formats` so schema-level defaults remain scoped to their
//!   defining document across `<xs:include>` / `<xs:import>` merges.
//! - **Deferred root validation**: Non-fatal `validation_errors` collected
//!   during parsing are surfaced at the root document (`base_location.is_none()`)
//!   so included/imported schemas propagate diagnostics back to the root build.
//! - **Index consistency**: `schema.rebuild_indices()` runs once parsing and
//!   metadata stamping succeed so secondary name-lookup indices reflect all
//!   locally defined components.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Files)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Standard XML Schema Annotations)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules for Properties)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§3.15 Schema Representation)

mod imports;
mod types;

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::SourceLocation;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting,
    extract_dfdl_attributes_for_element, is_any_dfdl_ns, is_dfdl_ns,
};
use crate::compiler::SchemaCompiler;
use crate::resolver::SchemaResolver;
use crate::xsd_ast::XsdSchema;

#[cfg(test)]
pub(crate) use imports::resolve_schema_location;

/// Mutable recursion state shared across root and included/imported schema document parses.
pub(crate) struct SchemaDocState<'a> {
    /// Already-visited `(kind, namespace, location)` keys preventing include/import cycles.
    pub(crate) visited: &'a mut Vec<String>,
    /// Cumulative byte count across root and all resolved `<xs:include>`/`<xs:import>` documents (`AUD-03`).
    pub(crate) total_schema_bytes: &'a mut usize,
}

impl SchemaCompiler<'_> {
    /// Parses `<xs:schema>` root attributes, namespace prefixes, and root format annotations.
    ///
    /// Extracts `targetNamespace` and `elementFormDefault`, emits an ignore warning
    /// if `attributeFormDefault` is present (unsupported in DFDL), discovers all
    /// prefixes bound to the W3C XML Schema namespace on `reader`, collects
    /// short-form `dfdl:*` attributes into `schema.global_format`, and records
    /// the in-scope namespace bindings for downstream QName resolution.
    ///
    /// # Arguments
    ///
    /// * `schema` - Target `XsdSchema` whose root metadata and `global_format` are populated.
    /// * `reader` - Active `XmlReader` positioned immediately after the `<xs:schema>` start tag.
    /// * `attributes` - Attribute slice from the `<xs:schema>` start element event.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after `target_namespace`, `element_form_default`, `xsd_prefixes`,
    /// `global_format`, and any `attributeFormDefault` warning have been recorded on `schema`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `elementFormDefault` is present
    /// with a value other than `"qualified"` or `"unqualified"`, or if extracting
    /// short-form DFDL attributes fails fatally.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn parse_schema_root_attrs(
        schema: &mut XsdSchema,
        reader: &XmlReader,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // Capture `targetNamespace` verbatim when declared on `<xs:schema>`;
        // targetless (chameleon-eligible) schemas leave `schema.target_namespace` as `None`.
        if let Some(target_ns) = attributes
            .iter()
            .find(|a| a.name.local_name == "targetNamespace")
            .map(|a| &a.value[..])
        {
            schema.target_namespace = Some(alloc::string::ToString::to_string(target_ns));
        }
        // Validate `elementFormDefault`; XML Schema defaults to `"unqualified"` (`false`) when omitted.
        if let Some(form_def) = attributes
            .iter()
            .find(|a| a.name.local_name == "elementFormDefault")
            .map(|a| a.value.trim())
        {
            // Reject any value outside the two XML Schema boolean-style tokens.
            if !matches!(form_def, "qualified" | "unqualified") {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::MalformedSchemaXml,
                    &alloc::format!(
                        "Schema Definition Error: Invalid elementFormDefault value '{}'",
                        form_def
                    ),
                ));
            }
            schema.element_form_default = form_def == "qualified";
        }
        // DFDL does not support XML attributes in data modeling; warn and ignore `attributeFormDefault`.
        if attributes
            .iter()
            .any(|a| a.name.local_name == "attributeFormDefault")
        {
            schema.warnings.push(String::from(
                "Schema Definition Warning: ignoreAttributeFormDefault: attributeFormDefault is not part of DFDL and will be ignored.",
            ));
        }
        // Record every prefix bound to the XSD namespace (including `""` for default `xmlns`).
        schema.xsd_prefixes = reader.find_prefixes_for_uri("http://www.w3.org/2001/XMLSchema");
        // Extract short-form `dfdl:*` properties directly attached to `<xs:schema>`,
        // passing `is_schema_root = true` and deferring non-fatal errors into `schema.validation_errors`.
        extract_dfdl_attributes_collecting(
            attributes,
            &mut schema.global_format,
            Some("xs:schema"),
            &mut schema.validation_errors,
            true,
        )?;
        // Snapshot namespace prefix bindings visible at the schema root for QName resolution.
        schema
            .global_format
            .add_namespaces(&reader.in_scope_namespace_bindings())?;
        Ok(())
    }

    /// Parses a top-level `<xs:element>` declaration into `schema`.
    ///
    /// Builds a `ParseNodeContext` from `schema`'s XSD prefixes, target namespace,
    /// and `elementFormDefault`, delegates element body and annotation parsing to
    /// `SchemaCompiler::parse_element_node` (with `is_top_level = true`), forwards
    /// any collected property validation errors, and registers the element while
    /// enforcing unique top-level element names.
    ///
    /// # Arguments
    ///
    /// * `reader` - Active `XmlReader` positioned after the `<xs:element>` start tag.
    /// * `schema` - Enclosing `XsdSchema` receiving the parsed element and any validation errors.
    /// * `name` - Qualified XML tag name from the start-element event.
    /// * `attributes` - Attributes declared on the `<xs:element>` start tag.
    /// * `location` - Source location (line/column) of the element declaration for diagnostics.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` once the element is registered in `schema.top_level_elements`
    /// (or supersedes a prior `ref` entry with the same `QName`).
    ///
    /// # Duplicate and Reference Resolution
    ///
    /// If `schema.top_level_elements` already contains an entry with the same
    /// `QName`, two concrete (non-`element_ref`) declarations raise a duplicate
    /// definition error, whereas a concrete declaration replaces an earlier
    /// `element_ref` placeholder (and a subsequent `ref` leaves the existing
    /// entry untouched).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `parse_element_node` fails or if
    /// another concrete (non-`ref`) top-level element with the same `QName` already
    /// exists in `schema.top_level_elements`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn parse_top_level_element(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        name: &dfdl_xml::XmlQName,
        attributes: &[dfdl_xml::Attribute],
        location: SourceLocation,
    ) -> DFDLResult<()> {
        // Provide schema-level namespace and form context for nested local declarations.
        let node_ctx = super::ParseNodeContext {
            xsd_prefixes: &schema.xsd_prefixes,
            target_namespace: schema.target_namespace.as_deref(),
            element_form_default: schema.element_form_default,
        };
        // Parse the `<xs:element>` subtree as a global/top-level declaration (`true`).
        let elem = crate::compiler::elements::parse_element_node(
            self.missing_property_policy,
            reader,
            name,
            attributes,
            location,
            node_ctx,
            true,
        )?;
        // Propagate per-element validation diagnostics to the schema-wide list.
        for v_err in &elem.properties.meta().validation_errors {
            schema.validation_errors.push(v_err.clone());
        }
        // Check for duplicate top-level element declarations sharing the same QName.
        let is_ref = elem.properties.meta().element_ref.is_some();
        if let Some(existing_idx) = schema
            .top_level_elements
            .iter()
            .position(|e| e.name == elem.name)
        {
            // Determine whether the previously stored entry was only an `element_ref` placeholder.
            let existing_is_ref = schema
                .top_level_elements
                .get(existing_idx)
                .is_some_and(|e| e.properties.meta().element_ref.is_some());
            // Reject two concrete definitions with the same QName.
            if !is_ref && !existing_is_ref {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for name: {}",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // Allow a concrete element definition to replace an earlier `ref` entry;
            // if the incoming node is itself a `ref`, retain the existing slot.
            if existing_is_ref && !is_ref {
                if let Some(slot) = schema.top_level_elements.get_mut(existing_idx) {
                    *slot = elem;
                }
            }
        } else {
            // First declaration seen for this top-level QName: append to schema.
            schema.top_level_elements.push(elem);
        }
        Ok(())
    }

    /// Parses a top-level named `<xs:group>` definition into `schema`.
    ///
    /// Validates attributes permitted on a global `<xs:group>` (forbidding
    /// `minOccurs`, `maxOccurs`, `ref`, and invalid DFDL short-form attributes),
    /// ensures `name` is a non-empty valid XML `NCName` unique within
    /// `schema.named_groups`, parses the group's model group body via
    /// `SchemaCompiler::parse_group_definition`, and registers `(QName, XsdSequence)`.
    ///
    /// # Arguments
    ///
    /// * `reader` - Active `XmlReader` positioned after the `<xs:group>` start tag.
    /// * `schema` - Enclosing `XsdSchema` into which the named group is recorded.
    /// * `attributes` - Attribute slice from the `<xs:group>` start element.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` after appending `(g_qname, seq)` to `schema.named_groups`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when:
    /// - Disallowed DFDL attributes appear on `<xs:group>`.
    /// - Unprefixed `minOccurs`, `maxOccurs`, or `ref` appears on a global group.
    /// - The `name` attribute is missing, blank, or not a valid XML `NCName`.
    /// - Another named group with the same `QName` already exists in `schema`.
    /// - `parse_group_definition` rejects the child model group structure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn parse_top_level_group(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // Validate any DFDL attributes on `<xs:group>` using a throwaway store;
        // global group definitions themselves do not carry DFDL format properties.
        let mut grp_dummy = PropertyStore::new();
        extract_dfdl_attributes_for_element(attributes, &mut grp_dummy, Some("xs:group"))?;
        // Global `<xs:group>` declarations cannot carry particle occurrence or `ref` attributes.
        if attributes.iter().any(|a| {
            a.name.prefix.is_none()
                && matches!(a.name.local_name, "minOccurs" | "maxOccurs" | "ref")
        }) {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: 'minOccurs', 'maxOccurs', and 'ref' are not allowed on a global xs:group definition",
            ));
        }
        // Require a non-empty `name` attribute identifying the group definition.
        let Some(group_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Top-level xs:group requires a 'name' attribute",
            ));
        };
        // Enforce XML Schema `xs:NCName` lexical constraints on `name`.
        if !crate::annotation::is_valid_xml_ncname(group_name) {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::MalformedSchemaXml,
                &alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:group/@name",
                    group_name
                ),
            ));
        }
        // Qualify the group QName with `schema.target_namespace` when present;
        // otherwise keep an unnamespaced local QName for potential chameleon adoption.
        let g_qname = match schema.target_namespace.as_deref() {
            Some(ns) => QName::with_namespace(ns, group_name, None),
            None => QName::local(group_name),
        };
        // Reject duplicate group definitions in the same namespace.
        if schema.named_groups.iter().any(|(n, _)| n == &g_qname) {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for name: {}",
                group_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        // Parse the inner `<xs:sequence>` or `<xs:choice>` content of the group.
        let seq = crate::compiler::groups::parse_group_definition(
            self.missing_property_policy,
            reader,
            &schema.xsd_prefixes,
            schema.target_namespace.as_deref(),
            schema.element_form_default,
        )?;
        // Register the named group definition in schema order.
        schema.named_groups.push((g_qname, seq));
        Ok(())
    }

    /// Parses a standalone `<dfdl:format>` document format annotation into `schema`.
    ///
    /// Enforces the DFDL rule that at most one `<dfdl:format>` annotation may
    /// appear at the `<xs:schema>` level (`DFDL-7-015R`), rejects `dfdl:`-prefixed
    /// attributes on `<dfdl:format>`, extracts unqualified attribute-form
    /// properties into `schema.global_format`, consumes nested `<dfdl:property>`
    /// element-form children while checking for duplicates via `fmt_keys`, and
    /// resolves `QName`-valued properties (`escapeSchemeRef`, `ref`) to Clark form.
    ///
    /// # Arguments
    ///
    /// * `reader` - Active `XmlReader` positioned after the `<dfdl:format>` start tag.
    /// * `schema` - Enclosing `XsdSchema` whose `has_schema_format` and `global_format` are updated.
    /// * `attributes` - Attribute slice on the `<dfdl:format>` start element.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` once `schema.global_format` has been populated with all
    /// attribute-form and element-form properties and its `QName` properties resolved.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if a schema-level `<dfdl:format>`
    /// has already been parsed, if any `dfdl:`-prefixed attribute is present, or
    /// if attribute/property extraction fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    fn parse_global_dfdl_format(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // Enforce DFDL-7-015R: at most one `<dfdl:format>` annotation on `<xs:schema>`.
        if schema.has_schema_format {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::MalformedSchemaXml,
                "Schema Definition Error: At most one dfdl:format annotation is allowed on xs:schema (DFDL-7-015R)",
            ));
        }
        schema.has_schema_format = true;
        // DFDL annotation elements require unqualified property attributes, not `dfdl:*`.
        crate::compiler::annotations::reject_dfdl_prefixed_attrs(attributes, "dfdl:format")?;
        // Extract unqualified attribute-form DFDL properties and record in-scope xmlns bindings.
        extract_dfdl_attributes(attributes, &mut schema.global_format)?;
        schema
            .global_format
            .add_namespaces(&reader.in_scope_namespace_bindings())?;
        // Seed duplicate-property tracking with keys already present on `global_format`,
        // then consume child `<dfdl:property>` elements inside top-level `<dfdl:format>`.
        let mut fmt_keys: Vec<String> = schema
            .global_format
            .bindings()
            .iter()
            .map(|b| String::from(b.key.as_str()))
            .collect();
        // Track nesting depth so an embedded `<dfdl:format>` end tag does not exit early.
        let mut depth: usize = 1;
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    if sub_n.local_name == "format" {
                        // Nested `<dfdl:format>` (if any): balance depth counter.
                        depth = depth.saturating_add(1);
                    } else if sub_n.local_name == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        // Parse `<dfdl:property name="...">value</dfdl:property>` while
                        // checking `fmt_keys` for duplicates and disallowing empty/invalid forms.
                        crate::compiler::annotations::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            sub_attrs,
                            &mut schema.global_format,
                            Some(&mut fmt_keys),
                            true,
                            None,
                        )?;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } if end_n.local_name == "format" => {
                    // Pop matching `<dfdl:format>` depth and exit once the root tag closes.
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        // Normalize `escapeSchemeRef` and `ref` lexical QNames using schema-root namespaces.
        crate::compiler::annotations::resolve_qname_properties(reader, &mut schema.global_format)?;
        Ok(())
    }

    /// Parses a standalone `<dfdl:escapeScheme>` annotation container for attribute/entity validation.
    ///
    /// When `<dfdl:escapeScheme>` appears directly as a top-level child of
    /// `<xs:schema>` (outside `<dfdl:defineEscapeScheme>`), its attributes and
    /// nested `<dfdl:property>` / child elements are parsed into a temporary
    /// `PropertyStore` solely to consume the subtree and validate DFDL property
    /// syntax, DFDL character entities, and property value resolution.
    ///
    /// # Arguments
    ///
    /// * `reader` - Active `XmlReader` positioned after the `<dfdl:escapeScheme>` start tag.
    /// * `local` - Local element name (`"escapeScheme"`) matched to track nesting depth.
    /// * `attributes` - Attribute slice from the `<dfdl:escapeScheme>` start element.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` once the entire `<dfdl:escapeScheme>` subtree has been
    /// consumed and all attributes, `<dfdl:property>` children, and DFDL entities
    /// validate cleanly.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if `dfdl:`-prefixed attributes are
    /// present, attribute or `<dfdl:property>` parsing fails, entity syntax is
    /// invalid, or `to_resolved_properties(None)` rejects an invalid property value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086)
    fn parse_top_level_escape_scheme(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        // Use a temporary store because standalone `<dfdl:escapeScheme>` outside
        // `<dfdl:defineEscapeScheme>` is not registered as a named scheme.
        let mut dummy_store = PropertyStore::new();
        crate::compiler::annotations::reject_dfdl_prefixed_attrs(attributes, "dfdl:escapeScheme")?;
        extract_dfdl_attributes(attributes, &mut dummy_store)?;
        // Drain the `<dfdl:escapeScheme>` subtree while validating nested properties.
        let mut depth: usize = 1;
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: sub_attrs,
                    ..
                } => {
                    if sub_n.local_name == local {
                        // Track nested elements sharing the `escapeScheme` local name.
                        depth = depth.saturating_add(1);
                    } else if sub_n.local_name == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        // Validate element-form `<dfdl:property>` children inside the escape scheme.
                        crate::compiler::annotations::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            &sub_attrs,
                            &mut dummy_store,
                            None,
                            true,
                            None,
                        )?;
                    } else {
                        // Validate attributes on any other child elements inside the container.
                        extract_dfdl_attributes(&sub_attrs, &mut dummy_store)?;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } if end_n.local_name == local => {
                    // Decrement depth and stop once the matching `</dfdl:escapeScheme>` closes.
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        // Validate DFDL entity syntax (e.g., `%NL;`, `%#x...;`) and resolve typed values.
        dummy_store.validate_property_entities()?;
        dummy_store.to_resolved_properties(None)?;
        Ok(())
    }

    /// Resolves document/namespace format bindings and stamps `PropertyMeta` `target_ns`/`doc_key`.
    ///
    /// Computes the synthetic document key (`"__doc:__root__"` for the entry-point
    /// schema or `"__doc:<base_location>"` for included/imported files), records
    /// `schema.root_doc_key` when parsing the root document, resolves `ref` chains
    /// on `schema.global_format` into `schema.doc_formats` under both the
    /// document key and `schema.target_namespace`, and recursively stamps
    /// `target_ns` and `doc_key` onto every AST component's `PropertyStore` if
    /// not already set by an inner imported/included document.
    ///
    /// # Scoping Behavior
    ///
    /// Both the document-specific key (`Some(cur_doc_key)`) and the document's
    /// `target_namespace` are inserted into `schema.doc_formats` (if not already
    /// present) so property resolution can look up defaults by defining document
    /// first and fall back to namespace scope when resolving cross-file references.
    ///
    /// # Arguments
    ///
    /// * `schema` - Parsed `XsdSchema` for the current schema document.
    /// * `base_location` - Resolved path/URI of the current document, or `None`
    ///   when parsing the root schema.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    fn stamp_schema_doc_metadata(&self, schema: &mut XsdSchema, base_location: Option<&str>) {
        // Assign a stable synthetic key distinguishing root vs. located schema documents.
        let cur_doc_key = match base_location {
            Some(loc) => alloc::format!("__doc:{}", loc),
            None => String::from("__doc:__root__"),
        };
        // Persist the root document key so downstream property resolution identifies root-defined components.
        if base_location.is_none() {
            schema.root_doc_key = Some(cur_doc_key.clone());
        }

        // Register raw per-document `global_format` entries keyed by both `doc_key` and
        // `target_namespace`. Defer `dfdl:ref` expansion until after all `<xs:include>`
        // and `<xs:import>` documents have merged their `dfdl:defineFormat` definitions.
        if !schema.global_format.is_empty() {
            let doc_key_opt = Some(cur_doc_key.clone());
            if !schema.doc_formats.iter().any(|(k, _)| k == &doc_key_opt) {
                schema
                    .doc_formats
                    .push((doc_key_opt, schema.global_format.clone()));
            }
            // Also record the first global format associated with this document's `targetNamespace`.
            if !schema
                .doc_formats
                .iter()
                .any(|(ns, _)| ns == &schema.target_namespace)
            {
                schema.doc_formats.push((
                    schema.target_namespace.clone(),
                    schema.global_format.clone(),
                ));
            }
        }

        /// Stamps `target_ns` and `doc_key` onto `props` if not already populated.
        ///
        /// Preserves existing metadata so components merged from child `<xs:include>`
        /// or `<xs:import>` documents retain their original defining document key.
        ///
        /// # Arguments
        ///
        /// * `props` - `PropertyStore` attached to an AST node or simple type.
        /// * `tns` - Effective target namespace string (`""` for targetless schemas).
        /// * `doc_key` - Synthetic document identifier (`__doc:__root__` or `__doc:<loc>`).
        fn stamp_props(props: &mut PropertyStore, tns: &str, doc_key: &str) {
            if props.meta().target_ns.is_none() {
                props.meta_mut().target_ns = Some(String::from(tns));
            }
            if props.meta().doc_key.is_none() {
                props.meta_mut().doc_key = Some(String::from(doc_key));
            }
        }

        /// Recursively walks an `XsdTerm` subtree, stamping `tns` and `doc_key`.
        ///
        /// # Arguments
        ///
        /// * `term` - AST term (`Element`, `Sequence`, `Choice`, or `GroupRef`) to annotate.
        /// * `tns` - Effective target namespace string for the current document.
        /// * `doc_key` - Synthetic document identifier for the current document.
        fn tag_term_ns(term: &mut crate::xsd_ast::XsdTerm, tns: &str, doc_key: &str) {
            match term {
                crate::xsd_ast::XsdTerm::Element(el) => {
                    stamp_props(&mut el.properties, tns, doc_key);
                    // Descend into anonymous inline complex types defined on this element.
                    match &mut el.elem_type {
                        crate::xsd_ast::XsdType::InlineSequence(seq) => {
                            stamp_props(&mut seq.properties, tns, doc_key);
                            for m in &mut seq.members {
                                tag_term_ns(m, tns, doc_key);
                            }
                        }
                        crate::xsd_ast::XsdType::InlineChoice(ch) => {
                            stamp_props(&mut ch.properties, tns, doc_key);
                            for opt in &mut ch.options {
                                tag_term_ns(opt, tns, doc_key);
                            }
                        }
                        // Simple/named type references hold no inline child terms.
                        _ => {}
                    }
                }
                crate::xsd_ast::XsdTerm::Sequence(seq) => {
                    // Stamp sequence-level properties, then recurse into all sequence members.
                    stamp_props(&mut seq.properties, tns, doc_key);
                    for m in &mut seq.members {
                        tag_term_ns(m, tns, doc_key);
                    }
                }
                crate::xsd_ast::XsdTerm::Choice(ch) => {
                    // Stamp choice-level properties, then recurse into every branch option.
                    stamp_props(&mut ch.properties, tns, doc_key);
                    for opt in &mut ch.options {
                        tag_term_ns(opt, tns, doc_key);
                    }
                }
                crate::xsd_ast::XsdTerm::GroupRef(_, props) => {
                    // Stamp annotation properties attached to the `<xs:group ref="...">` particle.
                    stamp_props(props, tns, doc_key);
                }
            }
        }

        // Normalize targetless schemas to `""` to match `PropertyMeta::target_ns` convention.
        let cur_tns = String::from(schema.target_namespace.as_deref().unwrap_or(""));
        // Stamp all named model groups and their nested terms.
        for (_, seq) in &mut schema.named_groups {
            stamp_props(&mut seq.properties, &cur_tns, &cur_doc_key);
            for m in &mut seq.members {
                tag_term_ns(m, &cur_tns, &cur_doc_key);
            }
        }
        // Stamp all named complex types (inline sequence/choice bodies).
        for (_, ct) in &mut schema.named_complex_types {
            match ct {
                crate::xsd_ast::XsdType::InlineSequence(seq) => {
                    stamp_props(&mut seq.properties, &cur_tns, &cur_doc_key);
                    for m in &mut seq.members {
                        tag_term_ns(m, &cur_tns, &cur_doc_key);
                    }
                }
                crate::xsd_ast::XsdType::InlineChoice(ch) => {
                    stamp_props(&mut ch.properties, &cur_tns, &cur_doc_key);
                    for opt in &mut ch.options {
                        tag_term_ns(opt, &cur_tns, &cur_doc_key);
                    }
                }
                // Named or simple complex-type variants require no nested traversal here.
                _ => {}
            }
        }
        // Stamp all top-level elements and any inline complex types inside them.
        for elem in &mut schema.top_level_elements {
            stamp_props(&mut elem.properties, &cur_tns, &cur_doc_key);
            match &mut elem.elem_type {
                crate::xsd_ast::XsdType::InlineSequence(seq) => {
                    stamp_props(&mut seq.properties, &cur_tns, &cur_doc_key);
                    for m in &mut seq.members {
                        tag_term_ns(m, &cur_tns, &cur_doc_key);
                    }
                }
                crate::xsd_ast::XsdType::InlineChoice(ch) => {
                    stamp_props(&mut ch.properties, &cur_tns, &cur_doc_key);
                    for opt in &mut ch.options {
                        tag_term_ns(opt, &cur_tns, &cur_doc_key);
                    }
                }
                // Builtin or named type references carry no inline model group terms.
                _ => {}
            }
        }

        // Stamp both local and restriction-inherited property stores on named simple types.
        for st in &mut schema.named_simple_types {
            stamp_props(&mut st.local_props, &cur_tns, &cur_doc_key);
            stamp_props(&mut st.effective_props, &cur_tns, &cur_doc_key);
        }
    }

    /// Parses a complete `<xs:schema>` document from `reader` into an `XsdSchema` AST.
    ///
    /// Drives the top-level XML event loop for either the root DFDL schema document
    /// (`base_location.is_none()`) or an included/imported schema document. Validates
    /// that the root element is `<xs:schema>`, dispatches top-level XSD declarations,
    /// `<xs:import>` / `<xs:include>` directives, DFDL annotations (`<dfdl:format>`,
    /// `<dfdl:defineFormat>`, `<dfdl:defineVariable>`, `<dfdl:defineEscapeScheme>`,
    /// `<dfdl:escapeScheme>`), and `<xs:annotation>` / `<xs:appinfo>` containers,
    /// rejects unsupported XML Schema constructs, stamps document/namespace metadata,
    /// surfaces deferred validation errors on the root document, and rebuilds
    /// lookup indices before returning.
    ///
    /// # Arguments
    ///
    /// * `reader` - Streaming `XmlReader` over the schema document's XML source.
    /// * `resolver` - `SchemaResolver` used to load `<xs:import>` and `<xs:include>` targets.
    /// * `visited` - Cycle/diamond deduplication list propagated across nested schema loads.
    /// * `root_xml` - Raw XML text of the entry-point root schema for self-reference checks.
    /// * `enclosing_tns` - Effective `targetNamespace` inherited along `<xs:include>` chains.
    /// * `base_location` - Location path/URI of this document, or `None` for the root schema.
    ///
    /// # Returns
    ///
    /// Returns the populated `XsdSchema` with `PropertyMeta` `target_ns`/`doc_key`
    /// stamped and secondary name-lookup indices rebuilt.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - The root XML element is not `schema` in `http://www.w3.org/2001/XMLSchema`.
    /// - Any top-level XSD declaration, DFDL annotation, or `<xs:import>` / `<xs:include>` fails.
    /// - `dfdl:setVariable` appears directly on `<xs:schema>`.
    /// - An unsupported XML Schema construct (`xs:attribute`, `xs:attributeGroup`,
    ///   `xs:anyAttribute`, `xs:all`, `xs:any`, `xs:list`, `xs:redefine`, `xs:notation`) is used.
    /// - The root document (`base_location.is_none()`) accumulated any `validation_errors`.
    ///
    /// # Schema Composition and Error Aggregation
    ///
    /// Nested `<xs:include>` and `<xs:import>` directives share `visited` and
    /// `root_xml` to break cycles and diamond-graph re-parses, while `enclosing_tns`
    /// propagates the parent `targetNamespace` through `<xs:include>` chains for
    /// chameleon adoption. Non-fatal `validation_errors` collected in included/imported
    /// documents are merged into the root `XsdSchema` and reported together when
    /// `base_location.is_none()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    pub(crate) fn parse_schema_document_internal<R>(
        &self,
        reader: &mut XmlReader,
        resolver: &mut R,
        doc_state: &mut SchemaDocState<'_>,
        root_xml: Option<&str>,
        enclosing_tns: Option<&str>,
        base_location: Option<&str>,
    ) -> DFDLResult<XsdSchema>
    where
        R: SchemaResolver,
    {
        let mut schema = XsdSchema::default();
        // Tracks whether the `<xs:schema>` root element has been opened.
        let mut in_schema = false;

        while let Some(event) = crate::compiler::next_schema_event(reader)? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    let local = name.local_name.as_str();
                    // Enforce that the document root element is `<xs:schema>` in the XSD namespace.
                    if !in_schema
                        && (local != "schema"
                            || name.namespace.as_deref()
                                != Some("http://www.w3.org/2001/XMLSchema"))
                    {
                        // Distinguish missing namespace from wrong namespace/local name in diagnostics.
                        let msg = if name.namespace.is_none() {
                            alloc::format!(
                                "Schema Definition Error: Root element '{}' in no namespace is not xs:schema",
                                local
                            )
                        } else {
                            alloc::format!(
                                "Schema Definition Error: Root element '{}' is not xs:schema",
                                local
                            )
                        };
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                    // Classify tag namespace after `schema.xsd_prefixes` is populated by root attrs.
                    let is_xsd = super::is_xsd_element_name(&name, &schema.xsd_prefixes);
                    let is_dfdl = is_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());
                    if !in_schema && local == "schema" {
                        // Opening `<xs:schema>`: parse root attributes and namespace prefixes.
                        in_schema = true;
                        Self::parse_schema_root_attrs(&mut schema, reader, &attributes)?;
                    } else if in_schema && is_xsd && local == "element" {
                        // Top-level global `<xs:element>` declaration.
                        self.parse_top_level_element(
                            reader,
                            &mut schema,
                            &name,
                            &attributes,
                            location,
                        )?;
                    } else if in_schema && is_xsd && local == "group" {
                        // Top-level named `<xs:group>` model group definition.
                        self.parse_top_level_group(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_xsd && local == "complexType" {
                        // Top-level named `<xs:complexType>` definition.
                        types::parse_top_level_complex_type(
                            self.missing_property_policy,
                            reader,
                            &mut schema,
                            &attributes,
                        )?;
                    } else if in_schema && is_xsd && local == "simpleType" {
                        // Top-level named `<xs:simpleType>` definition.
                        types::parse_top_level_simple_type(
                            self.missing_property_policy,
                            reader,
                            &mut schema,
                            &attributes,
                        )?;
                    } else if in_schema && is_xsd && (local == "import" || local == "include") {
                        // Schema composition via `<xs:import>` or `<xs:include>`.
                        self.parse_schema_import_or_include(
                            local,
                            &attributes,
                            &mut imports::ImportIncludeCtx {
                                schema: &mut schema,
                                resolver,
                                visited: doc_state.visited,
                                root_xml,
                                enclosing_tns,
                                base_location,
                                total_schema_bytes: doc_state.total_schema_bytes,
                            },
                        )?;
                    } else if in_schema
                        && is_dfdl
                        && matches!(
                            local,
                            "defineVariable"
                                | "format"
                                | "defineFormat"
                                | "defineEscapeScheme"
                                | "escapeScheme"
                        )
                        && self.missing_property_policy
                            == crate::compiler::MissingPropertyPolicy::StrictDfdl10
                    {
                        // GFD.240 §6.2: top-level DFDL annotations must be wrapped in `<xs:annotation><xs:appinfo>` (`AUD-15`).
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: Bare <dfdl:{local}> directly under <xs:schema> must be inside <xs:annotation><xs:appinfo> (GFD.240 §6.2)"
                            ),
                        ));
                    } else if in_schema && is_dfdl && local == "defineVariable" {
                        // Top-level `<dfdl:defineVariable>` external/internal variable declaration.
                        crate::compiler::annotations::parse_define_variable_element(
                            reader,
                            &attributes,
                            &schema.xsd_prefixes,
                            &mut schema.defined_variables,
                            schema.target_namespace.as_deref(),
                            &mut schema.global_format,
                        )?;
                    } else if in_schema && is_dfdl && local == "setVariable" {
                        // `dfdl:setVariable` is only valid on schema components, not `<xs:schema>`.
                        return Err(DFDLError::sde_static(
                            dfdl_core::SdeKind::InvalidAnnotationPlacement,
                            "Schema Definition Error: dfdl:setVariable is not allowed on xs:schema",
                        ));
                    } else if in_schema && is_dfdl && local == "format" {
                        // Standalone schema-level `<dfdl:format>` default annotation.
                        self.parse_global_dfdl_format(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_dfdl && local == "defineFormat" {
                        // Named reusable `<dfdl:defineFormat>` template.
                        crate::compiler::annotations::parse_define_format_element(
                            reader,
                            &attributes,
                            &mut schema.defined_formats,
                            schema.target_namespace.as_deref(),
                            &mut schema.validation_errors,
                        )?;
                    } else if in_schema && is_dfdl && local == "defineEscapeScheme" {
                        // Named reusable `<dfdl:defineEscapeScheme>` definition.
                        crate::compiler::annotations::parse_define_escape_scheme_element(
                            reader,
                            &attributes,
                            &mut schema.defined_escape_schemes,
                            schema.target_namespace.as_deref(),
                        )?;
                    } else if in_schema && is_dfdl && local == "escapeScheme" {
                        // Standalone `<dfdl:escapeScheme>` container validated and discarded.
                        Self::parse_top_level_escape_scheme(reader, local, &attributes)?;
                    } else if in_schema && is_xsd && (local == "annotation" || local == "appinfo") {
                        // Skip `<xs:appinfo>` blocks whose `source` is not a recognized DFDL URI.
                        if local == "appinfo"
                            && !crate::compiler::annotations::appinfo_source_is_dfdl(
                                &attributes,
                                &mut schema.global_format,
                            )
                        {
                            crate::compiler::annotations::skip_element_subtree(reader, local)?;
                            continue;
                        }
                        // Route schema-level `<xs:annotation>` / `<xs:appinfo>` contents into `schema`.
                        let mut targets = super::AnnotationParseTargets {
                            store: &mut schema.global_format,
                            defined_vars: &mut schema.defined_variables,
                            defined_formats: &mut schema.defined_formats,
                            defined_escape_schemes: &mut schema.defined_escape_schemes,
                            validation_errors: &mut schema.validation_errors,
                            has_format_annotation: &mut schema.has_schema_format,
                            owner_name: None,
                        };
                        let node_ctx = super::ParseNodeContext {
                            xsd_prefixes: &schema.xsd_prefixes,
                            target_namespace: schema.target_namespace.as_deref(),
                            element_form_default: schema.element_form_default,
                        };
                        crate::compiler::annotations::parse_annotation_container(
                            self.missing_property_policy,
                            reader,
                            local,
                            &mut targets,
                            Some("xs:schema"),
                            node_ctx,
                        )?;
                    } else if in_schema
                        && is_xsd
                        && matches!(
                            local,
                            "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                | "all"
                                | "any"
                                | "list"
                                | "redefine"
                                | "notation"
                        )
                    {
                        // Reject XML Schema constructs explicitly excluded by the DFDL 1.0 subset.
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if in_schema && (is_xsd || is_dfdl) {
                        // Catch-all rejection for unsupported top-level `xs:*` (e.g. `xs:key`, `xs:unique`)
                        // and illegal top-level `dfdl:*` elements (e.g. `dfdl:assert`) (`AUD-H06`).
                        let ns_label = if is_dfdl { "dfdl" } else { "xs" };
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: Element '{}:{}' is not allowed directly under <xs:schema>",
                                ns_label,
                                local
                            ),
                        ));
                    }
                }
                // Stop reading once the closing `</xs:schema>` tag is reached.
                XmlEvent::EndElement { name, .. } if name.local_name == "schema" => break,
                // Ignore text/comment/PI events and nested end tags already consumed by child parsers.
                _ => {}
            }
        }

        // Stamp `doc_key` / `target_ns` metadata and register `doc_formats` entries.
        self.stamp_schema_doc_metadata(&mut schema, base_location);
        // Surface aggregated validation errors when finishing the root schema document.
        if base_location.is_none() && !schema.validation_errors.is_empty() {
            let combined = schema.validation_errors.join("\n");
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &combined));
        }
        // Populate O(1) secondary lookup indices across all parsed schema definitions.
        schema.rebuild_indices();
        Ok(schema)
    }
}
