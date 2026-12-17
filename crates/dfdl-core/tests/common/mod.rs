//! Shared integration test DSL helpers for `dfdl-core`.

#![allow(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::field_reassign_with_default
)]

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::{
    DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::parser::{ParserEngine, ValidationMode};
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledElement, CompiledSequence, CompiledType, NodeId, ResolvedProperties, TermKind,
};
use dfdl_core::schema::semantic::SemanticSchema;
use dfdl_core::types::QName;

/// Adds a simple scalar element term to `builder` and returns its [`TermId`].
pub fn simple_elem(
    builder: &mut SchemaBuilder,
    name: &str,
    simple_type: DfdlSimpleType,
    props: ResolvedProperties,
) -> NodeId {
    builder
        .add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir: CompiledType::Simple(simple_type),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap()
}

/// Adds a complex element wrapping `model_id` to `builder` and returns its [`TermId`].
pub fn complex_elem(
    builder: &mut SchemaBuilder,
    name: &str,
    model_id: NodeId,
    props: ResolvedProperties,
) -> NodeId {
    builder
        .add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir: CompiledType::Complex(model_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap()
}

/// Builds a compiled single-element schema rooted at `name`.
pub fn single_element_schema(
    name: &str,
    simple_type: DfdlSimpleType,
    props: ResolvedProperties,
) -> SemanticSchema {
    let mut builder = SchemaBuilder::new();
    let root_id = simple_elem(&mut builder, name, simple_type, props);
    builder.set_root(root_id);
    builder.build_semantic().unwrap()
}

/// Builds a compiled schema rooted at complex `root_name` containing a sequence of `members`.
pub fn seq_schema(
    root_name: &str,
    seq_props: ResolvedProperties,
    root_props: ResolvedProperties,
    members: Vec<NodeId>,
    mut builder: SchemaBuilder,
) -> SemanticSchema {
    let seq_id = builder
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members }),
            seq_props,
        )
        .unwrap();
    let root_id = complex_elem(&mut builder, root_name, seq_id, root_props);
    builder.set_root(root_id);
    builder.build_semantic().unwrap()
}

/// Parses `bytes` under `schema` with default settings (`ValidationMode::Off`).
pub fn parse_bytes(schema: &SemanticSchema, bytes: &[u8]) -> DFDLResult<InfosetDocument> {
    parse_bytes_with_mode(schema, bytes, ValidationMode::Off)
}

/// Parses `bytes` under `schema` using the specified `mode`.
pub fn parse_bytes_with_mode(
    schema: &SemanticSchema,
    bytes: &[u8],
    mode: ValidationMode,
) -> DFDLResult<InfosetDocument> {
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(schema, &mut reader);
    engine.set_validation_mode(mode);
    engine.parse_document()
}

/// Unparses `doc` under `schema` and returns the emitted bytes.
pub fn unparse_doc(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let mut engine = UnparserEngine::new(schema, &mut writer);
        engine.unparse_document(doc)?;
    }
    writer.flush()?;
    Ok(writer.into_sink().into_vec())
}

/// Unparses a single simple root element `(name, val)` under `schema`.
pub fn unparse_single(schema: &SemanticSchema, name: &str, val: DfdlValue) -> DFDLResult<Vec<u8>> {
    let doc = doc_simple(name, val);
    unparse_doc(schema, &doc)
}

/// Parses `bytes` under `schema`, asserts unparse reproduces the bytes identically, and returns the doc.
pub fn roundtrip(schema: &SemanticSchema, bytes: &[u8]) -> InfosetDocument {
    let doc = parse_bytes(schema, bytes).unwrap();
    let out = unparse_doc(schema, &doc).unwrap();
    assert_eq!(out, bytes);
    doc
}

/// Constructs an [`InfosetDocument`] with a single simple root element `(name, val)`.
pub fn doc_simple(name: &str, val: DfdlValue) -> InfosetDocument {
    InfosetDocument::with_root(InfosetElement::simple(
        QName::local(name),
        ElementState::Value(val),
    ))
}

/// Extracts the root element's [`DfdlValue`] (panicking if missing or non-valued).
pub fn root_value(doc: &InfosetDocument) -> &DfdlValue {
    match &doc.root.as_ref().unwrap().state {
        ElementState::Value(v) => v,
        other => panic!("expected Value on root, got {other:?}"),
    }
}

/// Extracts `(local_name, &DfdlValue)` pairs from all direct child elements of the root.
pub fn child_values(doc: &InfosetDocument) -> Vec<(&str, Option<&DfdlValue>)> {
    let root = doc.root.as_ref().unwrap();
    root.children
        .iter()
        .map(|node| match node {
            InfosetNode::Element(elem) => {
                let val = match &elem.state {
                    ElementState::Value(v) => Some(v),
                    _ => None,
                };
                (elem.name.local_name.as_str(), val)
            }
        })
        .collect()
}
