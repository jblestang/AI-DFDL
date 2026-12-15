//! Element lowering to CompiledSchema IR terms.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100).

mod complex_type;
mod type_resolution;
pub(in crate::compiler::lower) mod validation;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledElement, CompiledType, NodeId, TermKind,
};

use super::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Input bundle for lowering an element's XSD type and default value into IR.
pub(super) struct ElementTypeLowerArgs<'a> {
    pub(super) ref_type: &'a XsdType,
    pub(super) ref_default: &'a Option<alloc::string::String>,
    pub(super) effective_props_ref: &'a PropertyStore,
    pub(super) effective_elem_props: &'a PropertyStore,
    pub(super) child_parent_props: &'a PropertyStore,
    pub(super) depth: usize,
}

/// Input bundle for resolved `repType` / `prefixLengthType` inheritance and post-resolution validation.
pub(super) struct ResolvedValidationArgs<'a> {
    pub(super) target_global: Option<&'a XsdElement>,
    pub(super) parent_props: &'a PropertyStore,
    pub(super) effective_elem_props: &'a PropertyStore,
    pub(super) elem_scope: &'a PropertyScope<'a>,
    pub(super) compiled_type: &'a CompiledType,
    pub(super) direct_prefix_desc: Option<dfdl_core::schema::ir::PrefixLengthDescriptor>,
    pub(super) elem_has_direct_pat: bool,
}

impl SchemaCompiler<'_> {
    pub(in crate::compiler::lower) fn lower_element_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        elem: &XsdElement,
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

        let mut meta = self
            .resolve_element_ref_and_props(schema, elem, parent_props)
            .map_err(|e| {
                let msg = e.message.as_str();
                if msg.contains(&elem.name.local_name) {
                    e
                } else {
                    DFDLError::new(
                        e.kind,
                        &alloc::format!("{} on element '{}'", msg, elem.name.local_name),
                    )
                }
            })?;
        for warn in core::mem::take(&mut meta.warnings) {
            builder.add_warning(warn);
        }

        let elem_ref_key = if meta.is_ref {
            meta.target_global.map(|g| {
                (
                    g.name.namespace.as_ref().map(|ns| alloc::string::String::from(ns.as_str())),
                    g.name.local_name.clone(),
                )
            })
        } else {
            None
        };
        if let Some(ref key) = elem_ref_key {
            if rec_state.active_element_refs.contains(key) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Circular element reference detected for '{}'",
                        key.1
                    ),
                ));
            }
            rec_state.active_element_refs.push(key.clone());
        }

        let result = (|| -> DFDLResult<NodeId> {
            let global_scope = PropertyScope::root(meta.effective_doc_format.as_ref());
            let parent_scope = global_scope.child(parent_props);
            let elem_scope = parent_scope.child(&meta.effective_elem_props);

            let direct_prefix_desc = self.resolve_prefix_length_descriptor(
                schema,
                elem,
                &meta.effective_elem_props,
                meta.effective_doc_format.as_ref(),
            )?;

            let child_parent_props = crate::compiler::lower::helpers::lexical_child_parent_props(
                parent_props,
                meta.effective_props_ref,
                None,
            );
            let (mut compiled_type, default_value) = self.lower_element_type_to_ir(
                builder,
                schema,
                elem,
                ElementTypeLowerArgs {
                    ref_type: meta.ref_type,
                    ref_default: &meta.ref_default,
                    effective_props_ref: meta.effective_props_ref,
                    effective_elem_props: &meta.effective_elem_props,
                    child_parent_props: &child_parent_props,
                    depth,
                },
                rec_state,
            )?;

            if meta.effective_elem_props.get_property("objectKind") == Some("bytes")
                && compiled_type == CompiledType::Simple(DfdlSimpleType::String)
            {
                compiled_type = CompiledType::Simple(DfdlSimpleType::HexBinary);
            }

            self.validate_element_pre_resolution(
                schema,
                elem,
                meta.is_ref,
                &compiled_type,
                &meta.effective_elem_props,
                &elem_scope,
            )?;

            let structural_parent =
                crate::compiler::lower::helpers::structural_parent_context(parent_props);
            let mut resolved_props = meta
                .effective_elem_props
                .to_resolved_properties_with_limits(
                    Some(&structural_parent),
                    &self.resource_limits(),
                )
                .map_err(|e| {
                    let msg = e.message.as_str();
                    if msg.contains(&elem.name.local_name) {
                        e
                    } else {
                        DFDLError::new(
                            e.kind,
                            &alloc::format!("{} on element '{}'", msg, elem.name.local_name),
                        )
                    }
                })?;

            let mut elem_warnings: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
            self.apply_rep_type_and_validate_resolved(
                schema,
                elem,
                ResolvedValidationArgs {
                    target_global: meta.target_global,
                    parent_props,
                    effective_elem_props: &meta.effective_elem_props,
                    elem_scope: &elem_scope,
                    compiled_type: &compiled_type,
                    direct_prefix_desc,
                    elem_has_direct_pat: meta.elem_has_direct_calendar_pattern,
                },
                &mut resolved_props,
                &mut elem_warnings,
            )?;
            for warn in elem_warnings {
                builder.add_warning(warn);
            }

            if let CompiledType::Simple(st) = compiled_type {
                let raw_fixed = meta
                    .target_global
                    .and_then(|g| g.fixed_value.as_ref())
                    .or(elem.fixed_value.as_ref());
                if let Some(fixed_str) = raw_fixed {
                    if let Some(fixed_val) =
                        crate::compiler::lower::helpers::parse_element_default_value(fixed_str, st)
                    {
                        resolved_props.ext_mut().fixed_value = Some(fixed_val);
                    }
                }
            }

            let compiled_elem = CompiledElement {
                name: elem.name.clone(),
                type_ir: compiled_type,
                min_occurs: elem.min_occurs,
                max_occurs: elem.max_occurs,
                is_nillable: meta.is_nillable,
                default_value,
            };

            builder.add_term_with_props(
                elem.name.clone(),
                TermKind::Element(compiled_elem),
                resolved_props,
            )
        })();

        if elem_ref_key.is_some() {
            rec_state.active_element_refs.pop();
        }
        result
    }
}
