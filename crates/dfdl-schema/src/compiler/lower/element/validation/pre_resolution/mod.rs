//! Pre-resolution static validation for element facets, occurrence constraints, and length/representation compatibility.
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198).

mod calc_checks;
mod framing_checks;
mod nil_checks;
mod occurrence_checks;

use dfdl_core::error::DFDLResult;
use dfdl_core::expr::{PropertyScope, PropertyStore};
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    /// Validates static element properties and occurrence/framing constraints prior to IR resolution.
    pub(in super::super) fn validate_element_pre_resolution(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        is_ref: bool,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        self.validate_pre_resolution_facets_and_occurs(elem, compiled_type, effective_elem_props, elem_scope)?;
        let has_ivc = effective_elem_props.get_property("inputValueCalc").is_some();
        let has_ovc = effective_elem_props.get_property("outputValueCalc").is_some();
        self.validate_pre_resolution_representation_lengths(elem, compiled_type, effective_elem_props, elem_scope, has_ivc)?;
        Self::validate_pre_resolution_nillable(elem, compiled_type, effective_elem_props, elem_scope, has_ivc)?;
        self.validate_pre_resolution_calcs_and_occurs_expr(schema, elem, compiled_type, effective_elem_props, has_ivc, has_ovc)?;
        self.validate_pre_resolution_required_lengths(schema, elem, is_ref, compiled_type, effective_elem_props, elem_scope)?;
        Ok(())
    }
}
