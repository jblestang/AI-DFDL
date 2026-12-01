//! Element lowering to CompiledSchema IR terms.

mod complex_type;
mod type_resolution;
pub(in crate::compiler::lower) mod validation;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::{PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledElement, CompiledType, NodeId, ResolvedProperties, TermKind,
};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Input bundle for lowering an element's XSD type and default value into IR.
pub(super) struct ElementTypeLowerArgs<'a> {
    pub(super) ref_type: &'a XsdType,
    pub(super) ref_default: &'a Option<alloc::string::String>,
    pub(super) effective_props_ref: &'a PropertyStore,
    pub(super) effective_elem_props: &'a PropertyStore,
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

impl SchemaCompiler {
    pub(crate) fn lower_element_to_ir_bounded(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        elem: &XsdElement,
        parent_props: &PropertyStore,
        depth: usize,
    ) -> DFDLResult<NodeId> {
        if depth >= 64 {
            let compiled_elem = CompiledElement {
                name: elem.name.clone(),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: elem.min_occurs,
                max_occurs: elem.max_occurs,
                is_nillable: elem.is_nillable,
                default_value: None,
            };
            return builder.add_term_with_props(
                elem.name.clone(),
                TermKind::Element(compiled_elem),
                ResolvedProperties::default(),
            );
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
        let global_scope = PropertyScope::root(&schema.global_format);
        let parent_scope = global_scope.child(parent_props);
        let elem_scope = parent_scope.child(&meta.effective_elem_props);

        let direct_prefix_desc = self.resolve_prefix_length_descriptor(
            schema,
            elem,
            &meta.effective_elem_props,
            meta.resolved_global_format.as_ref(),
        )?;

        let (mut compiled_type, default_value) = self.lower_element_type_to_ir(
            builder,
            schema,
            elem,
            ElementTypeLowerArgs {
                ref_type: meta.ref_type,
                ref_default: &meta.ref_default,
                effective_props_ref: meta.effective_props_ref,
                effective_elem_props: &meta.effective_elem_props,
                depth,
            },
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

        let mut resolved_props = meta
            .effective_elem_props
            .to_resolved_properties_with_limits(Some(parent_props), &self.resource_limits())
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

        let compiled_elem = CompiledElement {
            name: elem.name.clone(),
            type_ir: compiled_type,
            min_occurs: elem.min_occurs,
            max_occurs: elem.max_occurs,
            is_nillable: elem.is_nillable,
            default_value,
        };

        let node_id = builder.add_term_with_props(
            elem.name.clone(),
            TermKind::Element(compiled_elem),
            resolved_props,
        )?;

        Ok(node_id)
    }
}
