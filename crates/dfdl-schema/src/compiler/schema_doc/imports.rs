//! `<xs:include>` / `<xs:import>` resolution, chameleon namespace adoption, and RFC 3986 path normalization.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::compiler::SchemaCompiler;
use crate::resolver::SchemaResolver;
use crate::xsd_ast::{XsdSchema, XsdType};

impl SchemaCompiler<'_> {
    /// Resolves and parses an `<xs:include>` or `<xs:import>` schema reference into `schema`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn parse_schema_import_or_include<R: SchemaResolver>(
        &self,
        local: &str,
        attributes: &[dfdl_xml::Attribute],
        schema: &mut XsdSchema,
        resolver: &mut R,
        visited: &mut Vec<String>,
        root_xml: Option<&str>,
        enclosing_tns: Option<&str>,
        base_location: Option<&str>,
    ) -> DFDLResult<()> {
        let ns_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "namespace")
            .map(|a| &a.value[..]);
        let location_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "schemaLocation")
            .map(|a| &a.value[..]);

        if local == "include" {
            if ns_opt.is_some() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Attribute 'namespace' is not allowed on xs:include",
                ));
            }
            if location_opt.is_none_or(|l| l.trim().is_empty()) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:include requires a 'schemaLocation' attribute",
                ));
            }
        } else if let Some(ns_val) = ns_opt {
            if ns_val.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:import 'namespace' attribute cannot be empty",
                ));
            }
            if Some(ns_val) == schema.target_namespace.as_deref() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:import cannot specify the enclosing schema's own targetNamespace; use xs:include instead",
                ));
            }
        } else if schema.target_namespace.is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:import without namespace is not allowed in a no-namespace schema; use xs:include",
            ));
        }

        if let Some(location) = location_opt {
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
                    })
                    .or_else(|| {
                        // Daffodil's built-in gzip layer schema defines gz:compressionLevel.
                        if local == "import"
                            && (ns_opt == Some("urn:org.apache.daffodil.layers.gzip")
                                || location.ends_with("gzipLayer.dfdl.xsd"))
                        {
                            Some(String::from(
                                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:org.apache.daffodil.layers.gzip"><xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:defineVariable name="compressionLevel" type="xs:int" defaultValue="6"/></xs:appinfo></xs:annotation></xs:schema>"#,
                            ))
                        } else {
                            None
                        }
                    });
                if let Some(imported_xml) = imported_xml_opt {
                    if root_xml == Some(imported_xml.as_str()) {
                        return Ok(());
                    }
                    if !location.starts_with('/')
                        && location.starts_with("org/apache/daffodil/xsd/")
                    {
                        schema.warnings.push(alloc::format!(
                            "Schema Definition Warning: deprecatedSchemaLocation: Relative schemaLocation '{}' resolved against classpath as '/{}'",
                            location, location
                        ));
                    }
                    let next_enclosing_tns = if local == "include" {
                        schema.target_namespace.as_deref().or(enclosing_tns)
                    } else {
                        None
                    };
                    let validate_import_ns = |actual_ns: Option<&str>| -> DFDLResult<()> {
                        if ns_opt != actual_ns {
                            let msg = match (ns_opt, actual_ns) {
                                (Some(req), Some(act)) => alloc::format!(
                                    "Schema Definition Error: Import element specifies namespace {} but namespace {} of imported schema does not match",
                                    req, act
                                ),
                                _ => alloc::format!(
                                    "Schema Definition Error: Import element specifies namespace {:?} which does not match targetNamespace {:?} of imported schema",
                                    ns_opt, actual_ns
                                ),
                            };
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &msg,
                            ));
                        }
                        if ns_opt.is_some()
                            && ns_opt == schema.target_namespace.as_deref()
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: xs:import cannot specify the enclosing schema's own targetNamespace; use xs:include instead",
                            ));
                        }
                        Ok(())
                    };
                    let imported_has_dfdl_ns = imported_xml
                        .contains("http://www.ogf.org/dfdl/dfdl-1.0/")
                        || imported_xml.contains("http://www.dfdl.org/7793");
                    let is_non_dfdl_candidate = local == "import"
                        && !imported_has_dfdl_ns
                        && !imported_xml.contains("dfdl:");
                    if is_non_dfdl_candidate {
                        let mut peek_reader =
                            XmlReader::with_limits(&imported_xml, self.limits);
                        let mut non_dfdl_tns: Option<String> = None;
                        while let Some(ev) = peek_reader.next_event()? {
                            if let XmlEvent::StartElement {
                                name: ref n,
                                attributes: ref attrs,
                                ..
                            } = ev
                            {
                                if n.local_name == "schema" {
                                    non_dfdl_tns = attrs
                                        .iter()
                                        .find(|a| a.name.local_name == "targetNamespace")
                                        .map(|a| String::from(&a.value[..]));
                                    break;
                                }
                            }
                        }
                        validate_import_ns(non_dfdl_tns.as_deref())?;
                    }
                    let mut imported_reader =
                        XmlReader::with_limits(&imported_xml, self.limits);
                    let mut imported_schema = match self.parse_schema_document_internal(
                        &mut imported_reader,
                        resolver,
                        visited,
                        root_xml,
                        next_enclosing_tns,
                        Some(&resolved_loc),
                    ) {
                        Ok(s) => s,
                        Err(err) => {
                            if is_non_dfdl_candidate {
                                schema.warnings.push(alloc::format!(
                                    "Schema Definition Warning: Non-DFDL Schema file ignored: {}",
                                    resolved_loc
                                ));
                                return Ok(());
                            }
                            let loc_filename = resolved_loc
                                .rsplit('/')
                                .next()
                                .unwrap_or(&resolved_loc);
                            let err_str = err.message.as_str();
                            if err_str.contains(loc_filename) {
                                return Err(err);
                            }
                            return Err(DFDLError::new(
                                err.kind,
                                &alloc::format!(
                                    "{} at location '{}'",
                                    err_str, resolved_loc
                                ),
                            ));
                        }
                    };
                    if is_non_dfdl_candidate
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
                        return Ok(());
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
                        validate_import_ns(imported_schema.target_namespace.as_deref())?;
                    } else if local == "include"
                        && imported_schema.target_namespace.is_some()
                        && imported_schema.target_namespace != schema.target_namespace
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: Included schema targetNamespace {:?} does not match enclosing schema targetNamespace {:?}",
                            imported_schema.target_namespace, schema.target_namespace
                        );
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &msg,
                        ));
                    } else if local == "include"
                        && schema.target_namespace.is_some()
                        && imported_schema.target_namespace.is_none()
                    {
                        let tns_str = schema.target_namespace.as_deref().unwrap_or("");
                        adopt_chameleon_include(&mut imported_schema, tns_str);
                        imported_schema.target_namespace =
                            schema.target_namespace.clone();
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
                } else if !is_builtin_unfetched_import(ns_opt, location) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Failed to import schema at location '{}'",
                        resolved_loc
                    );
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &msg,
                    ));
                }
            }
        }
        Ok(())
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

