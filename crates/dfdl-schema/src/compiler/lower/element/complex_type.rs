//! Lowering of resolved element `XsdType` definitions (simple, sequence, choice, named types) to IR.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193).

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::CompiledType;
use dfdl_core::types::QName;

use crate::compiler::lower::helpers::parse_element_default_value;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdSequence, XsdType};

impl SchemaCompiler<'_> {
    /// Validates inline sequence constraints that must hold on reachable lowered elements
    /// (complex types may not have a hiddenGroupRef model group, nor empty sequences without
    /// explicit lengthKind, binary representation, or nillable).
    fn validate_complex_inline_sequence(
        seq: &XsdSequence,
        elem: &XsdElement,
        is_nillable: bool,
        effective_elem_props: &PropertyStore,
    ) -> DFDLResult<()> {
        if seq.properties.get_property("hiddenGroupRef").is_some() {
            if seq.members.len() > 1 || !seq.properties.meta().hidden_group_ref_attr {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: A sequence with hiddenGroupRef cannot have children",
                ));
            }
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: A complex type cannot have a sequence with a hiddenGroupRef as its model group",
            ));
        }
        if seq.members.is_empty() {
            let has_explicit_lk = effective_elem_props.get_property("lengthKind") == Some("explicit")
                || elem.properties.get_property("lengthKind").is_some();
            let is_binary = effective_elem_props.get_property("representation") == Some("binary");
            let has_delimiter = effective_elem_props
                .get_property("initiator")
                .is_some_and(|v| !v.is_empty())
                || effective_elem_props
                    .get_property("terminator")
                    .is_some_and(|v| !v.is_empty())
                || seq.properties.get_property("initiator").is_some_and(|v| !v.is_empty())
                || seq.properties.get_property("terminator").is_some_and(|v| !v.is_empty());
            if !has_explicit_lk && !is_binary && !is_nillable && !has_delimiter {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: A complex type's model group cannot be an empty sequence unless lengthKind is explicit or specified, or representation is binary (DFDL-14-007R).",
                ));
            }
        }
        Ok(())
    }

    /// Lowers an element's resolved [`XsdType`] and default value into a [`CompiledType`] and optional [`DfdlValue`].
    pub(super) fn lower_element_type_to_ir(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: super::ElementTypeLowerArgs<'_>,
        rec_state: &mut super::super::LowerRecursionState,
    ) -> DFDLResult<(CompiledType, Option<DfdlValue>)> {
        let super::ElementTypeLowerArgs {
            ref_type,
            ref_default,
            effective_props_ref,
            effective_elem_props,
            child_parent_props,
            depth,
        } = args;
        let is_nillable = effective_elem_props.get_property("nillable") == Some("true") || elem.is_nillable;
        let result = match ref_type {
            XsdType::Simple(st) => {
                let default_val = if let Some(ref s) = ref_default {
                    match parse_element_default_value(s, *st) {
                        Some(v) => Some(v),
                        None => {
                            let msg = alloc::format!(
                                "Schema Definition Error: Invalid value constraint value '{}' for element '{}'",
                                s, elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                } else {
                    None
                };
                (CompiledType::Simple(*st), default_val)
            }
            XsdType::InlineSequence(seq) => {
                if ref_default.is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                Self::validate_complex_inline_sequence(seq, elem, is_nillable, effective_elem_props)?;
                let seq_id = self.lower_sequence_to_ir_with_state(
                    builder,
                    schema,
                    seq,
                    child_parent_props,
                    depth.saturating_add(1),
                    rec_state,
                )?;
                (CompiledType::Complex(seq_id), None)
            }
            XsdType::InlineChoice(choice) => {
                if ref_default.is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                let choice_id = self.lower_choice_to_ir_with_state(
                    builder,
                    schema,
                    choice,
                    child_parent_props,
                    depth.saturating_add(1),
                    rec_state,
                )?;
                (CompiledType::Complex(choice_id), None)
            }
            XsdType::EmptyComplex => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: A complex type must have exactly one model-group element child which is a sequence, choice, or group reference.",
                ));
            }
            XsdType::Complex(qname) => {
                let resolved_ns = qname.namespace.as_deref().or_else(|| {
                    dfdl_core::types::resolve_prefix_namespace(
                        qname.prefix.as_deref(),
                        None,
                        effective_props_ref.in_scope_namespaces(),
                    )
                });
                let qname_with_ns = match resolved_ns {
                    Some(ns) => QName::with_namespace(ns, &qname.local_name, qname.prefix.as_deref()),
                    None => qname.clone(),
                };
                let found_st = schema.find_named_simple_type(
                    qname_with_ns.namespace.as_deref(),
                    &qname_with_ns.local_name,
                );
                if let Some(named_st) = found_st {
                    let mut curr_type = &named_st.xsd_type;
                    let mut curr_ns_scope = named_st.local_props.in_scope_namespaces();
                    let mut type_depth: usize = 0;
                    while let XsdType::Complex(ref next_qname) = curr_type {
                        if type_depth >= 32 {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Circular or overly deep simpleType restriction chain involving '{}'",
                                    named_st.name.local_name
                                ),
                            ));
                        }
                        type_depth = type_depth.saturating_add(1);
                        let next_ns = next_qname.namespace.as_deref().or_else(|| {
                            dfdl_core::types::resolve_prefix_namespace(
                                next_qname.prefix.as_deref(),
                                None,
                                curr_ns_scope,
                            )
                        });
                        if let Some(next_st) =
                            schema.find_named_simple_type(next_ns, &next_qname.local_name)
                        {
                            curr_type = &next_st.xsd_type;
                            curr_ns_scope = next_st.local_props.in_scope_namespaces();
                        } else {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: SimpleType '{}' references unknown or non-simple base type '{}'",
                                    named_st.name.local_name, next_qname.local_name
                                ),
                            ));
                        }
                    }
                    let XsdType::Simple(st) = curr_type else {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: SimpleType '{}' does not resolve to a built-in DFDL simpleType",
                                named_st.name.local_name
                            ),
                        ));
                    };
                    let mut st = *st;
                    if let Some(union_base) = named_st.local_props.meta().union_member_base.as_deref() {
                        let base_q = dfdl_core::types::QName::parse(union_base);
                        let base_ns = base_q.namespace.as_deref().or_else(|| {
                            dfdl_core::types::resolve_prefix_namespace(
                                base_q.prefix.as_deref(),
                                None,
                                named_st.local_props.in_scope_namespaces(),
                            )
                        });
                        let mut u_ns = base_ns;
                        let mut u_loc = base_q.local_name.as_str();
                        for _ in 0..32 {
                            let Some(u_st) = schema.find_named_simple_type(u_ns, u_loc) else {
                                break;
                            };
                            match &u_st.xsd_type {
                                XsdType::Simple(prim) => {
                                    st = *prim;
                                    break;
                                }
                                XsdType::Complex(nq) => {
                                    u_ns = nq.namespace.as_deref().or_else(|| {
                                        dfdl_core::types::resolve_prefix_namespace(
                                            nq.prefix.as_deref(),
                                            None,
                                            u_st.local_props.in_scope_namespaces(),
                                        )
                                    });
                                    u_loc = nq.local_name.as_str();
                                }
                                _ => break,
                            }
                        }
                    }
                    let default_val = if let Some(ref s) = ref_default {
                        match parse_element_default_value(s, st) {
                            Some(v) => Some(v),
                            None => {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Invalid value constraint value '{}' for element '{}'",
                                    s, elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    } else {
                        None
                    };
                    (CompiledType::Simple(st), default_val)
                } else if let Some((ct_qname, type_def)) = schema.find_named_complex_type(
                    qname_with_ns.namespace.as_deref(),
                    &qname_with_ns.local_name,
                ) {
                    if ref_default.is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: 'default' or 'fixed' attribute is not allowed on complex element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    let ct_key = (
                        ct_qname
                            .namespace
                            .as_ref()
                            .map(|ns| alloc::string::String::from(ns.as_str())),
                        ct_qname.local_name.clone(),
                    );
                    if rec_state.active_complex_types.contains(&ct_key) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Circular complexType reference detected: '{}'",
                                ct_qname.local_name
                            ),
                        ));
                    }
                    rec_state.active_complex_types.push(ct_key);
                    let ct_res = match type_def {
                        XsdType::InlineSequence(seq) => {
                            Self::validate_complex_inline_sequence(seq, elem, is_nillable, effective_elem_props)?;
                            let seq_id = self.lower_sequence_to_ir_with_state(
                                builder,
                                schema,
                                seq,
                                child_parent_props,
                                depth.saturating_add(1),
                                rec_state,
                            )?;
                            Ok((CompiledType::Complex(seq_id), None))
                        }
                        XsdType::InlineChoice(choice) => {
                            let choice_id = self.lower_choice_to_ir_with_state(
                                builder,
                                schema,
                                choice,
                                child_parent_props,
                                depth.saturating_add(1),
                                rec_state,
                            )?;
                            Ok((CompiledType::Complex(choice_id), None))
                        }
                        XsdType::EmptyComplex => Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: A complex type must have exactly one model-group element child which is a sequence, choice, or group reference.",
                        )),
                        _ => {
                            let empty_seq = self.lower_sequence_to_ir_with_state(
                                builder,
                                schema,
                                &XsdSequence {
                                    members: Vec::new(),
                                    properties: PropertyStore::new(),
                                },
                                child_parent_props,
                                depth.saturating_add(1),
                                rec_state,
                            )?;
                            Ok((CompiledType::Complex(empty_seq), None))
                        }
                    };
                    rec_state.active_complex_types.pop();
                    ct_res?
                } else {
                    let qtag = if let Some(ref p) = qname.prefix {
                        alloc::format!("{}:{}", p, qname.local_name)
                    } else {
                        qname.local_name.clone()
                    };
                    let msg = alloc::format!(
                        "Schema Definition Error: No type definition found for {}",
                        qtag
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        };

        Ok(result)
    }
}
