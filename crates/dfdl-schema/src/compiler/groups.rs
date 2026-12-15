//! Sequences, choices, model groups, and group references parsing.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::extract_dfdl_attributes_for_element;
use crate::xsd_ast::{XsdChoice, XsdSchema, XsdSequence, XsdTerm, XsdType};
use super::*;

/// Resolves a `QName` reference (`hiddenGroupRef` or `xs:group/@ref`) strictly using
/// live XML reader bindings (and optional stored namespaces), rejecting undeclared prefixes.
fn resolve_ref_qname_strict(
    reader: &XmlReader,
    store: Option<&PropertyStore>,
    raw: &str,
    context_label: &str,
) -> DFDLResult<QName> {
    let parsed = QName::parse(raw.trim());
    if let Some(ref p) = parsed.prefix {
        let uri_opt = reader.resolve_prefix(p).or_else(|| {
            store.and_then(|s| {
                s.in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, u)| u.as_str())
            })
        });
        let Some(uri) = uri_opt else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Undeclared namespace prefix '{}' in {} '{}'",
                    p,
                    context_label,
                    raw.trim()
                ),
            ));
        };
        Ok(QName::with_namespace(uri, &parsed.local_name, Some(p.as_str())))
    } else if let Some(def_uri) = reader.resolve_default_ns().or_else(|| {
        store.and_then(|s| {
            s.in_scope_namespaces()
                .iter()
                .rfind(|(pfx, _)| pfx.is_empty())
                .map(|(_, u)| u.as_str())
        })
    }) {
        Ok(QName::with_namespace(def_uri, &parsed.local_name, None))
    } else {
        Ok(QName::local(&parsed.local_name))
    }
}

