//! Sequence, Choice, and Group lowering to CompiledSchema IR terms.
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192).

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledChoice, CompiledSequence, NodeId, TermKind,
};
use dfdl_core::types::QName;

use super::helpers::check_var_distinctness;
use super::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

/// Copies only structural context flags and outer namespace bindings from `parent_props`
/// onto a group's effective `PropertyStore` without leaking document-level format properties.
fn apply_structural_parent_props(effective_props: &mut PropertyStore, parent_props: &PropertyStore) {
    for meta_key in [
        "is_hidden",
        "is_hidden_group",
        "hidden",
        "hiddenGroupRef",
        "parseUnparsePolicy",
    ] {
        if effective_props.get_property(meta_key).is_none() {
            if let Some(val) = parent_props.get_property(meta_key) {
                let _ = effective_props.set_property(meta_key, val);
            }
        }
    }
    if !parent_props.in_scope_namespaces().is_empty() {
        let mut merged_ns = parent_props.in_scope_namespaces().to_vec();
        merged_ns.extend_from_slice(effective_props.in_scope_namespaces());
        effective_props.set_in_scope_namespaces(merged_ns);
    }
}

#[derive(PartialEq, Eq)]
enum MemberTypeSig {
    Simple(DfdlSimpleType),
    Named(Option<String>, String),
    InlineComplex(usize),
}

