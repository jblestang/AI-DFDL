//! Smoke tests exercising the shared integration `test_dsl` helpers in `common`.

#![allow(
    missing_docs,
    unused_imports,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::field_reassign_with_default
)]

mod common;

use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_core::schema::types::{LengthKind, Representation};
use dfdl_hir::ir::{ResolvedProperties};

#[test]
fn test_dsl_single_element_roundtrip_and_helpers() {
    let props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    let schema = common::single_element_schema("item", DfdlSimpleType::String, props);
    let doc = common::roundtrip(&schema, b"hello");
    assert_eq!(common::root_value(&doc), &DfdlValue::String("hello".into()));
    let encoded = common::unparse_single(&schema, "item", DfdlValue::String("world".into())).unwrap();
    assert_eq!(encoded, b"world");
}

#[test]
fn test_dsl_sequence_schema_and_child_values() {
    let mut builder = SchemaBuilder::new();
    let props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    let a = common::simple_elem(&mut builder, "a", DfdlSimpleType::Int, props.clone());
    let b = common::simple_elem(&mut builder, "b", DfdlSimpleType::String, props);
    let seq_props = ResolvedProperties {
        separator_prop: Some(",".into()),
        ..Default::default()
    };
    let schema = common::seq_schema(
        "rec",
        seq_props,
        ResolvedProperties::default(),
        vec![a, b],
        builder,
    );
    let doc = common::roundtrip(&schema, b"42,ok");
    let children = common::child_values(&doc);
    assert_eq!(children.len(), 2);
    assert_eq!(children[0], ("a", Some(&DfdlValue::Int(42))));
    assert_eq!(children[1].0, "b");
}
