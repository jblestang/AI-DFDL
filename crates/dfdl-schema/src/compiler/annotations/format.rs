//! DFDL `dfdl:defineFormat` and format reference resolution.
//!
//! Normative reference: [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077), [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{extract_dfdl_attributes, is_any_dfdl_ns, is_dfdl_ns};
use crate::compiler::SchemaCompiler;

use super::COMPONENT_TAGS_WITH_SHORT_FORM;

impl SchemaCompiler<'_> {
    /// Parses `<dfdl:defineFormat>` per OGF DFDL v1.0 §7.3.1.
    pub(crate) fn parse_define_format_element(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        defined_formats: &mut Vec<(QName, PropertyStore)>,
        target_namespace: Option<&str>,
        validation_errors: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let mut disallowed = Vec::new();
        for a in attributes {
            if is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix) {
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<dfdl:defineFormat>'",
                    a.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let pfx = a.name.prefix.unwrap_or("");
            let loc = a.name.local_name;
            if pfx != "xmlns" && loc != "xmlns" && loc != "name" {
                disallowed.push(loc);
            }
        }
        if !disallowed.is_empty() {
            let msg = alloc::format!(
                "Schema Definition Error: The attribute(s) {} are not allowed on 'defineFormat'. Format properties must be defined on a 'format' child element.",
                disallowed.join(", ")
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        let name_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
            .map(|a| a.value.trim());
        let Some(fmt_name) = name_opt.filter(|n| !n.is_empty()) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Attribute 'name' must appear on element 'dfdl:defineFormat'",
            ));
        };
        if fmt_name.contains(':') {
            let msg = alloc::format!(
                "Schema Definition Error: defineFormat name '{}' must be an NCName and cannot contain a colon",
                fmt_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        let mut fmt_props = PropertyStore::new();
        fmt_props.add_namespaces(&reader.in_scope_namespace_bindings());
        let mut format_count: usize = 0;
        let mut in_format = false;
        let mut format_seen_keys: Vec<String> = Vec::new();
        let mut depth: usize = 1;
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    let sub_local = sub_n.local_name.as_str();
                    if sub_local == "defineFormat" {
                        depth = depth.saturating_add(1);
                    } else if sub_local == "format"
                        && is_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        if format_count > 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: <dfdl:defineFormat> must contain exactly one <dfdl:format> child element",
                            ));
                        }
                        format_count = format_count.saturating_add(1);
                        in_format = true;
                        Self::reject_dfdl_prefixed_attrs(sub_attrs, "dfdl:format")?;
                        crate::annotation::extract_dfdl_attributes_collecting(
                            sub_attrs,
                            &mut fmt_props,
                            None,
                            validation_errors,
                            true,
                        )?;
                        for b in fmt_props.bindings() {
                            format_seen_keys.push(String::from(b.key.as_str()));
                        }
                        fmt_props.update_namespaces(&reader.current_element_namespace_bindings());
                        Self::resolve_qname_properties(reader, &mut fmt_props);
                    } else if sub_local == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        if !in_format {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: <dfdl:property> must appear inside <dfdl:format>, not directly under <dfdl:defineFormat>",
                            ));
                        }
                        Self::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            sub_attrs,
                            &mut fmt_props,
                            Some(&mut format_seen_keys),
                            true,
                            None,
                        )?;
                    } else {
                        let msg = alloc::format!(
                            "Schema Definition Error: Unexpected child element '{}' inside <dfdl:defineFormat>",
                            sub_local
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    if end_n.local_name == "format" && in_format {
                        in_format = false;
                    } else if end_n.local_name == "defineFormat" {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        if format_count != 1 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: <dfdl:defineFormat> must contain exactly one <dfdl:format> child element",
            ));
        }
        Self::resolve_qname_properties(reader, &mut fmt_props);
        let fmt_qname = if let Some(tns) = target_namespace {
            QName::with_namespace(tns, fmt_name, None)
        } else {
            QName::local(fmt_name)
        };
        if defined_formats.iter().any(|(n, _)| n == &fmt_qname) {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for {}",
                fmt_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        defined_formats.push((fmt_qname, fmt_props));
        Ok(())
    }


    pub(crate) fn resolve_ref_formats(
        &self,
        store: &mut PropertyStore,
        defined_formats: &[(QName, PropertyStore)],
    ) -> DFDLResult<()> {
        let mut visited = Vec::new();
        self.resolve_ref_formats_bounded(store, defined_formats, &mut visited)
    }

    pub(crate) fn resolve_ref_formats_bounded(
        &self,
        store: &mut PropertyStore,
        defined_formats: &[(QName, PropertyStore)],
        visited_indices: &mut Vec<usize>,
    ) -> DFDLResult<()> {
        if let Some(ref_name) = store.get_property("ref").map(String::from) {
            let qref = dfdl_core::types::QNameRef::parse(&ref_name);
            let (target_ns_or_prefix, clean_ref) = (qref.qualifier(), qref.local);
            let fmt_opt = if let Some(p) = target_ns_or_prefix {
                if p.is_empty() {
                    defined_formats.iter().enumerate().find(|(_, (n, _))| {
                        n.local_name == clean_ref
                            && (n.namespace.is_none() || n.namespace.as_ref().map(|ns| ns.as_str()) == Some(""))
                    })
                } else {
                    let resolved_uri = store
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str());
                    defined_formats.iter().enumerate().find(|(_, (n, _))| {
                        n.local_name == clean_ref
                            && (n.prefix.as_deref() == Some(p)
                                || n.namespace.as_ref().map(|ns| ns.as_str() == p).unwrap_or(false)
                                || (resolved_uri.is_some() && n.namespace.as_ref().map(|ns| ns.as_str()) == resolved_uri))
                    })
                }
            } else {
                let default_ns = store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str());
                defined_formats.iter().enumerate().find(|(_, (n, _))| {
                    n.local_name == clean_ref
                        && match default_ns {
                            Some(def_uri) => n.namespace.as_ref().map(|ns| ns.as_str()) == Some(def_uri),
                            None => n.namespace.is_none() || n.namespace.as_ref().map(|ns| ns.as_str()) == Some(""),
                        }
                })
            };
            if let Some((idx, (_, fmt_store))) = fmt_opt {
                if visited_indices.contains(&idx) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Circular dfdl:defineFormat reference cycle involving '{}'",
                            ref_name
                        ),
                    )
                    .with_code(dfdl_core::DFDLErrorCode::CircularDefineFormat));
                }
                visited_indices.push(idx);
                let mut resolved_fmt = fmt_store.clone();
                self.resolve_ref_formats_bounded(&mut resolved_fmt, defined_formats, visited_indices)?;
                visited_indices.pop();
                store.try_extend(&resolved_fmt)?;
            } else {
                let ns_display = if let Some(p) = target_ns_or_prefix {
                    if let Some((_, uri)) = store.in_scope_namespaces().iter().find(|(pfx, _)| pfx == p) {
                        uri.as_str()
                    } else {
                        p
                    }
                } else {
                    ""
                };
                let msg = alloc::format!(
                    "Schema Definition Error: defineFormat {{{}}}{} not found",
                    ns_display, clean_ref
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }

    /// State threaded across format annotations in an annotation container.
    /// Bundled inside [`FormatAnnotationState`].
    pub(super) fn handle_format_annotation_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        state: &mut FormatAnnotationState<'_>,
    ) -> DFDLResult<()> {
        if *state.has_format_annotation {
            let msg = alloc::format!(
                "Schema Definition Error: At most one DFDL format annotation is allowed on '{}' (DFDL-7-015R)",
                component_tag.unwrap_or("component")
            );
            if component_tag == Some("xs:schema") {
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Self::skip_element_subtree(reader, local)?;
            store.add_deferred_schema_error(&msg);
            return Ok(());
        }
        *state.has_format_annotation = true;
        *state.enclosing_annotation = Some(String::from(local));
        if local == "format" {
            state.format_local_keys.clear();
        }
        Self::reject_dfdl_prefixed_attrs(attributes, &alloc::format!("dfdl:{}", local))?;
        let is_component_with_short_form =
            component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c));
        for a in attributes {
            let attr_local = a.name.local_name;
            if local == "format"
                && attr_local != "ref"
                && a.name.prefix != Some("xmlns")
                && attr_local != "xmlns"
            {
                if state.format_local_keys.iter().any(|k| k == attr_local) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property '{}' is defined more than once in the same format annotation",
                        attr_local
                    );
                    if component_tag == Some("xs:schema") {
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    store.add_deferred_schema_error(&msg);
                } else {
                    state.format_local_keys.push(String::from(attr_local));
                }
            }
            if is_component_with_short_form
                && attr_local != "ref"
                && a.name.prefix != Some("xmlns")
                && attr_local != "xmlns"
                && store.get_property(attr_local).is_some()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Property '{}' is defined in both short and long form on component '{}'",
                    attr_local, component_tag.unwrap_or("")
                );
                store.add_deferred_schema_error(&msg);
            }
        }
        if matches!(local, "element" | "sequence" | "choice" | "group" | "simpleType") {
            let has_long_ref = attributes.iter().any(|a| {
                (is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
                    || (a.name.namespace.is_none() && a.name.prefix.unwrap_or("").is_empty()))
                    && a.name.local_name == "ref"
            });
            if has_long_ref && store.get_property("ref").is_some() {
                store.add_deferred_schema_error(
                    "Schema Definition Error: Both long form and short form ref attribute found",
                );
            }
        }
        extract_dfdl_attributes(attributes, store)?;
        Self::resolve_qname_properties(reader, store);
        Ok(())
    }
}

/// Mutable tracking state while parsing format annotations in a single container.
pub(super) struct FormatAnnotationState<'a> {
    pub has_format_annotation: &'a mut bool,
    pub enclosing_annotation: &'a mut Option<String>,
    pub format_local_keys: &'a mut Vec<String>,
}
