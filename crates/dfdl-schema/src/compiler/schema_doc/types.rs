//! Top-level `<xs:complexType>` and `<xs:simpleType>` schema document parsing.
//!
//! Normative reference: [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{XmlEvent, XmlReader};

use crate::annotation::extract_dfdl_attributes_for_element;
use crate::compiler::{is_xsd_element_name, ParseNodeContext, RepRangeOrVal, SchemaCompiler};
use crate::xsd_ast::{XsdSchema, XsdSequence, XsdType};

impl SchemaCompiler<'_> {
    /// Parses a named top-level `<xs:complexType>` definition into `schema`.
    pub(super) fn parse_top_level_complex_type(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        if attributes.iter().any(|a| {
            a.name.prefix.is_none()
                && a.name.local_name == "mixed"
                && matches!(a.value.trim(), "true" | "1")
        }) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: mixed=\"true\" is not supported on xs:complexType in DFDL",
            ));
        }
        let mut ct_dummy = PropertyStore::new();
        extract_dfdl_attributes_for_element(
            attributes,
            &mut ct_dummy,
            Some("xs:complexType"),
        )?;
        let Some(ct_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Top-level xs:complexType requires a 'name' attribute",
            ));
        };
        if !crate::annotation::is_valid_xml_ncname(ct_name) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:complexType/@name",
                    ct_name
                ),
            ));
        }
        let ct_qname = match schema.target_namespace.as_deref() {
            Some(ns) => QName::with_namespace(ns, ct_name, None),
            None => QName::local(ct_name),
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
        let mut ct_ann_depth: usize = 0;
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref child_name,
                    ref attributes,
                    ..
                } => {
                    let child_local = child_name.local_name.as_str();
                    let child_is_xsd = is_xsd_element_name(
                        child_name,
                        &schema.xsd_prefixes,
                    );
                    if ct_ann_depth > 0 {
                        ct_ann_depth = ct_ann_depth.saturating_add(1);
                        continue;
                    }
                    if child_local == "annotation" && child_is_xsd {
                        ct_ann_depth = 1;
                        continue;
                    }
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
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                child_local
                            ),
                        ));
                    }
                    if child_is_xsd
                        && matches!(child_local, "sequence" | "choice" | "group")
                    {
                        if found_model_group {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: xs:complexType '{}' may contain at most one model group",
                                    ct_qname.local_name
                                ),
                            ));
                        }
                        if child_local == "sequence" {
                            let node_ctx = ParseNodeContext {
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
                        } else {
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
                        found_model_group = true;
                    }
                }
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
                    if ct_ann_depth > 0 {
                        ct_ann_depth = ct_ann_depth.saturating_sub(1);
                    } else if end_n.local_name == "complexType"
                        && is_xsd_element_name(end_n, &schema.xsd_prefixes)
                    {
                        break;
                    }
                }
                _ => {}
            }
        }
        if !found_model_group {
            schema
                .named_complex_types
                .push((ct_qname.clone(), XsdType::EmptyComplex));
        }
        Ok(())
    }

    /// Parses a named top-level `<xs:simpleType>` definition (restriction, union, facets, format) into `schema`.
    pub(super) fn parse_top_level_simple_type(
        &self,
        reader: &mut XmlReader,
        schema: &mut XsdSchema,
        attributes: &[dfdl_xml::Attribute],
    ) -> DFDLResult<()> {
        let Some(st_name) = attributes
            .iter()
            .find(|a| a.name.local_name == "name")
            .map(|a| a.value.trim())
            .filter(|n| !n.is_empty())
        else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Top-level xs:simpleType requires a 'name' attribute",
            ));
        };
        let mut st_has_fmt = false;
        let mut rest_has_fmt = false;
        if !st_name.is_empty() {
            if !crate::annotation::is_valid_xml_ncname(st_name) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid NCName '{}' for xs:simpleType/@name",
                        st_name
                    ),
                ));
            }
            let st_qname = match schema.target_namespace.as_deref() {
                Some(ns) => QName::with_namespace(ns, st_name, None),
                None => QName::local(st_name),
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
                attributes,
                &mut st_props,
                Some("xs:simpleType"),
            )?;
            st_props.add_namespaces(&reader.in_scope_namespace_bindings());
            let mut seen_rep_items: Vec<(String, RepRangeOrVal)> = Vec::new();
            let node_ctx = ParseNodeContext {
                xsd_prefixes: &schema.xsd_prefixes,
                target_namespace: schema.target_namespace.as_deref(),
                element_form_default: schema.element_form_default,
            };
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
            let rep_type_opt = st_props
                .get_property(dfdl_core::expr::PropertyKey::RepType)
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
                    st_props.meta_mut().needs_rep_values = Some(String::from(rep_name));
                }
            }
            Self::resolve_qname_properties(reader, &mut st_props);
            st_props.add_namespaces(&reader.in_scope_namespace_bindings());
            let mut effective_props = st_props.clone();
            effective_props.try_extend(&schema.global_format)?;
            schema.named_simple_types.push(crate::xsd_ast::XsdNamedSimpleType {
                name: st_qname,
                xsd_type: st_type,
                local_props: st_props,
                effective_props,
            });
        }
        Ok(())
    }
}