impl SchemaCompiler<'_> {
    /// Enforces W3C XSD 1.0 `cos-element-consistent` recursively across sequence/choice
    /// members (resolving element refs and flattening nested sequences/choices/group refs).
    pub(super) fn validate_cos_element_consistent(
        schema: &XsdSchema,
        terms: &[XsdTerm],
    ) -> DFDLResult<()> {
        fn resolve_type_ns<'n>(
            q: &'n QName,
            store: &'n PropertyStore,
        ) -> Option<&'n str> {
            if q.namespace.is_some() {
                return q.namespace.as_deref();
            }
            if let Some(ref p) = q.prefix {
                store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, u)| u.as_str())
            } else {
                store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, u)| u.as_str())
            }
        }

        // Resolve named xs:simpleType chains to their primitive DfdlSimpleType so compatible
        // simple-type restrictions (e.g. a restricted xs:string vs xs:string) match properly
        // while keeping distinct complex types and different primitive types distinct.
        fn resolve_named_simple_base(
            schema: &XsdSchema,
            ns: Option<&str>,
            local: &str,
        ) -> Option<DfdlSimpleType> {
            let mut cur_ns = ns.map(String::from);
            let mut cur_local = String::from(local);
            for _ in 0..32 {
                let st_def = schema.named_simple_types.iter().find(|st| {
                    st.name.local_name == cur_local
                        && st.name.namespace.as_deref() == cur_ns.as_deref()
                })?;
                match &st_def.xsd_type {
                    XsdType::Simple(st) => return Some(*st),
                    XsdType::Complex(next_q) => {
                        cur_ns = resolve_type_ns(next_q, &st_def.local_props).map(String::from);
                        cur_local = next_q.local_name.clone();
                    }
                    _ => return None,
                }
            }
            None
        }

        fn elem_sig(schema: &XsdSchema, elem: &XsdElement) -> MemberTypeSig {
            let target = if elem.properties.meta().element_ref.is_some() {
                schema
                    .top_level_elements
                    .iter()
                    .find(|g| g.name.local_name == elem.name.local_name && g.name.namespace == elem.name.namespace)
                    .unwrap_or(elem)
            } else {
                elem
            };
            match &target.elem_type {
                XsdType::Simple(st) => MemberTypeSig::Simple(*st),
                XsdType::Complex(qn) => {
                    let ns = resolve_type_ns(qn, &target.properties);
                    if let Some(st) = resolve_named_simple_base(schema, ns, &qn.local_name) {
                        MemberTypeSig::Simple(st)
                    } else {
                        MemberTypeSig::Named(ns.map(String::from), qn.local_name.clone())
                    }
                }
                XsdType::InlineSequence(_) | XsdType::InlineChoice(_) | XsdType::EmptyComplex => {
                    MemberTypeSig::InlineComplex(target as *const XsdElement as usize)
                }
            }
        }

        fn walk<'a>(
            schema: &'a XsdSchema,
            terms: &'a [XsdTerm],
            seen: &mut alloc::collections::BTreeMap<(Option<&'a str>, &'a str), MemberTypeSig>,
            visited_groups: &mut BTreeSet<(Option<String>, String)>,
        ) -> DFDLResult<()> {
            for term in terms {
                match term {
                    XsdTerm::Element(elem) => {
                        if let Some(raw_tn) = elem.type_name.as_deref() {
                            if raw_tn.matches(':').count() > 1 {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName'",
                                        raw_tn
                                    ),
                                ));
                            }
                        }
                        let key = (
                            elem.name.namespace.as_ref().map(|ns| ns.as_str()),
                            elem.name.local_name.as_str(),
                        );
                        let sig = elem_sig(schema, elem);
                        if let Some(prev_sig) = seen.get(&key) {
                            if prev_sig != &sig {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: Multiple elements with name '{}', with different types, appear in the model group",
                                        elem.name.local_name
                                    ),
                                ));
                            }
                        } else {
                            seen.insert(key, sig);
                        }
                    }
                    XsdTerm::Sequence(seq) => {
                        if seq.properties.get_property("hiddenGroupRef").is_none() {
                            walk(schema, &seq.members, seen, visited_groups)?;
                        }
                    }
                    XsdTerm::Choice(ch) => {
                        walk(schema, &ch.options, seen, visited_groups)?;
                    }
                    XsdTerm::GroupRef(qname, props) => {
                        if props.get_property("is_hidden_group").is_some() {
                            continue;
                        }
                        if let Some((_, g_seq)) = schema
                            .named_groups
                            .iter()
                            .find(|(n, _)| n.local_name == qname.local_name && n.namespace == qname.namespace)
                        {
                            let gkey = (
                                qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                                qname.local_name.clone(),
                            );
                            if visited_groups.insert(gkey.clone()) {
                                walk(schema, &g_seq.members, seen, visited_groups)?;
                                visited_groups.remove(&gkey);
                            }
                        }
                    }
                }
            }
            Ok(())
        }

        let mut seen = alloc::collections::BTreeMap::new();
        let mut visited_groups = BTreeSet::new();
        walk(schema, terms, &mut seen, &mut visited_groups)
    }

    /// Validates XSD `cos-element-consistent` on all `xs:choice` model groups across the schema
    /// (matching Xerces whole-schema UPA validation before root lowering).
    pub(super) fn validate_all_choices_cos_consistent(schema: &XsdSchema) -> DFDLResult<()> {
        fn scan_terms(schema: &XsdSchema, terms: &[XsdTerm]) -> DFDLResult<()> {
            for t in terms {
                match t {
                    XsdTerm::Element(el) => scan_type(schema, &el.elem_type)?,
                    XsdTerm::Sequence(s) => scan_terms(schema, &s.members)?,
                    XsdTerm::Choice(c) => {
                        SchemaCompiler::<'_>::validate_cos_element_consistent(schema, &c.options)?;
                        scan_terms(schema, &c.options)?;
                    }
                    XsdTerm::GroupRef(_, _) => {}
                }
            }
            Ok(())
        }
        fn scan_type(schema: &XsdSchema, ty: &XsdType) -> DFDLResult<()> {
            match ty {
                XsdType::InlineSequence(s) => scan_terms(schema, &s.members),
                XsdType::InlineChoice(c) => {
                    SchemaCompiler::<'_>::validate_cos_element_consistent(schema, &c.options)?;
                    scan_terms(schema, &c.options)
                }
                _ => Ok(()),
            }
        }
        for el in &schema.top_level_elements {
            scan_type(schema, &el.elem_type)?;
        }
        for (_, ct) in &schema.named_complex_types {
            scan_type(schema, ct)?;
        }
        for (_, grp) in &schema.named_groups {
            scan_terms(schema, &grp.members)?;
        }
        Ok(())
    }

    pub(in crate::compiler::lower) fn lower_sequence_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        seq: &XsdSequence,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        if depth >= 128 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
            ));
        }
        Self::validate_cos_element_consistent(schema, &seq.members)?;

        let mut effective_props = seq.properties.clone();
        seq.properties.validate_property_entities()?;
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        let seq_doc_key = seq.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (seq_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if let Some(fmt) = schema.doc_format_for(&seq.properties, parent_props) {
            effective_props.try_extend(fmt)?;
        }
        if is_root_doc {
            effective_props.try_extend(&resolved_global_format)?;
        }
        apply_structural_parent_props(&mut effective_props, parent_props);
        Self::validate_term_assertions(&effective_props)?;

        if let Some(layer) =
            effective_props.get_property_or_alternative(PropertyKey::LayerTransform, PropertyKey::Layer)
        {
            let clean_layer = layer.trim();
            if clean_layer.is_empty() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: layerTransform property cannot be empty",
                ));
            }
            if seq.properties.get_property("separator").is_some()
                || seq.properties.get_property("dfdl:separator").is_some()
                || effective_props.get_property("separator").is_some_and(|s| !s.is_empty())
                || effective_props.get_property("dfdl:separator").is_some_and(|s| !s.is_empty())
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: A sequence with a layer cannot specify dfdl:separator",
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

        let structural_parent =
            crate::compiler::lower::helpers::structural_parent_context(parent_props);
        let resolved_props = effective_props.to_resolved_properties_with_limits(
            Some(&structural_parent),
            &self.resource_limits(),
        )?;

        let mut seq_warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(&seq.properties, &PropertyScope::root(&effective_props), &mut seq_warnings)?;
        if seq.properties.meta().group_decl_annotation_warn {
            seq_warnings.push(String::from(
                "Schema Definition Warning: Annotations placed on a group definition are ignored.",
            ));
        }
        if let Some(cdk) = seq.properties.get_property("choiceDispatchKey") {
            seq_warnings.push(alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            ));
        }
        if !seq.members.is_empty()
            && ((seq.properties.get_property("discriminator").is_some()
                && resolved_props.discriminator_test_kind == dfdl_core::schema::ir::TestKind::Expression)
                || seq
                    .properties
                    .asserts()
                    .iter()
                    .any(|a| a.test_kind == dfdl_core::schema::ir::TestKind::Expression))
        {
            seq_warnings.push(String::from(
                "Schema Definition Warning: Wrap the discriminator or assert in an empty sequence to evaluate before content.",
            ));
        }
        if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
            && (seq.properties.asserts().iter().any(|a| {
                a.test_kind == dfdl_core::schema::ir::TestKind::Pattern && a.test_expr.contains(r"\w")
            }) || (resolved_props.discriminator_test_kind == dfdl_core::schema::ir::TestKind::Pattern
                && seq
                    .properties
                    .get_property("discriminator")
                    .is_some_and(|d| d.contains(r"\w"))))
        {
            seq_warnings.push(String::from(
                "Schema Definition Warning: encoding is 'UTF-8' and \\w was detected in pattern.",
            ));
        }
        for w in seq_warnings {
            builder.add_warning(w);
        }

        // DFDL §14.2.2 & §16.1.2: Positional sequences (separated ordered sequences with
        // separatorSuppressionPolicy in {never, trailingEmpty, trailingEmptyStrict}) only allow
        // occursCountKind='implicit' with unbounded maxOccurs as the last required element unless
        // terminated by a discriminator. Unseparated sequences are not positional.
        let has_separator = resolved_props.separator_str().is_some_and(|s| !s.is_empty());
        let seq_scope = PropertyScope::root(&effective_props);
        if has_separator {
            let ssp = seq_scope
                .get_property(PropertyKey::SeparatorSuppressionPolicy)
                .unwrap_or("never");
            if ssp != "anyEmpty" && !self.is_warning_suppressed("occursCountKindParsed") {
                for member in &seq.members {
                    if let XsdTerm::Element(elem) = member {
                        let is_opt_or_arr = elem.min_occurs == 0 || elem.max_occurs != Some(1);
                        if is_opt_or_arr {
                            let ock = self.resolve_member_occurs_count_kind(
                                elem,
                                schema,
                                parent_props,
                                &resolved_global_format,
                            )?;
                            if ock == "parsed" {
                                builder.add_warning(alloc::format!(
                                    "Schema Definition Warning: Elements with dfdl:occursCountKind='parsed' must have dfdl:separatorSuppressionPolicy='anyEmpty', but was {}",
                                    ssp
                                ));
                            }
                        }
                    }
                }
            }
        }
        if resolved_props.sequence_kind != dfdl_core::schema::ir::SequenceKind::Unordered {
            self.validate_ordered_sequence_members(
                seq,
                schema,
                parent_props,
                &resolved_global_format,
                &seq_scope,
                has_separator,
            )?;
        } else {
            self.validate_unordered_sequence_members(
                seq,
                schema,
                parent_props,
                &resolved_global_format,
                has_separator && seq_scope.get_property(PropertyKey::SeparatorSuppressionPolicy) == Some("anyEmpty"),
                builder,
            )?;
        }

        let mut members = Vec::new();
        let child_parent_props = super::helpers::lexical_child_parent_props(
            parent_props,
            &seq.properties,
            effective_props.get_property("separator"),
        );

        for member in &seq.members {
            let child_id = self.lower_term_to_ir_with_state(
                builder,
                schema,
                member,
                &child_parent_props,
                depth.saturating_add(1),
                rec_state,
            )?;
            members.push(child_id);
        }

        let physical_members: Vec<NodeId> = members
            .iter()
            .copied()
            .filter(|&mid| {
                builder
                    .get_term_props(mid)
                    .map(|p| p.input_value_calc_prop.is_none())
                    .unwrap_or(true)
            })
            .collect();
        let has_effective_separator = has_separator && physical_members.len() > 1;

        if !self.disallow_delimiter_encoding_check {
            validate_sequence_delimiter_encodings(
                builder,
                &members,
                has_effective_separator,
                &resolved_props,
            )?;
        }

        collect_sequence_member_warnings(builder, &members);

        let seq_term = TermKind::Sequence(CompiledSequence { members });
        builder.add_term_with_props(QName::local("sequence"), seq_term, resolved_props)
    }

    fn validate_ordered_sequence_members(
        &self,
        seq: &XsdSequence,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        seq_scope: &PropertyScope<'_>,
        has_separator: bool,
    ) -> DFDLResult<()> {
        for (i, member) in seq.members.iter().enumerate() {
            let XsdTerm::Element(elem) = member else {
                continue;
            };
            if elem.max_occurs.is_some() {
                continue;
            }
            let ock = self.resolve_member_occurs_count_kind(
                elem,
                schema,
                parent_props,
                resolved_global_format,
            )?;
            if ock != "implicit" {
                continue;
            }
            let ssp = seq_scope
                .get_property(PropertyKey::SeparatorSuppressionPolicy)
                .unwrap_or("trailingEmpty");
            let is_positional = has_separator
                && matches!(ssp, "never" | "trailingEmpty" | "trailingEmptyStrict");
            if !is_positional || elem_has_discriminator(elem, schema, &mut BTreeSet::new()) {
                continue;
            }
            let next_members = seq.members.get(i.saturating_add(1)..).unwrap_or(&[]);
            let has_subsequent_required = next_members.iter().any(|sub_m| match sub_m {
                XsdTerm::Element(sub_e) => {
                    sub_e.properties.get_property("inputValueCalc").is_none()
                        && (sub_e.min_occurs > 0
                            || sub_e
                                .properties
                                .get_property("initiator")
                                .is_some_and(|init| !init.is_empty()))
                }
                XsdTerm::Sequence(sub_s) => {
                    let has_init = sub_s
                        .properties
                        .get_property("initiator")
                        .is_some_and(|init| !init.is_empty());
                    let has_req_child = sub_s.members.iter().any(|cm| match cm {
                        XsdTerm::Element(ce) => ce.min_occurs > 0,
                        _ => false,
                    });
                    has_init || has_req_child
                }
                XsdTerm::Choice(_) | XsdTerm::GroupRef(_, _) => true,
            });
            if has_subsequent_required {
                let msg = alloc::format!(
                    "Schema Definition Error: occursCountKind='implicit' with unbounded maxOccurs only allowed for last element of a positional sequence or when terminated by a discriminator: '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        Ok(())
    }

    fn validate_unordered_sequence_members(
        &self,
        seq: &XsdSequence,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        warn_any_empty_sep: bool,
        builder: &mut SchemaBuilder,
    ) -> DFDLResult<()> {
        if seq.members.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Unordered sequences must not be empty",
            ));
        }
        if warn_any_empty_sep {
            builder.add_warning(String::from(
                "Schema Definition Warning: separatorSuppressionPolicy='anyEmpty' is not recommended on a separated unordered sequence",
            ));
        }
        let mut seen_names: Vec<(Option<&str>, &str)> = Vec::new();
        for member in &seq.members {
            let XsdTerm::Element(elem) = member else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Members of an unordered sequence must be an element declaration or element reference",
                ));
            };
            let is_optional_or_array = elem.min_occurs != 1 || elem.max_occurs != Some(1);
            if is_optional_or_array {
                let ock = self.resolve_member_occurs_count_kind(
                    elem,
                    schema,
                    parent_props,
                    resolved_global_format,
                )?;
                if ock != "parsed" {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Optional or array elements in an unordered sequence must have dfdl:occursCountKind='parsed'",
                    ));
                }
            }
            let key = (elem.name.namespace.as_deref(), elem.name.local_name.as_str());
            if seen_names.contains(&key) {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Two or more members of an unordered sequence cannot have the same name and the same namespace",
                ));
            }
            seen_names.push(key);
        }
        Ok(())
    }

    pub(in crate::compiler::lower) fn lower_choice_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        choice: &XsdChoice,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        if depth >= 128 {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
            ));
        }

        let mut effective_props = choice.properties.clone();
        choice.properties.validate_property_entities()?;
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        let choice_doc_key = choice.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (choice_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if let Some(fmt) = schema.doc_format_for(&choice.properties, parent_props) {
            effective_props.try_extend(fmt)?;
        }
        if is_root_doc {
            effective_props.try_extend(&resolved_global_format)?;
        }
        apply_structural_parent_props(&mut effective_props, parent_props);
        Self::validate_term_assertions(&effective_props)?;
        let structural_parent =
            crate::compiler::lower::helpers::structural_parent_context(parent_props);
        let resolved_props = effective_props.to_resolved_properties_with_limits(
            Some(&structural_parent),
            &self.resource_limits(),
        )?;
        let mut choice_warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(
            &choice.properties,
            &PropertyScope::root(&effective_props),
            &mut choice_warnings,
        )?;
        for w in choice_warnings {
            builder.add_warning(w);
        }
        if resolved_props.choice_length_kind == dfdl_core::schema::ir::LengthKind::Explicit
            && resolved_props.choice_length.is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property choiceLength is not defined when choiceLengthKind='explicit'",
            ));
        }
        if let Some(bad_attr) = choice.properties.meta().choice_bad_occurs.as_deref() {
            let msg = alloc::format!(
                "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
                bad_attr
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        Self::validate_cos_element_consistent(schema, &choice.options)?;
        Self::validate_choice_branches(&choice.options)?;
        let mut branches = Vec::new();

        let raw_cdk = choice
            .properties
            .get_property_or_inherited(PropertyKey::ChoiceDispatchKey, Some(&effective_props))
            .map(str::trim)
            .unwrap_or("");
        let has_dispatch_key = !raw_cdk.is_empty();
        if has_dispatch_key {
            let Some(inner) = dfdl_core::expr::PropertySyntax::parse(raw_cdk).as_expression()
            else {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                        raw_cdk
                    ),
                ));
            };
            dfdl_core::expr::parse_expr(inner).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid expression '{}' in dfdl:choiceDispatchKey: {}",
                        raw_cdk, e
                    ),
                )
            })?;
        }

        if has_dispatch_key && resolved_props.initiated_content {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: choiceDispatchKey is defined with initiatedContent='yes'",
            ));
        }

        let mut branch_keys: Vec<(String, String)> = Vec::new();
        let mut branch_ranges: Vec<(i64, i64)> = Vec::new();
        for option in &choice.options {
            let (option_props, branch_label, missing_kind) = match option {
                XsdTerm::Element(e) => {
                    let kind = if e.properties.meta().element_ref.is_some() {
                        "global element"
                    } else {
                        "element"
                    };
                    (&e.properties, e.name.local_name.clone(), kind)
                }
                XsdTerm::Sequence(s) => (&s.properties, String::from("sequence"), "sequence"),
                XsdTerm::Choice(c) => (&c.properties, String::from("choice"), "choice"),
                XsdTerm::GroupRef(q, props) => (
                    props,
                    q.local_name.clone(),
                    "global group definition (choice/sequence)",
                ),
            };
            let resolved_opt_owned = if option_props.get_property("ref").is_some() {
                let mut cp = option_props.clone();
                self.resolve_ref_formats(&mut cp, &schema.defined_formats)?;
                Some(cp)
            } else {
                None
            };
            let eff_option_props = resolved_opt_owned.as_ref().unwrap_or(option_props);
            let key_opt = eff_option_props.get_property(PropertyKey::ChoiceBranchKey);
            let range_opt = eff_option_props
                .get_property_or_alternative(PropertyKey::ChoiceBranchKeyRanges, "choiceBranchRanges");

            if has_dispatch_key && key_opt.is_none() && range_opt.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Every branch of a choice must have choiceBranchKey or choiceBranchKeyRanges defined when choiceDispatchKey is defined (missing on {} '{}')",
                    missing_kind, branch_label
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(key_str) = key_opt {
                if key_str.split_whitespace().next().is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: choiceBranchKey cannot be empty on {} '{}'",
                            missing_kind, branch_label
                        ),
                    ));
                }
                for raw_k in key_str.split_whitespace() {
                    let k = dfdl_core::expr::properties::decode_dfdl_character_entities(raw_k);
                    if k.is_empty() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: choiceBranchKey cannot decode to empty string on {} '{}'",
                                missing_kind, branch_label
                            ),
                        ));
                    }
                    if let Some((_, existing_branch)) =
                        branch_keys.iter().find(|(existing_k, _)| existing_k == &k)
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: choiceBranchKey value '{}' is not unique among branches '{}' and '{}'",
                                k, existing_branch, branch_label
                            ),
                        ));
                    }
                    if let Ok(key_num) = k.parse::<i64>() {
                        for &(r_min, r_max) in &branch_ranges {
                            if key_num >= r_min && key_num <= r_max {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                        k
                                    ),
                                ));
                            }
                        }
                    }
                    branch_keys.push((k, branch_label.clone()));
                }
            }
            if let Some(range_str) = range_opt {
                let tokens: Vec<&str> = range_str.split_whitespace().collect();
                if !tokens.len().is_multiple_of(2) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Integer range for dfdlx:choiceBranchKeyRanges must contain an even number of values",
                    ));
                }
                for chunk in tokens.chunks(2) {
                    let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) else {
                        continue;
                    };
                    let r_min = c0.parse::<i64>().map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                        )
                    })?;
                    let r_max = c1.parse::<i64>().map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                        )
                    })?;
                    if r_min > r_max {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Integer range min value ({}) is greater than max value ({}) in dfdlx:choiceBranchKeyRanges",
                                r_min, r_max
                            ),
                        ));
                    }
                    for (k, _) in &branch_keys {
                        if let Ok(k_num) = k.parse::<i64>() {
                            if k_num >= r_min && k_num <= r_max {
                                return Err(DFDLError::new(
                                    DFDLErrorKind::SchemaDefinition,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                        k
                                    ),
                                ));
                            }
                        }
                    }
                    for &(ex_min, ex_max) in &branch_ranges {
                        if (r_min >= ex_min && r_min <= ex_max)
                            || (r_max >= ex_min && r_max <= ex_max)
                            || (ex_min >= r_min && ex_min <= r_max)
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdlx:choiceBranchKeyRanges conflicts with another range",
                            ));
                        }
                    }
                    branch_ranges.push((r_min, r_max));
                }
            }
        }

        let child_parent_props =
            super::helpers::lexical_child_parent_props(parent_props, &choice.properties, None);

        for option in &choice.options {
            let child_id = self.lower_term_to_ir_with_state(
                builder,
                schema,
                option,
                &child_parent_props,
                depth.saturating_add(1),
                rec_state,
            )?;
            branches.push(child_id);
        }

        let choice_term = TermKind::Choice(CompiledChoice { branches });
        builder.add_term_with_props(QName::local("choice"), choice_term, resolved_props)
    }

    fn lower_term_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        term: &XsdTerm,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        match term {
            XsdTerm::Element(elem) => self.lower_element_to_ir_with_state(
                builder,
                schema,
                elem,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::Sequence(seq) => self.lower_sequence_to_ir_with_state(
                builder,
                schema,
                seq,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::Choice(choice) => self.lower_choice_to_ir_with_state(
                builder,
                schema,
                choice,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::GroupRef(qname, group_props) => {
                if depth >= 128 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
                    ));
                }
                let group_matches_qname = |n: &dfdl_core::types::QName| -> bool {
                    n.local_name == qname.local_name && n.namespace == qname.namespace
                };
                let group_key = (
                    qname
                        .namespace
                        .as_ref()
                        .map(|ns| String::from(ns.as_str())),
                    qname.local_name.clone(),
                );
                if rec_state.active_groups.contains(&group_key) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Circular group reference detected: '{}'",
                            qname.local_name
                        ),
                    ));
                }
                if group_props.get_property("is_hidden_group").is_some() {
                    let group_entry = schema
                        .named_groups
                        .iter()
                        .find(|(n, _)| group_matches_qname(n))
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                                    qname.local_name
                                ),
                            )
                            .with_schema_context()
                        })?;
                    let mut visiting = alloc::vec![(
                        qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                        qname.local_name.clone(),
                    )];
                    Self::check_hidden_group_cycles(&group_entry.1.members, schema, &mut visiting)?;
                    Self::validate_hidden_group_elements(&group_entry.1.members, schema, false, 0)?;
                }
                if let Some((_, group_seq)) = schema
                    .named_groups
                    .iter()
                    .find(|(n, _)| group_matches_qname(n))
                {
                    let inner_choice_opt = if group_props.get_property("is_hidden_group").is_none()
                        && group_seq.properties.meta().group_is_choice
                    {
                        match group_seq.members.first() {
                            Some(XsdTerm::Choice(c)) => Some(c),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if group_seq
                        .properties
                        .get_property("choiceBranchKey")
                        .is_some()
                        || group_seq
                            .properties
                            .get_property("choiceBranchKeyRanges")
                            .is_some()
                        || inner_choice_opt.is_some_and(|c| {
                            c.properties.get_property("choiceBranchKey").is_some()
                                || c.properties.get_property("choiceBranchKeyRanges").is_some()
                        })
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on the sequence or choice child of a global group definition",
                        ));
                    }
                    let mut resolved_ref_props = group_props.clone();
                    self.resolve_ref_formats(&mut resolved_ref_props, &schema.defined_formats)?;
                    let mut resolved_seq_props = group_seq.properties.clone();
                    self.resolve_ref_formats(&mut resolved_seq_props, &schema.defined_formats)?;
                    let resolved_choice_props_opt = if let Some(inner_choice) = inner_choice_opt {
                        let mut cp = inner_choice.properties.clone();
                        self.resolve_ref_formats(&mut cp, &schema.defined_formats)?;
                        Some(cp)
                    } else {
                        None
                    };

                    check_var_distinctness(&resolved_ref_props, &resolved_seq_props)?;
                    if let Some(ref cp) = resolved_choice_props_opt {
                        check_var_distinctness(&resolved_ref_props, cp)?;
                    }
                    let is_meta_or_non_overlap = |k: &str| {
                        matches!(
                            k,
                            "ref" | "name" | "type" | "is_hidden" | "is_hidden_group" | "hidden" | "hiddenGroupRef"
                        )
                    };
                    for b in resolved_ref_props.bindings() {
                        let k = b.key.as_str();
                        if is_meta_or_non_overlap(k) {
                            continue;
                        }
                        let def_has = resolved_seq_props.get_property(k).is_some()
                            || resolved_choice_props_opt
                                .as_ref()
                                .is_some_and(|cp| cp.get_property(k).is_some());
                        if def_has {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Property Overlap is not allowed: property '{}' is defined on both group reference '{}' and its referenced group sequence",
                                    k, qname.local_name
                                ),
                            ));
                        }
                    }

                    let combine_resolved_stores =
                        |base: &mut PropertyStore, ref_props: &PropertyStore| -> DFDLResult<()> {
                            let saved_doc_key = base.meta().doc_key.clone();
                            let saved_tns = base.meta().target_ns.clone();
                            base.remove_property("ref");
                            let mut ref_clean = ref_props.clone();
                            ref_clean.remove_property("ref");
                            ref_clean.meta_mut().doc_key = None;
                            ref_clean.meta_mut().target_ns = None;
                            base.try_override_with(&ref_clean)?;
                            base.add_namespaces(ref_props.in_scope_namespaces());
                            if let Some(dk) = saved_doc_key {
                                base.meta_mut().doc_key = Some(dk);
                            }
                            if let Some(tns) = saved_tns {
                                base.meta_mut().target_ns = Some(tns);
                            }
                            if let Some(def_doc_fmt) =
                                schema.doc_format_for(base, &PropertyStore::new())
                            {
                                base.try_extend(def_doc_fmt)?;
                            }
                            if let Some(caller_doc_fmt) =
                                schema.doc_format_for(group_props, parent_props)
                            {
                                base.try_extend(caller_doc_fmt)?;
                            }
                            Ok(())
                        };

                    if let Some(inner_choice) = inner_choice_opt {
                        let mut combined_choice = inner_choice.clone();
                        combined_choice.properties =
                            resolved_choice_props_opt.unwrap_or_else(|| inner_choice.properties.clone());
                        combined_choice.properties.try_extend(&resolved_seq_props)?;
                        combine_resolved_stores(&mut combined_choice.properties, &resolved_ref_props)?;
                        rec_state.active_groups.push(group_key);
                        let res = self.lower_choice_to_ir_with_state(
                            builder,
                            schema,
                            &combined_choice,
                            parent_props,
                            depth.saturating_add(1),
                            rec_state,
                        );
                        rec_state.active_groups.pop();
                        return res;
                    }
                    let mut combined_seq = group_seq.clone();
                    combined_seq.properties = resolved_seq_props;
                    combine_resolved_stores(&mut combined_seq.properties, &resolved_ref_props)?;
                    rec_state.active_groups.push(group_key);
                    let res = self.lower_sequence_to_ir_with_state(
                        builder,
                        schema,
                        &combined_seq,
                        parent_props,
                        depth.saturating_add(1),
                        rec_state,
                    );
                    rec_state.active_groups.pop();
                    res
                } else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                        qname.local_name
                    );
                    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg).with_schema_context())
                }
            }
        }
    }

    /// Resolves a sequence element member's effective `dfdl:occursCountKind` under DFDL §8.1
    /// lexical scoping (`elem` local/ref -> enclosing document `<dfdl:format>` -> schema
    /// global `<dfdl:format>` -> default `"implicit"`), without inheriting a sequence's or
    /// parent element's local `occursCountKind`.
    fn resolve_member_occurs_count_kind(
        &self,
        elem: &XsdElement,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
    ) -> DFDLResult<String> {
        if let Some(val) = elem.properties.get_property("occursCountKind") {
            return Ok(String::from(val));
        }
        if elem.properties.get_property("ref").is_some() {
            let mut elem_props = elem.properties.clone();
            self.resolve_ref_formats(&mut elem_props, &schema.defined_formats)?;
            if let Some(val) = elem_props.get_property("occursCountKind") {
                return Ok(String::from(val));
            }
        }
        if elem.properties.meta().element_ref.is_some() {
            if let Some(target_global) = schema.top_level_elements.iter().find(|g| {
                g.name.local_name == elem.name.local_name && g.name.namespace == elem.name.namespace
            }) {
                if let Some(val) = target_global.properties.get_property("occursCountKind") {
                    return Ok(String::from(val));
                }
                if target_global.properties.get_property("ref").is_some() {
                    let mut tg_props = target_global.properties.clone();
                    self.resolve_ref_formats(&mut tg_props, &schema.defined_formats)?;
                    if let Some(val) = tg_props.get_property("occursCountKind") {
                        return Ok(String::from(val));
                    }
                }
                if let Some(doc_fmt) = schema.doc_format_for(&target_global.properties, &PropertyStore::new()) {
                    if let Some(val) = doc_fmt.get_property("occursCountKind") {
                        return Ok(String::from(val));
                    }
                    if doc_fmt.get_property("ref").is_some() {
                        let mut resolved_doc = doc_fmt.clone();
                        self.resolve_ref_formats(&mut resolved_doc, &schema.defined_formats)?;
                        if let Some(val) = resolved_doc.get_property("occursCountKind") {
                            return Ok(String::from(val));
                        }
                    }
                }
            }
        }
        if let Some(doc_fmt) = schema.doc_format_for(&elem.properties, parent_props) {
            if let Some(val) = doc_fmt.get_property("occursCountKind") {
                return Ok(String::from(val));
            }
            if doc_fmt.get_property("ref").is_some() {
                let mut resolved_doc = doc_fmt.clone();
                self.resolve_ref_formats(&mut resolved_doc, &schema.defined_formats)?;
                if let Some(val) = resolved_doc.get_property("occursCountKind") {
                    return Ok(String::from(val));
                }
            }
        }
        let elem_doc_key = elem.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (elem_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        Ok(String::from(if is_root_doc {
            resolved_global_format
                .get_property("occursCountKind")
                .unwrap_or("implicit")
        } else {
            "implicit"
        }))
    }
}

