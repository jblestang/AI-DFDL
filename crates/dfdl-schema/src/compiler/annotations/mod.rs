//! DFDL annotations, format definitions, and escape schemes.
//!
//! Normative reference: [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070), [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, is_any_dfdl_ns, is_daf_ns, is_dfdl_ns, is_dfdlx_ns,
    validate_known_property_name,
};
use super::*;

mod assertions;
mod escape_scheme;
mod format;
mod variables;

pub(super) const COMPONENT_TAGS_WITH_SHORT_FORM: &[&str] = &[
    "xs:element",
    "xs:sequence",
    "xs:choice",
    "xs:group",
    "xs:simpleType",
];

impl SchemaCompiler<'_> {
    pub(crate) fn validate_term_assertions(props: &PropertyStore) -> DFDLResult<()> {
        if let Some(err) = props.deferred_schema_errors().first() {
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, err));
        }
        if props.has_asserts()
            && (props.discriminator_count > 0 || props.get_property("discriminator").is_some())
        {
            let msg = "Schema Definition Error: A component cannot have both a discriminator and an assert statement.";
            return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
        }
        if props.discriminator_count > 1 {
            let msg = "Schema Definition Error: A component cannot have more than one discriminator statement.";
            return Err(DFDLError::new_static(DFDLErrorKind::SchemaDefinition, msg));
        }
        for assert in props.asserts() {
            if assert.test_kind == dfdl_core::schema::ir::TestKind::Pattern
                && assert.test_expr.trim().is_empty()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'",
                ));
            }
        }
        if let Some(disc) = props.get_property("discriminator") {
            if props.get_property("discriminatorTestKind") == Some("pattern")
                && disc.trim().is_empty()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'",
                ));
            }
        }
        for (nvi_qname, def_val) in props.new_variable_instances() {
            if def_val.is_some()
                && props.set_variables().iter().any(|(sv_qname, _)| {
                    sv_qname.namespace == nvi_qname.namespace
                        && sv_qname.local_name == nvi_qname.local_name
                })
            {
                let msg = alloc::format!(
                    "Schema Definition Error: In the unparse direction, a default value cannot be used on newVariableInstance in combination with setVariable as it creates a race condition with forward referencing expression for variable '{}'",
                    nvi_qname.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }

    pub(crate) fn read_annotation_inner_text_static(
        reader: &mut XmlReader,
        target_tag: &str,
    ) -> DFDLResult<String> {
        let mut inner_text = String::new();
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::Text { content, .. } => {
                    if target_tag != "property" && (content.contains('\n') || content.contains('\r'))
                    {
                        inner_text.push_str(content.trim());
                    } else {
                        inner_text.push_str(content.as_ref());
                    }
                }
                XmlEvent::CData { content, .. } => {
                    inner_text.push_str(content.as_ref());
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } if end_n.local_name == target_tag
                    || (target_tag == "defineVariable"
                        && end_n.local_name == "newVariableInstance")
                    || (target_tag == "newVariableInstance"
                        && end_n.local_name == "defineVariable") =>
                {
                    break;
                }
                other => {
                    reader.push_back(other);
                    break;
                }
            }
        }
        Ok(inner_text)
    }

    /// Skips an entire XML element subtree (starting right after its `StartElement` event).
    pub(crate) fn skip_element_subtree(reader: &mut XmlReader, _tag_local: &str) -> DFDLResult<()> {
        let mut depth: usize = 1;
        while depth > 0 {
            match reader.next_event()? {
                Some(XmlEvent::StartElement { .. }) => {
                    depth = depth.saturating_add(1);
                }
                Some(XmlEvent::EndElement { .. }) => {
                    depth = depth.saturating_sub(1);
                }
                None => break,
                _ => {}
            }
        }
        Ok(())
    }

    /// Evaluates `<xs:appinfo source="...">` per OGF DFDL v1.0 §6.1 & §7.1.
    pub(crate) fn appinfo_source_is_dfdl(
        attributes: &[Attribute],
        store: &mut PropertyStore,
    ) -> bool {
        let source_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "source")
            .map(|a| &a.value[..]);
        match source_opt {
            Some("http://www.ogf.org/dfdl/") | Some("http://www.dfdl.org/7793") => true,
            Some("http://www.ogf.org/dfdl/dfdl-1.0/") => {
                store.meta_mut().appinfo_source_warning =
                    Some(String::from("http://www.ogf.org/dfdl/dfdl-1.0/"));
                true
            }
            Some(src) => {
                if src.contains("dfdl") {
                    store.meta_mut().appinfo_source_warning = Some(String::from(src));
                }
                false
            }
            None => {
                store.meta_mut().appinfo_missing_source_warning = true;
                false
            }
        }
    }

    /// Rejects any `dfdl:`-qualified attribute on a DFDL annotation element (§6.2, §7.2).
    pub(crate) fn reject_dfdl_prefixed_attrs(
        attributes: &[Attribute],
        elem_label: &str,
    ) -> DFDLResult<()> {
        for a in attributes {
            if is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix) {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<{}>'",
                    a.name.local_name, elem_label
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }

    /// Checks that all non-`xmlns` attributes on a DFDL annotation element are unprefixed and in `allowed`.
    pub(crate) fn check_allowed_annotation_attrs(
        attributes: &[Attribute],
        allowed: &[&str],
        elem_label: &str,
    ) -> DFDLResult<()> {
        Self::reject_dfdl_prefixed_attrs(attributes, elem_label)?;
        for a in attributes {
            let p = a.name.prefix.unwrap_or("");
            let l = a.name.local_name;
            if p == "xmlns" || l == "xmlns" || p == "xml" {
                continue;
            }
            if !p.is_empty() || !allowed.contains(&l) {
                let full_name = if p.is_empty() {
                    String::from(l)
                } else {
                    alloc::format!("{}:{}", p, l)
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' is not allowed to appear in element '{}'",
                    full_name, elem_label
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }

    /// Parses `<dfdl:property name="...">value</dfdl:property>` per OGF DFDL v1.0 §7.2.2.
    pub(crate) fn parse_dfdl_property_element(
        reader: &mut XmlReader,
        tag_name: &dfdl_xml::XmlQName,
        attributes: &[Attribute],
        store: &mut PropertyStore,
        seen_keys: Option<&mut Vec<String>>,
        err_on_dup: bool,
        check_short_form_conflict: Option<&str>,
    ) -> DFDLResult<()> {
        let tag_prefix = tag_name.prefix.as_deref();
        let tag_ns = tag_name.namespace.as_deref();
        Self::check_allowed_annotation_attrs(attributes, &["name"], "dfdl:property")?;
        let name_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
            .map(|a| &a.value[..]);
        let inner_text = Self::read_annotation_inner_text_static(reader, "property")?;
        let Some(raw_name) = name_opt.filter(|n| !n.trim().is_empty()) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Missing required 'name' attribute on <dfdl:property>",
            ));
        };
        let (is_ext, clean_key) = if let Some(k) = raw_name.strip_prefix("dfdl:") {
            (false, k)
        } else if let Some(k) = raw_name
            .strip_prefix("dfdlx:")
            .or_else(|| raw_name.strip_prefix("daf:"))
        {
            (true, k)
        } else if raw_name.contains(':') {
            let msg = alloc::format!(
                "Schema Definition Error: Unknown property prefix in <dfdl:property name='{}'>",
                raw_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        } else {
            (
                is_dfdlx_ns(tag_ns, tag_prefix) || is_daf_ns(tag_ns, tag_prefix),
                raw_name,
            )
        };
        if clean_key == "ref" {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: 'ref' is not a valid value for dfdl:property name. The ref property may only be specified as an attribute or in short form (DFDL-7-016R).",
            ));
        }
        validate_known_property_name(clean_key, is_ext, &mut Vec::new(), false)?;
        if let Some(keys) = seen_keys {
            if keys.iter().any(|k| k == clean_key) {
                let msg = alloc::format!(
                    "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
                    clean_key
                );
                if err_on_dup {
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                store.add_deferred_schema_error(&msg);
            } else {
                keys.push(String::from(clean_key));
            }
        } else if store.get_property(clean_key).is_some() {
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
                clean_key
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if let Some(comp_tag) = check_short_form_conflict {
            if store.get_property(clean_key).is_some() {
                let msg = alloc::format!(
                    "Schema Definition Error: Property '{}' is defined in multiple forms on component '{}'",
                    clean_key, comp_tag
                );
                store.add_deferred_schema_error(&msg);
            }
        }
        if (is_daf_ns(tag_ns, tag_prefix) || raw_name.starts_with("daf:"))
            && clean_key == "parseUnparsePolicy"
        {
            store.meta_mut().daf_parse_unparse_policy_warn = true;
        }
        let line_u32 = store
            .meta()
            .source_line
            .and_then(|l| u32::try_from(l).ok());
        let ns_bindings = reader.in_scope_namespace_bindings();
        store.set_property_with_provenance(clean_key, &inner_text, line_u32, Some(&ns_bindings))?;
        Self::resolve_qname_properties(reader, store);
        Ok(())
    }

    pub(crate) fn parse_annotation_container(
        &self,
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
        let mut enclosing_annotation: Option<String> = None;
        let mut format_local_keys: Vec<String> = Vec::new();
        // Variable names already bound by setVariable / newVariableInstance in this annotation.
        let mut set_refs: Vec<(Option<dfdl_core::Namespace>, String)> = Vec::new();
        let mut nvi_refs: Vec<(Option<dfdl_core::Namespace>, String)> = Vec::new();
        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    store.update_namespaces(&reader.current_element_namespace_bindings());
                    let local = name.local_name.as_str();
                    let is_xsd = super::is_xsd_element_name(&name, xsd_prefixes)
                        || (name.prefix.is_none()
                            && name.namespace.as_deref() == target_namespace
                            && matches!(local, "appinfo" | "annotation"));
                    let is_dfdl = is_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());
                    let is_any_dfdl =
                        is_any_dfdl_ns(name.namespace.as_deref(), name.prefix.as_deref());

                    if is_xsd && local == "documentation" {
                        Self::skip_element_subtree(reader, local)?;
                        continue;
                    }
                    if is_xsd
                        && local != "appinfo"
                        && local != "annotation"
                    {
                        let prefix = name.prefix.as_deref().unwrap_or("xs");
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid dfdl annotation: {}:{}",
                            prefix, local
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if !is_xsd && !is_any_dfdl {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid element '{}' in DFDL annotation",
                            local
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if matches!(component_tag, Some("xs:complexType" | "xs:restriction"))
                        && (is_dfdl || is_any_dfdl)
                        && !matches!(local, "setVariable" | "newVariableInstance")
                    {
                        if component_tag == Some("xs:complexType") {
                            **has_format_annotation = true;
                        }
                        Self::skip_element_subtree(reader, local)?;
                        continue;
                    }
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
                                if component_tag == Some("xs:schema") {
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                                // Validate attribute facets before reporting Table 10 placement
                                // so lexical/facet errors surface when both are present.
                                if matches!(
                                    local,
                                    "element" | "sequence" | "choice" | "group" | "simpleType" | "format"
                                ) {
                                    let mut tmp_store = PropertyStore::new();
                                    if let Err(attr_err) =
                                        extract_dfdl_attributes(&attributes, &mut tmp_store)
                                            .and_then(|()| tmp_store.validate_property_entities())
                                    {
                                        store.add_deferred_schema_error(&alloc::format!("{}", attr_err));
                                    }
                                }
                                Self::skip_element_subtree(reader, local)?;
                                store.add_deferred_schema_error(&msg);
                                continue;
                            }
                        }
                    }
                    if is_dfdl
                        && matches!(
                            local,
                            "element" | "sequence" | "choice" | "format" | "simpleType" | "group"
                        )
                    {
                        let mut fmt_state = format::FormatAnnotationState {
                            has_format_annotation,
                            enclosing_annotation: &mut enclosing_annotation,
                            format_local_keys: &mut format_local_keys,
                        };
                        Self::handle_format_annotation_element(
                            reader,
                            local,
                            &attributes,
                            store,
                            component_tag,
                            &mut fmt_state,
                        )?;
                    } else if is_dfdl && local == "setVariable" {
                        Self::handle_set_variable_element(
                            reader,
                            local,
                            &attributes,
                            location,
                            store,
                            component_tag,
                            &mut set_refs,
                        )?;
                    } else if is_dfdl && local == "assert" {
                        if !component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c))
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:assert is not allowed on {}",
                                component_tag.unwrap_or("this component")
                            );
                            if component_tag == Some("xs:schema") {
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            Self::skip_element_subtree(reader, local)?;
                            store.add_deferred_schema_error(&msg);
                            continue;
                        }
                        Self::parse_assert_like_attributes(reader, &attributes, store, false)?;
                    } else if is_dfdl && local == "discriminator" {
                        if !component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c))
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:discriminator is not allowed on {}",
                                component_tag.unwrap_or("this component")
                            );
                            if component_tag == Some("xs:schema") {
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            Self::skip_element_subtree(reader, local)?;
                            store.add_deferred_schema_error(&msg);
                            continue;
                        }
                        Self::parse_assert_like_attributes(reader, &attributes, store, true)?;
                    } else if is_any_dfdl && local == "property" {
                        if enclosing_annotation.is_none() {
                            let msg = alloc::format!(
                                "Schema Definition Error: The dfdl:property annotation element is not allowed directly under xs:appinfo in '{}'",
                                component_tag.unwrap_or("unknown")
                            );
                            if component_tag == Some("xs:schema") {
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let _ = Self::read_annotation_inner_text_static(reader, "property")?;
                            store.add_deferred_schema_error(&msg);
                            continue;
                        }
                        let short_check = component_tag
                            .filter(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(c));
                        Self::parse_dfdl_property_element(
                            reader,
                            &name,
                            &attributes,
                            store,
                            Some(&mut format_local_keys),
                            component_tag == Some("xs:schema"),
                            short_check,
                        )?;
                    } else if is_dfdl && local == "defineVariable" {
                        self.parse_define_variable_element(
                            reader,
                            &attributes,
                            xsd_prefixes,
                            defined_vars,
                            target_namespace,
                            store,
                        )?;
                    } else if is_dfdl && local == "newVariableInstance" {
                        Self::handle_new_variable_instance_element(
                            reader,
                            local,
                            &attributes,
                            location,
                            store,
                            component_tag,
                            &mut nvi_refs,
                        )?;
                    } else if is_dfdl && local == "defineFormat" {
                        Self::parse_define_format_element(
                            reader,
                            &attributes,
                            defined_formats,
                            target_namespace,
                            validation_errors,
                        )?;
                    } else if is_dfdl && local == "defineEscapeScheme" {
                        Self::parse_define_escape_scheme_element(
                            reader,
                            &attributes,
                            defined_escape_schemes,
                            target_namespace,
                        )?;
                    } else if is_xsd && local == "appinfo" {
                        let is_valid_dfdl_source = Self::appinfo_source_is_dfdl(&attributes, store);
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
                            self.parse_annotation_container(
                                reader,
                                local,
                                &mut sub_targets,
                                component_tag,
                                ctx,
                            )?;
                        } else {
                            Self::skip_element_subtree(reader, local)?;
                        }
                    } else if is_xsd && local == "annotation" {
                        let mut sub_targets = super::AnnotationParseTargets {
                            store,
                            defined_vars,
                            defined_formats,
                            defined_escape_schemes,
                            validation_errors,
                            has_format_annotation,
                            owner_name: *owner_name,
                        };
                        self.parse_annotation_container(
                            reader,
                            local,
                            &mut sub_targets,
                            component_tag,
                            ctx,
                        )?;
                    } else if is_dfdl {
                        let msg = alloc::format!(
                            "Schema Definition Error: Unknown DFDL annotation element 'dfdl:{}'",
                            local
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                XmlEvent::EndElement { name, .. } => {
                    if let Some(ref enc) = enclosing_annotation {
                        if enc == &name.local_name {
                            enclosing_annotation = None;
                        }
                    }
                    if name.local_name == container_tag {
                        break;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }


}
