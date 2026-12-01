//! Lowering of resolved element `XsdType` definitions (simple, sequence, choice, named types) to IR.

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::CompiledType;
use dfdl_core::types::QName;

use crate::compiler::lower::helpers::parse_default_value;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdSequence, XsdType};

impl SchemaCompiler {
    /// Validates inline sequence constraints that must hold on reachable lowered elements
    /// (complex types may not have a hiddenGroupRef model group, nor empty sequences without
    /// explicit lengthKind, binary representation, or nillable).
    fn validate_complex_inline_sequence(
        seq: &XsdSequence,
        elem: &XsdElement,
        effective_elem_props: &PropertyStore,
    ) -> DFDLResult<()> {
        if seq.properties.get_property("hiddenGroupRef").is_some() {
            if seq.members.len() > 1
                || seq.properties.get_property("__dfdl_hidden_group_ref_attr").is_none()
            {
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
            if !has_explicit_lk && !is_binary && !elem.is_nillable {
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
    ) -> DFDLResult<(CompiledType, Option<DfdlValue>)> {
        let super::ElementTypeLowerArgs {
            ref_type,
            ref_default,
            effective_props_ref,
            effective_elem_props,
            depth,
        } = args;
        let result = match ref_type {
            XsdType::Simple(st) => {
                let default_val = if let Some(ref s) = ref_default {
                    match parse_default_value(s, *st, Some(&builder.variable_map)) {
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
                Self::validate_complex_inline_sequence(seq, elem, effective_elem_props)?;
                let seq_id = self.lower_sequence_to_ir_bounded(
                    builder,
                    schema,
                    seq,
                    effective_elem_props,
                    depth.saturating_add(1),
                )?;
                (CompiledType::Complex(seq_id), None)
            }
            XsdType::InlineChoice(choice) => {
                let choice_id = self.lower_choice_to_ir_bounded(
                    builder,
                    schema,
                    choice,
                    effective_elem_props,
                    depth.saturating_add(1),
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
                let resolved_ns = if let Some(ref p) = qname.prefix {
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .find(|(prefix, _)| prefix == p)
                        .map(|(_, uri)| uri.as_str())
                } else {
                    None
                };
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
                    let mut type_depth: usize = 0;
                    while let XsdType::Complex(ref next_qname) = curr_type {
                        if type_depth >= 32 {
                            break;
                        }
                        type_depth = type_depth.saturating_add(1);
                        let next_ns = if let Some(ref p) = next_qname.prefix {
                            effective_props_ref
                                .in_scope_namespaces()
                                .iter()
                                .find(|(prefix, _)| prefix == p)
                                .map(|(_, uri)| uri.as_str())
                        } else {
                            None
                        };
                        let next_st = schema.find_named_simple_type(next_ns, &next_qname.local_name);
                        if let Some(next_st) = next_st {
                            curr_type = &next_st.xsd_type;
                        } else {
                            break;
                        }
                    }
                    let st = match curr_type {
                        XsdType::Simple(s) => *s,
                        _ => DfdlSimpleType::String,
                    };
                    let default_val = if let Some(ref s) = ref_default {
                        match parse_default_value(s, st, Some(&builder.variable_map)) {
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
                } else if let Some((_, type_def)) = schema.find_named_complex_type(
                    qname_with_ns.namespace.as_deref(),
                    &qname_with_ns.local_name,
                ) {
                    match type_def {
                        XsdType::InlineSequence(seq) => {
                            Self::validate_complex_inline_sequence(seq, elem, effective_elem_props)?;
                            let seq_id = self.lower_sequence_to_ir_bounded(
                                builder,
                                schema,
                                seq,
                                effective_elem_props,
                                depth.saturating_add(1),
                            )?;
                            (CompiledType::Complex(seq_id), None)
                        }
                        XsdType::InlineChoice(choice) => {
                            let choice_id = self.lower_choice_to_ir_bounded(
                                builder,
                                schema,
                                choice,
                                effective_elem_props,
                                depth.saturating_add(1),
                            )?;
                            (CompiledType::Complex(choice_id), None)
                        }
                        XsdType::EmptyComplex => {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: A complex type must have exactly one model-group element child which is a sequence, choice, or group reference.",
                            ));
                        }
                        _ => {
                            let empty_seq = self.lower_sequence_to_ir_bounded(
                                builder,
                                schema,
                                &XsdSequence {
                                    members: Vec::new(),
                                    properties: PropertyStore::new(),
                                },
                                effective_elem_props,
                                depth.saturating_add(1),
                            )?;
                            (CompiledType::Complex(empty_seq), None)
                        }
                    }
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
