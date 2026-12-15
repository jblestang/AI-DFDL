//! Schema document parsing, includes, imports, and URI location resolution.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/).

mod imports;
mod types;

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::{QName, SourceLocation};
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting,
    extract_dfdl_attributes_for_element, is_any_dfdl_ns, is_dfdl_ns,
};
use crate::compiler::{SchemaCompiler};
use crate::resolver::SchemaResolver;
use crate::xsd_ast::XsdSchema;

pub use imports::resolve_schema_location;

impl SchemaCompiler<'_> {
    /// Parses `<xs:schema>` root attributes, namespace prefixes, and root format annotations.
    fn parse_schema_root_attrs(
        schema: &mut XsdSchema,
        reader: &XmlReader,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
                if let Some(target_ns) = attributes
            .iter()
            .find(|a| a.name.local_name == "targetNamespace")
            .map(|a| &a.value[..])
        {
            schema.target_namespace =
                Some(alloc::string::ToString::to_string(target_ns));
        }
        if let Some(form_def) = attributes
            .iter()
            .find(|a| a.name.local_name == "elementFormDefault")
            .map(|a| a.value.trim())
        {
            if !matches!(form_def, "qualified" | "unqualified") {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid elementFormDefault value '{}'",
                        form_def
                    ),
                ));
            }
            schema.element_form_default = form_def == "qualified";
        }
        if attributes
            .iter()
            .any(|a| a.name.local_name == "attributeFormDefault")
        {
            schema.warnings.push(String::from(
                "Schema Definition Warning: ignoreAttributeFormDefault: attributeFormDefault is not part of DFDL and will be ignored.",
            ));
        }
        schema.xsd_prefixes =
            reader.find_prefixes_for_uri("http://www.w3.org/2001/XMLSchema");
        extract_dfdl_attributes_collecting(
            attributes,
            &mut schema.global_format,
            Some("xs:schema"),
            &mut schema.validation_errors,
            true,
        )?;
        schema.global_format.add_namespaces(&reader.in_scope_namespace_bindings());
        Ok(())
    }

    /// Parses a top-level `<xs:element>` declaration into `schema`.
    fn parse_top_level_element(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        name: &dfdl_xml::XmlQName,
        attributes: &[dfdl_xml::Attribute],
        location: SourceLocation,
    ) -> DFDLResult<()> {
        let node_ctx = super::ParseNodeContext {
            xsd_prefixes: &schema.xsd_prefixes,
            target_namespace: schema.target_namespace.as_deref(),
            element_form_default: schema.element_form_default,
        };
        let elem = self.parse_element_node(
            reader,
            name,
            attributes,
            location,
            node_ctx,
            true,
        )?;
        for v_err in &elem.properties.meta().validation_errors {
            schema.validation_errors.push(v_err.clone());
        }
        let is_ref = elem.properties.meta().element_ref.is_some();
        if let Some(existing_idx) = schema
            .top_level_elements
            .iter()
            .position(|e| e.name == elem.name)
        {
            let existing_is_ref = schema
                .top_level_elements
                .get(existing_idx)
                .is_some_and(|e| e.properties.meta().element_ref.is_some());
            if !is_ref && !existing_is_ref {
                let msg = alloc::format!(
                    "Schema Definition Error: More than one definition for name: {}",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if existing_is_ref && !is_ref {
                if let Some(slot) = schema.top_level_elements.get_mut(existing_idx) {
                    *slot = elem;
                }
            }
        } else {
            schema.top_level_elements.push(elem);
        }
        Ok(())
    }

    /// Parses a top-level named `<xs:group>` definition into `schema`.
    fn parse_top_level_group(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        let mut grp_dummy = PropertyStore::new();
        extract_dfdl_attributes_for_element(
            attributes,
            &mut grp_dummy,
            Some("xs:group"),
        )?;
        if attributes.iter().any(|a| {
            a.name.prefix.is_none()
                && matches!(a.name.local_name, "minOccurs" | "maxOccurs" | "ref")
        }) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: 'minOccurs', 'maxOccurs', and 'ref' are not allowed on a global xs:group definition",
            ));
        }
        let Some(group_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Top-level xs:group requires a 'name' attribute",
            ));
        };
        if !crate::annotation::is_valid_xml_ncname(group_name) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:group/@name",
                    group_name
                ),
            ));
        }
        let g_qname = match schema.target_namespace.as_deref() {
            Some(ns) => QName::with_namespace(ns, group_name, None),
            None => QName::local(group_name),
        };
        if schema.named_groups.iter().any(|(n, _)| n == &g_qname) {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for name: {}",
                group_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        let seq = self.parse_group_definition(
            reader,
            &schema.xsd_prefixes,
            schema.target_namespace.as_deref(),
            schema.element_form_default,
        )?;
        schema.named_groups.push((g_qname, seq));
        Ok(())
    }

    /// Parses a standalone `<dfdl:format>` document format annotation into `schema`.
    fn parse_global_dfdl_format(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        if schema.has_schema_format {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: At most one dfdl:format annotation is allowed on xs:schema (DFDL-7-015R)",
            ));
        }
        schema.has_schema_format = true;
        Self::reject_dfdl_prefixed_attrs(attributes, "dfdl:format")?;
        extract_dfdl_attributes(attributes, &mut schema.global_format)?;
        schema.global_format.add_namespaces(&reader.in_scope_namespace_bindings());
        // Consume child <dfdl:property> elements inside top-level <dfdl:format>.
        let mut fmt_keys: Vec<String> = schema
            .global_format
            .bindings()
            .iter()
            .map(|b| String::from(b.key.as_str()))
            .collect();
        let mut depth: usize = 1;
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    if sub_n.local_name == "format" {
                        depth = depth.saturating_add(1);
                    } else if sub_n.local_name == "property"
                        && is_any_dfdl_ns(
                            sub_n.namespace.as_deref(),
                            sub_n.prefix.as_deref(),
                        )
                    {
                        Self::parse_dfdl_property_element(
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
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        Self::resolve_qname_properties(reader, &mut schema.global_format);
        Ok(())
    }

    /// Parses a standalone `<dfdl:escapeScheme>` annotation container for attribute/entity validation.
    fn parse_top_level_escape_scheme(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        let mut dummy_store = PropertyStore::new();
        Self::reject_dfdl_prefixed_attrs(attributes, "dfdl:escapeScheme")?;
        extract_dfdl_attributes(attributes, &mut dummy_store)?;
        let mut depth: usize = 1;
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: sub_attrs,
                    ..
                } => {
                    if sub_n.local_name == local {
                        depth = depth.saturating_add(1);
                    } else if sub_n.local_name == "property"
                        && is_any_dfdl_ns(
                            sub_n.namespace.as_deref(),
                            sub_n.prefix.as_deref(),
                        )
                    {
                        Self::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            &sub_attrs,
                            &mut dummy_store,
                            None,
                            true,
                            None,
                        )?;
                    } else {
                        extract_dfdl_attributes(&sub_attrs, &mut dummy_store)?;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } if end_n.local_name == local => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        dummy_store.validate_property_entities()?;
        dummy_store.to_resolved_properties(None)?;
        Ok(())
    }

    /// Resolves document/namespace format bindings and stamps `PropertyMeta` `target_ns`/`doc_key`.
    fn stamp_schema_doc_metadata(&self, schema: &mut XsdSchema, base_location: Option<&str>) {
        let cur_doc_key = match base_location {
            Some(loc) => alloc::format!("__doc:{}", loc),
            None => String::from("__doc:__root__"),
        };
        if base_location.is_none() {
            schema.root_doc_key = Some(cur_doc_key.clone());
        }

        if !schema.global_format.is_empty() {
            let mut resolved_doc_format = schema.global_format.clone();
            let _ = self.resolve_ref_formats(&mut resolved_doc_format, &schema.defined_formats);
            let doc_key_opt = Some(cur_doc_key.clone());
            if !schema.doc_formats.iter().any(|(k, _)| k == &doc_key_opt) {
                schema.doc_formats.push((doc_key_opt, resolved_doc_format));
            }
            if !schema.doc_formats.iter().any(|(ns, _)| ns == &schema.target_namespace) {
                let mut resolved_tns_format = schema.global_format.clone();
                let _ = self.resolve_ref_formats(&mut resolved_tns_format, &schema.defined_formats);
                schema.doc_formats.push((schema.target_namespace.clone(), resolved_tns_format));
            }
        }

        fn stamp_props(props: &mut PropertyStore, tns: &str, doc_key: &str) {
            if props.meta().target_ns.is_none() {
                props.meta_mut().target_ns = Some(String::from(tns));
            }
            if props.meta().doc_key.is_none() {
                props.meta_mut().doc_key = Some(String::from(doc_key));
            }
        }

        fn tag_term_ns(term: &mut crate::xsd_ast::XsdTerm, tns: &str, doc_key: &str) {
            match term {
                crate::xsd_ast::XsdTerm::Element(el) => {
                    stamp_props(&mut el.properties, tns, doc_key);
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
                        _ => {}
                    }
                }
                crate::xsd_ast::XsdTerm::Sequence(seq) => {
                    stamp_props(&mut seq.properties, tns, doc_key);
                    for m in &mut seq.members {
                        tag_term_ns(m, tns, doc_key);
                    }
                }
                crate::xsd_ast::XsdTerm::Choice(ch) => {
                    stamp_props(&mut ch.properties, tns, doc_key);
                    for opt in &mut ch.options {
                        tag_term_ns(opt, tns, doc_key);
                    }
                }
                crate::xsd_ast::XsdTerm::GroupRef(_, props) => {
                    stamp_props(props, tns, doc_key);
                }
            }
        }

        let cur_tns = String::from(schema.target_namespace.as_deref().unwrap_or(""));
        for (_, seq) in &mut schema.named_groups {
            stamp_props(&mut seq.properties, &cur_tns, &cur_doc_key);
            for m in &mut seq.members {
                tag_term_ns(m, &cur_tns, &cur_doc_key);
            }
        }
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
                _ => {}
            }
        }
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
                _ => {}
            }
        }

        for st in &mut schema.named_simple_types {
            stamp_props(&mut st.local_props, &cur_tns, &cur_doc_key);
            stamp_props(&mut st.effective_props, &cur_tns, &cur_doc_key);
        }

    }

    pub(crate) fn parse_schema_document_internal<R>(
        &self,
        reader: &mut XmlReader,
        resolver: &mut R,
        visited: &mut Vec<String>,
        root_xml: Option<&str>,
        enclosing_tns: Option<&str>,
        base_location: Option<&str>,
    ) -> DFDLResult<XsdSchema>
    where
        R: SchemaResolver,
    {
        let mut schema = XsdSchema::default();
        let mut in_schema = false;

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    let local = name.local_name.as_str();
                    if !in_schema
                        && (local != "schema"
                            || name.namespace.as_deref() != Some("http://www.w3.org/2001/XMLSchema"))
                    {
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
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    let is_xsd = super::is_xsd_element_name(&name, &schema.xsd_prefixes);
                    let is_dfdl = is_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());
                    if !in_schema && local == "schema" {
                        in_schema = true;
                        Self::parse_schema_root_attrs(&mut schema, reader, &attributes)?;
                    } else if in_schema && is_xsd && local == "element" {
                        self.parse_top_level_element(reader, &mut schema, &name, &attributes, location)?;
                    } else if in_schema && is_xsd && local == "group" {
                        self.parse_top_level_group(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_xsd && local == "complexType" {
                        self.parse_top_level_complex_type(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_xsd && local == "simpleType" {
                        self.parse_top_level_simple_type(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_xsd && (local == "import" || local == "include") {
                        self.parse_schema_import_or_include(
                            local,
                            &attributes,
                            &mut schema,
                            resolver,
                            visited,
                            root_xml,
                            enclosing_tns,
                            base_location,
                        )?;
                    } else if in_schema && is_dfdl && local == "defineVariable" {
                        self.parse_define_variable_element(
                            reader,
                            &attributes,
                            &schema.xsd_prefixes,
                            &mut schema.defined_variables,
                            schema.target_namespace.as_deref(),
                            &mut schema.global_format,
                        )?;
                    } else if in_schema && is_dfdl && local == "setVariable" {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:setVariable is not allowed on xs:schema",
                        ));
                    } else if in_schema && is_dfdl && local == "format" {
                        self.parse_global_dfdl_format(reader, &mut schema, &attributes)?;
                    } else if in_schema && is_dfdl && local == "defineFormat" {
                        Self::parse_define_format_element(
                            reader,
                            &attributes,
                            &mut schema.defined_formats,
                            schema.target_namespace.as_deref(),
                            &mut schema.validation_errors,
                        )?;
                    } else if in_schema && is_dfdl && local == "defineEscapeScheme" {
                        Self::parse_define_escape_scheme_element(
                            reader,
                            &attributes,
                            &mut schema.defined_escape_schemes,
                            schema.target_namespace.as_deref(),
                        )?;
                    } else if in_schema && is_dfdl && local == "escapeScheme" {
                        Self::parse_top_level_escape_scheme(reader, local, &attributes)?;
                    } else if in_schema && is_xsd && (local == "annotation" || local == "appinfo")
                    {
                        if local == "appinfo"
                            && !Self::appinfo_source_is_dfdl(&attributes, &mut schema.global_format)
                        {
                            Self::skip_element_subtree(reader, local)?;
                            continue;
                        }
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
                        self.parse_annotation_container(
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
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "schema" => break,
                _ => {}
            }
        }


        self.stamp_schema_doc_metadata(&mut schema, base_location);
        if base_location.is_none() && !schema.validation_errors.is_empty() {
            let combined = schema.validation_errors.join("\n");
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &combined));
        }
        schema.rebuild_indices();
        Ok(schema)
    }

}
