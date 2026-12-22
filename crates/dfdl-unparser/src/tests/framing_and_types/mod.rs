//! Unparser tests for DFDL framing, representations, layers, and simple types.
//!
//! # Architecture Role
//!
//! Groups the framing and simple-type serialization test suites under
//! `kernel::unparser::tests::framing_and_types`, and provides the shared
//! `wrap_term_root` fixture helper used to construct valid single-root
//! `SemanticSchema` instances around non-element model groups or complex-type
//! definitions.
//!
//! # Submodules
//!
//! - `framing_basic`: Core unparsing tests covering escape schemes, delimiter
//!   entity substitution, alignment and bit-order constraints, `leadingSkip` /
//!   `fillByte` padding, hidden groups, IEEE 754 floats, BCD/packed numbers,
//!   binary calendars, `xs:hexBinary`, DFDL layers, and engine error boundaries.
//! - `types_and_waves`: Targeted regression tests for raw-byte delimiters,
//!   multi-byte justification/padding, numeric sign/length edge cases, nil
//!   representations, calendar patterns, and wave-level unparser fixes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing properties (alignment, skip, fill, length, and delimiters)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types, escape schemes, and binary/text representations
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence and choice model groups

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;


/// Unit tests for framing, alignment, escape schemes, layers, and base simple types.
mod framing_basic;
/// Regression tests for raw-byte delimiters, padding, nil values, and simple-type edge cases.
mod types_and_waves;

/// Wraps a compiled model-group or complex-type `NodeId` in a synthetic
/// single-occurrence root element named `doc` and lowers the builder into a
/// `SemanticSchema`.
///
/// DFDL schemas require a global root element (`<xs:element>`) as the document
/// entry point. Tests that directly exercise sequence, choice, or layer-bearing
/// group terms call this helper so `SchemaBuilder::build_semantic` receives a
/// valid root element (`minOccurs = 1`, `maxOccurs = 1`, non-nillable, no
/// default value) backed by `CompiledType::Complex(term_id)`.
///
/// # Arguments
///
/// - `b`: Partially populated `SchemaBuilder` that already owns `term_id`.
/// - `term_id`: `NodeId` of the sequence, choice, or complex-content node to
///   attach as the complex type body of the synthetic `doc` root element.
///
/// # Returns
///
/// The lowered `SemanticSchema` with `doc` registered as its root term.
///
/// # Panics
///
/// Panics if registering the `doc` root element or lowering `b` into a
/// `SemanticSchema` fails (e.g., if `term_id` is invalid for `b`).
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — DFDL infoset document and root element model
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Model groups (`sequence` / `choice`) within complex types
pub(super) fn wrap_term_root(
    mut b: SchemaBuilder,
    term_id: dfdl_core::schema::types::NodeId,
) -> dfdl_core::schema::semantic::SemanticSchema {
    // Register a mandatory, non-nillable synthetic `doc` element wrapping `term_id`.
    let doc_id = b
        .add_term(
            dfdl_core::types::QName::local("doc"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("doc"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(term_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Designate `doc` as the schema root before lowering to `SemanticSchema`.
    b.set_root(doc_id);
    b.build_semantic().unwrap()
}