impl SchemaCompiler<'_> {
    pub(crate) fn parse_group_definition(
        &self,
        reader: &mut XmlReader,
        xsd_prefixes: &[String],
        target_namespace: Option<&str>,
        element_form_default: bool,
    ) -> DFDLResult<XsdSequence> {
        let mut group_seq = XsdSequence {
            members: Vec::new(),
            properties: PropertyStore::new(),
        };
        let mut depth: usize = 1;
        let mut model_group_count: usize = 0;
        let mut has_group_decl_annotation = false;
        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name, attributes, ..
                } => {
                    let local = name.local_name.as_str();
                    if local == "group" {
                        if depth == 1 && super::is_xsd_element_name(&name, xsd_prefixes) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Global xs:group definition cannot contain a direct xs:group child",
                            ));
                        }
                        depth = depth.saturating_add(1);
                    } else if local == "annotation" && depth == 1 {
                        let mut ann_depth: usize = 1;
                        while let Some(ann_ev) = reader.next_event()? {
                            match ann_ev {
                                XmlEvent::StartElement { name: ref ann_child, .. } => {
                                    if ann_depth == 1
                                        && ann_child.local_name == "appinfo"
                                        && super::is_xsd_element_name(ann_child, xsd_prefixes)
                                    {
                                        has_group_decl_annotation = true;
                                    }
                                    ann_depth = ann_depth.saturating_add(1);
                                }
                                XmlEvent::EndElement { name: end_n, .. } if ann_depth > 0 => {
                                    ann_depth = ann_depth.saturating_sub(1);
                                    if ann_depth == 0 && end_n.local_name == "annotation" {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if super::is_xsd_element_name(&name, xsd_prefixes)
                        && matches!(
                            local,
                            "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if local == "sequence" {
                        if model_group_count > 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Global xs:group definition must contain exactly one model group (xs:sequence or xs:choice)",
                            ));
                        }
                        model_group_count = model_group_count.saturating_add(1);
                        let node_ctx = super::ParseNodeContext {
                            xsd_prefixes,
                            target_namespace,
                            element_form_default,
                        };
                        let seq = self.parse_sequence_node(reader, &attributes, node_ctx)?;
                        if seq.properties.get_property("hiddenGroupRef").is_some() {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The model group of a group definition cannot be a sequence with dfdl:hiddenGroupRef",
                            ));
                        }
                        group_seq = seq;
                    } else if local == "choice" {
                        if model_group_count > 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: Global xs:group definition must contain exactly one model group (xs:sequence or xs:choice)",
                            ));
                        }
                        model_group_count = model_group_count.saturating_add(1);
                        let choice = self.parse_choice_node(
                            reader,
                            &attributes,
                            xsd_prefixes,
                            target_namespace,
                            element_form_default,
                        )?;
                        group_seq.properties.meta_mut().group_is_choice = true;
                        group_seq.members.push(XsdTerm::Choice(choice));
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "group" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if model_group_count == 0 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Global xs:group definition cannot be empty; expected xs:sequence or xs:choice",
            ));
        }
        if has_group_decl_annotation {
            group_seq.properties.meta_mut().group_decl_annotation_warn = true;
        }
        Ok(group_seq)
    }

    pub(crate) fn parse_sequence_node(
        &self,
        reader: &mut XmlReader,
        attributes: &[Attribute],
        ctx: super::ParseNodeContext<'_>,
    ) -> DFDLResult<XsdSequence> {
        let super::ParseNodeContext {
            xsd_prefixes,
            target_namespace,
            element_form_default,
        } = ctx;
        let mut seq_props = PropertyStore::new();
        extract_dfdl_attributes_for_element(attributes, &mut seq_props, Some("xs:sequence"))?;
        seq_props.add_namespaces(&reader.in_scope_namespace_bindings());
        let mut members = Vec::new();

        if let Some(hgr) = attributes
            .iter()
            .find(|a| a.name.local_name == "hiddenGroupRef")
            .map(|a| &a.value[..])
        {
            if hgr.trim().is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Cannot be empty string QName for hiddenGroupRef",
                ));
            }
            let g_qname = resolve_ref_qname_strict(reader, Some(&seq_props), hgr, "hiddenGroupRef")?;
            let mut hg_props = PropertyStore::new();
            let _ = hg_props.set_property("is_hidden_group", "true");
            members.push(XsdTerm::GroupRef(g_qname, hg_props));
            let _ = seq_props.set_property("hiddenGroupRef", hgr.trim());
            seq_props.meta_mut().hidden_group_ref_attr = true;
        }

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    let local = name.local_name.as_str();
                    if local == "element" {
                        let elem = self.parse_element_node(
                            reader,
                            &name,
                            &attributes,
                            location,
                            ctx,
                            false,
                        )?;
                        members.push(XsdTerm::Element(elem));
                    } else if super::is_xsd_element_name(&name, xsd_prefixes)
                        && matches!(
                            local,
                            "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if local == "sequence" {
                        let seq = self.parse_sequence_node(reader, &attributes, ctx)?;
                        members.push(XsdTerm::Sequence(seq));
                    } else if local == "choice" {
                        let choice = self.parse_choice_node(
                            reader,
                            &attributes,
                            xsd_prefixes,
                            target_namespace,
                            element_form_default,
                        )?;
                        members.push(XsdTerm::Choice(choice));
                    } else if local == "group" {
                        let group_term =
                            self.parse_group_ref_node(reader, &attributes, xsd_prefixes)?;
                        members.push(group_term);
                    } else if super::is_xsd_element_name(&name, xsd_prefixes)
                        && matches!(
                            local,
                            "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if (local == "annotation" || local == "appinfo")
                        && super::is_xsd_element_name(&name, xsd_prefixes)
                    {
                        if local == "appinfo"
                            && !Self::appinfo_source_is_dfdl(&attributes, &mut seq_props)
                        {
                            Self::skip_element_subtree(reader, local)?;
                            continue;
                        }
                        let mut dummy_defs = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let mut dummy_val_errs = Vec::new();
                        let mut seq_has_fmt = false;
                        let mut targets = super::AnnotationParseTargets {
                            store: &mut seq_props,
                            defined_vars: &mut dummy_defs,
                            defined_formats: &mut dummy_fmts,
                            defined_escape_schemes: &mut dummy_schemes,
                            validation_errors: &mut dummy_val_errs,
                            has_format_annotation: &mut seq_has_fmt,
                            owner_name: None,
                        };
                        self.parse_annotation_container(
                            reader,
                            local,
                            &mut targets,
                            Some("xs:sequence"),
                            ctx,
                        )?;
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "sequence" => break,
                _ => {}
            }
        }

        if !seq_props.meta().hidden_group_ref_attr {
            if let Some(hg_val) = seq_props.get_property("hiddenGroupRef").map(String::from) {
                let hg_trimmed = hg_val.trim();
                if hg_trimmed.is_empty() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Cannot be empty string QName for hiddenGroupRef",
                    ));
                }
                if !members.is_empty() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
                    ));
                }
                let g_qname =
                    resolve_ref_qname_strict(reader, Some(&seq_props), hg_trimmed, "hiddenGroupRef")?;
                let mut hg_props = PropertyStore::new();
                let _ = hg_props.set_property("is_hidden_group", "true");
                members.push(XsdTerm::GroupRef(g_qname, hg_props));
                let _ = seq_props.set_property("hiddenGroupRef", hg_trimmed);
            }
        }

        if seq_props.get_property("hiddenGroupRef").is_some() {
            if !seq_props.asserts().is_empty()
                || seq_props.discriminator_count > 0
                || seq_props.get_property("discriminator").is_some()
                || seq_props.get_property("dfdl:discriminator").is_some()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: A sequence with dfdl:hiddenGroupRef cannot have DFDL statements (assert/discriminator)",
                ));
            }
            // DFDL-14-039R: all other DFDL format properties on an xs:sequence with
            // dfdl:hiddenGroupRef are ignored.
            let keys_to_remove: Vec<String> = seq_props
                .bindings()
                .iter()
                .map(|b| String::from(b.key.as_str()))
                .filter(|k| k != "hiddenGroupRef")
                .collect();
            for k in keys_to_remove {
                seq_props.remove_property(&k);
            }
        }

        if seq_props.get_property("hiddenGroupRef").is_some() && members.len() > 1 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
            ));
        }

        if seq_props.get_property("sequenceKind") == Some("unordered") && members.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Unordered sequences must not be empty",
            ));
        }

        Ok(XsdSequence {
            members,
            properties: seq_props,
        })
    }

    pub(crate) fn parse_choice_node(
        &self,
        reader: &mut XmlReader,
        attributes: &[Attribute],
        xsd_prefixes: &[String],
        target_namespace: Option<&str>,
        element_form_default: bool,
    ) -> DFDLResult<XsdChoice> {
        let mut choice_props = PropertyStore::new();
        for attr in attributes {
            if matches!(attr.name.local_name, "minOccurs" | "maxOccurs") {
                choice_props.meta_mut().choice_bad_occurs =
                    Some(String::from(attr.name.local_name));
            }
        }
        extract_dfdl_attributes_for_element(attributes, &mut choice_props, Some("xs:choice"))?;
        choice_props.add_namespaces(&reader.in_scope_namespace_bindings());
        let mut options = Vec::new();

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    let local = name.local_name.as_str();
                    let node_ctx = super::ParseNodeContext {
                        xsd_prefixes,
                        target_namespace,
                        element_form_default,
                    };
                    if local == "element" {
                        let elem = self.parse_element_node(
                            reader,
                            &name,
                            &attributes,
                            location,
                            node_ctx,
                            false,
                        )?;
                        options.push(XsdTerm::Element(elem));
                    } else if super::is_xsd_element_name(&name, xsd_prefixes)
                        && matches!(
                            local,
                            "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if local == "sequence" {
                        let seq = self.parse_sequence_node(reader, &attributes, node_ctx)?;
                        options.push(XsdTerm::Sequence(seq));
                    } else if local == "choice" {
                        let choice = self.parse_choice_node(
                            reader,
                            &attributes,
                            xsd_prefixes,
                            target_namespace,
                            element_form_default,
                        )?;
                        options.push(XsdTerm::Choice(choice));
                    } else if local == "group" {
                        let group_term =
                            self.parse_group_ref_node(reader, &attributes, xsd_prefixes)?;
                        options.push(group_term);
                    } else if super::is_xsd_element_name(&name, xsd_prefixes)
                        && matches!(
                            local,
                            "all" | "any" | "attribute" | "attributeGroup" | "anyAttribute"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if (local == "annotation" || local == "appinfo")
                        && super::is_xsd_element_name(&name, xsd_prefixes)
                    {
                        if local == "appinfo"
                            && !Self::appinfo_source_is_dfdl(&attributes, &mut choice_props)
                        {
                            Self::skip_element_subtree(reader, local)?;
                            continue;
                        }
                        let mut dummy_defs = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let mut dummy_val_errs = Vec::new();
                        let mut choice_has_fmt = false;
                        let mut targets = super::AnnotationParseTargets {
                            store: &mut choice_props,
                            defined_vars: &mut dummy_defs,
                            defined_formats: &mut dummy_fmts,
                            defined_escape_schemes: &mut dummy_schemes,
                            validation_errors: &mut dummy_val_errs,
                            has_format_annotation: &mut choice_has_fmt,
                            owner_name: None,
                        };
                        self.parse_annotation_container(
                            reader,
                            local,
                            &mut targets,
                            Some("xs:choice"),
                            node_ctx,
                        )?;
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "choice" => break,
                _ => {}
            }
        }

        Ok(XsdChoice {
            options,
            properties: choice_props,
        })
    }

    pub(crate) fn parse_group_ref_node(
        &self,
        reader: &mut XmlReader,
        attributes: &[Attribute],
        xsd_prefixes: &[String],
    ) -> DFDLResult<XsdTerm> {
        let mut group_props = PropertyStore::new();
        extract_dfdl_attributes_for_element(attributes, &mut group_props, Some("xs:group"))?;
        for attr in attributes {
            let loc = attr.name.local_name;
            if attr.name.prefix.is_none()
                && (loc == "minOccurs" || loc == "maxOccurs")
                && attr.value.trim() != "1"
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Attribute '{}=\"{}\"' is not allowed on xs:group reference (only '1' is permitted per DFDL §5.1)",
                        loc,
                        attr.value.trim()
                    ),
                ));
            }
        }
        group_props.add_namespaces(&reader.in_scope_namespace_bindings());
        let ref_val = attributes
            .iter()
            .find(|a| a.name.local_name == "ref")
            .map(|a| &a.value[..])
            .ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: xs:group reference must have a 'ref' attribute",
                )
            })?;
        let qname = resolve_ref_qname_strict(reader, Some(&group_props), ref_val, "group ref")?;

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name, attributes, ..
                } => {
                    let local = name.local_name.as_str();
                    if (local == "annotation" || local == "appinfo")
                        && super::is_xsd_element_name(&name, xsd_prefixes)
                    {
                        if local == "appinfo"
                            && !Self::appinfo_source_is_dfdl(&attributes, &mut group_props)
                        {
                            Self::skip_element_subtree(reader, local)?;
                            continue;
                        }
                        let mut dummy_defs = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let mut dummy_val_errs = Vec::new();
                        let mut grp_has_fmt = false;
                        let mut targets = super::AnnotationParseTargets {
                            store: &mut group_props,
                            defined_vars: &mut dummy_defs,
                            defined_formats: &mut dummy_fmts,
                            defined_escape_schemes: &mut dummy_schemes,
                            validation_errors: &mut dummy_val_errs,
                            has_format_annotation: &mut grp_has_fmt,
                            owner_name: None,
                        };
                        let node_ctx = super::ParseNodeContext {
                            xsd_prefixes,
                            target_namespace: None,
                            element_form_default: false,
                        };
                        self.parse_annotation_container(
                            reader,
                            local,
                            &mut targets,
                            Some("xs:group"),
                            node_ctx,
                        )?;
                    }
                }
                XmlEvent::EndElement { name, .. } if name.local_name == "group" => break,
                _ => {}
            }
        }

        Ok(XsdTerm::GroupRef(qname, group_props))
    }

    pub(crate) fn validate_choice_branches(options: &[XsdTerm]) -> DFDLResult<()> {
        if options.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: A choice element must contain one or more branches (DFDL Section 15)",
            ));
        }
        let mut names = alloc::collections::BTreeSet::new();
        for opt in options {
            let (opt_props, opt_name) = match opt {
                XsdTerm::Element(elem) => (&elem.properties, elem.name.local_name.as_str()),
                XsdTerm::Sequence(seq) => (&seq.properties, "sequence"),
                XsdTerm::Choice(ch) => (&ch.properties, "choice"),
                XsdTerm::GroupRef(_, props) => (props, "groupRef"),
            };
            if opt_props.get_property("inputValueCalc").is_some() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Branch of choice '{}' cannot have the dfdl:inputValueCalc property (DFDL §15.1)",
                        opt_name
                    ),
                ));
            }
            if let XsdTerm::Element(elem) = opt {
                if elem.min_occurs == 0 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Branch of choice '{}' must be non-optional (minOccurs must not be 0)",
                            elem.name.local_name
                        ),
                    ));
                }
                if elem.default_value.is_some() && elem.max_occurs != Some(1) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: (subset) Default value on array choice branch '{}' is not implemented (DFDL §15.1.4: An array element cannot be defaultable for a choice)",
                            elem.name.local_name
                        ),
                    ));
                }
                if !names.insert((
                    elem.name.namespace.as_deref(),
                    elem.name.local_name.as_str(),
                )) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Unique Particle Attribution violation: element '{}' appears more than once as branch of choice",
                            elem.name.local_name
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn can_term_produce_output_without_infoset(
        term: &XsdTerm,
        schema: &XsdSchema,
        depth: usize,
    ) -> bool {
        if depth >= 16 {
            return false;
        }
        match term {
            XsdTerm::Element(elem) => {
                if elem.min_occurs == 0 {
                    return true;
                }
                if elem.properties.get_property("outputValueCalc").is_some()
                    || elem.default_value.is_some()
                    || elem.is_nillable
                {
                    return true;
                }
                match &elem.elem_type {
                    XsdType::InlineSequence(seq) => seq.members.iter().all(|m| {
                        Self::can_term_produce_output_without_infoset(
                            m,
                            schema,
                            depth.saturating_add(1),
                        )
                    }),
                    XsdType::InlineChoice(choice) => choice.options.iter().any(|o| {
                        Self::can_term_produce_output_without_infoset(
                            o,
                            schema,
                            depth.saturating_add(1),
                        )
                    }),
                    XsdType::Complex(qname) => {
                        if let Some((_, ct)) = schema.find_named_complex_type_by_local(&qname.local_name) {
                            match ct {
                                XsdType::InlineSequence(seq) => seq.members.iter().all(|m| {
                                    Self::can_term_produce_output_without_infoset(
                                        m,
                                        schema,
                                        depth.saturating_add(1),
                                    )
                                }),
                                XsdType::InlineChoice(choice) => choice.options.iter().any(|o| {
                                    Self::can_term_produce_output_without_infoset(
                                        o,
                                        schema,
                                        depth.saturating_add(1),
                                    )
                                }),
                                _ => false,
                            }
                        } else {
                            false
                        }
                    }
                    XsdType::Simple(_) | XsdType::EmptyComplex => false,
                }
            }
            XsdTerm::Sequence(seq) => seq.members.iter().all(|m| {
                Self::can_term_produce_output_without_infoset(m, schema, depth.saturating_add(1))
            }),
            XsdTerm::Choice(choice) => choice.options.iter().any(|o| {
                Self::can_term_produce_output_without_infoset(o, schema, depth.saturating_add(1))
            }),
            XsdTerm::GroupRef(g_qname, _) => {
                if let Some((_, g_seq)) = schema.find_named_group_by_local(&g_qname.local_name) {
                    g_seq.members.iter().all(|m| {
                        Self::can_term_produce_output_without_infoset(
                            m,
                            schema,
                            depth.saturating_add(1),
                        )
                    })
                } else {
                    false
                }
            }
        }
    }

    /// Detects circular `hiddenGroupRef` group dependencies before element defaultability checks run.
    pub(crate) fn check_hidden_group_cycles(
        members: &[XsdTerm],
        schema: &XsdSchema,
        visiting: &mut Vec<(Option<String>, String)>,
    ) -> DFDLResult<()> {
        for member in members {
            match member {
                XsdTerm::Element(elem) => match &elem.elem_type {
                    XsdType::InlineSequence(seq) => {
                        Self::check_hidden_group_cycles(&seq.members, schema, visiting)?;
                    }
                    XsdType::InlineChoice(choice) => {
                        Self::check_hidden_group_cycles(&choice.options, schema, visiting)?;
                    }
                    XsdType::Complex(qname) => {
                        let ct_ns = qname.namespace.as_deref().or_else(|| {
                            qname.prefix.as_deref().and_then(|pfx| {
                                elem.properties
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(p, _)| p == pfx)
                                    .map(|(_, uri)| uri.as_str())
                            })
                        });
                        if let Some((_, ct)) = schema.find_named_complex_type(ct_ns, &qname.local_name)
                        {
                            match ct {
                                XsdType::InlineSequence(seq) => {
                                    Self::check_hidden_group_cycles(
                                        &seq.members,
                                        schema,
                                        visiting,
                                    )?;
                                }
                                XsdType::InlineChoice(choice) => {
                                    Self::check_hidden_group_cycles(
                                        &choice.options,
                                        schema,
                                        visiting,
                                    )?;
                                }
                                _ => {}
                            }
                        }
                    }
                    XsdType::Simple(_) | XsdType::EmptyComplex => {}
                },
                XsdTerm::Sequence(seq) => {
                    Self::check_hidden_group_cycles(&seq.members, schema, visiting)?;
                }
                XsdTerm::Choice(choice) => {
                    Self::check_hidden_group_cycles(&choice.options, schema, visiting)?;
                }
                XsdTerm::GroupRef(g_qname, props) => {
                    if props.get_property("is_hidden_group").is_some()
                        || !visiting.is_empty()
                    {
                        let g_key = (
                            g_qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                            g_qname.local_name.clone(),
                        );
                        if visiting.iter().any(|g| g == &g_key) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Hidden group circular reference detected on group '{}'",
                                g_qname.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if let Some((_, g_seq)) = schema
                            .named_groups
                            .iter()
                            .find(|(n, _)| {
                                n.local_name == g_qname.local_name
                                    && n.namespace == g_qname.namespace
                            })
                        {
                            visiting.push(g_key);
                            Self::check_hidden_group_cycles(&g_seq.members, schema, visiting)?;
                            let _ = visiting.pop();
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn validate_hidden_group_elements(
        members: &[XsdTerm],
        schema: &XsdSchema,
        in_choice: bool,
        depth: usize,
    ) -> DFDLResult<()> {
        if depth >= 16 {
            return Ok(());
        }
        for member in members {
            match member {
                XsdTerm::Element(elem) => {
                    match &elem.elem_type {
                        XsdType::InlineSequence(seq) => {
                            Self::validate_hidden_group_elements(
                                &seq.members,
                                schema,
                                in_choice,
                                depth.saturating_add(1),
                            )?;
                        }
                        XsdType::InlineChoice(choice) => {
                            let can_produce = choice.options.iter().any(|opt| {
                                Self::can_term_produce_output_without_infoset(
                                    opt,
                                    schema,
                                    depth.saturating_add(1),
                                )
                            });
                            if !can_produce {
                                let first_name = choice
                                    .options
                                    .first()
                                    .map(|t| match t {
                                        XsdTerm::Element(e) => e.name.local_name.clone(),
                                        _ => elem.name.local_name.clone(),
                                    })
                                    .unwrap_or_else(|| elem.name.local_name.clone());
                                let msg = alloc::format!(
                                    "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                                    first_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        XsdType::Complex(qname) => {
                            if let Some((_, ct)) = schema.find_named_complex_type_by_local(&qname.local_name) {
                                match ct {
                                    XsdType::InlineSequence(seq) => {
                                        Self::validate_hidden_group_elements(
                                            &seq.members,
                                            schema,
                                            in_choice,
                                            depth.saturating_add(1),
                                        )?;
                                    }
                                    XsdType::InlineChoice(choice) => {
                                        let can_produce = choice.options.iter().any(|opt| {
                                            Self::can_term_produce_output_without_infoset(
                                                opt,
                                                schema,
                                                depth.saturating_add(1),
                                            )
                                        });
                                        if !can_produce {
                                            let first_name = choice
                                                .options
                                                .first()
                                                .map(|t| match t {
                                                    XsdTerm::Element(e) => e.name.local_name.clone(),
                                                    _ => elem.name.local_name.clone(),
                                                })
                                                .unwrap_or_else(|| elem.name.local_name.clone());
                                            let msg = alloc::format!(
                                                "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                                                first_name
                                            );
                                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        XsdType::Simple(_) | XsdType::EmptyComplex => {
                            let global_elem = schema
                                .top_level_elements
                                .iter()
                                .find(|e| e.name.local_name == elem.name.local_name);
                            let has_ovc = elem.properties.get_property("outputValueCalc").is_some()
                                || global_elem.is_some_and(|ge| ge.properties.get_property("outputValueCalc").is_some());
                            let is_defaultable = elem.default_value.is_some()
                                || elem.is_nillable
                                || global_elem.is_some_and(|ge| ge.default_value.is_some() || ge.is_nillable);
                            if elem.min_occurs > 0 && !has_ovc && !is_defaultable {
                                let group_kind = if in_choice { "hidden choice" } else { "hidden group" };
                                let msg = alloc::format!(
                                    "Schema Definition Error: Element(s) of hidden group must define dfdl:outputValueCalc, be defaultable, or be optional (Element '{}' in {} must be defaultable or define dfdl:outputValueCalc)",
                                    elem.name.local_name, group_kind
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
                XsdTerm::Sequence(seq) => {
                    Self::validate_hidden_group_elements(
                        &seq.members,
                        schema,
                        in_choice,
                        depth.saturating_add(1),
                    )?;
                }
                XsdTerm::Choice(choice) => {
                    let can_produce = choice.options.iter().any(|opt| {
                        Self::can_term_produce_output_without_infoset(
                            opt,
                            schema,
                            depth.saturating_add(1),
                        )
                    });
                    if !can_produce {
                        let first_name = choice
                            .options
                            .first()
                            .map(|t| match t {
                                XsdTerm::Element(e) => e.name.local_name.clone(),
                                _ => String::from("choice"),
                            })
                            .unwrap_or_else(|| String::from("choice"));
                        let msg = alloc::format!(
                            "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                            first_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                XsdTerm::GroupRef(g_qname, _) => {
                    if let Some((_, g_seq)) = schema.find_named_group_by_local(&g_qname.local_name) {
                        Self::validate_hidden_group_elements(
                            &g_seq.members,
                            schema,
                            in_choice,
                            depth.saturating_add(1),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }


}
