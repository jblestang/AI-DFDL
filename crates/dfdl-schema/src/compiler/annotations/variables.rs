//! DFDL variable definition and binding annotation parsing.
//!
//! Normative reference: [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091), [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092), [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, SourceLocation, XmlReader};

use crate::annotation::is_dfdlx_ns;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdType;

use super::COMPONENT_TAGS_WITH_SHORT_FORM;

impl SchemaCompiler<'_> {
    /// Parses `<dfdl:defineVariable>` per OGF DFDL v1.0 §7.6.
    pub(crate) fn parse_define_variable_element(
        &self,
        reader: &mut XmlReader,
        attributes: &[Attribute],
        xsd_prefixes: &[String],
        defined_vars: &mut Vec<crate::xsd_ast::DfdlVariableDef>,
        target_namespace: Option<&str>,
        _store_for_errors: &mut PropertyStore,
    ) -> DFDLResult<()> {
        Self::reject_dfdl_prefixed_attrs(attributes, "dfdl:defineVariable")?;
        for a in attributes {
            let p = a.name.prefix.unwrap_or("");
            let l = a.name.local_name;
            if p == "xmlns" || l == "xmlns" || p == "xml" {
                continue;
            }
            let is_dfdlx_dir =
                l == "direction" && is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix);
            let is_allowed_unpref =
                p.is_empty() && matches!(l, "name" | "type" | "defaultValue" | "external" | "direction");
            if !is_allowed_unpref && !is_dfdlx_dir {
                let full_name = if p.is_empty() {
                    String::from(l)
                } else {
                    alloc::format!("{}:{}", p, l)
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'dfdl:defineVariable'",
                    full_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        let name_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim());
        let type_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "type")
            .map(|a| &a.value[..])
            .unwrap_or("xs:string");
        let default_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "defaultValue")
            .map(|a| alloc::string::ToString::to_string(&a.value));
        let external = if let Some(ext_attr) = attributes
            .iter()
            .find(|a| a.name.local_name == "external")
            .map(|a| a.value.trim())
        {
            match ext_attr {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid boolean value '{}' for attribute 'external' on dfdl:defineVariable",
                        ext_attr
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        } else {
            false
        };
        let dir_attr = attributes
            .iter()
            .find(|a| {
                a.name.local_name == "direction"
                    && (a.name.prefix.is_none()
                        || is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix))
            })
            .map(|a| &a.value[..]);
        let direction = match dir_attr {
            Some("parseOnly") => dfdl_core::expr::variables::VariableDirection::ParseOnly,
            Some("unparseOnly") => dfdl_core::expr::variables::VariableDirection::UnparseOnly,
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
        let inner_text = Self::read_annotation_inner_text_static(reader, "defineVariable")?;
        let final_default = Self::resolve_variable_value(
            default_opt.as_deref(),
            &inner_text,
            "Schema Definition Error: Default value of variable was supplied both as attribute and element value",
        )?;
        if let Some(ref def_str) = final_default {
            dfdl_core::expr::validate_expression_namespaces(
                def_str,
                &reader.in_scope_namespace_bindings(),
            )?;
        }
        let Some(var_name) = name_opt.filter(|n| !n.is_empty()) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:defineVariable requires a 'name' attribute",
            ));
        };
        if var_name.contains(':') {
            let msg = alloc::format!(
                "Schema Definition Error: defineVariable name '{}' must be an NCName and cannot contain a colon",
                var_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        // OGF DFDL v1.0 §7.6: dfdl:defineVariable/@name is an xs:NCName scoped to the
        // enclosing schema's targetNamespace (never inherits default xmlns=... attributes).
        let var_qname = match target_namespace {
            Some(ns) if !ns.is_empty() => QName::with_namespace(ns, var_name, None),
            _ => QName::local(var_name),
        };
        let (st, _) = self.parse_xsd_type_name_in_scope(reader, type_opt, xsd_prefixes);
        let XsdType::Simple(var_type) = st else {
            let msg = alloc::format!(
                "Schema Definition Error: Unsupported or invalid type '{}' for dfdl:defineVariable '{}'",
                type_opt, var_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        };
        if defined_vars.iter().any(|v| {
            v.name.namespace == var_qname.namespace && v.name.local_name == var_qname.local_name
        }) {
            let msg = alloc::format!(
                "Schema Definition Error: Duplicate dfdl:defineVariable '{}'",
                var_qname.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        defined_vars.push(crate::xsd_ast::DfdlVariableDef {
            name: var_qname,
            var_type,
            default_value: final_default,
            direction,
            external,
        });
        Ok(())
    }


    /// Resolves a variable default/value that may be written as an attribute
    /// or as element content, but never both (DFDL §7.2, §7.7). Returns the
    /// attribute value, else the non-blank body, else `None`; `both_msg` is the
    /// Schema Definition Error raised when both are supplied.
    pub(crate) fn resolve_variable_value(
        attr: Option<&str>,
        body: &str,
        both_msg: &'static str,
    ) -> DFDLResult<Option<String>> {
        let body_given = !body.trim().is_empty();
        match (attr, body_given) {
            (Some(_), true) => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                both_msg,
            )),
            (Some(a), false) => Ok(Some(String::from(a))),
            (None, true) => Ok(Some(String::from(body))),
            (None, false) => Ok(None),
        }
    }

    pub(crate) fn resolve_variable_qname(
        reader: &XmlReader,
        store: Option<&PropertyStore>,
        raw: &str,
        default_ns: Option<&str>,
    ) -> DFDLResult<QName> {
        let parsed = QName::parse(raw);
        if let Some(ref pfx) = parsed.prefix {
            let uri_opt = reader.resolve_prefix(pfx).or_else(|| {
                store.and_then(|s| {
                    s.in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.as_str())
                })
            });
            let Some(uri) = uri_opt else {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Undeclared namespace prefix '{}' in variable reference '{}'",
                        pfx, raw
                    ),
                ));
            };
            return Ok(QName::with_namespace(
                uri,
                parsed.local_name.as_str(),
                Some(pfx.as_str()),
            ));
        }
        let resolved_default = reader.resolve_default_ns().or(default_ns);
        if let Some(uri) = resolved_default {
            Ok(QName::with_namespace(uri, parsed.local_name.as_str(), None))
        } else {
            Ok(QName::local(parsed.local_name.as_str()))
        }
    }

    pub(crate) fn resolve_qname_properties(reader: &XmlReader, store: &mut PropertyStore) {
        for prop in &["escapeSchemeRef", "ref"] {
            if let Some(val) = store.get_property(prop) {
                if val.trim().is_empty() {
                    continue;
                }
                if !val.starts_with('{') {
                    if let Some((prefix, local)) = val.split_once(':') {
                        let uri_opt = reader
                            .resolve_prefix(prefix)
                            .or_else(|| {
                                store
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(p, _)| p == prefix)
                                    .map(|(_, u)| u.as_str())
                            });
                        if let Some(uri) = uri_opt {
                            let clark = alloc::format!("{{{}}}{}", uri, local);
                            let _ = store.set_property(prop, &clark);
                        }
                    } else {
                        let uri = reader
                            .resolve_default_ns()
                            .or_else(|| {
                                store
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(p, _)| p.is_empty())
                                    .map(|(_, u)| u.as_str())
                            })
                            .unwrap_or("");
                        let clark = alloc::format!("{{{}}}{}", uri, val);
                        let _ = store.set_property(prop, &clark);
                    }
                }
            }
        }
    }

    /// Parses `<dfdl:setVariable>` inside an annotation container.
    pub(super) fn handle_set_variable_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        location: SourceLocation,
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        set_refs: &mut Vec<(Option<dfdl_core::Namespace>, String)>,
    ) -> DFDLResult<()> {
        if !component_tag.is_some_and(|c| COMPONENT_TAGS_WITH_SHORT_FORM.contains(&c)) {
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:setVariable is not allowed on {}",
                component_tag.unwrap_or("this component")
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        Self::check_allowed_annotation_attrs(attributes, &["ref", "value"], "dfdl:setVariable")?;
        let ref_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "ref")
            .map(|a| a.value.trim());
        let val_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "value")
            .map(|a| &a.value[..]);
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let final_val = match Self::resolve_variable_value(
            val_opt,
            &inner_text,
            "Schema Definition Error: Cannot have both a value attribute and an element value",
        ) {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                store.add_deferred_schema_error(&alloc::format!("{}", e));
                String::new()
            }
        };
        let Some(r) = ref_opt.filter(|s| !s.is_empty()) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:setVariable requires a 'ref' attribute",
            ));
        };
        let resolved_r = Self::resolve_variable_qname(reader, Some(store), r, None)?;
        let key = (resolved_r.namespace.clone(), resolved_r.local_name.clone());
        if set_refs.contains(&key)
            || store
                .set_variables()
                .iter()
                .any(|(qn, _)| qn.namespace == key.0 && qn.local_name == key.1)
        {
            let msg = alloc::format!(
                "Schema Definition Error: Variables set by setVariable must be distinct at the same location: {}",
                resolved_r.local_name
            );
            store.add_deferred_schema_error(&msg);
        }
        set_refs.push(key);
        let (line, _) = reader.line_col_at(location.byte_offset);
        store.add_set_variable_qname_with_line(resolved_r, &final_val, Some(line));
        Ok(())
    }

    /// Parses `<dfdl:newVariableInstance>` inside an annotation container.
    pub(super) fn handle_new_variable_instance_element(
        reader: &mut XmlReader,
        local: &str,
        attributes: &[Attribute],
        location: SourceLocation,
        store: &mut PropertyStore,
        component_tag: Option<&str>,
        nvi_refs: &mut Vec<(Option<dfdl_core::Namespace>, String)>,
    ) -> DFDLResult<()> {
        if !matches!(
            component_tag,
            Some("xs:sequence") | Some("xs:choice") | Some("xs:group")
        ) {
            let msg = "Schema Definition Error: newVariableInstance may only be used on group reference, sequence or choice";
            if matches!(component_tag, Some("xs:schema") | Some("xs:complexType")) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    msg,
                ));
            }
            Self::skip_element_subtree(reader, local)?;
            store.add_deferred_schema_error(msg);
            return Ok(());
        }
        Self::check_allowed_annotation_attrs(
            attributes,
            &["ref", "defaultValue"],
            "dfdl:newVariableInstance",
        )?;
        let ref_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "ref")
            .map(|a| a.value.trim());
        let default_opt = attributes
            .iter()
            .find(|a| a.name.prefix.is_none() && a.name.local_name == "defaultValue")
            .map(|a| alloc::string::ToString::to_string(&a.value));
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let final_default = match Self::resolve_variable_value(
            default_opt.as_deref(),
            &inner_text,
            "Schema Definition Error: Default value of variable was supplied both as attribute and element value",
        ) {
            Ok(v) => v,
            Err(e) => {
                store.add_deferred_schema_error(&alloc::format!("{}", e));
                None
            }
        };
        if let Some(ref def_str) = final_default {
            dfdl_core::expr::validate_expression_namespaces(
                def_str,
                &reader.in_scope_namespace_bindings(),
            )?;
        }
        let Some(var_name) = ref_opt.filter(|s| !s.is_empty()) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:newVariableInstance requires a 'ref' attribute",
            ));
        };
        let var_qname = Self::resolve_variable_qname(reader, Some(store), var_name, None)?;
        let key = (var_qname.namespace.clone(), var_qname.local_name.clone());
        if nvi_refs.contains(&key)
            || store
                .new_variable_instances()
                .iter()
                .any(|(qn, _)| qn.namespace == key.0 && qn.local_name == key.1)
        {
            let msg = alloc::format!(
                "Schema Definition Error: newVariableInstances must all be distinct within the same scope: {}",
                var_qname.local_name
            );
            store.add_deferred_schema_error(&msg);
        }
        nvi_refs.push(key);
        let (line, _) = reader.line_col_at(location.byte_offset);
        store.add_new_variable_instance_qname_with_line(
            var_qname,
            final_default.as_deref(),
            Some(line),
        );
        Ok(())
    }
}