/// Returns whether an unresolved `<xs:import>` references a synthetic built-in
/// Daffodil layer or XML extension namespace provided natively by the runtime.
fn is_builtin_unfetched_import(ns_opt: Option<&str>, location: &str) -> bool {
    ns_opt.is_some_and(|n| {
        n.starts_with("urn:org.apache.daffodil.layers.")
            || n == "http://www.w3.org/XML/1998/namespace"
            || n == "urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
    }) || location.starts_with("/org/apache/daffodil/layers/xsd/")
}

/// Adopts enclosing `targetNamespace` across all components, local qualified elements,
/// `GroupRef` / type QNames, variable references, and format entries of a targetless
/// schema included via chameleon `<xs:include>` (W3C XSD 1.0 §4.2.1).
fn adopt_chameleon_include(imported_schema: &mut XsdSchema, tns_str: &str) {
    let tns_ns = dfdl_core::types::Namespace::new(tns_str);
    let elem_form_default = imported_schema.element_form_default;
    let is_targetless = |ns: &Option<dfdl_core::types::Namespace>| -> bool {
        ns.as_ref().is_none_or(|n| n.as_str().is_empty())
    };
    let adopt_qname = |q: &mut QName| {
        if q.prefix.is_none() && is_targetless(&q.namespace) {
            q.set_namespace(Some(tns_ns.clone()));
        }
    };
    let update_props = |props: &mut PropertyStore| {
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
        if props.meta().target_ns.as_deref() == Some("") {
            props.meta_mut().target_ns = Some(String::from(tns_str));
        }
        props.adopt_chameleon_namespace(&tns_ns);
    };
    fn adopt_elem<F, Q>(
        el: &mut crate::xsd_ast::XsdElement,
        is_top_level: bool,
        elem_form_default: bool,
        tns_ns: &dfdl_core::types::Namespace,
        update_props: &F,
        adopt_qname: &Q,
    ) where
        F: Fn(&mut PropertyStore),
        Q: Fn(&mut QName),
    {
        let should_qualify = is_top_level
            || elem_form_default
            || el.properties.meta().form_qualified
            || el.properties.meta().element_ref.is_some();
        if should_qualify
            && el.name.prefix.is_none()
            && el.name.namespace.as_ref().is_none_or(|n| n.as_str().is_empty())
        {
            el.name.set_namespace(Some(tns_ns.clone()));
        }
        if let crate::xsd_ast::XsdType::Complex(ref mut qn) = el.elem_type {
            adopt_qname(qn);
        }
        update_props(&mut el.properties);
        match &mut el.elem_type {
            crate::xsd_ast::XsdType::InlineSequence(seq) => {
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdType::InlineChoice(ch) => {
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            _ => {}
        }
    }
    fn adopt_term<F, Q>(
        term: &mut crate::xsd_ast::XsdTerm,
        elem_form_default: bool,
        tns_ns: &dfdl_core::types::Namespace,
        update_props: &F,
        adopt_qname: &Q,
    ) where
        F: Fn(&mut PropertyStore),
        Q: Fn(&mut QName),
    {
        match term {
            crate::xsd_ast::XsdTerm::Element(el) => {
                adopt_elem(el, false, elem_form_default, tns_ns, update_props, adopt_qname);
            }
            crate::xsd_ast::XsdTerm::Sequence(seq) => {
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdTerm::Choice(ch) => {
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, tns_ns, update_props, adopt_qname);
                }
            }
            crate::xsd_ast::XsdTerm::GroupRef(qname, props) => {
                adopt_qname(qname);
                update_props(props);
            }
        }
    }

    for (fmt_name, fmt_props) in &mut imported_schema.defined_formats {
        if is_targetless(&fmt_name.namespace) {
            fmt_name.set_namespace(Some(tns_ns.clone()));
        }
        update_props(fmt_props);
    }
    for (es_name, es_props) in &mut imported_schema.defined_escape_schemes {
        if is_targetless(&es_name.namespace) {
            es_name.set_namespace(Some(tns_ns.clone()));
        }
        update_props(es_props);
    }
    update_props(&mut imported_schema.global_format);
    for (doc_key, fmt_props) in &mut imported_schema.doc_formats {
        if doc_key.as_deref().is_none_or(str::is_empty) {
            *doc_key = Some(String::from(tns_str));
        }
        update_props(fmt_props);
    }
    for elem in &mut imported_schema.top_level_elements {
        adopt_elem(
            elem,
            true,
            elem_form_default,
            &tns_ns,
            &update_props,
            &adopt_qname,
        );
    }
    for (gname, seq) in &mut imported_schema.named_groups {
        if is_targetless(&gname.namespace) {
            gname.set_namespace(Some(tns_ns.clone()));
        }
        update_props(&mut seq.properties);
        for m in &mut seq.members {
            adopt_term(m, elem_form_default, &tns_ns, &update_props, &adopt_qname);
        }
    }
    for (ctname, cttype) in &mut imported_schema.named_complex_types {
        if is_targetless(&ctname.namespace) {
            ctname.set_namespace(Some(tns_ns.clone()));
        }
        match cttype {
            crate::xsd_ast::XsdType::InlineSequence(seq) => {
                update_props(&mut seq.properties);
                for m in &mut seq.members {
                    adopt_term(m, elem_form_default, &tns_ns, &update_props, &adopt_qname);
                }
            }
            crate::xsd_ast::XsdType::InlineChoice(ch) => {
                update_props(&mut ch.properties);
                for o in &mut ch.options {
                    adopt_term(o, elem_form_default, &tns_ns, &update_props, &adopt_qname);
                }
            }
            _ => {}
        }
    }
    for st in &mut imported_schema.named_simple_types {
        if is_targetless(&st.name.namespace) {
            st.name.set_namespace(Some(tns_ns.clone()));
        }
        if let crate::xsd_ast::XsdType::Complex(ref mut base_q) = st.xsd_type {
            adopt_qname(base_q);
        }
        update_props(&mut st.local_props);
        update_props(&mut st.effective_props);
    }
    for var in &mut imported_schema.defined_variables {
        if is_targetless(&var.name.namespace) {
            var.name.set_namespace(Some(tns_ns.clone()));
        }
    }
}
