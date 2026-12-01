//! Element reference resolution, property store inheritance, and `prefixLengthType` resolution.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::{LengthUnits, PrefixLengthDescriptor, Representation};
use dfdl_core::types::QName;

use crate::compiler::lower::helpers::is_known_layer;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Intermediate result of resolving element references and property inheritance chains.
pub(super) struct ResolvedElementMeta<'a> {
    pub is_ref: bool,
    pub target_global: Option<&'a XsdElement>,
    pub ref_type: &'a XsdType,
    pub ref_default: Option<String>,
    pub effective_props_ref: &'a PropertyStore,
    pub effective_elem_props: PropertyStore,
    pub resolved_global_format: Cow<'a, PropertyStore>,
    pub elem_has_direct_calendar_pattern: bool,
    pub warnings: Vec<String>,
}

impl SchemaCompiler {
    /// Resolves `xs:element/@ref`, warning escalations, base-type property inheritance, and escape schemes.
    pub(super) fn resolve_element_ref_and_props<'a>(
        &self,
        schema: &'a XsdSchema,
        elem: &'a XsdElement,
        parent_props: &PropertyStore,
    ) -> DFDLResult<ResolvedElementMeta<'a>> {
        let is_ref = elem.properties.get_property("__dfdl_element_ref").is_some();
        let target_global = if is_ref {
            schema
                .top_level_elements
                .iter()
                .find(|g| {
                    if g.name.local_name != elem.name.local_name {
                        return false;
                    }
                    if let (Some(ref g_ns), Some(ref e_ns)) = (&g.name.namespace, &elem.name.namespace) {
                        g_ns == e_ns
                    } else if let (Some(ref g_p), Some(ref e_p)) = (&g.name.prefix, &elem.name.prefix) {
                        g_p == e_p
                    } else {
                        elem.name.namespace.is_none()
                    }
                })
                .or_else(|| {
                    schema
                        .top_level_elements
                        .iter()
                        .find(|g| g.name.local_name == elem.name.local_name)
                })
        } else {
            None
        };

        let (ref_type, ref_default) = if let Some(g) = target_global {
            (
                &g.elem_type,
                g.default_value
                    .clone()
                    .or_else(|| elem.default_value.clone()),
            )
        } else {
            (&elem.elem_type, elem.default_value.clone())
        };

        let effective_props_ref = if let Some(g) = target_global {
            &g.properties
        } else {
            &elem.properties
        };
        let init_scope = PropertyScope::root(parent_props);
        let ref_scope = init_scope.child(effective_props_ref);
        let mut warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(effective_props_ref, &ref_scope, &mut warnings)?;

        let mut effective_elem_props = PropertyStore::new();
        let mut elem_direct_props = PropertyStore::new();
        let mut resolved_elem_props = elem.properties.clone();
        if is_ref {
            if let Some(elem_ref) = elem.properties.get_property("__dfdl_element_ref") {
                if resolved_elem_props.get_property("ref") == Some(elem_ref) {
                    resolved_elem_props.remove_property("ref");
                }
            }
        }
        self.resolve_ref_formats(&mut resolved_elem_props, &schema.defined_formats)?;

        if let Some(g) = target_global {
            if is_ref {
                for binding in g.properties.bindings() {
                    let key = &binding.key;
                    if key != "name"
                        && key != "type"
                        && key != "ref"
                        && !key.starts_with("__dfdl_")
                        && elem.properties.get_property(key).is_some()
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: Overlap is not allowed between element reference and element declaration for property '{}' on element '{}'",
                            key, elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
            if g.properties.get_property("choiceBranchKey").is_some()
                || g.properties.get_property("choiceBranchKeyRanges").is_some()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on a global element declaration",
                ));
            }
            let mut g_props = g.properties.clone();
            self.resolve_ref_formats(&mut g_props, &schema.defined_formats)?;
            elem_direct_props.extend(&g_props);
            effective_elem_props.extend(&g_props);
        }
        elem_direct_props.extend(&resolved_elem_props);

        let elem_tag = if let Some(r) = elem.properties.get_property("__dfdl_element_ref") {
            String::from(r)
        } else if let Some(g) = target_global {
            if let Some(ref p) = g.name.prefix {
                alloc::format!("{}:{}", p, g.name.local_name)
            } else {
                g.name.local_name.clone()
            }
        } else if let Some(ref p) = elem.name.prefix {
            alloc::format!("{}:{}", p, elem.name.local_name)
        } else {
            elem.name.local_name.clone()
        };

        let mut seen_st_props: Vec<(String, PropertyStore)> = Vec::new();

        let mut st_chain: Vec<&crate::xsd_ast::XsdNamedSimpleType> = Vec::new();
        if let XsdType::Complex(ref qname) = ref_type {
            let ns_opt = if let Some(ref p) = qname.prefix {
                effective_props_ref
                    .in_scope_namespaces()
                    .iter()
                    .find(|(prefix, _)| prefix == p)
                    .map(|(_, uri)| uri.as_str())
            } else {
                qname.namespace.as_deref().or_else(|| {
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .find(|(prefix, _)| prefix.is_empty())
                        .map(|(_, uri)| uri.as_str())
                })
            };
            if ns_opt == Some("http://www.w3.org/2001/XMLSchema") {
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Error resolving component '{}' (No type definition found for '{}')",
                    type_str,
                    type_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }

            let is_st = schema
                .find_named_simple_type(ns_opt, &qname.local_name)
                .is_some();

            let is_ct = schema
                .find_named_complex_type(ns_opt, &qname.local_name)
                .is_some();

            if !is_st && !is_ct {
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                let msg = alloc::format!(
                    "Schema Definition Error: No type definition found for '{}'",
                    type_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        let mut curr_st: Option<(QName, Option<String>)> = match ref_type {
            XsdType::Complex(qname) => {
                let resolved_ns = if let Some(ref p) = qname.prefix {
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .find(|(prefix, _)| prefix == p)
                        .map(|(_, uri)| uri.as_str())
                } else {
                    None
                };
                let resolved_q = match resolved_ns {
                    Some(ns) => QName::with_namespace(ns, &qname.local_name, qname.prefix.as_deref()),
                    None => qname.clone(),
                };
                Some((resolved_q, qname.prefix.clone()))
            }
            _ => None,
        };
        let mut st_ref_prefixes: Vec<Option<String>> = Vec::new();
        while let Some((qname, ref_pfx)) = curr_st {
            curr_st = None;
            let found_st = schema.find_named_simple_type(qname.namespace.as_deref(), &qname.local_name);
            if let Some(st) = found_st {
                st_chain.push(st);
                st_ref_prefixes.push(ref_pfx);
                if let XsdType::Complex(ref base_q) = st.xsd_type {
                    let next_ns = if let Some(ref p) = base_q.prefix {
                        effective_props_ref
                            .in_scope_namespaces()
                            .iter()
                            .find(|(prefix, _)| prefix == p)
                            .map(|(_, uri)| uri.as_str())
                    } else {
                        None
                    };
                    let next_q = match next_ns {
                        Some(ns) => QName::with_namespace(ns, &base_q.local_name, base_q.prefix.as_deref()),
                        None => base_q.clone(),
                    };
                    curr_st = Some((next_q, base_q.prefix.clone()));
                }
            }
        }

        let is_xsd_facet = |k: &str| {
            matches!(
                k,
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
                    | "xsdLength"
            )
        };

        for (st_idx, st) in st_chain.iter().enumerate() {
            let mut resolved_st_local = st.local_props.clone();
            self.resolve_ref_formats(&mut resolved_st_local, &schema.defined_formats)?;

            let eff_prefix = st
                .name
                .prefix
                .as_deref()
                .or_else(|| st_ref_prefixes.get(st_idx).and_then(|o| o.as_deref()));
            let st_tag = if let Some(p) = eff_prefix {
                alloc::format!("{}:{}", p, st.name.local_name)
            } else {
                st.name.local_name.clone()
            };

            let elem_enums: Vec<&str> = elem_direct_props
                .bindings()
                .iter()
                .filter(|b| b.key == "enumeration")
                .map(|b| b.value.as_str())
                .collect();
            if !elem_enums.is_empty() {
                let base_enums: Vec<&str> = st
                    .local_props
                    .bindings()
                    .iter()
                    .filter(|b| b.key == "enumeration")
                    .map(|b| b.value.as_str())
                    .collect();
                if !base_enums.is_empty() {
                    for val in &elem_enums {
                        if !base_enums.contains(val) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Local enumerations must be a subset of base enumerations. Value '{}' on element '{}' is not present in base type '{}'",
                                val, elem_tag, st_tag
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }

            if let (Some(elem_len), Some(st_len)) = (
                elem_direct_props.get_property("xsdLength"),
                resolved_st_local.get_property("xsdLength"),
            ) {
                if elem_len != st_len {
                    let msg = alloc::format!(
                        "Schema Definition Error: length-valid-restriction: The value of length ('{}') must be = the value of that of the base type ('{}')",
                        elem_len, st_len
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }

            for (_, prev_props) in &seen_st_props {
                if let (Some(prev_len), Some(st_len)) = (
                    prev_props.get_property("xsdLength"),
                    resolved_st_local.get_property("xsdLength"),
                ) {
                    if prev_len != st_len {
                        let msg = alloc::format!(
                            "Schema Definition Error: length-valid-restriction: The value of length ('{}') must be = the value of that of the base type ('{}')",
                            prev_len, st_len
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }

            for binding in resolved_st_local.bindings() {
                let k = &binding.key;
                if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) || k.starts_with("__dfdl_") {
                    continue;
                }
                if elem_direct_props.get_property(k).is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Overlapping properties: {} overlaps between {} and {}.",
                        k, elem_tag, st_tag
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }

            for (prev_tag, prev_props) in &seen_st_props {
                for binding in resolved_st_local.bindings() {
                    let k = &binding.key;
                    if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) || k.starts_with("__dfdl_") {
                        continue;
                    }
                    if prev_props.get_property(k).is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: Overlapping properties: {} overlaps between {} and {}.",
                            k, prev_tag, st_tag
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }

            seen_st_props.push((st_tag, resolved_st_local.clone()));
            effective_elem_props.extend_excluding(&resolved_st_local, &elem_direct_props);
        }

        // Apply defaults from innermost base type outward per DFDL §5.1:
        for st in st_chain.iter().rev() {
            let mut resolved_st_eff = st.effective_props.clone();
            self.resolve_ref_formats(&mut resolved_st_eff, &schema.defined_formats)?;
            for binding in resolved_st_eff.bindings() {
                if elem_direct_props.get_property(&binding.key).is_none()
                    && effective_elem_props.get_property(&binding.key).is_none()
                {
                    let _ = effective_elem_props.set_property(&binding.key, &binding.value);
                }
            }
        }
        effective_elem_props.extend(&resolved_elem_props);
        let resolved_union = Self::collect_union_members(
            schema,
            &effective_elem_props,
            effective_props_ref.in_scope_namespaces(),
            0,
        );
        if !resolved_union.is_empty() {
            effective_elem_props.set_union_members(resolved_union);
        }
        effective_elem_props.validate_property_entities().map_err(|e| {
            let msg = e.to_string();
            if msg.contains(&elem.name.local_name) {
                e
            } else {
                DFDLError::new(e.kind, &alloc::format!("{} on element '{}'", msg, elem.name.local_name))
            }
        })?;
        Self::validate_term_assertions(&effective_elem_props).map_err(|e| {
            let msg = e.to_string();
            if msg.contains(&elem.name.local_name) {
                e
            } else {
                DFDLError::new(e.kind, &alloc::format!("{} on element '{}'", msg, elem.name.local_name))
            }
        })?;

        if let Some(policy) = effective_elem_props.get_property("parseUnparsePolicy") {
            if policy != "both" && policy != "parseOnly" && policy != "unparseOnly" {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid parseUnparsePolicy '{}'",
                        policy
                    ),
                ));
            }
        }

        if let Some(layer) = effective_elem_props
            .get_property("layerTransform")
            .or_else(|| effective_elem_props.get_property("layer"))
        {
            let clean_layer = layer.trim();
            if clean_layer.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: layerTransform property cannot be empty",
                ));
            }
            if !is_known_layer(clean_layer) {
                let msg = alloc::format!(
                    "Schema Definition Error: Unsupported layer transform '{}'",
                    clean_layer
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if effective_elem_props
            .get_property("inputValueCalc")
            .is_some()
            && effective_elem_props
                .get_property("outputValueCalc")
                .is_some()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
            ));
        }

        if effective_elem_props.get_property("maxInclusive").is_some()
            && effective_elem_props.get_property("maxExclusive").is_some()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: MaxInclusive and MaxExclusive cannot be specified for the same simple type",
            ));
        }

        if effective_elem_props.get_property("minInclusive").is_some()
            && effective_elem_props.get_property("minExclusive").is_some()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: MinInclusive and MinExclusive cannot be specified for the same simple type",
            ));
        }

        if let (Some(min_ex_str), Some(max_in_str)) = (
            effective_elem_props.get_property("minExclusive"),
            effective_elem_props.get_property("maxInclusive"),
        ) {
            if let (Ok(min_val), Ok(max_val)) =
                (min_ex_str.parse::<i128>(), max_in_str.parse::<i128>())
            {
                if min_val > max_val {
                    let msg = alloc::format!(
                        "Schema Definition Error: MinExclusive({}) must be less than or equal to MaxInclusive({})",
                        min_ex_str, max_in_str
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        if let (Some(min_in_str), Some(max_in_str)) = (
            effective_elem_props.get_property("minInclusive"),
            effective_elem_props.get_property("maxInclusive"),
        ) {
            if let (Ok(min_val), Ok(max_val)) =
                (min_in_str.parse::<i128>(), max_in_str.parse::<i128>())
            {
                if min_val > max_val {
                    let msg = alloc::format!(
                        "Schema Definition Error: MinInclusive({}) must be less than or equal to MaxInclusive({}) on element '{}'",
                        min_in_str, max_in_str, elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        let doc_fmt = schema.doc_format_for(&elem.properties, parent_props);
        if let Some(fmt) = doc_fmt {
            effective_elem_props.extend(fmt);
        }
        effective_elem_props.merge_parent(parent_props);
        if elem.properties.get_property("ignoreCase").is_none() {
            if let Some(parent_ign) = parent_props.get_property("ignoreCase") {
                let _ = effective_elem_props.set_property("ignoreCase", parent_ign);
            }
        }
        if elem.properties.get_property("encodingErrorPolicy").is_none() {
            if let Some(parent_eep) = parent_props.get_property("encodingErrorPolicy") {
                let _ = effective_elem_props.set_property("encodingErrorPolicy", parent_eep);
            }
        }
        let resolved_global_format: Cow<'a, PropertyStore> =
            if schema.global_format.get_property("ref").is_some() {
                let mut cloned = schema.global_format.clone();
                self.resolve_ref_formats(&mut cloned, &schema.defined_formats)?;
                Cow::Owned(cloned)
            } else {
                Cow::Borrowed(&schema.global_format)
            };
        let elem_doc_ns = elem
            .properties
            .get_property("__dfdl_target_ns")
            .or_else(|| parent_props.get_property("__dfdl_target_ns"));
        let root_doc_ns = schema.target_namespace.as_deref().unwrap_or("");
        let from_imported_doc_with_own_format = doc_fmt.is_some()
            && matches!(elem_doc_ns, Some(ns) if ns != root_doc_ns);
        let had_length_kind_before_root_global =
            effective_elem_props.get_property("lengthKind").is_some();
        effective_elem_props.extend(resolved_global_format.as_ref());
        if from_imported_doc_with_own_format && !had_length_kind_before_root_global {
            effective_elem_props.remove_property("lengthKind");
        }
        // Sequence-specific properties (DFDL §7.1) do not apply to elements and must not be inherited
        effective_elem_props.remove_property("separator");
        effective_elem_props.remove_property("separatorPosition");
        effective_elem_props.remove_property("separatorSuppressionPolicy");
        effective_elem_props.remove_property("sequenceKind");
        if elem.is_nillable {
            let _ = effective_elem_props.set_property("nillable", "true");
        }
        if effective_elem_props.get_property("initiator").is_none() {
            if let Some(init) = schema.global_format.get_property("initiator") {
                let _ = effective_elem_props.set_property("initiator", init);
            }
        }
        if effective_elem_props.get_property("terminator").is_none() {
            if let Some(term) = schema.global_format.get_property("terminator") {
                let _ = effective_elem_props.set_property("terminator", term);
            }
        }
        self.resolve_escape_scheme_ref(&mut effective_elem_props, &schema.defined_escape_schemes)?;
        Self::validate_escape_delimiter_conflict(&effective_elem_props, parent_props)?;

        let elem_has_direct_calendar_pattern =
            elem_direct_props.get_property("calendarPattern").is_some();

        Ok(ResolvedElementMeta {
            is_ref,
            target_global,
            ref_type,
            ref_default,
            effective_props_ref,
            effective_elem_props,
            resolved_global_format,
            elem_has_direct_calendar_pattern,
            warnings,
        })
    }

    /// Resolves an explicit `dfdl:prefixLengthType` into a compiled [`PrefixLengthDescriptor`].
    pub(super) fn resolve_prefix_length_descriptor(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        effective_elem_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
    ) -> DFDLResult<Option<PrefixLengthDescriptor>> {
        let mut direct_prefix_desc: Option<PrefixLengthDescriptor> = None;
        if let Some(plt) = effective_elem_props
            .get_property("prefixLengthType")
            .map(String::from)
        {
            let parsed_plt = QName::parse(&plt);
            let clean_plt = parsed_plt.local_name.as_str();
            let is_int_type = matches!(
                clean_plt,
                "byte"
                    | "unsignedByte"
                    | "short"
                    | "unsignedShort"
                    | "int"
                    | "unsignedInt"
                    | "long"
                    | "unsignedLong"
                    | "integer"
                    | "nonNegativeInteger"
            ) || schema.named_simple_types.iter().any(|st| {
                st.name.local_name == clean_plt
                    && matches!(
                        st.xsd_type,
                        XsdType::Simple(
                            DfdlSimpleType::Byte
                                | DfdlSimpleType::UnsignedByte
                                | DfdlSimpleType::Short
                                | DfdlSimpleType::UnsignedShort
                                | DfdlSimpleType::Int
                                | DfdlSimpleType::UnsignedInt
                                | DfdlSimpleType::Long
                                | DfdlSimpleType::UnsignedLong
                                | DfdlSimpleType::Decimal
                        )
                    )
            });
            if !is_int_type {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                    plt
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(plt_st) = schema.find_named_simple_type_by_local(clean_plt) {
                let simple_type_props = &plt_st.local_props;
                let st_type = &plt_st.xsd_type;
                if simple_type_props.get_property("__dfdl_xsd_raw_type") == Some("decimal") {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' has type xs:decimal which is not a subtype of xs:integer",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if simple_type_props.has_asserts() || simple_type_props.discriminator_count > 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: prefixLengthType '{}' specifies one or more statement annotations: dfdl:assert",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                let mut resolved_st = plt_st.effective_props.clone();
                self.resolve_ref_formats(&mut resolved_st, &schema.defined_formats)?;
                resolved_st.extend(resolved_global_format);
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                if matches!(len_kind, "delimited" | "endOfParent" | "pattern") {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:lengthKind='{}'",
                        plt, len_kind
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(len_expr) = resolved_st.get_property("length") {
                    if len_expr.trim().starts_with('{') && !len_expr.trim().starts_with("{{") {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:length as an expression",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                if simple_type_props.get_property("outputValueCalc").is_some()
                    || resolved_st.get_property("outputValueCalc").is_some()
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:outputValueCalc",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if simple_type_props
                    .get_property("initiator")
                    .or_else(|| plt_st.effective_props.get_property("initiator"))
                    .is_some_and(|v| !v.is_empty())
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:initiator",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if simple_type_props
                    .get_property("terminator")
                    .or_else(|| plt_st.effective_props.get_property("terminator"))
                    .is_some_and(|v| !v.is_empty())
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:terminator",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(align_v) = simple_type_props
                    .get_property("alignment")
                    .or_else(|| plt_st.effective_props.get_property("alignment"))
                {
                    if align_v != "1" && align_v != "implicit" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:alignment",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                if let Some(ls_v) = simple_type_props
                    .get_property("leadingSkip")
                    .or_else(|| plt_st.effective_props.get_property("leadingSkip"))
                {
                    if ls_v != "0" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:leadingSkip",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                if let Some(ts_v) = simple_type_props
                    .get_property("trailingSkip")
                    .or_else(|| plt_st.effective_props.get_property("trailingSkip"))
                {
                    if ts_v != "0" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:trailingSkip",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                let rep = resolved_st
                    .get_property("representation")
                    .unwrap_or("binary");
                let units = resolved_st
                    .get_property("lengthUnits")
                    .unwrap_or("bytes");
                if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
                    let elem_units = effective_elem_props
                        .get_property("lengthUnits")
                        .unwrap_or("bytes");
                    if elem_units != units {
                        let msg = alloc::format!(
                            "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
                            plt, elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                let len = resolved_st.get_property("length");
                let implicit_len = if rep == "binary" {
                    if let XsdType::Simple(st) = st_type {
                        match st {
                            DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => {
                                Some(if units == "bits" { 8 } else { 1 })
                            }
                            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                                Some(if units == "bits" { 16 } else { 2 })
                            }
                            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                                Some(if units == "bits" { 32 } else { 4 })
                            }
                            DfdlSimpleType::Long
                            | DfdlSimpleType::UnsignedLong
                            | DfdlSimpleType::Decimal => {
                                Some(if units == "bits" { 64 } else { 8 })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    simple_type_props
                        .get_property("totalDigits")
                        .or_else(|| simple_type_props.get_property("maxLength"))
                        .and_then(|s| s.parse::<usize>().ok())
                };
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                let mut nested_descriptor: Option<Box<PrefixLengthDescriptor>> = None;
                // If length is explicitly specified on the simpleType, take it into account for bounds validation.
                let effective_len = if len_kind == "explicit" || len.is_some() {
                    len.map(alloc::string::ToString::to_string)
                } else if len_kind == "prefixed" {
                    if let Some(nested_plt) = resolved_st.get_property("prefixLengthType") {
                        let nested_parsed = QName::parse(nested_plt);
                        let nested_clean_plt = nested_parsed.local_name.as_str();
                        if let Some(nested_st) = schema.find_named_simple_type_by_local(nested_clean_plt) {
                            let mut resolved_nested_st = nested_st.effective_props.clone();
                            self.resolve_ref_formats(&mut resolved_nested_st, &schema.defined_formats)?;
                            resolved_nested_st.extend(resolved_global_format);
                            let nested_len_kind = resolved_nested_st.get_property("lengthKind").unwrap_or("implicit");
                            if nested_len_kind == "prefixed" {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Nested dfdl:lengthKind=\"prefixed\" is not supported for prefixLengthType '{}'",
                                    clean_plt
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let n_rep = resolved_nested_st.get_property("representation").unwrap_or("binary");
                            let n_units = resolved_nested_st.get_property("lengthUnits").unwrap_or("bytes");
                            let n_len = resolved_nested_st.get_property("length").unwrap_or("1");
                            let n_min = nested_st.local_props.get_property("minInclusive").and_then(|s| s.parse::<i64>().ok());
                            let n_max = nested_st.local_props.get_property("maxInclusive").and_then(|s| s.parse::<i64>().ok());
                            let n_l_units = if n_units == "bits" {
                                LengthUnits::Bits
                            } else if n_units == "characters" {
                                LengthUnits::Characters
                            } else {
                                LengthUnits::Bytes
                            };
                            let n_representation = if n_rep == "text" {
                                Representation::Text
                            } else {
                                Representation::Binary
                            };
                            nested_descriptor = Some(Box::new(PrefixLengthDescriptor {
                                name: String::from(nested_clean_plt),
                                representation: n_representation,
                                length: n_len.parse().ok(),
                                length_units: n_l_units,
                                min_inclusive: n_min,
                                max_inclusive: n_max,
                                pad_char: None,
                                nested: None,
                            }));
                        }
                    }
                    None
                } else {
                    implicit_len.map(|n| alloc::string::ToString::to_string(&n))
                };
                let bin_num_rep = resolved_st
                    .get_property("binaryNumberRep")
                    .unwrap_or("binary");
                if rep == "binary" && bin_num_rep == "binary" {
                    if let Some(l_str) = effective_len.as_deref() {
                        if let Ok(explicit_len) = l_str.parse::<usize>() {
                            let bits = if units == "bits" {
                                explicit_len
                            } else {
                                explicit_len.saturating_mul(8)
                            };
                            if let XsdType::Simple(st) = st_type {
                                let (min_bits, max_bits) = match st {
                                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => (1, 8),
                                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => (1, 16),
                                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => (1, 32),
                                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => (1, 64),
                                    _ => (0, 0),
                                };
                                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} (prefixLengthType '{}' on element '{}')",
                                        bits,
                                        min_bits,
                                        max_bits,
                                        st,
                                        plt,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            }
                        }
                    }
                } else if rep == "text" {
                    let enc = resolved_st
                        .get_property("encoding")
                        .unwrap_or("UTF-8");
                    let unit_bits = dfdl_core::encoding::encoding_unit_bits(enc);
                    let align_str = resolved_st
                        .get_property("alignment")
                        .unwrap_or("1");
                    let align: usize = align_str.parse().unwrap_or(1);
                    let align_units = resolved_st
                        .get_property("alignmentUnits")
                        .unwrap_or("bytes");
                    let align_bits = if align_units == "bits" {
                        align
                    } else {
                        align.saturating_mul(8)
                    };
                    if unit_bits > 0 && align_bits.checked_rem(unit_bits) != Some(0) {
                        let msg = alloc::format!(
                            "Schema Definition Error: The alignment ({} bits) must be a multiple of the encoding character width ({} bits) for {}",
                            align_bits,
                            unit_bits,
                            enc
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                let min_inc = simple_type_props.get_property("minInclusive").and_then(|s| s.parse::<i64>().ok());
                let max_inc = simple_type_props.get_property("maxInclusive").and_then(|s| s.parse::<i64>().ok());
                let pad_char = resolved_st
                    .get_property("textNumberPadCharacter")
                    .or_else(|| resolved_st.get_property("textPadChar"))
                    .and_then(|s| {
                        dfdl_core::expr::properties::decode_dfdl_character_entities(s)
                            .chars()
                            .next()
                    });
                let parsed_len = effective_len.as_deref().and_then(|s| s.parse::<usize>().ok());
                let l_units = if units == "bits" {
                    LengthUnits::Bits
                } else if units == "characters" {
                    LengthUnits::Characters
                } else {
                    LengthUnits::Bytes
                };
                let representation = if rep == "text" {
                    Representation::Text
                } else {
                    Representation::Binary
                };
                direct_prefix_desc = Some(PrefixLengthDescriptor {
                    name: String::from(clean_plt),
                    representation,
                    length: parsed_len,
                    length_units: l_units,
                    min_inclusive: min_inc,
                    max_inclusive: max_inc,
                    pad_char,
                    nested: nested_descriptor,
                });
            } else {
                let default_byte_len: usize = match clean_plt {
                    "byte" | "unsignedByte" => 1,
                    "short" | "unsignedShort" => 2,
                    "int" | "unsignedInt" => 4,
                    "long" | "unsignedLong" | "integer" | "nonNegativeInteger" => 8,
                    _ => 2,
                };
                let rep = resolved_global_format
                    .get_property("representation")
                    .unwrap_or("binary");
                let units = resolved_global_format
                    .get_property("lengthUnits")
                    .unwrap_or("bytes");
                let len = if units == "bits" {
                    default_byte_len.saturating_mul(8)
                } else {
                    default_byte_len
                };
                let l_units = if units == "bits" {
                    LengthUnits::Bits
                } else if units == "characters" {
                    LengthUnits::Characters
                } else {
                    LengthUnits::Bytes
                };
                let representation = if rep == "text" {
                    Representation::Text
                } else {
                    Representation::Binary
                };
                direct_prefix_desc = Some(PrefixLengthDescriptor {
                    name: String::from(clean_plt),
                    representation,
                    length: Some(len),
                    length_units: l_units,
                    min_inclusive: None,
                    max_inclusive: None,
                    pad_char: None,
                    nested: None,
                });
            }
        }

        Ok(direct_prefix_desc)
    }

    /// Recursively collects XSD facet `PropertyStore`s for `xs:union` member simpleTypes.
    pub(super) fn collect_union_members(
        schema: &XsdSchema,
        store: &PropertyStore,
        ns_bindings: &[(String, String)],
        depth: usize,
    ) -> Vec<PropertyStore> {
        if depth >= 8 {
            return Vec::new();
        }
        let mut out: Vec<PropertyStore> = Vec::new();
        for inline_member in store.union_members() {
            let mut m = inline_member.clone();
            let sub = Self::collect_union_members(
                schema,
                &m,
                m.in_scope_namespaces(),
                depth.saturating_add(1),
            );
            if !sub.is_empty() {
                m.set_union_members(sub);
            }
            out.push(m);
        }
        if let Some(member_types) = store.get_property("__dfdl_union_member_types") {
            for token in member_types.split_whitespace() {
                let parsed = QName::parse(token);
                let resolved_ns = parsed.prefix.as_deref().and_then(|p| {
                    store
                        .in_scope_namespaces()
                        .iter()
                        .chain(ns_bindings.iter())
                        .find(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str())
                });
                let mut member_store = PropertyStore::new();
                let mut nested_union_stores: Vec<PropertyStore> = Vec::new();
                let mut curr_ns = resolved_ns;
                let mut curr_local = parsed.local_name.clone();
                let mut hops = 0usize;
                while hops < 16 {
                    hops = hops.saturating_add(1);
                    let Some(st) = schema.find_named_simple_type(curr_ns, &curr_local) else {
                        break;
                    };
                    member_store.extend(&st.local_props);
                    if !st.local_props.union_members().is_empty()
                        || st.local_props.get_property("__dfdl_union_member_types").is_some()
                    {
                        let resolved_sub = Self::collect_union_members(
                            schema,
                            &st.local_props,
                            st.local_props.in_scope_namespaces(),
                            depth.saturating_add(1),
                        );
                        nested_union_stores.extend(resolved_sub);
                    }
                    if let XsdType::Complex(ref base_q) = st.xsd_type {
                        curr_ns = base_q.prefix.as_deref().and_then(|p| {
                            st.local_props
                                .in_scope_namespaces()
                                .iter()
                                .chain(ns_bindings.iter())
                                .find(|(pfx, _)| pfx == p)
                                .map(|(_, uri)| uri.as_str())
                        });
                        curr_local = base_q.local_name.clone();
                    } else {
                        break;
                    }
                }
                if !nested_union_stores.is_empty() {
                    member_store.set_union_members(nested_union_stores);
                }
                if member_store.union_members().is_empty()
                    && !member_store.bindings().iter().any(|b| {
                        matches!(
                            b.key.as_str(),
                            "minInclusive"
                                | "maxInclusive"
                                | "minExclusive"
                                | "maxExclusive"
                                | "pattern"
                                | "enumeration"
                                | "minLength"
                                | "maxLength"
                                | "xsdLength"
                                | "totalDigits"
                                | "fractionDigits"
                        )
                    })
                {
                    continue;
                }
                out.push(member_store);
            }
        }
        out
    }
}