fn elem_has_discriminator(
    elem: &XsdElement,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if elem.properties.discriminator_count > 0
        || elem.properties.get_property("discriminator").is_some()
        || elem.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    if elem.properties.meta().element_ref.is_some() {
        if let Some(target) = schema.top_level_elements.iter().find(|g| {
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
        }).or_else(|| schema.top_level_elements.iter().find(|g| g.name.local_name == elem.name.local_name)) {
            let key = alloc::format!("E:{:?}:{}", target.name.namespace, target.name.local_name);
            if visited.insert(key) && elem_has_discriminator(target, schema, visited) {
                return true;
            }
        }
    }
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
        XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema, visited),
        XsdType::Complex(type_qname) => {
            let key = alloc::format!(
                "T:{:?}:{}",
                type_qname.namespace,
                type_qname.local_name
            );
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, ct)) = schema.find_named_complex_type(type_qname.namespace.as_deref(), &type_qname.local_name) {
                match ct {
                    XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
                    XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema, visited),
                    _ => false,
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

fn seq_has_discriminator(
    seq: &XsdSequence,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if seq.properties.discriminator_count > 0
        || seq.properties.get_property("discriminator").is_some()
        || seq.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    seq.members.iter().any(|m| term_has_discriminator(m, schema, visited))
}

fn choice_has_discriminator(
    choice: &XsdChoice,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if choice.properties.discriminator_count > 0
        || choice.properties.get_property("discriminator").is_some()
        || choice.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    choice.options.iter().any(|o| term_has_discriminator(o, schema, visited))
}

fn term_has_discriminator(
    term: &XsdTerm,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    match term {
        XsdTerm::Element(e) => elem_has_discriminator(e, schema, visited),
        XsdTerm::Sequence(s) => seq_has_discriminator(s, schema, visited),
        XsdTerm::Choice(c) => choice_has_discriminator(c, schema, visited),
        XsdTerm::GroupRef(qname, props) => {
            if props.discriminator_count > 0
                || props.get_property("discriminator").is_some()
                || props.get_property("dfdl:discriminator").is_some()
            {
                return true;
            }
            let key = alloc::format!("G:{:?}:{}", qname.namespace, qname.local_name);
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, grp)) = schema
                .named_groups
                .iter()
                .find(|(q, _)| q.local_name == qname.local_name && q.namespace == qname.namespace)
            {
                seq_has_discriminator(grp, schema, visited)
            } else {
                false
            }
        }
    }
}

