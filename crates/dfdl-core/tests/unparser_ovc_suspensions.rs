//! Split integration tests from `dfdl-core`.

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

extern crate alloc;

use alloc::string::ToString;
use alloc::vec;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::parser::{ParserEngine, ValidationMode};
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::*;
use dfdl_core::types::QName;

    #[test]
    fn test_unparse_forward_and_chained_ovc_suspensions() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        b.define_variable(
            dfdl_core::types::QName::local("v_late"),
            dfdl_core::infoset::DfdlSimpleType::Int,
            None,
        );

        let hdr_a_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ ./../hdr_b + 1 }").unwrap()),
            ..Default::default()
        };
        let hdr_a_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("hdr_a"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("hdr_a"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hdr_a_props,
            )
            .unwrap();

        let hdr_b_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ $v_late * 2 }").unwrap()),
            ..Default::default()
        };
        let hdr_b_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("hdr_b"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("hdr_b"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hdr_b_props,
            )
            .unwrap();

        let tail_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(1),
            set_variables_compiled: alloc::vec![(
                dfdl_core::types::QName::local("v_late"),
                None,
                String::from("{ . }"),
            )],
            ..Default::default()
        };
        let tail_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("tail"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("tail"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                tail_props,
            )
            .unwrap();

        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_a_id, hdr_b_id, tail_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut root_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("tail"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(10)),
                ),
            ))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.into_sink().as_slice(), &[21, 20, 10]);
    }


    #[test]
    fn test_unparse_circular_ovc_suspension_reports_deadlock() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let a_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ ./../b + 1 }").unwrap()),
            ..Default::default()
        };
        let b_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ ./../a + 1 }").unwrap()),
            ..Default::default()
        };
        let a_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("a"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("a"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                a_props,
            )
            .unwrap();
        let b_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("b"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("b"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                b_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![a_id, b_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let root_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem);
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let err = unparser.unparse_document(&doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }


    #[test]
    fn test_measure_element_content_bits_with_cache_memoizes() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let child_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(2),
            ..Default::default()
        };
        let child_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("c"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("c"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                child_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![child_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut root_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("c"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedShort(42)),
                ),
            ))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem.clone());
        let path = dfdl_core::types::InfosetPath::parse("/root");
        let cache = core::cell::RefCell::new(dfdl_core::expr::eval::context::ContentLengthCache::new());
        let b1 = dfdl_core::kernel::unparser::element::measure_element_content_bits_with_cache(
            &schema,
            Some(&doc),
            &root_elem,
            &path,
            None,
            Some(&cache),
        )
        .unwrap();
        let b2 = dfdl_core::kernel::unparser::element::measure_element_content_bits_with_cache(
            &schema,
            Some(&doc),
            &root_elem,
            &path,
            None,
            Some(&cache),
        )
        .unwrap();
        assert_eq!(b1, 16);
        assert_eq!(b2, 16);
        assert_eq!(cache.borrow().len(), 1);
    }


    #[test]
    fn test_measure_content_bits_with_forward_variable_ovc() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        b.define_variable(
            dfdl_core::types::QName::local("hdrLen"),
            dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
            None,
        );
        let ovc_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(16),
            length_units: dfdl_core::schema::ir::LengthUnits::Bits,
            output_value_calc_prop: Some(
                dfdl_core::schema::ir::DfdlProp::parse_str("{ $hdrLen }").unwrap(),
            ),
            ..Default::default()
        };
        let hdr_size_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("hdrSize"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("hdrSize"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::UnsignedShort,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let payload_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Explicit,
            length: Some(24),
            length_units: dfdl_core::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        let payload_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("payload"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("payload"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                payload_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("contentsSeq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_size_id, payload_id],
                }),
            )
            .unwrap();
        let contents_id = b
            .add_term(
                dfdl_core::types::QName::local("contents"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("contents"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(contents_id);
        let schema = b.build_semantic().unwrap();

        let mut contents_elem =
            dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("contents"));
        contents_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("payload"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(1)),
                ),
            ))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(contents_elem.clone());
        let path = dfdl_core::types::InfosetPath::parse("/contents");
        let measured_bits = dfdl_core::kernel::unparser::element::measure_element_content_bits(
            &schema,
            Some(&doc),
            &contents_elem,
            &path,
            None,
        )
        .unwrap();
        assert_eq!(measured_bits, 40);
    }


    #[test]
    fn test_p1_5_suspension_preserves_alignment_and_cursor_trailing_suppression() {
        use dfdl_core::schema::ir::{AlignmentUnits, LengthKind, LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy};
    use dfdl_core::schema::semantic::SemanticSchema;

        // 1. Suspended OVC (1-byte unsignedByte) followed by 4-byte aligned unsignedByte:
        // Stream layout: [lead: 1B = 0x11] [ovc_byte: 1B = 0x42] [align=4 pad: 2B = 0xEE, 0xEE] [target: 1B = 0x42]
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        b.define_variable(
            dfdl_core::types::QName::local("afterVar"),
            dfdl_core::infoset::DfdlSimpleType::UnsignedByte,
            None,
        );
        let lead_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("lead"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("lead"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut ovc_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        ovc_props.output_value_calc_prop = Some(
            dfdl_core::schema::ir::DfdlProp::parse_str("{ $afterVar }").unwrap(),
        );
        let ovc_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("ovc_byte"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("ovc_byte"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let mut target_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            alignment: 4,
            alignment_units: AlignmentUnits::Bytes,
            fill_byte: 0xEE,
            ..Default::default()
        };
        target_props.set_variables_compiled.push((
            dfdl_core::types::QName::local("afterVar"),
            Some(dfdl_core::expr::parse_expr("0x42").unwrap_or_else(|_| dfdl_core::expr::parse_expr("66").unwrap())),
            String::from("66"),
        ));
        let target_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("target"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("target"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                target_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![lead_id, ovc_id, target_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut root_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("lead"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x11)),
                ),
            ))
            .unwrap();
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("target"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x42)),
                ),
            ))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem);
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        // Byte 0: 0x11 (lead), Byte 1: 0x42 (ovc_byte), Bytes 2..4: 0xEE, 0xEE (align to 4), Byte 4: 0x42 (target)
        assert_eq!(writer.into_sink().into_vec(), alloc::vec![0x11, 0x42, 0xEE, 0xEE, 0x42]);

        // 2. TrailingEmpty separator suppression with repeated QName: first `item` present, second optional `item` absent
        let mut bs = dfdl_core::schema::builder::SchemaBuilder::new();
        let req_item = bs
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("item"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let opt_item = bs
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("item"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let s_props = ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_position: SeparatorPosition::Infix,
            separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
            ..Default::default()
        };
        let s_id = bs
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![req_item, opt_item],
                }),
                s_props,
            )
            .unwrap();
        let sr_id = bs
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(s_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bs.set_root(sr_id);
        let schema_s = bs.build_semantic().unwrap();

        let mut sr_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        sr_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("item"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("A".into())),
                ),
            ))
            .unwrap();
        let doc_s = dfdl_core::infoset::InfosetDocument::with_root(sr_elem);
        let mut w_s = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_s = UnparserEngine::new(&schema_s, &mut w_s);
        u_s.unparse_document(&doc_s).unwrap();
        w_s.flush().unwrap();
        assert_eq!(w_s.into_sink().into_vec(), b"A");
    }


    #[test]
    fn test_infoset_present_ovc_suspends_and_variable_width_replays_alignment() {
        use dfdl_core::schema::ir::{AlignmentUnits, LengthKind, LengthUnits};

        // Layout: [ovc_txt: text delimited by "|" (OVC = xs:string(../val), len=3 for "100")]
        //         [aligned_bin: 4-byte aligned 1-byte uint (value = 0x2A), needs 0 pad bytes after "100|" (4 bytes)!]
        // Initially OVC assumes 0-1 bytes; only replay at exact bit offset gets exact 4-byte boundary!
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let ovc_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some("|".into()),
            output_value_calc_prop: Some(
                dfdl_core::schema::ir::DfdlProp::parse_str("{ xs:string(../val) }").unwrap(),
            ),
            ..Default::default()
        };
        let ovc_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("ovc_txt"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("ovc_txt"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let val_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("val"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("val"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::UnsignedByte,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    alignment: 4,
                    alignment_units: AlignmentUnits::Bytes,
                    fill_byte: 0xEE,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![ovc_id, val_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Include infoset-present ovc_txt with stale value "X" — must still suspend and emit "100|*" (4B aligned!)
        let mut root_elem =
            dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("ovc_txt"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("STALE".into())),
                ),
            ))
            .unwrap();
        root_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("val"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(100)),
                ),
            ))
            .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem);
        let mut writer =
            BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&schema, &mut writer)
            .unparse_document(&doc)
            .unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.into_sink().into_vec(), alloc::vec![b'1', b'0', b'0', b'|', 100]);
    }


    #[test]
    fn test_ovc_fn_error_fails_directly_not_deadlock() {
        use dfdl_core::schema::ir::LengthKind;

        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let ovc_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            output_value_calc_prop: Some(
                dfdl_core::schema::ir::DfdlProp::parse_str("{ fn:error('urn:test', 'ERR1', 'OVC_BOOM') }")
                    .unwrap(),
            ),
            ..Default::default()
        };
        let bad_id = b
            .add_term_with_props(
                dfdl_core::types::QName::local("bad"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("bad"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![bad_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let doc = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root")),
        );
        let mut writer =
            BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let err = UnparserEngine::new(&schema, &mut writer)
            .unparse_document(&doc)
            .unwrap_err();
        let msg = alloc::format!("{err}");
        assert!(msg.contains("OVC_BOOM"), "expected direct fn:error, got: {msg}");
        assert!(!msg.contains("deadlock"), "must not mask fn:error as deadlock: {msg}");
    }


    #[test]
    fn test_wave3_prefixed_subbyte_lsbf_and_cross_sequence_ovc_bubbling() {
        use dfdl_core::error::{DFDLError, DFDLErrorKind};
        use dfdl_core::schema::ir::{LengthKind, LengthUnits};

        // 1. Substring no longer fools is_suspendable_ovc_error; structured flag drives retryability.
        let unflagged = DFDLError::new(DFDLErrorKind::ExpressionError, "X does not exist");
        assert!(!unflagged.is_suspension_retryable());
        let flagged = DFDLError::new(DFDLErrorKind::ExpressionError, "custom").into_suspension_retryable();
        assert!(flagged.is_suspension_retryable());

        // 2. Complex lengthKind="prefixed" in sub-byte LSBF preserves exact 4-bit payload length (len=4 bits, val=0xA -> 0xA4)
        let mut bp = dfdl_core::schema::builder::SchemaBuilder::new();
        let nib_id = bp
            .add_term_with_props(
                dfdl_core::types::QName::local("nib"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("nib"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment_units: dfdl_core::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(4),
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq = bp
            .add_term_with_props(
                dfdl_core::types::QName::local("inner"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![nib_id],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment_units: dfdl_core::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let box_id = bp
            .add_term_with_props(
                dfdl_core::types::QName::local("box"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("box"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(inner_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment_units: dfdl_core::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bits,
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        dfdl_core::schema::ir::PrefixLengthDescriptor {
                            name: "pfx4".into(),
                            representation: Representation::Binary,
                            length: Some(4),
                            length_units: LengthUnits::Bits,
                            min_inclusive: None,
                            max_inclusive: None,
                            pad_char: None,
                            is_signed: false,
                            encoding: None,
                            byte_order: None,
                            bit_order: None,
                            nested: None,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        bp.set_root(box_id);
        let pfx_schema = bp.build_semantic().unwrap();

        let mut box_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("box"));
        box_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("nib"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(0xA)),
                ),
            ))
            .unwrap();
        let pfx_doc = dfdl_core::infoset::InfosetDocument::with_root(box_elem);
        let mut wp = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        UnparserEngine::new(&pfx_schema, &mut wp).unparse_document(&pfx_doc).unwrap();
        wp.flush().unwrap();
        // LSBF low nibble = prefix 4, high nibble = nib 0xA -> 0xA4
        assert_eq!(wp.into_sink().into_vec(), alloc::vec![0xA4]);

        // 2b. choiceLengthKind="explicit" LSBF sub-byte padding uses write_fill_padding correctly
        let mut bch = dfdl_core::schema::builder::SchemaBuilder::new();
        let br_id = bch
            .add_term_with_props(
                dfdl_core::types::QName::local("nib"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("nib"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(4),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_id = bch
            .add_term_with_props(
                dfdl_core::types::QName::local("ch"),
                TermKind::Choice(dfdl_core::schema::ir::CompiledChoice {
                    branches: alloc::vec![br_id],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: Some(1),
                    fill_byte: 0x05,
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_root = bch
            .add_term_with_props(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    ..Default::default()
                },
            )
            .unwrap();
        bch.set_root(ch_root);
        let ch_schema = bch.build_semantic().unwrap();
        let mut ch_r_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        ch_r_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("nib"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(0x3)),
                ),
            ))
            .unwrap();
        let ch_doc = dfdl_core::infoset::InfosetDocument::with_root(ch_r_el);
        let mut wch = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        UnparserEngine::new(&ch_schema, &mut wch).unparse_document(&ch_doc).unwrap();
        wch.flush().unwrap();
        // LSBF low nibble = 0x3, high 4 pad bits from fillByte 0x05 (low 4 bits = 0x5) -> 0x53
        assert_eq!(wch.into_sink().into_vec(), alloc::vec![0x53]);

        // 3. Cross-sequence OVC bubbling:
        //    /root/Header (complex) contains /root/Header/ovc referencing /root/Body/body_ovc (OVC in Body).
        //    Header suspends inside Header's sequence, bubbles to root sequence, unparses Body, then resolves Header!
        let mut bc = dfdl_core::schema::builder::SchemaBuilder::new();
        let hdr_ovc = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("ovc"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("ovc"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    output_value_calc_prop: Some(
                        dfdl_core::schema::ir::DfdlProp::parse_str("{ /root/Body/body_ovc }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let hdr_seq = bc
            .add_term(
                dfdl_core::types::QName::local("hdr_seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_ovc],
                }),
            )
            .unwrap();
        let hdr_id = bc
            .add_term(
                dfdl_core::types::QName::local("Header"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("Header"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(hdr_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let body_ovc = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("body_ovc"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("body_ovc"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    output_value_calc_prop: Some(
                        dfdl_core::schema::ir::DfdlProp::parse_str("{ ../payload + 1 }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let payload_id = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("payload"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("payload"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let body_seq = bc
            .add_term(
                dfdl_core::types::QName::local("body_seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![body_ovc, payload_id],
                }),
            )
            .unwrap();
        let body_id = bc
            .add_term(
                dfdl_core::types::QName::local("Body"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("Body"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(body_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let root_seq = bc
            .add_term(
                dfdl_core::types::QName::local("root_seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_id, body_id],
                }),
            )
            .unwrap();
        let root_id = bc
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bc.set_root(root_id);
        let cross_schema = bc.build_semantic().unwrap();

        let mut root_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("Header")),
            ))
            .unwrap();
        let mut body_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("Body"));
        body_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("payload"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x10)),
                ),
            ))
            .unwrap();
        root_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(body_el))
            .unwrap();
        let cross_doc = dfdl_core::infoset::InfosetDocument::with_root(root_el);
        let mut wc = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&cross_schema, &mut wc)
            .unparse_document(&cross_doc)
            .unwrap();
        wc.flush().unwrap();
        assert_eq!(wc.into_sink().into_vec(), alloc::vec![0x11, 0x11, 0x10]);
    }


#[test]
fn test_wave_pu17_unparser_suspensions_and_lengths() {
    use dfdl_core::error::DFDLResult;
    use dfdl_core::infoset::tree::InfosetNode;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::schema::ir::{
        AlignmentKind, AlignmentUnits, CompiledChoice, CompiledElement, CompiledSequence,
        CompiledType, DfdlProp, EmptyValueDelimiterPolicy, LengthKind, LengthUnits,
        OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy,
    };
    use dfdl_core::schema::ir::{NodeId};
    use dfdl_core::schema::semantic::SemanticSchema;
    use dfdl_core::types::QName;
    use alloc::vec::Vec;

    fn add_child(parent: &mut InfosetElement, child: InfosetElement) {
        parent.try_add_child(InfosetNode::Element(child)).unwrap();
    }

    fn make_elem(
        b: &mut SchemaBuilder,
        name: &str,
        type_ir: CompiledType,
        min_occurs: usize,
        max_occurs: Option<usize>,
        is_nillable: bool,
        props: ResolvedProperties,
    ) -> NodeId {
        b.add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir,
                min_occurs,
                max_occurs,
                is_nillable,
                default_value: None,
            }),
            props,
        )
        .unwrap()
    }

    fn run_unparse(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(schema, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok(w.into_sink().into_vec())
    }

    // P0-14: UTF-8 contentLength at non-zero byte offset (no byte skipping from empty sink).
    {
        let mut b = SchemaBuilder::new();
        let delim = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let header = make_elem(&mut b, "header", CompiledType::Simple(DfdlSimpleType::String), 1, Some(1), false, delim.clone());
        let body = make_elem(&mut b, "body", CompiledType::Simple(DfdlSimpleType::String), 1, Some(1), false, delim.clone());
        let after = make_elem(
            &mut b,
            "after",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:contentLength(../body, 'characters') }").unwrap()),
                ..delim
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![header, body, after],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("header"), ElementState::Value(DfdlValue::String("abcdef".into()))));
        add_child(&mut r, InfosetElement::simple(QName::local("body"), ElementState::Value(DfdlValue::String("éé".into()))));
        add_child(&mut r, InfosetElement::simple(QName::local("after"), ElementState::NoValue));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "abcdef,éé,2");
    }

    // P0-15: Forward contentLength suspends when target complex element alignment depends on bit offset.
    {
        let mut b = SchemaBuilder::new();
        let len_id = make_elem(
            &mut b,
            "len",
            CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(4),
                length_units: LengthUnits::Bits,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:contentLength(../payload, 'bits') }").unwrap()),
                ..Default::default()
            },
        );
        let byte_id = make_elem(
            &mut b,
            "b",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(8),
                length_units: LengthUnits::Bits,
                alignment: 1,
                alignment_units: AlignmentUnits::Bytes,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        );
        let pseq = b
            .add_term(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![byte_id],
                }),
            )
            .unwrap();
        let payload_id = make_elem(
            &mut b,
            "payload",
            CompiledType::Complex(pseq),
            1,
            Some(1),
            false,
            ResolvedProperties {
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        );
        let rseq = b
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_id, payload_id],
                }),
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(rseq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut payload = InfosetElement::complex(QName::local("payload"));
        add_child(&mut payload, InfosetElement::simple(QName::local("b"), ElementState::Value(DfdlValue::UnsignedByte(0x5A))));
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("len"), ElementState::NoValue));
        add_child(&mut r, payload);
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // 4 bits len=12 (0xC) + 4 bits alignment fill (0x0) + 8 bits byte (0x5A) -> [0xC0, 0x5A]
        assert_eq!(out, alloc::vec![0xC0, 0x5A]);
    }

    // P1-41: Non-empty non-represented IVC sub-sequence emits no spurious separator.
    {
        let mut b = SchemaBuilder::new();
        let text_d = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let a = make_elem(&mut b, "a", CompiledType::Simple(DfdlSimpleType::Int), 1, Some(1), false, text_d.clone());
        let ivc = make_elem(
            &mut b,
            "ivc",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                input_value_calc_prop: Some(DfdlProp::parse_str("{ 99 }").unwrap()),
                ..text_d.clone()
            },
        );
        let ivc_seq = b
            .add_term(
                QName::local("ivc_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc],
                }),
            )
            .unwrap();
        let c = make_elem(&mut b, "b", CompiledType::Simple(DfdlSimpleType::Int), 1, Some(1), false, text_d);
        let rseq = b
            .add_term_with_props(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, ivc_seq, c],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(rseq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("a"), ElementState::Value(DfdlValue::Int(1))));
        add_child(&mut r, InfosetElement::simple(QName::local("ivc"), ElementState::Value(DfdlValue::Int(99))));
        add_child(&mut r, InfosetElement::simple(QName::local("b"), ElementState::Value(DfdlValue::Int(2))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "1,2");
    }

    // P1-42: dfdl:valueLength(..., 'characters') on padded text xs:int excludes padding.
    {
        let mut b = SchemaBuilder::new();
        let mut ps = dfdl_core::expr::properties::PropertyStore::new();
        ps.set_property("representation", "text").unwrap();
        ps.set_property("lengthKind", "explicit").unwrap();
        ps.set_property("length", "6").unwrap();
        ps.set_property("lengthUnits", "characters").unwrap();
        ps.set_property("textPadKind", "padChar").unwrap();
        ps.set_property("textNumberPadCharacter", "0").unwrap();
        ps.set_property("textNumberJustification", "right").unwrap();
        let n_props = ps.to_resolved_properties(None).unwrap();
        let n = make_elem(&mut b, "n", CompiledType::Simple(DfdlSimpleType::Int), 1, Some(1), false, n_props);
        let vlen = make_elem(
            &mut b,
            "vlen",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:valueLength(../n, 'characters') }").unwrap()),
                ..Default::default()
            },
        );
        let clen = make_elem(
            &mut b,
            "clen",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:contentLength(../n, 'characters') }").unwrap()),
                ..Default::default()
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![n, vlen, clen],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("n"), ElementState::Value(DfdlValue::Int(42))));
        add_child(&mut r, InfosetElement::simple(QName::local("vlen"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("clen"), ElementState::NoValue));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "000042,2,6");
    }

    // P1-43: Fixed-width suspended OVC with setVariable replays downstream reader without Read poisoning.
    {
        let mut b = SchemaBuilder::new();
        b.define_variable(QName::local("v"), DfdlSimpleType::Int, Some(DfdlValue::Int(10)));
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../c }").unwrap()),
                set_variables_compiled: alloc::vec![(
                    QName::local("v"),
                    None,
                    alloc::string::String::from("{ . }"),
                )],
                ..Default::default()
            },
        );
        let b_elem = make_elem(
            &mut b,
            "b",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                output_value_calc_prop: Some(DfdlProp::parse_str("{ $v }").unwrap()),
                ..Default::default()
            },
        );
        let c = make_elem(
            &mut b,
            "c",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                ..Default::default()
            },
        );
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b_elem, c],
                }),
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("a"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("b"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("c"), ElementState::Value(DfdlValue::UnsignedByte(42))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, alloc::vec![42, 42, 42]);
    }

    // P1-45: fn:not(path) suspends on unresolved forward OVC instead of prematurely returning true.
    {
        let mut b = SchemaBuilder::new();
        let td = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let res = make_elem(
            &mut b,
            "res",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::parse_str("{ if (fn:not(../flag)) then 0 else 1 }").unwrap()),
                ..td.clone()
            },
        );
        let flag = make_elem(
            &mut b,
            "flag",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            false,
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../src }").unwrap()),
                ..td.clone()
            },
        );
        let src = make_elem(&mut b, "src", CompiledType::Simple(DfdlSimpleType::Int), 1, Some(1), false, td);
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![res, flag, src],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("res"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("flag"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("src"), ElementState::Value(DfdlValue::Int(5))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "1,5,5");
    }

    // P1-46: emptyValueDelimiterPolicy='none' on empty OVC string suppresses initiator and terminator.
    {
        let mut b = SchemaBuilder::new();
        let td = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let a = make_elem(&mut b, "a", CompiledType::Simple(DfdlSimpleType::String), 1, Some(1), false, td.clone());
        let s = make_elem(
            &mut b,
            "s",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                initiator_prop: Some(DfdlProp::Constant("[".into())),
                terminator_prop: Some(DfdlProp::Constant("]".into())),
                empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ '' }").unwrap()),
                ..td.clone()
            },
        );
        let e = make_elem(&mut b, "b", CompiledType::Simple(DfdlSimpleType::String), 1, Some(1), false, td);
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, s, e],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("a"), ElementState::Value(DfdlValue::String("1".into()))));
        add_child(&mut r, InfosetElement::simple(QName::local("b"), ElementState::Value(DfdlValue::String("2".into()))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "1,,2");
    }

    // P1-50: Required hidden nillable element without useNilForDefault errors instead of silently defaulting to nil.
    {
        let mut b = SchemaBuilder::new();
        let hidden = make_elem(
            &mut b,
            "h",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            true,
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                is_hidden: true,
                nil_value_prop: Some(DfdlProp::Constant("NIL".into())),
                ..Default::default()
            },
        );
        let ch = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![hidden],
                }),
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(ch), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let err = run_unparse(&sch, &InfosetDocument::with_root(InfosetElement::complex(QName::local("root")))).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // P1-51: Partial OVC array in ordered sequence (0 < present < minOccurs) synthesizes remaining occurrences.
    {
        let mut b = SchemaBuilder::new();
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::Int),
            3,
            Some(3),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:occursIndex() }").unwrap()),
                ..Default::default()
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("a"), ElementState::NoValue));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "1,2,3");
    }

    // P1-52: occursCountKind='parsed' array Choice branch does not cap at maxOccurs.
    {
        let mut b = SchemaBuilder::new();
        let x = make_elem(
            &mut b,
            "x",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(2),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                length_units: LengthUnits::Characters,
                occurs_count_kind: OccursCountKind::Parsed,
                ..Default::default()
            },
        );
        let ch = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![x],
                }),
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(ch), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("x"), ElementState::Value(DfdlValue::String("a".into()))));
        add_child(&mut r, InfosetElement::simple(QName::local("x"), ElementState::Value(DfdlValue::String("b".into()))));
        add_child(&mut r, InfosetElement::simple(QName::local("x"), ElementState::Value(DfdlValue::String("c".into()))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), "abc");
    }

    // P1-53: Suspended required empty simple OVC element with postfix separator preserves postfix separator.
    {
        let mut b = SchemaBuilder::new();
        let td = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../b }").unwrap()),
                ..td.clone()
            },
        );
        let c = make_elem(&mut b, "b", CompiledType::Simple(DfdlSimpleType::String), 1, Some(1), false, td);
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, c],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Postfix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(&mut b, "root", CompiledType::Complex(seq), 1, Some(1), false, ResolvedProperties::default());
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(&mut r, InfosetElement::simple(QName::local("a"), ElementState::NoValue));
        add_child(&mut r, InfosetElement::simple(QName::local("b"), ElementState::Value(DfdlValue::String(alloc::string::String::new()))));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(core::str::from_utf8(&out).unwrap(), ",,");
    }
}


