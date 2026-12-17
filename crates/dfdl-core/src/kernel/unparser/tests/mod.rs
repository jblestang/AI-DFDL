//! Unit tests for DFDL unparser engine.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

pub(super) use super::*;
pub(super) use super::element::*;
pub(super) use super::framing::*;
pub(super) use crate::infoset::DfdlValue;
pub(super) use crate::io::bitstream::BitWriter;
pub(super) use crate::io::sink::VecByteSink;
pub(super) use crate::io::traits::{BitOrder, ByteOrder};
pub(super) use crate::schema::builder::SchemaBuilder;
pub(super) use crate::schema::ir::{LengthKind, Representation, ResolvedProperties, TermKind};

    /// Unparses `val` as binary with the given byte order and returns the emitted bytes.
    pub(super) fn unparse_binary_bytes(val: &DfdlValue, order: ByteOrder) -> alloc::vec::Vec<u8> {
        unparse_binary_bytes_len(val, order, None)
    }

    /// Like [`unparse_binary_bytes`] with an optional explicit length in bits.
    pub(super) fn unparse_binary_bytes_len(
        val: &DfdlValue,
        order: ByteOrder,
        bits: Option<usize>,
    ) -> alloc::vec::Vec<u8> {
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Float),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            byte_order: order,
            length: bits,
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();
        {
            let mut unparser = UnparserEngine::new(&schema, &mut writer);
            let root_term = schema.semantic_term(root_id).unwrap();
            unparser.unparse_simple_value_for_term(root_term, val, None).unwrap();
        }
        writer.flush().unwrap();
        writer.into_sink().into_vec()
    }

    pub(crate) fn build_test_term_schema(
        props: ResolvedProperties,
        simple_type: crate::infoset::DfdlSimpleType,
        disallow_1bit_signed: bool,
    ) -> (crate::schema::semantic::SemanticSchema, crate::schema::types::NodeId) {
        let mut b = SchemaBuilder::new();
        b.set_disallow_signed_integer_length_1bit(disallow_1bit_signed);
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(simple_type),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = b
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        b.set_root(root_id);
        (b.build_semantic().unwrap(), root_id)
    }


mod basics;
mod framing_and_types;
mod internal_framing_and_escapes;
mod internal_scalars_and_validation;
mod internal_suspensions_and_choices;
