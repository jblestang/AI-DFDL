//! Static Schema Definition validations and `dfdlx:repType` / facet / representation checks for elements.
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

mod pre_resolution;
pub(in crate::compiler::lower) mod rep_type_and_facets;
mod repr_checks;

use dfdl_core::error::DFDLResult;
use dfdl_core::schema::ir::ResolvedProperties;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

#[inline]
pub(super) fn clean_elem_type_name(elem: &XsdElement) -> &str {
    elem.type_name
        .as_deref()
        .map(|s| s.split_once(':').map_or(s, |(_, local)| local))
        .unwrap_or("")
}

impl SchemaCompiler<'_> {
    /// Applies `prefixLengthType` / `dfdlx:repType` inheritance and validates post-resolution format constraints.
    pub(super) fn apply_rep_type_and_validate_resolved(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut alloc::vec::Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        self.validate_rep_type_and_facets_resolved(schema, elem, &args, resolved_props, warnings)?;
        self.validate_binary_and_text_resolved(schema, elem, &args, resolved_props, warnings)
    }
}
