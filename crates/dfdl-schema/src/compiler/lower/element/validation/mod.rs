//! Static Schema Definition validations and `dfdlx:repType` / facet / representation checks for elements.
//!
//! # Architecture Role
//!
//! This module groups element-level validation passes invoked during schema lowering in
//! `crates::compiler::lower::element`:
//! - `pre_resolution`: checks run on raw `PropertyStore` and `XsdElement` metadata prior to
//!   resolving inherited properties into `ResolvedProperties`.
//! - `rep_type_and_facets`: applies `prefixLengthType` and `dfdlx:repType` property inheritance
//!   and checks XSD facets and binary/decimal alignment rules.
//! - `repr_checks`: validates resolved physical representations (binary numbers, text numbers,
//!   booleans/framing, calendars, and alignment/number-pattern syntax).
//!
//! # Key Invariants
//!
//! - Pre-resolution checks execute before property resolution so syntax errors in expressions
//!   and invalid property combinations fail early.
//! - Post-resolution validation assumes `ResolvedProperties` and `ResolvedValidationArgs` reflect
//!   the full lexical scoping chain (`global -> parent -> element/type`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (DFDL properties and scoping)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, and length properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type physical representations)

// Pre-resolution checks for facets, occurrences, framing, nillables, and calculated expressions.
pub(super) mod pre_resolution;
// Post-resolution `prefixLengthType`, `dfdlx:repType`, facet contradiction, and alignment checks.
pub(in crate::compiler::lower) mod rep_type_and_facets;
// Post-resolution binary, text, boolean, calendar, and alignment/pattern representation checks.
mod repr_checks;
// Strict DFDL 1.0 §10 missing-property validation for elements, sequences, and choices.
pub(in crate::compiler::lower) mod required_props;

use dfdl_core::error::DFDLResult;
use dfdl_hir::ir::ResolvedProperties;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

/// Extracts the unqualified local type name from an `XsdElement`'s optional `type_name`.
///
/// Strips any XML namespace prefix (`prefix:local` -> `local`) so validation passes can match
/// built-in XSD simple type names uniformly regardless of prefix spelling (`xs:`, `xsd:`, etc.).
///
/// # Arguments
///
/// * `elem` - Element AST node whose `type_name` attribute is inspected.
///
/// # Returns
///
/// The local type name slice, or `""` if `elem.type_name` is `None` (for example, inline
/// anonymous simple or complex types).
#[inline]
pub(super) fn clean_elem_type_name(elem: &XsdElement) -> &str {
    // Strip the optional `prefix:` qualifier while preserving unprefixed names as-is.
    elem.type_name
        .as_deref()
        .map(|s| s.split_once(':').map_or(s, |(_, local)| local))
        .unwrap_or("")
}

/// Applies `prefixLengthType` / `dfdlx:repType` inheritance and validates post-resolution format constraints.
///
/// Runs the two post-resolution validation stages in sequence after `ResolvedProperties` has
/// been built for `elem`: first applying `prefixLengthType` / `dfdlx:repType` inheritance and
/// facet/alignment checks, then verifying binary and text representation invariants.
///
/// # Arguments
///
/// * `schema` - Parsed XSD schema AST used to resolve `repType` and global definitions.
/// * `elem` - Element AST node being lowered.
/// * `args` - Bundled `ResolvedValidationArgs` carrying scoping, compiled type, and prefix-length metadata.
/// * `resolved_props` - Mutable resolved IR properties; `repType` / `prefixLengthType` and binary checks may enrich or normalize fields in place.
/// * `warnings` - Accumulator for non-fatal Schema Definition Warnings emitted during validation.
///
/// # Returns
///
/// Returns `Ok(())` when all post-resolution checks succeed.
///
/// # Errors
///
/// Returns a `DFDLError` (typically `DFDLErrorKind::SchemaDefinition`) if `repType`/facet
/// validation or binary/text representation checks fail.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
/// - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
pub(super) fn apply_rep_type_and_validate_resolved(
    compiler: &SchemaCompiler<'_>,
    schema: &XsdSchema,
    elem: &XsdElement,
    args: super::ResolvedValidationArgs<'_>,
    resolved_props: &mut ResolvedProperties,
    warnings: &mut alloc::vec::Vec<alloc::string::String>,
) -> DFDLResult<()> {
    // Stage 1: Attach `prefixLengthType`, inherit `dfdlx:repType` properties, and check facets/alignment.
    compiler.validate_rep_type_and_facets_resolved(
        schema,
        elem,
        &args,
        resolved_props,
        warnings,
    )?;
    // Stage 2: Validate physical binary, text, boolean, calendar, and pattern properties.
    repr_checks::validate_binary_and_text_resolved(
        compiler.disallow_signed_integer_length_1bit,
        schema,
        elem,
        &args,
        resolved_props,
        warnings,
    )
}
