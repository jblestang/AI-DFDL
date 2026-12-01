//! Schema document parsing, includes, imports, and URI location resolution.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting, extract_dfdl_attributes_for_element,
};
use crate::resolver::SchemaResolver;
use crate::xsd_ast::{XsdSchema, XsdSequence, XsdType};
use super::*;

impl SchemaCompiler {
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
                    if !in_schema && local != "schema" {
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
                    if local == "schema" {
                        in_schema = true;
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
                            .map(|a| &a.value[..])
                        {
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
                        let mut xsd_prefixes = reader.find_prefixes_for_uri("http://www.w3.org/2001/XMLSchema");
                        for std_p in &["xs", "xsd"] {
                            if let Some(uri) = reader.resolve_prefix(std_p) {
                                if uri == "http://www.w3.org/2001/XMLSchema"
                                    && !xsd_prefixes.iter().any(|p| p == *std_p)
                                {
                                    xsd_prefixes.push(String::from(*std_p));
                                }
                            } else if !xsd_prefixes.iter().any(|p| p == *std_p) {
                                xsd_prefixes.push(String::from(*std_p));
                            }
                        }
                        schema.xsd_prefixes = xsd_prefixes;
                        extract_dfdl_attributes_for_element(
                            &attributes,
                            &mut schema.global_format,
                            Some("xs:schema"),
                        )?;
                        schema.global_format.add_namespaces(&reader.in_scope_namespace_bindings());
                    } else if in_schema && local == "element" {
                        let node_ctx = super::ParseNodeContext {
                            xsd_prefixes: &schema.xsd_prefixes,
                            target_namespace: schema.target_namespace.as_deref(),
                            element_form_default: schema.element_form_default,
                        };
                        let elem = self.parse_element_node(
                            reader,
                            &name,
                            &attributes,
                            location,
                            node_ctx,
                            true,
                        )?;
                        let mut v_idx = 0usize;
                        while let Some(v_err) = elem
                            .properties
                            .get_property(&alloc::format!("__dfdl_val_err_{}", v_idx))
                        {
                            schema
                                .validation_errors
                                .push(alloc::string::ToString::to_string(v_err));
                            v_idx = v_idx.saturating_add(1);
                        }
                        let is_ref = elem.properties.get_property("__dfdl_element_ref").is_some();
                        if let Some(existing_idx) = schema
                            .top_level_elements
                            .iter()
                            .position(|e| e.name == elem.name)
                        {
                            let existing_is_ref = schema
                                .top_level_elements
                                .get(existing_idx)
                                .map(|e| e.properties.get_property("__dfdl_element_ref").is_some())
                                .unwrap_or(false);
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
                    } else if in_schema && local == "group" {
                        if let Some(group_name) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "name")
                            .map(|a| &a.value[..])
                        {
                            let g_qname = match schema.target_namespace.as_deref() {
                                Some(ns) => QName::with_namespace(ns, group_name, None),
                                None => QName::local(group_name),
                            };
                            if schema
                                .named_groups
                                .iter()
                                .any(|(n, _)| n == &g_qname)
                            {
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
                        }
                    } else if in_schema && local == "complexType" {
                        if let Some(ct_name) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "name")
                            .map(|a| &a.value[..])
                        {
                            let parsed_ct = QName::parse(ct_name);
                            let clean_ct = parsed_ct.local_name.as_str();
                            let ct_qname = match schema.target_namespace.as_deref() {
                                Some(ns) => QName::with_namespace(ns, clean_ct, None),
                                None => QName::local(clean_ct),
                            };
                            if schema
                                .named_complex_types
                                .iter()
                                .any(|(n, _)| n == &ct_qname)
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: More than one definition for name: {}",
                                    ct_qname.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let mut found_model_group = false;
                            while let Some(sub_ev) = reader.next_event()? {
                                match sub_ev {
                                    XmlEvent::StartElement {
                                        name: ref child_name,
                                        ref attributes,
                                        ..
                                    } => {
                                        let child_local = child_name.local_name.as_str();
                                        if child_local == "sequence" {
                                            let node_ctx = super::ParseNodeContext {
                                                xsd_prefixes: &schema.xsd_prefixes,
                                                target_namespace: schema.target_namespace.as_deref(),
                                                element_form_default: schema.element_form_default,
                                            };
                                            let seq = self.parse_sequence_node(
                                                reader,
                                                attributes,
                                                node_ctx,
                                            )?;
                                            schema
                                                .named_complex_types
                                                .push((ct_qname.clone(), XsdType::InlineSequence(seq)));
                                            found_model_group = true;
                                            break;
                                        } else if child_local == "choice" {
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
                                            found_model_group = true;
                                            break;
                                        } else if child_local == "group" {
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
                                            found_model_group = true;
                                            break;
                                        }
                                    }
                                    XmlEvent::EndElement {
                                        name: ref end_n, ..
                                    } if end_n.local_name == "complexType" => {
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                            if !found_model_group {
                                schema
                                    .named_complex_types
                                    .push((ct_qname.clone(), XsdType::EmptyComplex));
                            }
                        }
                    } else if in_schema && local == "simpleType" {
                        if let Some(st_name) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "name")
                            .map(|a| &a.value[..])
                        {
                            let parsed_st = QName::parse(st_name);
                            let clean_st = parsed_st.local_name.as_str();
                            let st_qname = match schema.target_namespace.as_deref() {
                                Some(ns) => QName::with_namespace(ns, clean_st, None),
                                None => QName::local(clean_st),
                            };
                            if schema
                                .named_simple_types
                                .iter()
                                .any(|st| st.name == st_qname)
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: More than one definition for name: {}",
                                    st_qname.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let mut st_props = PropertyStore::new();
                            extract_dfdl_attributes_for_element(
                                &attributes,
                                &mut st_props,
                                Some("xs:simpleType"),
                            )?;
                            st_props.add_namespaces(&reader.in_scope_namespace_bindings());
                            let mut st_type = XsdType::Simple(DfdlSimpleType::String);
                            let mut seen_rep_items: Vec<(String, RepRangeOrVal)> = Vec::new();

                            let mut depth: usize = 1;
                            let mut in_direct_restriction = false;
                            let mut in_union = false;
                            let mut union_member_store: Option<PropertyStore> = None;
                            while let Some(sub_ev) = reader.next_event()? {
                                match sub_ev {
                                    XmlEvent::StartElement {
                                        name: ref child_name,
                                        ref attributes,
                                        ..
                                    } => {
                                        depth = depth.saturating_add(1);
                                        let child_local = child_name.local_name.as_str();
                                        if depth == 2 {
                                            extract_dfdl_attributes_for_element(
                                                attributes,
                                                &mut st_props,
                                                Some(child_local),
                                            )?;
                                            st_props.update_namespaces(&reader.current_element_namespace_bindings());
                                        }
                                        if depth == 2 && child_local == "union" {
                                            in_union = true;
                                            if let Some(member_types) = attributes
                                                .iter()
                                                .find(|a| a.name.local_name == "memberTypes")
                                                .map(|a| &a.value[..])
                                            {
                                                let _ = st_props.set_property(
                                                    "__dfdl_union_member_types",
                                                    member_types,
                                                );
                                                if let Some(first_type) = member_types.split_whitespace().next() {
                                                    let parsed_type = self.parse_xsd_type_name(first_type, &schema.xsd_prefixes);
                                                    if let XsdType::Simple(p) = parsed_type {
                                                        st_type = XsdType::Simple(p);
                                                    }
                                                }
                                            }
                                        } else if in_union && depth == 3 && child_local == "simpleType" {
                                            let mut ms = PropertyStore::new();
                                            ms.update_namespaces(&reader.in_scope_namespace_bindings());
                                            union_member_store = Some(ms);
                                        } else if depth == 2 && child_local == "restriction" {
                                            in_direct_restriction = true;
                                            if let Some(base) = attributes
                                                .iter()
                                                .find(|a| a.name.local_name == "base")
                                                .map(|a| &a.value[..])
                                            {
                                                if base.starts_with(char::is_whitespace)
                                                    || base.ends_with(char::is_whitespace)
                                                {
                                                    let msg = alloc::format!(
                                                        "Schema Definition Error: Failed to resolve base property reference for xs:restriction: '{}'",
                                                        base
                                                    );
                                                    return Err(DFDLError::new(
                                                        DFDLErrorKind::SchemaDefinition,
                                                        &msg,
                                                    ));
                                                }
                                                st_type = self.parse_xsd_type_name(
                                                    base,
                                                    &schema.xsd_prefixes,
                                                );
                                                let (pfx_opt, local_base) = if let Some((p, l)) = base.split_once(':') {
                                                    (Some(p), l)
                                                } else {
                                                    (None, base)
                                                };
                                                let is_xsd = match pfx_opt {
                                                    Some(p) => schema.xsd_prefixes.iter().any(|xp| xp == p),
                                                    None => false,
                                                };
                                                if local_base == "decimal" {
                                                    let _ = st_props.set_property("__dfdl_xsd_raw_type", "decimal");
                                                }
                                                if is_xsd && matches!(st_type, XsdType::Complex(_)) {
                                                    let msg = alloc::format!(
                                                        "Schema Definition Error: Unknown base type for xs:restriction: '{}'",
                                                        base
                                                    );
                                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                                }
                                            }
                                        } else if in_union && child_local == "restriction" {
                                            // Nested restriction inside union
                                            if let Some(base) = attributes
                                                .iter()
                                                .find(|a| a.name.local_name == "base")
                                                .map(|a| &a.value[..])
                                            {
                                                let parsed = self.parse_xsd_type_name(base, &schema.xsd_prefixes);
                                                match parsed {
                                                    XsdType::Simple(p) => {
                                                        st_type = XsdType::Simple(p);
                                                    }
                                                    XsdType::Complex(ref q) => {
                                                        let resolved_prim = schema
                                                            .named_simple_types
                                                            .iter()
                                                            .find(|nst| nst.name.local_name == q.local_name)
                                                            .and_then(|nst| match nst.xsd_type {
                                                                XsdType::Simple(p) => Some(XsdType::Simple(p)),
                                                                _ => None,
                                                            })
                                                            .unwrap_or_else(|| {
                                                                let lower = q.local_name.to_ascii_lowercase();
                                                                if lower.contains("int") || lower.contains("digit") {
                                                                    XsdType::Simple(DfdlSimpleType::UnsignedInt)
                                                                } else {
                                                                    XsdType::Simple(DfdlSimpleType::String)
                                                                }
                                                            });
                                                        st_type = resolved_prim;
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        } else if (in_direct_restriction || union_member_store.is_some())
                                            && matches!(
                                                child_local,
                                                "minInclusive"
                                                    | "maxInclusive"
                                                    | "minExclusive"
                                                    | "maxExclusive"
                                                    | "pattern"
                                                    | "enumeration"
                                                    | "minLength"
                                                    | "maxLength"
                                                    | "totalDigits"
                                                    | "fractionDigits"
                                                    | "length"
                                            )
                                        {
                                            if let Some(val) = attributes
                                                .iter()
                                                .find(|a| a.name.local_name == "value")
                                                .map(|a| &a.value[..])
                                            {
                                                let is_inline_union_member = union_member_store.is_some();
                                                let target_store = union_member_store.as_mut().unwrap_or(&mut st_props);
                                                if child_local == "enumeration" {
                                                    target_store.add_enumeration(val)?;
                                                    if !is_inline_union_member {
                                                        parse_and_validate_enumeration_rep_attributes(
                                                            attributes,
                                                            val,
                                                            target_store,
                                                            &mut seen_rep_items,
                                                        )?;
                                                    }
                                                } else {
                                                    let prop_name = if child_local == "length" {
                                                        "xsdLength"
                                                    } else {
                                                        child_local
                                                    };
                                                    let _ = target_store.set_property(prop_name, val);
                                                }
                                            }
                                        } else if child_local == "annotation"
                                            || child_local == "appinfo"
                                            || child_local == "format"
                                        {
                                            let mut dummy_vars = Vec::new();
                                            let mut dummy_fmts = Vec::new();
                                            let mut dummy_schemes = Vec::new();
                                            let annot_comp = if in_direct_restriction {
                                                Some("xs:restriction")
                                            } else {
                                                Some("xs:simpleType")
                                            };
                                            let mut targets = super::AnnotationParseTargets {
                                                store: &mut st_props,
                                                defined_vars: &mut dummy_vars,
                                                defined_formats: &mut dummy_fmts,
                                                defined_escape_schemes: &mut dummy_schemes,
                                                validation_errors: &mut schema.validation_errors,
                                            };
                                            let node_ctx = super::ParseNodeContext {
                                                xsd_prefixes: &schema.xsd_prefixes,
                                                target_namespace: schema.target_namespace.as_deref(),
                                                element_form_default: schema.element_form_default,
                                            };
                                            self.parse_annotation_container(
                                                reader,
                                                child_local,
                                                &mut targets,
                                                annot_comp,
                                                node_ctx,
                                            )?;
                                            depth = depth.saturating_sub(1);
                                        }
                                    }
                                    XmlEvent::EndElement {
                                        name: ref end_n, ..
                                    } => {
                                        depth = depth.saturating_sub(1);
                                        if depth == 0 {
                                            break;
                                        }
                                        if end_n.local_name == "restriction" && depth == 1 {
                                            in_direct_restriction = false;
                                        } else if end_n.local_name == "simpleType" && depth == 2 && in_union {
                                            if let Some(ms) = union_member_store.take() {
                                                st_props.add_union_member(ms);
                                            }
                                        } else if end_n.local_name == "union" && depth == 1 {
                                            in_union = false;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            let rep_type_opt = st_props
                                .get_property("repType")
                                .or_else(|| st_props.get_property("dfdlx:repType"))
                                .map(alloc::string::String::from);
                            if let Some(ref rep_name) = rep_type_opt {
                                if seen_rep_items.is_empty() {
                                    let has_enums = st_props.bindings().iter().any(|b| b.key == "enumeration");
                                    if !has_enums {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            "Schema Definition Error: A type with dfdlx:repType must define at least one enumeration.",
                                        ));
                                    }
                                    let _ = st_props.set_property("__dfdl_needs_rep_values", rep_name);
                                }
                            }
                            Self::resolve_qname_properties(reader, &mut st_props);
                            st_props.add_namespaces(&reader.in_scope_namespace_bindings());
                            let mut effective_props = st_props.clone();
                            effective_props.extend(&schema.global_format);
                            schema.named_simple_types.push(crate::xsd_ast::XsdNamedSimpleType {
                                name: st_qname,
                                xsd_type: st_type,
                                local_props: st_props,
                                effective_props,
                            });
                        }
                    } else if in_schema && (local == "import" || local == "include") {
                        let ns_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "namespace")
                            .map(|a| &a.value[..]);
                        let location_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "schemaLocation")
                            .map(|a| &a.value[..]);
                        let target_loc = location_opt.or(ns_opt);
                        if let Some(location) = target_loc {
                            let resolved_loc = resolve_schema_location(base_location, location);
                            let eff_ns = schema
                                .target_namespace
                                .as_deref()
                                .or(enclosing_tns)
                                .unwrap_or("");
                            let norm_loc = resolved_loc.trim_start_matches('/');
                            let visit_key = if local == "import" {
                                alloc::format!("import|{}|{}", ns_opt.unwrap_or(""), norm_loc)
                            } else {
                                alloc::format!("include|{}|{}", eff_ns, norm_loc)
                            };
                            if !visited
                                .iter()
                                .any(|v: &String| v == &visit_key)
                            {
                                visited.push(visit_key);
                                let imported_xml_opt = resolver
                                    .resolve_schema(&resolved_loc, base_location)
                                    .or_else(|| {
                                        if resolved_loc != location {
                                            resolver.resolve_schema(location, base_location)
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(imported_xml) = imported_xml_opt {
                                    if root_xml == Some(imported_xml.as_str()) {
                                        continue;
                                    }
                                    if !location.starts_with('/')
                                        && location.starts_with("org/apache/daffodil/xsd/")
                                    {
                                        schema.warnings.push(alloc::format!(
                                            "Schema Definition Warning: deprecatedSchemaLocation: Relative schemaLocation '{}' resolved against classpath as '/{}'",
                                            location, location
                                        ));
                                    }
                                    let mut imported_reader =
                                        XmlReader::with_limits(&imported_xml, self.limits);
                                    let next_enclosing_tns = if local == "include" {
                                        schema.target_namespace.as_deref().or(enclosing_tns)
                                    } else {
                                        None
                                    };
                                    let imported_has_dfdl_ns = imported_xml
                                        .contains("http://www.ogf.org/dfdl/dfdl-1.0/");
                                    let mut imported_schema = self
                                        .parse_schema_document_internal(
                                            &mut imported_reader,
                                            resolver,
                                            visited,
                                            root_xml,
                                            next_enclosing_tns,
                                            Some(&resolved_loc),
                                        )
                                        .map_err(|err| {
                                            let loc_filename =
                                                resolved_loc.rsplit('/').next().unwrap_or(&resolved_loc);
                                            let err_str = err.message.as_str();
                                            if err_str.contains(loc_filename) {
                                                err
                                            } else {
                                                DFDLError::new(
                                                    err.kind,
                                                    &alloc::format!(
                                                        "{} at location '{}'",
                                                        err_str, resolved_loc
                                                    ),
                                                )
                                            }
                                        })?;
                                    if local == "import"
                                        && !imported_has_dfdl_ns
                                        && !imported_xml.contains("dfdl:")
                                        && imported_schema.defined_formats.is_empty()
                                        && imported_schema.defined_variables.is_empty()
                                        && imported_schema.defined_escape_schemes.is_empty()
                                        && imported_schema
                                            .top_level_elements
                                            .iter()
                                            .all(|e| matches!(e.elem_type, XsdType::EmptyComplex))
                                        && imported_schema.named_groups.is_empty()
                                        && imported_schema.named_complex_types.is_empty()
                                        && imported_schema.named_simple_types.is_empty()
                                    {
                                        schema.warnings.push(alloc::format!(
                                            "Schema Definition Warning: Non-DFDL Schema file ignored: {}",
                                            resolved_loc
                                        ));
                                        continue;
                                    }
                                    let loc_filename =
                                        resolved_loc.rsplit('/').next().unwrap_or(&resolved_loc);
                                    for verr in &mut imported_schema.validation_errors {
                                        if !verr.contains(loc_filename) {
                                            *verr = alloc::format!(
                                                "{} at location '{}'",
                                                verr, resolved_loc
                                            );
                                        }
                                    }
                                    if local == "import" {
                                        if let (Some(req_ns), Some(ref actual_ns)) =
                                            (ns_opt, &imported_schema.target_namespace)
                                        {
                                            if req_ns != actual_ns {
                                                let msg = alloc::format!(
                                                    "Schema Definition Error: Import element specifies namespace {} but namespace {} of imported schema does not match",
                                                    req_ns, actual_ns
                                                );
                                                return Err(DFDLError::new(
                                                    DFDLErrorKind::SchemaDefinition,
                                                    &msg,
                                                ));
                                            }
                                        }
                                    } else if local == "include"
                                        && schema.target_namespace.is_some()
                                        && imported_schema.target_namespace.is_none()
                                    {
                                        let tns_str = schema.target_namespace.as_deref().unwrap_or("");
                                        let tns = schema.target_namespace.as_ref().map(|u| dfdl_core::types::Namespace::new(u));
                                        let update_prop_clark = |props: &mut PropertyStore| {
                                            for prop in &["ref", "escapeSchemeRef"] {
                                                if let Some(val) = props.get_property(prop) {
                                                    if let Some(clean) = val.strip_prefix("{}") {
                                                        let new_val = alloc::format!("{{{}}}{}", tns_str, clean);
                                                        let _ = props.set_property(prop, &new_val);
                                                    } else if !val.starts_with('{') && !val.contains(':') {
                                                        let new_val = alloc::format!("{{{}}}{}", tns_str, val);
                                                        let _ = props.set_property(prop, &new_val);
                                                    }
                                                }
                                            }
                                        };
                                        fn update_term_clark<F>(term: &mut crate::xsd_ast::XsdTerm, updater: &F)
                                        where
                                            F: Fn(&mut PropertyStore),
                                        {
                                            match term {
                                                crate::xsd_ast::XsdTerm::Element(el) => {
                                                    updater(&mut el.properties);
                                                    match &mut el.elem_type {
                                                        crate::xsd_ast::XsdType::InlineSequence(seq) => {
                                                            updater(&mut seq.properties);
                                                            for m in &mut seq.members {
                                                                update_term_clark(m, updater);
                                                            }
                                                        }
                                                        crate::xsd_ast::XsdType::InlineChoice(ch) => {
                                                            updater(&mut ch.properties);
                                                            for o in &mut ch.options {
                                                                update_term_clark(o, updater);
                                                            }
                                                        }
                                                        _ => {}
                                                    }
                                                }
                                                crate::xsd_ast::XsdTerm::Sequence(seq) => {
                                                    updater(&mut seq.properties);
                                                    for m in &mut seq.members {
                                                        update_term_clark(m, updater);
                                                    }
                                                }
                                                crate::xsd_ast::XsdTerm::Choice(ch) => {
                                                    updater(&mut ch.properties);
                                                    for o in &mut ch.options {
                                                        update_term_clark(o, updater);
                                                    }
                                                }
                                                crate::xsd_ast::XsdTerm::GroupRef(_, props) => {
                                                    updater(props);
                                                }
                                            }
                                        }
                                        let is_targetless = |ns: &Option<dfdl_core::types::Namespace>| {
                                            ns.as_ref().map(|n| n.as_str().is_empty()).unwrap_or(true)
                                        };
                                        for (fmt_name, fmt_props) in &mut imported_schema.defined_formats {
                                            if is_targetless(&fmt_name.namespace) {
                                                fmt_name.set_namespace(tns.clone());
                                            }
                                            update_prop_clark(fmt_props);
                                        }
                                        for (es_name, es_props) in &mut imported_schema.defined_escape_schemes {
                                            if is_targetless(&es_name.namespace) {
                                                es_name.set_namespace(tns.clone());
                                            }
                                            update_prop_clark(es_props);
                                        }
                                        update_prop_clark(&mut imported_schema.global_format);
                                        for elem in &mut imported_schema.top_level_elements {
                                            if is_targetless(&elem.name.namespace) {
                                                elem.name.set_namespace(tns.clone());
                                            }
                                            update_prop_clark(&mut elem.properties);
                                            match &mut elem.elem_type {
                                                crate::xsd_ast::XsdType::InlineSequence(seq) => {
                                                    update_prop_clark(&mut seq.properties);
                                                    for m in &mut seq.members {
                                                        update_term_clark(m, &update_prop_clark);
                                                    }
                                                }
                                                crate::xsd_ast::XsdType::InlineChoice(ch) => {
                                                    update_prop_clark(&mut ch.properties);
                                                    for o in &mut ch.options {
                                                        update_term_clark(o, &update_prop_clark);
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                        for (gname, seq) in &mut imported_schema.named_groups {
                                            if is_targetless(&gname.namespace) {
                                                gname.set_namespace(tns.clone());
                                            }
                                            update_prop_clark(&mut seq.properties);
                                            for m in &mut seq.members {
                                                update_term_clark(m, &update_prop_clark);
                                            }
                                        }
                                        for (ctname, cttype) in &mut imported_schema.named_complex_types {
                                            if is_targetless(&ctname.namespace) {
                                                ctname.set_namespace(tns.clone());
                                            }
                                            match cttype {
                                                crate::xsd_ast::XsdType::InlineSequence(seq) => {
                                                    update_prop_clark(&mut seq.properties);
                                                    for m in &mut seq.members {
                                                        update_term_clark(m, &update_prop_clark);
                                                    }
                                                }
                                                crate::xsd_ast::XsdType::InlineChoice(ch) => {
                                                    update_prop_clark(&mut ch.properties);
                                                    for o in &mut ch.options {
                                                        update_term_clark(o, &update_prop_clark);
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                        for st in &mut imported_schema.named_simple_types {
                                            if is_targetless(&st.name.namespace) {
                                                st.name.set_namespace(tns.clone());
                                            }
                                            update_prop_clark(&mut st.local_props);
                                            update_prop_clark(&mut st.effective_props);
                                        }
                                        for var in &mut imported_schema.defined_variables {
                                            if is_targetless(&var.name.namespace) {
                                                var.name.set_namespace(tns.clone());
                                            }
                                        }
                                        imported_schema.target_namespace = schema.target_namespace.clone();
                                    }
                                    schema.merge_collecting_conflicts(imported_schema);
                                } else if local == "include" {
                                    // DFDL / XML Schema requires that included schemas must be resolved.
                                    // Failing to resolve an included schema is a fatal Schema Definition Error.
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Failed to include schema at Include Location '{}'",
                                        resolved_loc
                                    );
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &msg,
                                    ));
                                }
                            }
                        }
                    } else if in_schema && local == "defineVariable" {
                        let name_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "name")
                            .map(|a| &a.value[..]);
                        let type_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "type")
                            .map(|a| &a.value[..])
                            .unwrap_or("xs:string");
                        let default_attr = attributes
                            .iter()
                            .find(|a| a.name.local_name == "defaultValue")
                            .map(|a| &a.value[..]);
                        let body_text = self.read_annotation_inner_text(reader, "defineVariable")?;
                        let default_opt = Self::resolve_variable_value(
                            default_attr,
                            &body_text,
                            "Schema Definition Error: Default value of variable was supplied both as attribute and element value",
                        )?;
                        if let Some(ref def_str) = default_opt {
                            dfdl_core::expr::validate_expression_namespaces(def_str, &reader.in_scope_namespace_bindings())?;
                        }
                        let dir_attr = attributes
                            .iter()
                            .find(|a| a.name.local_name == "direction")
                            .map(|a| &a.value[..]);
                        let direction = match dir_attr {
                            Some("parseOnly") => {
                                dfdl_core::expr::variables::VariableDirection::ParseOnly
                            }
                            Some("unparseOnly") => {
                                dfdl_core::expr::variables::VariableDirection::UnparseOnly
                            }
                            Some("both") => dfdl_core::expr::variables::VariableDirection::Both,
                            Some(other) => {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Invalid variable direction '{}'",
                                    other
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            None => dfdl_core::expr::variables::VariableDirection::Both,
                        };
                        if let Some(vname) = name_opt {
                            let var_type =
                                match self.parse_xsd_type_name(type_opt, &schema.xsd_prefixes) {
                                    XsdType::Simple(st) => st,
                                    _ => DfdlSimpleType::String,
                                };
                            let var_qname = Self::resolve_variable_qname(
                                reader,
                                Some(&schema.global_format),
                                vname,
                                schema.target_namespace.as_deref(),
                            );
                            schema
                                .defined_variables
                                .push(crate::xsd_ast::DfdlVariableDef {
                                    name: var_qname,
                                    var_type,
                                    default_value: default_opt,
                                    direction,
                                });
                        }
                    } else if in_schema && local == "setVariable" {
                        let ref_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "ref" || a.name.local_name == "name")
                            .map(|a| &a.value[..]);
                        let val_opt = attributes
                            .iter()
                            .find(|a| a.name.local_name == "value")
                            .map(|a| &a.value[..]);
                        if let (Some(r), Some(v)) = (ref_opt, val_opt) {
                            let resolved_r = Self::resolve_variable_qname(
                                reader,
                                Some(&schema.global_format),
                                r,
                                schema.target_namespace.as_deref(),
                            );
                            schema.global_format.add_set_variable_qname(resolved_r, v);
                        }
                    } else if in_schema && local == "format" {
                        for a in &attributes {
                            if a.name.prefix == Some("dfdl") {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<dfdl:format>'",
                                    a.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        extract_dfdl_attributes(&attributes, &mut schema.global_format)?;
                        schema.global_format.add_namespaces(&reader.in_scope_namespace_bindings());
                        // Consume child <dfdl:property> elements inside top-level <dfdl:format>.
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
                                    } else if sub_n.local_name == "property" {
                                        let name_opt = sub_attrs
                                            .iter()
                                            .find(|a| a.name.local_name == "name")
                                            .map(|a| &a.value[..]);
                                        let val_opt = sub_attrs
                                            .iter()
                                            .find(|a| a.name.local_name == "value")
                                            .map(|a| &a.value[..]);
                                        let inner_text =
                                            self.read_annotation_inner_text(reader, "property")?;
                                        let final_val = val_opt.unwrap_or(inner_text.as_str());
                                        if let Some(prop_name) = name_opt {
                                            if prop_name == "ref" {
                                                return Err(DFDLError::new_static(
                                                    DFDLErrorKind::SchemaDefinition,
                                                    "Schema Definition Error: 'ref' is not a valid value for dfdl:property name. The ref property may only be specified as an attribute or in short form (DFDL-7-016R).",
                                                ));
                                            }
                                            schema.global_format.set_property(prop_name, final_val)?;
                                        }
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
                    } else if in_schema && local == "defineFormat" {
                        let mut disallowed = alloc::vec::Vec::new();
                        for a in &attributes {
                            if a.name.prefix == Some("dfdl") {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Attribute 'dfdl:{}' is not allowed on DFDL annotation element '<dfdl:defineFormat>'",
                                    a.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let pfx = a.name.prefix.unwrap_or("");
                            let loc = a.name.local_name;
                            if pfx != "xmlns" && loc != "xmlns" && loc != "name" && loc != "ref" {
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
                            .find(|a| a.name.local_name == "name")
                            .map(|a| &a.value[..]);
                        if name_opt.is_none_or(|n| n.trim().is_empty()) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Attribute 'name' must appear on element 'dfdl:defineFormat'",
                            ));
                        }
                        let mut fmt_props = PropertyStore::new();
                        extract_dfdl_attributes_collecting(
                            &attributes,
                            &mut fmt_props,
                            None,
                            &mut schema.validation_errors,
                            true,
                        )?;
                        fmt_props.add_namespaces(&reader.in_scope_namespace_bindings());
                        let mut depth: usize = 1;
                        while let Some(sub_ev) = reader.next_event()? {
                            match sub_ev {
                                XmlEvent::StartElement {
                                    name: ref sub_n,
                                    attributes: ref sub_attrs,
                                    ..
                                } => {
                                    if sub_n.local_name == "defineFormat" {
                                        depth = depth.saturating_add(1);
                                    } else if sub_n.local_name == "format" {
                                        extract_dfdl_attributes_collecting(
                                            sub_attrs,
                                            &mut fmt_props,
                                            None,
                                            &mut schema.validation_errors,
                                            true,
                                        )?;
                                        fmt_props.update_namespaces(&reader.current_element_namespace_bindings());
                                        Self::resolve_qname_properties(reader, &mut fmt_props);
                                    } else if sub_n.local_name == "property" {
                                        let name_opt = sub_attrs
                                            .iter()
                                            .find(|a| a.name.local_name == "name")
                                            .map(|a| &a.value[..]);
                                        let val_opt = sub_attrs
                                            .iter()
                                            .find(|a| a.name.local_name == "value")
                                            .map(|a| &a.value[..]);
                                        let inner_text =
                                            self.read_annotation_inner_text(reader, "property")?;
                                        let final_val = val_opt.unwrap_or(inner_text.as_str());
                                        if let Some(prop_name) = name_opt {
                                            let _ = fmt_props.set_property(prop_name, final_val);
                                        }
                                    }
                                }
                                XmlEvent::EndElement {
                                    name: ref end_n, ..
                                } if end_n.local_name == "defineFormat" => {
                                    depth = depth.saturating_sub(1);
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        Self::resolve_qname_properties(reader, &mut fmt_props);
                        if let Some(fmt_name) = name_opt {
                            let parsed_fname = QName::parse(fmt_name);
                            let clean_fname = parsed_fname.local_name.as_str();
                            let fmt_qname = if let Some(ref tns) = schema.target_namespace {
                                QName::with_namespace(tns, clean_fname, None)
                            } else {
                                QName::local(clean_fname)
                            };
                            if schema
                                .defined_formats
                                .iter()
                                .any(|(n, _)| n == &fmt_qname)
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: More than one definition for {}",
                                    clean_fname
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            schema
                                .defined_formats
                                .push((fmt_qname, fmt_props));
                        }
                    } else if in_schema && local == "defineEscapeScheme" {
                        Self::parse_define_escape_scheme_element(
                            reader,
                            &attributes,
                            &mut schema.defined_escape_schemes,
                            schema.target_namespace.as_deref(),
                        )?;
                    } else if in_schema && local == "escapeScheme" {
                        let mut dummy_store = PropertyStore::new();
                        extract_dfdl_attributes(&attributes, &mut dummy_store)?;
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
                                    }
                                    extract_dfdl_attributes(&sub_attrs, &mut dummy_store)?;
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
                    } else if in_schema && (local == "annotation" || local == "appinfo") {
                        extract_dfdl_attributes(&attributes, &mut schema.global_format)?;
                        let mut targets = super::AnnotationParseTargets {
                            store: &mut schema.global_format,
                            defined_vars: &mut schema.defined_variables,
                            defined_formats: &mut schema.defined_formats,
                            defined_escape_schemes: &mut schema.defined_escape_schemes,
                            validation_errors: &mut schema.validation_errors,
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
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "schema" => break,
                _ => {}
            }
        }

        let cur_doc_key = match base_location {
            Some(loc) => alloc::format!("__doc:{}", loc),
            None => String::from("__doc:__root__"),
        };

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
            if props.get_property("__dfdl_target_ns").is_none() {
                let _ = props.set_property("__dfdl_target_ns", tns);
            }
            if props.get_property("__dfdl_doc_key").is_none() {
                let _ = props.set_property("__dfdl_doc_key", doc_key);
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

        if base_location.is_none() && !schema.validation_errors.is_empty() {
            let combined = schema.validation_errors.join("\n");
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &combined));
        }
        schema.rebuild_indices();
        Ok(schema)
    }

}

/// Resolves a target schema location relative to an optional enclosing base schema location.
///
/// Complies with W3C XML Schema 1.0 Part 1 §4.2.3 and RFC 3986 §5.2 for relative URI
/// resolution. If `target_loc` is already an absolute path (begins with `/`) or includes
/// a scheme (such as `http://` or `urn:`), it is returned verbatim. Otherwise, if an
/// enclosing `base_loc` with directory components is present, the relative path segments
/// (`.` and `..`) are normalized against the enclosing directory path.
#[must_use]
pub fn resolve_schema_location(base_loc: Option<&str>, target_loc: &str) -> String {
    if target_loc.starts_with('/') || target_loc.contains("://") || target_loc.starts_with("urn:") {
        return alloc::string::String::from(target_loc);
    }
    let Some(base) = base_loc else {
        return alloc::string::String::from(target_loc);
    };
    let is_absolute = base.starts_with('/');
    let Some(slash_idx) = base.rfind('/') else {
        return alloc::string::String::from(target_loc);
    };
    let dir = &base[..slash_idx];
    let mut parts: Vec<&str> = Vec::new();
    for seg in dir.split('/') {
        if !seg.is_empty() && seg != "." {
            parts.push(seg);
        }
    }
    for seg in target_loc.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        } else if seg == ".." {
            let _ = parts.pop();
        } else {
            parts.push(seg);
        }
    }
    let joined = parts.join("/");
    if is_absolute {
        alloc::format!("/{}", joined)
    } else {
        joined
    }
}
