//! Post-resolution validation of binary/text representations, bit lengths, and calendar patterns.
//!
//! Normative reference: [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100), [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

mod alignment_checks;
mod binary_checks;
mod calendar_checks;
mod text_checks;

use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_core::schema::ir::ResolvedProperties;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    pub(super) fn validate_binary_and_text_resolved(
        &self,
        _schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        self.validate_binary_numbers_resolved(elem, args, resolved_props, warnings)?;
        self.validate_text_numbers_resolved(elem, args, resolved_props)?;
        self.validate_boolean_and_framing_resolved(elem, args, resolved_props)?;
        self.validate_calendar_resolved(elem, args, resolved_props)?;
        Self::validate_text_alignment_and_pattern_resolved(args, resolved_props)?;
        Ok(())
    }
}