fn are_encodings_compatible(enc1: &str, enc2: &str) -> bool {
    fn canon(s: &str) -> &str {
        match s {
            "ASCII" | "USASCII" | "ASCII7" => "ASCII",
            "UTF8" => "UTF8",
            "UTF16" | "UTF16BE" => "UTF16BE",
            "UTF16LE" => "UTF16LE",
            "UTF32" | "UTF32BE" => "UTF32BE",
            "UTF32LE" => "UTF32LE",
            "ISO88591" | "LATIN1" | "CP1252" => "ISO88591",
            other => other,
        }
    }
    let clean1 = enc1.trim().to_ascii_uppercase().replace('-', "");
    let clean2 = enc2.trim().to_ascii_uppercase().replace('-', "");
    canon(&clean1) == canon(&clean2)
}

fn collect_unterminated_delimited_leaf_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<(&'a dfdl_core::schema::ir::CompiledElement, &'a dfdl_core::schema::ir::ResolvedProperties)>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(e) => {
            if matches!(e.type_ir, dfdl_core::schema::ir::CompiledType::Simple(_)) {
                let p = &term.properties;
                if p.representation == dfdl_core::schema::ir::Representation::Text
                    && p.length_kind == dfdl_core::schema::ir::LengthKind::Delimited
                    && p.input_value_calc_prop.is_none()
                    && p.output_value_calc_prop.is_none()
                    && p.terminator_str().is_none_or(|t| t.is_empty())
                {
                    out.push((e, p));
                }
            }
        }
        TermKind::GroupRef(target_id) => {
            if term.properties.terminator_str().is_none_or(|t| t.is_empty()) {
                collect_unterminated_delimited_leaf_elems(builder, *target_id, out);
            }
        }
        TermKind::Sequence(seq) => {
            let has_own_term = term.properties.terminator_str().is_some_and(|t| !t.is_empty());
            let has_own_sep = term.properties.separator_str().is_some_and(|s| !s.is_empty());
            if !has_own_term && !has_own_sep {
                for &mid in &seq.members {
                    collect_unterminated_delimited_leaf_elems(builder, mid, out);
                }
            }
        }
        TermKind::Choice(ch) => {
            if term.properties.terminator_str().is_none_or(|t| t.is_empty()) {
                for &bid in &ch.branches {
                    collect_unterminated_delimited_leaf_elems(builder, bid, out);
                }
            }
        }
    }
}

