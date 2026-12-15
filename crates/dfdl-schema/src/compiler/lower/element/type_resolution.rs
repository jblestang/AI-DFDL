//! Element reference resolution, property store inheritance, and `prefixLengthType` resolution.
//!
//! Normative reference: [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099).

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::{
    BinaryNumberRep, LengthUnits, PrefixLengthDescriptor, Representation, TextJustification,
    TextPadKind,
};
use dfdl_core::types::QName;

use crate::compiler::lower::helpers::check_var_distinctness;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Intermediate result of resolving element references and property inheritance chains.
pub(super) struct ResolvedElementMeta<'a> {
    pub is_ref: bool,
    pub target_global: Option<&'a XsdElement>,
    pub ref_type: &'a XsdType,
    pub ref_default: Option<String>,
    pub is_nillable: bool,
    pub effective_props_ref: &'a PropertyStore,
    pub effective_elem_props: PropertyStore,
    pub effective_doc_format: Cow<'a, PropertyStore>,
    pub elem_has_direct_calendar_pattern: bool,
    pub warnings: Vec<String>,
}

impl SchemaCompiler<'_> {
    /// Resolves `xs:element/@ref`, warning escalations, base-type property inheritance, and escape schemes.
    pub(super) fn resolve_element_ref_and_props<'a>(
        &self,
        schema: &'a XsdSchema,
        elem: &'a XsdElement,
        parent_props: &PropertyStore,
    ) -> DFDLResult<ResolvedElementMeta<'a>> {
        let is_ref = elem.properties.meta().element_ref.is_some();
        let target_global = if is_ref {
            let found = schema.top_level_elements.iter().find(|g| {
                if g.name.local_name != elem.name.local_name {
                    return false;
                }
                match (&g.name.namespace, &elem.name.namespace) {
                    (Some(g_ns), Some(e_ns)) => g_ns == e_ns,
                    (None, None) => true,
                    _ => false,
                }
            });
            if found.is_none() {
                let ref_label = elem
                    .properties
                    .meta()
                    .element_ref
                    .as_deref()
                    .unwrap_or(elem.name.local_name.as_str());
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Unable to resolve element reference '{}'",
                        ref_label
                    ),
                ));
            }
            found
        } else {
            None
        };

        let is_nillable = target_global.map_or(elem.is_nillable, |g| g.is_nillable || elem.is_nillable);

        let (ref_type, ref_default) = if let Some(g) = target_global {
            (
                &g.elem_type,
                g.default_value
                    .clone()
                    .or_else(|| g.fixed_value.clone())
                    .or_else(|| elem.default_value.clone())
                    .or_else(|| elem.fixed_value.clone()),
            )
        } else {
            (
                &elem.elem_type,
                elem.default_value
                    .clone()
                    .or_else(|| elem.fixed_value.clone()),
            )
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
            if let Some(elem_ref) = elem.properties.meta().element_ref.as_deref() {
                if resolved_elem_props.get_property("ref") == Some(elem_ref) {
                    resolved_elem_props.remove_property("ref");
                }
            }
        }
        self.resolve_ref_formats(&mut resolved_elem_props, &schema.defined_formats)?;

        if let Some(g) = target_global {
            let mut g_props = g.properties.clone();
            self.resolve_ref_formats(&mut g_props, &schema.defined_formats)?;
            if is_ref {
                check_var_distinctness(&g_props, &resolved_elem_props)?;
                for binding in g_props.bindings() {
                    let key = &binding.key;
                    if key != "name"
                        && key != "type"
                        && key != "ref"
                        && resolved_elem_props.get_property(key).is_some()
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
            elem_direct_props.extend(&g_props);
            effective_elem_props.extend(&g_props);
        }
        elem_direct_props.extend(&resolved_elem_props);

        let elem_tag = if let Some(r) = elem.properties.meta().element_ref.as_deref() {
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
            if qname.local_name.contains(':') {
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName'",
                    type_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let ns_opt = if let Some(ref p) = qname.prefix {
                effective_props_ref
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(prefix, _)| prefix == p)
                    .map(|(_, uri)| uri.as_str())
            } else {
                qname.namespace.as_deref().or_else(|| {
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(prefix, _)| prefix.is_empty())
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
                        .rfind(|(prefix, _)| prefix == p)
                        .map(|(_, uri)| uri.as_str())
                } else {
                    qname.namespace.as_deref().or_else(|| {
                        effective_props_ref
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(prefix, _)| prefix.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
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
        let mut visited_st: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        while let Some((qname, ref_pfx)) = curr_st {
            curr_st = None;
            let found_st = schema.find_named_simple_type(qname.namespace.as_deref(), &qname.local_name);
            if let Some(st) = found_st {
                let st_key = (
                    st.name.namespace.as_deref().map(String::from),
                    st.name.local_name.clone(),
                );
                if !visited_st.insert(st_key) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Circular simpleType restriction detected for '{}'",
                            st.name.local_name
                        ),
                    ));
                }
                st_chain.push(st);
                st_ref_prefixes.push(ref_pfx);
                if let XsdType::Complex(ref base_q) = st.xsd_type {
                    let next_ns = if let Some(ref p) = base_q.prefix {
                        st.local_props
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(prefix, _)| prefix == p)
                            .map(|(_, uri)| uri.as_str())
                    } else {
                        base_q.namespace.as_deref().or_else(|| {
                            st.local_props
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(prefix, _)| prefix.is_empty())
                                .map(|(_, uri)| uri.as_str())
                        })
                    };
                    if schema.find_named_simple_type(next_ns, &base_q.local_name).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: SimpleType '{}' references unknown or non-simple base type '{}'",
                                st.name.local_name, base_q.local_name
                            ),
                        ));
                    }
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
                if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) {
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

            check_var_distinctness(&elem_direct_props, &resolved_st_local)?;
            for (prev_tag, prev_props) in &seen_st_props {
                check_var_distinctness(prev_props, &resolved_st_local)?;
                for binding in resolved_st_local.bindings() {
                    let k = &binding.key;
                    if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) {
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
            .get_property_or_alternative(PropertyKey::LayerTransform, PropertyKey::Layer)
        {
            let clean_layer = layer.trim();
            if clean_layer.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: layerTransform property cannot be empty",
                ));
            }
            if !self.is_known_layer(clean_layer) {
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

        let mut merged_doc_fmt = PropertyStore::new();
        if let Some(g) = target_global {
            if let Some(g_doc_fmt) = schema.doc_format_for(&g.properties, &PropertyStore::new()) {
                effective_elem_props.extend(g_doc_fmt);
                merged_doc_fmt.extend(g_doc_fmt);
            }
        }
        if let Some(fmt) = schema.doc_format_for(&elem.properties, parent_props) {
            effective_elem_props.extend(fmt);
            merged_doc_fmt.extend(fmt);
        }
        effective_elem_props.merge_parent(parent_props);
        let resolved_global_format: Cow<'a, PropertyStore> =
            if schema.global_format.get_property("ref").is_some() {
                let mut cloned = schema.global_format.clone();
                self.resolve_ref_formats(&mut cloned, &schema.defined_formats)?;
                Cow::Owned(cloned)
            } else {
                Cow::Borrowed(&schema.global_format)
            };
        let node_doc_key = effective_props_ref.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (node_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if is_root_doc {
            effective_elem_props.extend(resolved_global_format.as_ref());
        }
        // Sequence-specific properties (DFDL §7.1) do not apply to elements and must not be inherited
        effective_elem_props.remove_property("separator");
        effective_elem_props.remove_property("separatorPosition");
        effective_elem_props.remove_property("separatorSuppressionPolicy");
        effective_elem_props.remove_property("sequenceKind");
        if is_nillable {
            let _ = effective_elem_props.set_property("nillable", "true");
        }
        if is_root_doc {
            if effective_elem_props.get_property("initiator").is_none() {
                if let Some(init) = resolved_global_format.get_property("initiator") {
                    let _ = effective_elem_props.set_property("initiator", init);
                }
            }
            if effective_elem_props.get_property("terminator").is_none() {
                if let Some(term) = resolved_global_format.get_property("terminator") {
                    let _ = effective_elem_props.set_property("terminator", term);
                }
            }
        }
        self.resolve_escape_scheme_ref(&mut effective_elem_props, &schema.defined_escape_schemes)?;
        Self::validate_escape_delimiter_conflict(&effective_elem_props, parent_props)?;

        let elem_has_direct_calendar_pattern =
            elem_direct_props.get_property("calendarPattern").is_some();
        let effective_doc_format = if is_root_doc {
            resolved_global_format
        } else {
            Cow::Owned(merged_doc_fmt)
        };

        Ok(ResolvedElementMeta {
            is_ref,
            target_global,
            ref_type,
            ref_default,
            is_nillable,
            effective_props_ref,
            effective_elem_props,
            effective_doc_format,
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
        let mut visited_plts = Vec::new();
        self.resolve_prefix_length_descriptor_with_depth(
            schema,
            elem,
            effective_elem_props,
            resolved_global_format,
            0,
            &mut visited_plts,
        )
    }

    fn resolve_prefix_length_descriptor_with_depth(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        effective_elem_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        depth: usize,
        visited_plts: &mut Vec<(Option<String>, String)>,
    ) -> DFDLResult<Option<PrefixLengthDescriptor>> {
        if effective_elem_props.get_property("lengthKind") != Some("prefixed")
            || effective_elem_props.get_property("inputValueCalc").is_some()
        {
            return Ok(None);
        }
        let Some(plt) = effective_elem_props
            .get_property("prefixLengthType")
            .map(String::from)
        else {
            let msg = alloc::format!(
                "Schema Definition Error: Property dfdl:prefixLengthType is required when dfdl:lengthKind='prefixed' on element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        };
        {
            let parsed_plt = QName::parse(&plt);
            let clean_plt = parsed_plt.local_name.as_str();
            let plt_ns_opt = if let Some(ref p) = parsed_plt.prefix {
                let uri = effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, uri)| uri.as_str());
                if uri.is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undeclared namespace prefix '{}' in dfdl:prefixLengthType '{}'",
                        p, plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                uri
            } else {
                effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str())
                    .or_else(|| effective_elem_props.meta().target_ns.as_deref())
                    .or(elem.name.namespace.as_deref())
                    .or(schema.target_namespace.as_deref())
            };
            let plt_visit_key = (plt_ns_opt.map(String::from), String::from(clean_plt));
            if visited_plts.contains(&plt_visit_key) {
                let msg = alloc::format!(
                    "Schema Definition Error: Circular prefixLengthType reference '{}' on element '{}'",
                    plt, elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            visited_plts.push(plt_visit_key);
            let is_xsd_builtin_ns = plt_ns_opt == Some("http://www.w3.org/2001/XMLSchema");
            let is_builtin_int = |local: &str| {
                matches!(
                    local,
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
                )
            };
            let is_valid_int_simple = |prim: DfdlSimpleType| {
                matches!(
                    prim,
                    DfdlSimpleType::Byte
                        | DfdlSimpleType::UnsignedByte
                        | DfdlSimpleType::Short
                        | DfdlSimpleType::UnsignedShort
                        | DfdlSimpleType::Int
                        | DfdlSimpleType::UnsignedInt
                        | DfdlSimpleType::Long
                        | DfdlSimpleType::UnsignedLong
                        | DfdlSimpleType::Decimal
                        | DfdlSimpleType::Integer
                        | DfdlSimpleType::NonNegativeInteger
                )
            };
            let plt_st_opt = if is_xsd_builtin_ns {
                None
            } else {
                schema
                    .find_named_simple_type(plt_ns_opt, &parsed_plt.local_name)
                    .or_else(|| {
                        if parsed_plt.prefix.is_none() {
                            schema.find_named_simple_type_by_local(&parsed_plt.local_name)
                        } else {
                            None
                        }
                    })
            };
            if (is_xsd_builtin_ns && !is_builtin_int(&parsed_plt.local_name))
                || (!is_xsd_builtin_ns && plt_st_opt.is_none())
            {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                    plt
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(first_plt_st) = plt_st_opt {
                let mut merged_chain_props = PropertyStore::new();
                let mut merged_chain_local_props = PropertyStore::new();
                let mut visited = alloc::collections::BTreeSet::new();
                let mut seen_chain_levels: Vec<(String, PropertyStore)> = Vec::new();
                let mut curr_st = first_plt_st;
                let st_type: XsdType;
                loop {
                    let visit_key = (
                        curr_st.name.namespace.as_deref(),
                        curr_st.name.local_name.as_str(),
                    );
                    if !visited.insert(visit_key) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Circular simpleType derivation in dfdl:prefixLengthType '{}'",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    let mut simple_type_props = curr_st.local_props.clone();
                    self.resolve_ref_formats(&mut simple_type_props, &schema.defined_formats)?;
                    for (prev_name, prev_props) in &seen_chain_levels {
                        for b in simple_type_props.bindings() {
                            let k = b.key.as_str();
                            if matches!(
                                k,
                                "ref"
                                    | "name"
                                    | "type"
                                    | "minInclusive"
                                    | "maxInclusive"
                                    | "minExclusive"
                                    | "maxExclusive"
                                    | "pattern"
                                    | "enumeration"
                                    | "minLength"
                                    | "maxLength"
                                    | "totalDigits"
                                    | "fractionDigits"
                                    | "xsdLength"
                            ) {
                                continue;
                            }
                            if prev_props.get_property(k).is_some() {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Overlapping properties in dfdl:prefixLengthType '{}': {} overlaps between {} and {}",
                                    plt, k, prev_name, curr_st.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                    seen_chain_levels.push((curr_st.name.local_name.clone(), simple_type_props.clone()));
                    if simple_type_props.has_asserts() || simple_type_props.discriminator_count > 0 {
                        let msg = alloc::format!(
                            "Schema Definition Error: prefixLengthType '{}' specifies one or more statement annotations: dfdl:assert",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if simple_type_props.get_property("inputValueCalc").is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if !simple_type_props.set_variables().is_empty()
                        || !simple_type_props.new_variable_instances().is_empty()
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot contain dfdl:setVariable or dfdl:newVariableInstance annotations",
                            plt
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    merged_chain_local_props.extend(&simple_type_props);
                    let mut step_eff = curr_st.effective_props.clone();
                    self.resolve_ref_formats(&mut step_eff, &schema.defined_formats)?;
                    merged_chain_props.extend(&step_eff);
                    match &curr_st.xsd_type {
                        XsdType::Simple(prim) => {
                            if simple_type_props.meta().xsd_raw_type.as_deref() == Some("decimal") {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' has type xs:decimal which is not a subtype of xs:integer",
                                    plt
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            if !is_valid_int_simple(*prim) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                                    plt
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            st_type = XsdType::Simple(*prim);
                            break;
                        }
                        XsdType::Complex(base_q) => {
                            let next_ns = if let Some(ref p) = base_q.prefix {
                                curr_st
                                    .effective_props
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(pfx, _)| pfx == p)
                                    .map(|(_, uri)| uri.as_str())
                            } else {
                                curr_st
                                    .local_props
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(pfx, _)| pfx.is_empty())
                                    .map(|(_, uri)| uri.as_str())
                                    .or(curr_st.name.namespace.as_deref())
                                    .or(schema.target_namespace.as_deref())
                            };
                            let next_st_opt = schema
                                .find_named_simple_type(next_ns, &base_q.local_name)
                                .or_else(|| {
                                    if base_q.prefix.is_none() {
                                        schema.find_named_simple_type_by_local(&base_q.local_name)
                                    } else {
                                        None
                                    }
                                });
                            if let Some(next_st) = next_st_opt {
                                curr_st = next_st;
                            } else {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' references unknown base simpleType '{}'",
                                    plt, base_q.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        _ => {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                                plt
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
                let simple_type_props = &merged_chain_local_props;
                let st_type = &st_type;
                let mut resolved_st = merged_chain_props;
                if let Some(st_doc_fmt) =
                    schema.doc_format_for(&first_plt_st.local_props, &PropertyStore::new())
                {
                    resolved_st.extend(st_doc_fmt);
                } else if first_plt_st
                    .local_props
                    .meta()
                    .doc_key
                    .as_deref()
                    .is_none_or(|k| schema.root_doc_key.as_deref() == Some(k))
                {
                    resolved_st.extend(resolved_global_format);
                }
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                if matches!(len_kind, "delimited" | "endOfParent" | "pattern") {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:lengthKind='{}'",
                        plt, len_kind
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if len_kind == "prefixed" && depth >= 1 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Nested dfdl:lengthKind=\"prefixed\" is not supported for prefixLengthType '{}'",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if len_kind == "explicit" && resolved_st.get_property("length").is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' with dfdl:lengthKind='explicit' must define dfdl:length",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(len_expr) = resolved_st.get_property("length") {
                    match dfdl_core::expr::PropertySyntax::parse(len_expr) {
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:length as an expression",
                                plt
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        dfdl_core::expr::PropertySyntax::Literal(_) => {}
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
                if simple_type_props.get_property("inputValueCalc").is_some()
                    || resolved_st.get_property("inputValueCalc").is_some()
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if simple_type_props
                    .get_property_or_inherited(PropertyKey::Initiator, Some(&resolved_st))
                    .is_some_and(|v| !v.is_empty())
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:initiator",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if simple_type_props
                    .get_property_or_inherited(PropertyKey::Terminator, Some(&resolved_st))
                    .is_some_and(|v| !v.is_empty())
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:terminator",
                        plt
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(align_v) = simple_type_props
                    .get_property_or_inherited(PropertyKey::Alignment, Some(&resolved_st))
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
                    .get_property_or_inherited(PropertyKey::LeadingSkip, Some(&resolved_st))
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
                    .get_property_or_inherited(PropertyKey::TrailingSkip, Some(&resolved_st))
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
                            | DfdlSimpleType::Decimal
                            | DfdlSimpleType::Integer
                            | DfdlSimpleType::NonNegativeInteger => {
                                Some(if units == "bits" { 64 } else { 8 })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    simple_type_props
                        .get_property_or_alternative("totalDigits", "maxLength")
                        .and_then(|s| s.parse::<usize>().ok())
                };
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                let nested_descriptor: Option<Box<PrefixLengthDescriptor>> =
                    if len_kind == "prefixed" {
                        let mut nested_props = resolved_st.clone();
                        nested_props.add_namespaces(first_plt_st.local_props.in_scope_namespaces());
                        self.resolve_prefix_length_descriptor_with_depth(
                            schema,
                            elem,
                            &nested_props,
                            resolved_global_format,
                            depth.saturating_add(1),
                            visited_plts,
                        )?
                        .map(Box::new)
                    } else {
                        None
                    };
                // If length is explicitly specified on the simpleType, take it into account for bounds validation.
                let effective_len = if len_kind == "explicit" || len.is_some() {
                    len.map(alloc::string::ToString::to_string)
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
                Ok(Some(build_prefix_length_descriptor_from_store(
                    clean_plt,
                    simple_type_props,
                    &resolved_st,
                    st_type,
                    effective_len.as_deref(),
                    (rep, units, bin_num_rep),
                    nested_descriptor,
                )))
            } else {
                build_builtin_prefix_length_descriptor(
                    clean_plt,
                    &plt,
                    &elem.name.local_name,
                    effective_elem_props,
                    resolved_global_format,
                )
                .map(Some)
            }
        }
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
        if let Some(member_types) = store.meta().union_member_types.as_deref() {
            for token in member_types.split_whitespace() {
                let parsed = QName::parse(token);
                let resolved_ns = parsed.prefix.as_deref().and_then(|p| {
                    ns_bindings
                        .iter()
                        .chain(store.in_scope_namespaces().iter())
                        .rfind(|(pfx, _)| pfx == p)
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
                        || st.local_props.meta().union_member_types.is_some()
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
                            ns_bindings
                                .iter()
                                .chain(st.local_props.in_scope_namespaces().iter())
                                .rfind(|(pfx, _)| pfx == p)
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

/// Assembles a [`PrefixLengthDescriptor`] from a resolved named `<xs:simpleType>` definition.
fn build_prefix_length_descriptor_from_store(
    clean_plt: &str,
    simple_type_props: &PropertyStore,
    resolved_st: &PropertyStore,
    st_type: &XsdType,
    effective_len: Option<&str>,
    (rep, units, bin_num_rep): (&str, &str, &str),
    nested: Option<Box<PrefixLengthDescriptor>>,
) -> PrefixLengthDescriptor {
    let min_inclusive = simple_type_props
        .get_property("minInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    let max_inclusive = simple_type_props
        .get_property("maxInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    let pad_char = resolved_st
        .get_property_or_alternative(PropertyKey::TextNumberPadCharacter, "textPadChar")
        .and_then(|s| {
            dfdl_core::expr::properties::decode_dfdl_character_entities(s)
                .chars()
                .next()
        });
    let parsed_len = effective_len.and_then(|s| s.parse::<usize>().ok());
    let length_units = match units {
        "bits" => LengthUnits::Bits,
        "characters" => LengthUnits::Characters,
        _ => LengthUnits::Bytes,
    };
    let representation = if rep == "text" {
        Representation::Text
    } else {
        Representation::Binary
    };
    let is_signed = matches!(
        st_type,
        XsdType::Simple(
            DfdlSimpleType::Byte
                | DfdlSimpleType::Short
                | DfdlSimpleType::Int
                | DfdlSimpleType::Long
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
        )
    );
    let encoding = simple_type_props
        .get_property("encoding")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(dfdl_core::encoding::EncodingKind::parse_name)
        .filter(|k| !matches!(k, dfdl_core::encoding::EncodingKind::Custom(_)));
    let byte_order = simple_type_props
        .get_property("byteOrder")
        .and_then(|s| match s.trim() {
            "bigEndian" => Some(dfdl_core::io::traits::ByteOrder::BigEndian),
            "littleEndian" => Some(dfdl_core::io::traits::ByteOrder::LittleEndian),
            _ => None,
        });
    let bit_order = simple_type_props
        .get_property("bitOrder")
        .and_then(|s| match s.trim() {
            "mostSignificantBitFirst" => Some(dfdl_core::io::traits::BitOrder::MostSignificantBitFirst),
            "leastSignificantBitFirst" => {
                Some(dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst)
            }
            _ => None,
        });
    let text_pad_kind = resolved_st.get_property("textPadKind").and_then(|s| match s.trim() {
        "padChar" => Some(TextPadKind::PadChar),
        "none" => Some(TextPadKind::None),
        _ => None,
    });
    let text_number_justification = resolved_st
        .get_property("textNumberJustification")
        .and_then(|s| match s.trim() {
            "left" => Some(TextJustification::Left),
            "right" => Some(TextJustification::Right),
            "center" => Some(TextJustification::Center),
            _ => None,
        });
    let text_number_pattern = resolved_st
        .get_property("textNumberPattern")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(String::from);
    let text_standard_base = resolved_st
        .get_property("textStandardBase")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|b| matches!(b, 2 | 8 | 10 | 16));
    let binary_number_rep = match bin_num_rep.trim() {
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        _ => BinaryNumberRep::Binary,
    };
    let binary_packed_sign_codes = resolved_st
        .get_property("binaryPackedSignCodes")
        .map(String::from);
    let fill_byte = resolved_st.get_property("fillByte").and_then(|fb| {
        let trimmed = fb.trim();
        if let Some(hex_digits) = trimmed
            .strip_prefix("%#r")
            .and_then(|rest| rest.strip_suffix(';'))
            .filter(|h| h.len() == 2)
        {
            u8::from_str_radix(hex_digits, 16).ok()
        } else {
            let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(fb);
            let mut chars = decoded.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => u8::try_from(ch as u32).ok(),
                _ => None,
            }
        }
    });
    PrefixLengthDescriptor {
        name: String::from(clean_plt),
        representation,
        length: parsed_len,
        length_units,
        min_inclusive,
        max_inclusive,
        pad_char,
        is_signed,
        encoding,
        byte_order,
        bit_order,
        text_pad_kind,
        text_number_justification,
        text_number_pattern,
        text_standard_base,
        binary_number_rep,
        binary_packed_sign_codes,
        fill_byte,
        prefix_includes_prefix_length: resolved_st.get_property("prefixIncludesPrefixLength")
            == Some("yes"),
        nested,
    }
}

/// Assembles a default [`PrefixLengthDescriptor`] for a built-in XSD `prefixLengthType`.
fn build_builtin_prefix_length_descriptor(
    clean_plt: &str,
    plt: &str,
    elem_name: &str,
    effective_elem_props: &PropertyStore,
    resolved_global_format: &PropertyStore,
) -> DFDLResult<PrefixLengthDescriptor> {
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
    if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
        let elem_units = effective_elem_props
            .get_property("lengthUnits")
            .unwrap_or("bytes");
        if elem_units != units {
            let msg = alloc::format!(
                "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
                plt, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    let len = if units == "bits" {
        default_byte_len.saturating_mul(8)
    } else {
        default_byte_len
    };
    let length_units = match units {
        "bits" => LengthUnits::Bits,
        "characters" => LengthUnits::Characters,
        _ => LengthUnits::Bytes,
    };
    let representation = if rep == "text" {
        Representation::Text
    } else {
        Representation::Binary
    };
    let is_signed = matches!(
        clean_plt,
        "byte" | "short" | "int" | "long" | "integer" | "decimal"
    );
    Ok(PrefixLengthDescriptor {
        name: String::from(clean_plt),
        representation,
        length: Some(len),
        length_units,
        min_inclusive: None,
        max_inclusive: None,
        pad_char: None,
        is_signed,
        encoding: None,
        byte_order: None,
        bit_order: None,
        text_pad_kind: None,
        text_number_justification: None,
        text_number_pattern: None,
        text_standard_base: None,
        binary_number_rep: BinaryNumberRep::Binary,
        binary_packed_sign_codes: None,
        fill_byte: None,
        prefix_includes_prefix_length: false,
        nested: None,
    })
}
