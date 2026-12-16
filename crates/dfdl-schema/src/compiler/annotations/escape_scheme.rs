//! DFDL `dfdl:defineEscapeScheme` parsing and conflict validation.
//!
//! Normative reference: [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083), [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{extract_dfdl_attributes, is_any_dfdl_ns, is_dfdl_ns};
use crate::compiler::SchemaCompiler;

impl SchemaCompiler<'_> {
    pub(crate) fn parse_define_escape_scheme_element(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        defined_escape_schemes: &mut Vec<(QName, PropertyStore)>,
        target_namespace: Option<&str>,
    ) -> DFDLResult<()> {
        Self::check_allowed_annotation_attrs(attributes, &["name"], "dfdl:defineEscapeScheme")?;
        let name_attr = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "name")
            .map(|a| a.value.trim());
        let es_name = match name_attr {
            Some(n) if !n.is_empty() => {
                if n.contains(':') {
                    let msg = alloc::format!(
                        "Schema Definition Error: defineEscapeScheme name '{}' must be an NCName and cannot contain a colon",
                        n
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                n
            }
            _ => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: defineEscapeScheme requires a name attribute",
                ));
            }
        };

        let mut scheme_store = PropertyStore::new();
        let mut escape_scheme_count: usize = 0;
        let mut in_escape_scheme = false;
        let mut es_seen_keys: Vec<String> = Vec::new();
        let mut depth: usize = 1;
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref sub_n,
                    attributes: ref sub_attrs,
                    ..
                } => {
                    let sub_local = sub_n.local_name.as_str();
                    if sub_local == "defineEscapeScheme" {
                        depth = depth.saturating_add(1);
                    } else if sub_local == "escapeScheme"
                        && is_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                    {
                        if escape_scheme_count > 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: <dfdl:defineEscapeScheme> must contain at most one <dfdl:escapeScheme> child element",
                            ));
                        }
                        escape_scheme_count = escape_scheme_count.saturating_add(1);
                        in_escape_scheme = true;
                        Self::reject_dfdl_prefixed_attrs(sub_attrs, "dfdl:escapeScheme")?;
                        extract_dfdl_attributes(sub_attrs, &mut scheme_store)?;
                        for b in scheme_store.bindings() {
                            es_seen_keys.push(String::from(b.key.as_str()));
                        }
                    } else if sub_local == "property"
                        && is_any_dfdl_ns(sub_n.namespace.as_deref(), sub_n.prefix.as_deref())
                        && in_escape_scheme
                    {
                        Self::parse_dfdl_property_element(
                            reader,
                            sub_n,
                            sub_attrs,
                            &mut scheme_store,
                            Some(&mut es_seen_keys),
                            true,
                            None,
                        )?;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    if end_n.local_name == "escapeScheme" && in_escape_scheme {
                        in_escape_scheme = false;
                    } else if end_n.local_name == "defineEscapeScheme" {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                }
                _ => {}
            }
        }

        if escape_scheme_count != 1 {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: The content of element 'dfdl:defineEscapeScheme' is not complete. Expected 'dfdl:escapeScheme'",
            ));
        }

        if let Err(err) = scheme_store.validate_property_entities() {
            let msg = alloc::format!("{}", err);
            scheme_store.add_deferred_schema_error(&msg);
        }

        if defined_escape_schemes
            .iter()
            .any(|(n, _)| n.local_name == es_name && n.namespace.as_deref() == target_namespace)
        {
            let msg = alloc::format!(
                "Schema Definition Error: More than one definition for escapeScheme {}",
                es_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        let scheme_qname = match target_namespace {
            Some(ns) => QName::with_namespace(ns, es_name, None),
            None => QName::local(es_name),
        };
        defined_escape_schemes.push((scheme_qname, scheme_store));
        Ok(())
    }


    /// DFDL §13.2.1: the element's `terminator` and the enclosing sequence's
    /// `separator` may not begin with the scheme's `escapeCharacter` (only for
    /// `escapeKind="escapeCharacter"`) or `escapeEscapeCharacter`. Expressions
    /// and entity-based escape characters can only be checked at runtime and
    /// are skipped here.
    pub(crate) fn validate_escape_delimiter_conflict(
        elem_props: &PropertyStore,
        parent_props: &PropertyStore,
    ) -> DFDLResult<()> {
        if elem_props.get_property("escapeSchemeRef").is_none_or(|s| s.trim().is_empty() || s == "{}") {
            return Ok(());
        }
        let kind = elem_props.get_property("escapeKind").unwrap_or("escapeCharacter");
        let mut escapes: Vec<String> = Vec::new();
        let mut collect_escape = |prop_name: &str| -> DFDLResult<()> {
            let Some(c) = elem_props.get_property(prop_name) else {
                return Ok(());
            };
            match dfdl_core::expr::PropertySyntax::parse(c) {
                dfdl_core::expr::PropertySyntax::Expression(_) => Ok(()),
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    Err(dfdl_core::expr::PropertySyntax::unterminated_error(u))
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => {
                    let t = lit.trim();
                    if !t.is_empty()
                        && !matches!(t, "%NL;" | "%WSP;" | "%WSP*;" | "%WSP+;" | "%ES;")
                    {
                        escapes.push(dfdl_core::expr::properties::decode_dfdl_character_entities(lit));
                    }
                    Ok(())
                }
            }
        };
        if kind == "escapeCharacter" {
            collect_escape("escapeCharacter")?;
        } else if kind == "escapeBlock" {
            collect_escape("escapeBlockStart")?;
        }
        collect_escape("escapeEscapeCharacter")?;
        escapes.retain(|c| !c.is_empty());
        for delim in parent_props
            .get_property("separator")
            .into_iter()
            .chain(elem_props.get_property("initiator"))
            .chain(elem_props.get_property("terminator"))
        {
            let delim_lit = match dfdl_core::expr::PropertySyntax::parse(delim) {
                dfdl_core::expr::PropertySyntax::Expression(_) => continue,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(lit) => lit,
            };
            for alt in delim_lit.split_whitespace() {
                let decoded_alt = dfdl_core::expr::properties::decode_dfdl_character_entities(alt);
                if escapes.iter().any(|e| decoded_alt.starts_with(e.as_str())) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:initiator, dfdl:terminator and dfdl:separator may not begin with the dfdl:escapeCharacter, dfdl:escapeBlockStart or dfdl:escapeEscapeCharacter: the escape character cannot be the same as the terminating markup",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn resolve_escape_scheme_ref(
        &self,
        store: &mut PropertyStore,
        defined_escape_schemes: &[(QName, PropertyStore)],
    ) -> DFDLResult<()> {
        if let Some(es_ref) = store.get_property("escapeSchemeRef").map(String::from) {
            let trimmed = es_ref.trim();
            if trimmed.is_empty() || trimmed == "{}" {
                return Ok(());
            }
            let qref = dfdl_core::types::QNameRef::parse(trimmed);
            let (target_ns_or_prefix, clean_ref) = (qref.qualifier(), qref.local);

            if clean_ref.trim().is_empty() {
                return Ok(());
            }

            let es_opt = if let Some(p) = target_ns_or_prefix {
                if p.is_empty() {
                    defined_escape_schemes.iter().find(|(n, _)| {
                        n.local_name == clean_ref
                            && (n.namespace.is_none()
                                || n.namespace.as_ref().is_some_and(|ns| ns.as_str().is_empty()))
                    })
                } else {
                    let resolved_uri = store
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str());
                    defined_escape_schemes.iter().find(|(n, _)| {
                        n.local_name == clean_ref
                            && (n.namespace.as_ref().is_some_and(|ns| ns.as_str() == p)
                                || (resolved_uri.is_some()
                                    && n.namespace.as_ref().is_some_and(|ns| Some(ns.as_str()) == resolved_uri)))
                    })
                }
            } else {
                let default_ns = store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str());
                defined_escape_schemes.iter().find(|(n, _)| {
                    n.local_name == clean_ref
                        && match default_ns {
                            Some(def_uri) => n.namespace.as_ref().is_some_and(|ns| ns.as_str() == def_uri),
                            None => {
                                n.namespace.is_none()
                                    || n.namespace.as_ref().is_some_and(|ns| ns.as_str().is_empty())
                            }
                        }
                })
            };

            if let Some((_, es_store)) = es_opt {
                if let Some(err) = es_store.deferred_schema_errors().first() {
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, err));
                }
                store.try_extend(es_store)?;
            } else {
                let msg = alloc::format!(
                    "Schema Definition Error: Failed to resolve escapeSchemeRef '{}'",
                    es_ref
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }


}