fn validate_sequence_delimiter_encodings(
    builder: &SchemaBuilder,
    members: &[NodeId],
    has_effective_separator: bool,
    resolved_props: &dfdl_core::schema::ir::ResolvedProperties,
) -> DFDLResult<()> {
    let seq_encoding = resolved_props.encoding.as_str();
    let mut leaf_buf = Vec::new();
    for (idx, &child_id) in members.iter().enumerate() {
        leaf_buf.clear();
        collect_unterminated_delimited_leaf_elems(builder, child_id, &mut leaf_buf);
        let direct_elem = matches!(
            builder.get_term(child_id).map(|t| &t.kind),
            Some(TermKind::Element(_))
        );
        for &(child_elem, child_props) in &leaf_buf {
            let child_encoding = child_props.encoding.as_str();
            if has_effective_separator {
                let has_next_physical = members
                    .get(idx.saturating_add(1)..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|&mid| {
                        builder
                            .get_term_props(mid)
                            .map(|p| p.input_value_calc_prop.is_none())
                            .unwrap_or(true)
                    });
                let is_array = child_elem.max_occurs != Some(1);
                let separator_terminates_child = resolved_props.separator_position
                    == dfdl_core::schema::ir::SeparatorPosition::Postfix
                    || has_next_physical
                    || is_array;
                if separator_terminates_child
                    && !are_encodings_compatible(child_encoding, seq_encoding)
                {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
            } else {
                if resolved_props.terminator_str().is_some_and(|t| !t.is_empty())
                    && !are_encodings_compatible(child_encoding, seq_encoding)
                {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: encoding of terminator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
                if direct_elem {
                    if let Some(next_id) = members.get(idx.saturating_add(1)..).and_then(|rest| {
                        rest.iter().copied().find(|&mid| {
                            builder
                                .get_term_props(mid)
                                .map(|p| p.input_value_calc_prop.is_none())
                                .unwrap_or(true)
                        })
                    }) {
                        if let Some(next_props) = builder.get_term_props(next_id) {
                            let next_is_delimited_text = next_props.representation
                                == dfdl_core::schema::ir::Representation::Text
                                && (next_props.length_kind
                                    == dfdl_core::schema::ir::LengthKind::Delimited
                                    || next_props.terminator_str().is_some_and(|t| !t.is_empty())
                                    || next_props.initiator_str().is_some_and(|i| !i.is_empty()));
                            let next_enc = next_props.encoding.as_str();
                            if next_is_delimited_text
                                && !are_encodings_compatible(child_encoding, next_enc)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn format_term_qname(term: &dfdl_core::schema::ir::CompiledTerm) -> String {
    if let Some(ref pfx) = term.name.prefix {
        return alloc::format!("{}:{}", pfx, term.name.local_name);
    }
    if let Some(ref ns) = term.name.namespace {
        if let Some((pfx, _)) = term
            .properties
            .in_scope_namespaces
            .iter()
            .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
        {
            return alloc::format!("{}:{}", pfx, term.name.local_name);
        }
        return alloc::format!("{{{}}}{}", ns.as_str(), term.name.local_name);
    }
    term.name.local_name.clone()
}

fn collect_seq_member_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<&'a dfdl_core::schema::ir::CompiledTerm>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    if term.properties.is_hidden {
        return;
    }
    match &term.kind {
        TermKind::Element(_) => out.push(term),
        TermKind::GroupRef(target_id) => collect_seq_member_elems(builder, *target_id, out),
        TermKind::Sequence(s) => {
            for &m in &s.members {
                collect_seq_member_elems(builder, m, out);
            }
        }
        TermKind::Choice(c) => {
            let mut choice_elems: Vec<&'a dfdl_core::schema::ir::CompiledTerm> = Vec::new();
            for &b in &c.branches {
                collect_seq_member_elems(builder, b, &mut choice_elems);
            }
            let mut seen_in_choice: Vec<(&str, Option<&str>)> = Vec::new();
            for ce in choice_elems {
                let key = (ce.name.local_name.as_str(), ce.name.namespace.as_deref());
                if !seen_in_choice.contains(&key) {
                    seen_in_choice.push(key);
                    out.push(ce);
                }
            }
        }
    }
}

fn collect_sequence_member_warnings(builder: &mut SchemaBuilder, members: &[NodeId]) {
    let mut seq_warnings: Vec<String> = Vec::new();
    let mut visible_elems: Vec<&dfdl_core::schema::ir::CompiledTerm> = Vec::new();
    for &mid in members {
        collect_seq_member_elems(builder, mid, &mut visible_elems);
    }
    let mut reported_names: Vec<&str> = Vec::new();
    for (idx, t) in visible_elems.iter().enumerate() {
        let local = t.name.local_name.as_str();
        if reported_names.contains(&local) {
            continue;
        }
        let matches: Vec<&dfdl_core::schema::ir::CompiledTerm> = visible_elems
            .iter()
            .skip(idx)
            .copied()
            .filter(|cand| cand.name.local_name == local)
            .collect();
        if matches.len() > 1 {
            reported_names.push(local);
            let mut distinct_ns: Vec<Option<&str>> = Vec::new();
            for m in &matches {
                let ns = m.name.namespace.as_deref();
                if !distinct_ns.contains(&ns) {
                    distinct_ns.push(ns);
                }
            }
            if distinct_ns.len() > 1 {
                let ns_str = distinct_ns
                    .iter()
                    .map(|ns| ns.unwrap_or("{}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let qnames_str = matches
                    .iter()
                    .map(|m| {
                        if m.name.namespace.is_none() {
                            alloc::format!("{{}}{}", m.name.local_name)
                        } else {
                            format_term_qname(m)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name '{}' in different namespaces ({}) which may fail with infoset representations that do not support namespaces: {}",
                    local, ns_str, qnames_str
                ));
            } else {
                let qnames_str = matches
                    .iter()
                    .map(|m| format_term_qname(m))
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name: {}",
                    qnames_str
                ));
            }
        }
    }

    let align_bits = |t: &dfdl_core::schema::ir::CompiledTerm| -> u64 {
        match t.properties.alignment_units {
            dfdl_core::schema::ir::AlignmentUnits::Bits => t.properties.alignment as u64,
            dfdl_core::schema::ir::AlignmentUnits::Bytes => {
                (t.properties.alignment as u64).saturating_mul(8)
            }
        }
    };
    let is_opt_or_var = |el: &dfdl_core::schema::ir::CompiledElement| -> bool {
        el.min_occurs == 0 || el.max_occurs != Some(el.min_occurs)
    };
    for pair in members.windows(2) {
        let Some(prev_raw) = pair.first().and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        let Some(next_raw) = pair.get(1).and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        if prev_raw.properties.is_hidden || next_raw.properties.is_hidden {
            continue;
        }
        let prev_opt_term = match &prev_raw.kind {
            TermKind::Element(el) if is_opt_or_var(el) => Some(prev_raw),
            TermKind::Element(el) => {
                if let dfdl_core::schema::ir::CompiledType::Complex(cid) = el.type_ir {
                    builder.get_term(cid).and_then(|ct| {
                        if let TermKind::Sequence(ref inner_seq) = ct.kind {
                            inner_seq
                                .members
                                .last()
                                .and_then(|&lid| builder.get_term(lid))
                                .filter(|lt| {
                                    matches!(&lt.kind, TermKind::Element(le) if is_opt_or_var(le))
                                })
                        } else {
                            None
                        }
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(prev_el_term) = prev_opt_term {
            if matches!(next_raw.kind, TermKind::Element(_))
                && (prev_el_term.properties.alignment_units
                    == dfdl_core::schema::ir::AlignmentUnits::Bits
                    || next_raw.properties.alignment_units
                        == dfdl_core::schema::ir::AlignmentUnits::Bits)
                && align_bits(prev_el_term) != align_bits(next_raw)
            {
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: {} is an optional element or a variable-occurrence array and its alignment ({}) is not the same as {}'s alignment ({})",
                    format_term_qname(prev_el_term),
                    prev_el_term.properties.alignment,
                    format_term_qname(next_raw),
                    next_raw.properties.alignment
                ));
            }
        }
    }
    for w in seq_warnings {
        builder.add_warning(w);
    }
}

