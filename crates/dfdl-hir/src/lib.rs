//! Compile-time High-Level Schema IR (HIR), Property Resolution, and HIR-to-SIR Lowering.
//!
//! Holds the compile-time schema graph (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`),
//! property scoping/resolution (`PropertyStore`, `PropertyScope`, `PropertyMeta`),
//! `SchemaBuilder`, static path/expression validation (calling `dfdl-expression` directly for
//! constant folding and UDF resolution), and the `SemanticLowerer` producing immutable
//! `dfdl_sir::semantic::SemanticSchema` plans.
//!
//! Runtime execution engines (`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-jit`)
//! operate solely on `dfdl-core`'s lowered Semantic IR (SIR) and have zero normal dependency on
//! `dfdl-hir`.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub mod builder;
pub mod ir;
pub mod lowering;
pub mod properties;

pub use builder::SchemaBuilder;
/// Re-exported SIR scalar/enum schema types so `dfdl-schema` compiler passes depend on
/// `dfdl-hir` rather than importing `dfdl-sir` directly.
pub use dfdl_sir::types;
pub use dfdl_sir::types::{DfdlProp, DfdlPropExpr};
pub use ir::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    ResolvedProperties, TermKind,
};
pub use lowering::{LoweringOptions, SemanticLowerer};
pub use properties::{PropertyMergePolicy, PropertyMeta, PropertyScope, PropertyStore};

#[cfg(any(test, feature = "test-helpers"))]
use dfdl_infoset::DfdlSimpleType;
use dfdl_sir::types::{LengthKind, TextPadKind, TextTrimKind};
#[cfg(any(test, feature = "test-helpers"))]
use dfdl_sir::{semantic::SemanticSchema, types::NodeId};
#[cfg(any(test, feature = "test-helpers"))]
use dfdl_types::QName;

/// Test-helper constructing a single-root simple-element `SemanticSchema` for codec unit tests.
#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
#[allow(clippy::unwrap_used)]
pub fn build_test_term_schema(
    props: ResolvedProperties,
    simple_type: DfdlSimpleType,
    disallow_1bit_signed: bool,
) -> (SemanticSchema, NodeId) {
    let mut b = SchemaBuilder::new();
    b.set_disallow_signed_integer_length_1bit(disallow_1bit_signed);
    let elem = CompiledElement {
        name: QName::local("root"),
        type_ir: CompiledType::Simple(simple_type),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let root_id = b
        .add_term_with_props(QName::local("root"), TermKind::Element(elem), props)
        .unwrap();
    b.set_root(root_id);
    (b.build_semantic().unwrap(), root_id)
}

/// Returns whether `textBooleanTrueRep` and `textBooleanFalseRep` tokens must share equal
/// length for a given `ResolvedProperties` configuration (DFDL §13.9).
#[must_use]
pub fn text_boolean_requires_equal_length(props: &ResolvedProperties) -> bool {
    matches!(
        props.length_kind,
        LengthKind::Explicit | LengthKind::Implicit
    ) && (props.text_pad_kind == TextPadKind::None || props.text_trim_kind == TextTrimKind::None)
}
