//! Post-resolution validation of binary/text representations, bit lengths, and calendar patterns.
//!
//! # Architecture Role
//!
//! This module coordinates the representation-specific validation passes executed during
//! element lowering once property scoping, `repType` / `prefixLengthType` inheritance, and
//! `ResolvedProperties` assembly have completed. It fans out across four specialized
//! submodules covering alignment/patterns, binary numbers, calendars, and text numbers.
//!
//! # Key Invariants
//!
//! - All checks assume `args.elem_scope` and `resolved_props` reflect fully inherited
//!   `dfdl:*` properties for the element being lowered.
//! - Validation fails fast on the first `SchemaDefinition` error, while non-fatal
//!   diagnostics from binary checks are appended to `warnings`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors and representation checks)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Encoding and character representation properties)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, and length properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type physical representations)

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
    /// Runs all post-resolution physical representation checks on a lowered element.
    ///
    /// Executes five sequential validation passes covering binary numbers, text numbers,
    /// booleans and framing, calendar types, and text alignment/number-pattern syntax.
    ///
    /// # Arguments
    ///
    /// * `_schema` - Parsed XSD schema AST (unused here; kept for uniform lowering pass signatures).
    /// * `elem` - Element AST node whose `local_name` and direct attributes anchor diagnostics.
    /// * `args` - Bundled `ResolvedValidationArgs` carrying `elem_scope`, `compiled_type`, and resolution context.
    /// * `resolved_props` - Resolved IR properties for the element; binary checks may refine fields in place.
    /// * `warnings` - Accumulator for non-fatal compiler warnings produced during validation.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when every representation check succeeds.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (typically `DFDLErrorKind::SchemaDefinition`) from the first
    /// failing sub-pass, short-circuiting subsequent checks.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
    pub(super) fn validate_binary_and_text_resolved(
        &self,
        _schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        // 1. Validate binary numeric bit-lengths, signedness, float lengths, and packed decimal rules.
        self.validate_binary_numbers_resolved(elem, args, resolved_props, warnings)?;
        // 2. Validate text number constraints (zoned encoding/patterns, separators, exponents, inf/NaN, rounding).
        self.validate_text_numbers_resolved(elem, args, resolved_props)?;
        // 3. Validate binary boolean representations, byte order, encoding, and framing rules.
        self.validate_boolean_and_framing_resolved(elem, args, resolved_props)?;
        // 4. Validate binary and text calendar (date/time/dateTime) patterns, time zones, and BCD/packed rules.
        self.validate_calendar_resolved(elem, args, resolved_props)?;
        // 5. Validate mandatory text bit-alignment and textNumberPattern pad specifier multiplicity.
        Self::validate_text_alignment_and_pattern_resolved(args, resolved_props)?;
        Ok(())
    }
}
