//! Sequence, Choice, and Group lowering to CompiledSchema IR terms.

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledChoice, CompiledSequence, NodeId, ResolvedProperties, TermKind,
};
use dfdl_core::types::QName;

use crate::compiler::lower::helpers::is_known_layer;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

impl SchemaCompiler {
    pub(crate) fn lower_sequence_to_ir_bounded(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        seq: &XsdSequence,
        parent_props: &PropertyStore,
        depth: usize,
    ) -> DFDLResult<NodeId> {
        if depth >= 64 {
            let seq_term = TermKind::Sequence(CompiledSequence {
                members: Vec::new(),
            });
            return builder.add_term_with_props(
                QName::local("sequence"),
                seq_term,
                ResolvedProperties::default(),
            );
        }

        let mut effective_props = seq.properties.clone();
        seq.properties.validate_property_entities()?;
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        if let Some(fmt) = schema.doc_format_for(&seq.properties, parent_props) {
            effective_props.extend(fmt);
        }
        effective_props.merge(parent_props);
        if seq.properties.get_property("ignoreCase").is_none() {
            if let Some(parent_ign) = parent_props.get_property("ignoreCase") {
                let _ = effective_props.set_property("ignoreCase", parent_ign);
            }
        }
        if seq.properties.get_property("encodingErrorPolicy").is_none() {
            if let Some(parent_eep) = parent_props.get_property("encodingErrorPolicy") {
                let _ = effective_props.set_property("encodingErrorPolicy", parent_eep);
            }
        }
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        effective_props.extend(&resolved_global_format);
        Self::validate_term_assertions(&effective_props)?;

        if let Some(layer) = effective_props
            .get_property("layerTransform")
            .or_else(|| effective_props.get_property("layer"))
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
            if !is_known_layer(clean_layer) {
                let msg = alloc::format!(
                    "Schema Definition Error: Unsupported layer transform '{}'",
                    clean_layer
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        let resolved_props = effective_props
            .to_resolved_properties_with_limits(Some(parent_props), &self.resource_limits())?;

        let mut seq_warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(&seq.properties, &PropertyScope::root(&effective_props), &mut seq_warnings)?;
        if seq
            .properties
            .get_property("__dfdl_group_decl_annotation_warn")
            .is_some()
        {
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
                .get_property_key(PropertyKey::SeparatorSuppressionPolicy)
                .unwrap_or("trailingEmpty");
            if ssp != "anyEmpty" && !self.is_warning_suppressed("occursCountKindParsed") {
                for member in &seq.members {
                    if let XsdTerm::Element(elem) = member {
                        let is_opt_or_arr = elem.min_occurs == 0 || elem.max_occurs != Some(1);
                        if is_opt_or_arr {
                            let elem_scope = seq_scope.child(&elem.properties);
                            let ock = elem_scope
                                .get_property_key(PropertyKey::OccursCountKind)
                                .unwrap_or("implicit");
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
            for (i, member) in seq.members.iter().enumerate() {
                if let XsdTerm::Element(elem) = member {
                    if elem.max_occurs.is_none() {
                        let elem_scope = seq_scope.child(&elem.properties);
                        let ock = elem_scope
                            .get_property_key(PropertyKey::OccursCountKind)
                            .unwrap_or("implicit");
                        if ock == "implicit" {
                            let ssp = seq_scope
                                .get_property_key(PropertyKey::SeparatorSuppressionPolicy)
                                .unwrap_or("trailingEmpty");
                            let is_positional = has_separator
                                && matches!(ssp, "never" | "trailingEmpty" | "trailingEmptyStrict");
                            let cannot_precede =
                                is_positional && !elem_has_discriminator(elem, schema);
                            if cannot_precede {
                                let next_members = seq.members.get(i.saturating_add(1)..).unwrap_or(&[]);
                                let has_subsequent_required = next_members.iter().any(|sub_m| {
                                    match sub_m {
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
                                        XsdTerm::Choice(_) => true,
                                        XsdTerm::GroupRef(_, _) => true,
                                    }
                                });
                                if has_subsequent_required {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: occursCountKind='implicit' with unbounded maxOccurs only allowed for last element of a positional sequence or when terminated by a discriminator: '{}'",
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &msg,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        } else {
            let mut seen_names: Vec<(Option<&str>, &str)> = Vec::new();
            for member in &seq.members {
                match member {
                    XsdTerm::Element(elem) => {
                        let is_optional_or_array = elem.min_occurs != 1 || elem.max_occurs != Some(1);
                        if is_optional_or_array {
                            let elem_scope = seq_scope.child(&elem.properties);
                            let ock = elem_scope
                                .get_property_key(PropertyKey::OccursCountKind)
                                .unwrap_or("implicit");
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
                    _ => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Members of an unordered sequence must be an element declaration or element reference",
                        ));
                    }
                }
            }
        }

        let mut members = Vec::new();
        let mut child_parent_props = effective_props.clone();
        if seq.properties.get_property("ignoreCase").is_some() {
            if let Some(parent_ign) = parent_props.get_property("ignoreCase") {
                let _ = child_parent_props.set_property("ignoreCase", parent_ign);
            } else {
                child_parent_props.remove_property("ignoreCase");
            }
        }

        for member in &seq.members {
            let child_id = self.lower_term_to_ir_bounded(
                builder,
                schema,
                member,
                &child_parent_props,
                depth.saturating_add(1),
            )?;
            members.push(child_id);
        }

        if resolved_props.initiated_content {
            for &child_id in &members {
                if let Some(child_props) = builder.get_term_props(child_id) {
                    let mut init = child_props.initiator_str().unwrap_or("");
                    if init.is_empty() {
                        if let Some(term) = builder.get_term(child_id) {
                            if let TermKind::Sequence(s) = &term.kind {
                                if s.members.len() == 1 {
                                    if let Some(&first_member) = s.members.first() {
                                        if let Some(inner_props) = builder.get_term_props(first_member) {
                                            init = inner_props.initiator_str().unwrap_or("");
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let is_zero_len = init.is_empty()
                        || init == "%ES;"
                        || init == "%WSP*;"
                        || init
                            .split_whitespace()
                            .any(|p| p == "%ES;" || p == "%WSP*;")
                        || (init.starts_with('{')
                            && (init.contains("%ES;") || init.contains("%WSP*;")));
                    if is_zero_len {
                        let msg = alloc::format!(
                            "Schema Definition Error: initiatedContent is 'yes' but child element initiator is not defined or cannot match zero length data: '{}'",
                            init
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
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

        let seq_encoding = resolved_props.encoding.as_str();
        let are_encodings_compatible = |enc1: &str, enc2: &str| -> bool {
            let clean1 = enc1.trim().to_ascii_uppercase().replace('-', "");
            let clean2 = enc2.trim().to_ascii_uppercase().replace('-', "");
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
            canon(&clean1) == canon(&clean2)
        };
        if !self.disallow_delimiter_encoding_check {
            for (idx, &child_id) in members.iter().enumerate() {
                let Some(child_term) = builder.get_term(child_id) else {
                    continue;
                };
                let TermKind::Element(ref child_elem) = child_term.kind else {
                    continue;
                };
                if !matches!(child_elem.type_ir, dfdl_core::schema::ir::CompiledType::Simple(_)) {
                    continue;
                }
                let child_props = &child_term.properties;
                if child_props.representation == dfdl_core::schema::ir::Representation::Text
                    && child_props.length_kind == dfdl_core::schema::ir::LengthKind::Delimited
                    && child_props.input_value_calc_prop.is_none()
                    && child_props.output_value_calc_prop.is_none()
                {
                    let has_child_term = child_props
                        .terminator_str()
                        .is_some_and(|t| !t.is_empty());
                    let child_encoding = child_props.encoding.as_str();
                    if !has_child_term && has_effective_separator {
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
                    } else if !has_child_term {
                        if let Some(next_id) = members.get(idx.saturating_add(1)..).and_then(|rest| {
                            rest.iter().copied().find(|&mid| {
                                builder
                                    .get_term_props(mid)
                                    .map(|p| p.input_value_calc_prop.is_none())
                                    .unwrap_or(true)
                            })
                        }) {
                            if let Some(next_props) = builder.get_term_props(next_id) {
                                let next_enc = next_props.encoding.as_str();
                                if !are_encodings_compatible(child_encoding, next_enc) {
                                    return Err(DFDLError::new(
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

        // Check duplicate element names across visible sequence members (DFDL §14 / Daffodil SDW)
        // and optional/variable-array alignment mismatches (DFDL §12.1 / DFDL-12-011R).
        {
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
                    TermKind::GroupRef(target_id) => {
                        collect_seq_member_elems(builder, *target_id, out);
                    }
                    TermKind::Sequence(s) => {
                        for &m in &s.members {
                            collect_seq_member_elems(builder, m, out);
                        }
                    }
                    TermKind::Choice(c) => {
                        // Deduplicate same-name elements across branches of a single choice
                        // so sibling choices/elements only warn across distinct sequence slots.
                        let mut choice_elems: Vec<&'a dfdl_core::schema::ir::CompiledTerm> =
                            Vec::new();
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

            let mut seq_warnings: Vec<String> = Vec::new();
            let mut visible_elems: Vec<&dfdl_core::schema::ir::CompiledTerm> = Vec::new();
            for &mid in &members {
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

        let seq_term = TermKind::Sequence(CompiledSequence { members });
        builder.add_term_with_props(QName::local("sequence"), seq_term, resolved_props)
    }

    pub(crate) fn lower_choice_to_ir_bounded(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        choice: &XsdChoice,
        parent_props: &PropertyStore,
        depth: usize,
    ) -> DFDLResult<NodeId> {
        if depth >= 64 {
            let choice_term = TermKind::Choice(CompiledChoice {
                branches: Vec::new(),
            });
            return builder.add_term_with_props(
                QName::local("choice"),
                choice_term,
                ResolvedProperties::default(),
            );
        }

        let mut effective_props = choice.properties.clone();
        choice.properties.validate_property_entities()?;
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        if let Some(fmt) = schema.doc_format_for(&choice.properties, parent_props) {
            effective_props.extend(fmt);
        }
        effective_props.merge(parent_props);
        if choice.properties.get_property("ignoreCase").is_none() {
            if let Some(parent_ign) = parent_props.get_property("ignoreCase") {
                let _ = effective_props.set_property("ignoreCase", parent_ign);
            }
        }
        if choice.properties.get_property("encodingErrorPolicy").is_none() {
            if let Some(parent_eep) = parent_props.get_property("encodingErrorPolicy") {
                let _ = effective_props.set_property("encodingErrorPolicy", parent_eep);
            }
        }
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        effective_props.extend(&resolved_global_format);
        Self::validate_term_assertions(&effective_props)?;
        let resolved_props = effective_props
            .to_resolved_properties_with_limits(Some(parent_props), &self.resource_limits())?;
        let mut choice_warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(
            &choice.properties,
            &PropertyScope::root(&effective_props),
            &mut choice_warnings,
        )?;
        for w in choice_warnings {
            builder.add_warning(w);
        }
        if let Some(bad_attr) = choice.properties.get_property("__dfdl_choice_bad_occurs") {
            let msg = alloc::format!(
                "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
                bad_attr
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        Self::validate_choice_branches(&choice.options)?;
        Self::validate_model_group_members(&choice.options)?;
        let mut branches = Vec::new();

        let has_dispatch_key = choice
            .properties
            .get_property("choiceDispatchKey")
            .is_some()
            || resolved_props.choice_dispatch_key.is_some();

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
                    let kind = if e.properties.get_property("__dfdl_element_ref").is_some() {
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
            let key_opt = option_props.get_property("choiceBranchKey");
            let range_opt = option_props
                .get_property("choiceBranchKeyRanges")
                .or_else(|| option_props.get_property("choiceBranchRanges"));

            if has_dispatch_key && key_opt.is_none() && range_opt.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Every branch of a choice must have choiceBranchKey or choiceBranchKeyRanges defined when choiceDispatchKey is defined (missing on {} '{}')",
                    missing_kind, branch_label
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(key_str) = key_opt {
                for k in key_str.split_whitespace() {
                    if let Some((_, existing_branch)) =
                        branch_keys.iter().find(|(existing_k, _)| existing_k == k)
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
                    branch_keys.push((String::from(k), branch_label.clone()));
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

        let mut child_parent_props = effective_props.clone();
        if choice.properties.get_property("ignoreCase").is_some() {
            if let Some(parent_ign) = parent_props.get_property("ignoreCase") {
                let _ = child_parent_props.set_property("ignoreCase", parent_ign);
            } else {
                child_parent_props.remove_property("ignoreCase");
            }
        }

        for option in &choice.options {
            let child_id = self.lower_term_to_ir_bounded(
                builder,
                schema,
                option,
                &child_parent_props,
                depth.saturating_add(1),
            )?;
            branches.push(child_id);
        }

        if resolved_props.initiated_content {
            for &child_id in &branches {
                if let Some(child_props) = builder.get_term_props(child_id) {
                    let mut init = child_props.initiator_str().unwrap_or("");
                    if init.is_empty() {
                        if let Some(term) = builder.get_term(child_id) {
                            if let TermKind::Sequence(s) = &term.kind {
                                if s.members.len() == 1 {
                                    if let Some(&first_member) = s.members.first() {
                                        if let Some(inner_props) = builder.get_term_props(first_member) {
                                            init = inner_props.initiator_str().unwrap_or("");
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let is_zero_len = init.is_empty()
                        || init == "%ES;"
                        || init == "%WSP*;"
                        || init
                            .split_whitespace()
                            .any(|p| p == "%ES;" || p == "%WSP*;")
                        || (init.starts_with('{')
                            && (init.contains("%ES;") || init.contains("%WSP*;")));
                    if is_zero_len {
                        let msg = alloc::format!(
                            "Schema Definition Error: initiatedContent is 'yes' but child element initiator is not defined or cannot match zero length data: '{}'",
                            init
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        let choice_term = TermKind::Choice(CompiledChoice { branches });
        builder.add_term_with_props(QName::local("choice"), choice_term, resolved_props)
    }

    pub(crate) fn lower_term_to_ir_bounded(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        term: &XsdTerm,
        parent_props: &PropertyStore,
        depth: usize,
    ) -> DFDLResult<NodeId> {
        match term {
            XsdTerm::Element(elem) => {
                self.lower_element_to_ir_bounded(builder, schema, elem, parent_props, depth)
            }
            XsdTerm::Sequence(seq) => {
                self.lower_sequence_to_ir_bounded(builder, schema, seq, parent_props, depth)
            }
            XsdTerm::Choice(choice) => {
                self.lower_choice_to_ir_bounded(builder, schema, choice, parent_props, depth)
            }
            XsdTerm::GroupRef(qname, group_props) => {
                if depth >= 64 {
                    let empty_seq = XsdSequence {
                        members: Vec::new(),
                        properties: PropertyStore::new(),
                    };
                    return self.lower_sequence_to_ir_bounded(
                        builder,
                        schema,
                        &empty_seq,
                        parent_props,
                        depth.saturating_add(1),
                    );
                }
                if group_props.get_property("is_hidden_group").is_some() {
                    let group_entry = schema
                        .named_groups
                        .iter()
                        .find(|(n, _)| n.local_name == qname.local_name)
                        .ok_or_else(|| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                                    qname.local_name
                                ),
                            )
                        })?;
                    let mut visiting = alloc::vec![qname.local_name.clone()];
                    Self::check_hidden_group_cycles(&group_entry.1.members, schema, &mut visiting)?;
                    Self::validate_hidden_group_elements(&group_entry.1.members, schema, false, 0)?;
                }
                if let Some((_, group_seq)) = schema
                    .named_groups
                    .iter()
                    .find(|(n, _)| n.local_name == qname.local_name)
                {
                    if group_seq
                        .properties
                        .get_property("choiceBranchKey")
                        .is_some()
                        || group_seq
                            .properties
                            .get_property("choiceBranchKeyRanges")
                            .is_some()
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on the sequence or choice child of a global group definition",
                        ));
                    }
                    for overlap_key in [
                        "separator",
                        "separatorPosition",
                        "separatorSuppressionPolicy",
                        "initiator",
                        "terminator",
                        "sequenceKind",
                        "initiatedContent",
                    ] {
                        if group_props.get_property(overlap_key).is_some()
                            && group_seq.properties.get_property(overlap_key).is_some()
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Property Overlap is not allowed: property '{}' is defined on both group reference '{}' and its referenced group sequence",
                                    overlap_key, qname.local_name
                                ),
                            ));
                        }
                    }
                    let mut combined_seq = group_seq.clone();
                    combined_seq.properties.override_with(group_props);
                    self.lower_sequence_to_ir_bounded(
                        builder,
                        schema,
                        &combined_seq,
                        parent_props,
                        depth.saturating_add(1),
                    )
                } else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                        qname.local_name
                    );
                    Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
                }
            }
        }
    }
}

fn elem_has_discriminator(elem: &XsdElement, schema: &XsdSchema) -> bool {
    if elem.properties.discriminator_count > 0
        || elem.properties.get_property("discriminator").is_some()
        || elem.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    if elem.properties.get_property("__dfdl_element_ref").is_some() {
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
            if elem_has_discriminator(target, schema) {
                return true;
            }
        }
    }
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema),
        XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema),
        XsdType::Complex(type_qname) => {
            if let Some((_, ct)) = schema.named_complex_types.iter().find(|(q, _)| q.local_name == type_qname.local_name) {
                match ct {
                    XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema),
                    XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema),
                    _ => false,
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

fn seq_has_discriminator(seq: &XsdSequence, schema: &XsdSchema) -> bool {
    if seq.properties.discriminator_count > 0
        || seq.properties.get_property("discriminator").is_some()
        || seq.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    seq.members.iter().any(|m| term_has_discriminator(m, schema))
}

fn choice_has_discriminator(choice: &XsdChoice, schema: &XsdSchema) -> bool {
    if choice.properties.discriminator_count > 0
        || choice.properties.get_property("discriminator").is_some()
        || choice.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    choice.options.iter().any(|o| term_has_discriminator(o, schema))
}

fn term_has_discriminator(term: &XsdTerm, schema: &XsdSchema) -> bool {
    match term {
        XsdTerm::Element(e) => elem_has_discriminator(e, schema),
        XsdTerm::Sequence(s) => seq_has_discriminator(s, schema),
        XsdTerm::Choice(c) => choice_has_discriminator(c, schema),
        XsdTerm::GroupRef(qname, props) => {
            if props.discriminator_count > 0
                || props.get_property("discriminator").is_some()
                || props.get_property("dfdl:discriminator").is_some()
            {
                return true;
            }
            if let Some((_, grp)) = schema.named_groups.iter().find(|(q, _)| q.local_name == qname.local_name) {
                seq_has_discriminator(grp, schema)
            } else {
                false
            }
        }
    }
}

