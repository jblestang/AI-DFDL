#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

#[test]
fn test_wave_pu12_domain1_parser() {
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        AlignmentUnits, CompiledElement, CompiledSequence, CompiledType, LengthKind, LengthUnits,
        PrefixLengthDescriptor, Representation,
    };

    // P0-1: Dynamic encoding child in a UTF-8 comma-separated sequence restores `delim_encoding`.
    let mut b0 = SchemaBuilder::new();
    let enc_id = b0
        .add_term_with_props(
            QName::local("enc"),
            TermKind::Element(CompiledElement {
                name: QName::local("enc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
    let dy_id = b0
        .add_term_with_props(
            QName::local("dy"),
            TermKind::Element(CompiledElement {
                name: QName::local("dy"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding_prop: crate::schema::ir::DfdlProp::parse_with("{ ../enc }", |s| {
                    crate::encoding::EncodingKind::parse_name(s).map_err(Into::into)
                })
                .unwrap(),
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    let tail_id = b0
        .add_term_with_props(
            QName::local("tail"),
            TermKind::Element(CompiledElement {
                name: QName::local("tail"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
    let seq0 = b0
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![enc_id, dy_id, tail_id],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let root0 = b0
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq0),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b0.set_root(root0);
    let sch0 = b0.build_semantic().unwrap();
    let input0 = b"IBM037,\xC1\xC2,ok";
    let mut r0 = BitReader::new(
        SliceByteSource::new(input0),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p0 = ParserEngine::new(&sch0, &mut r0);
    let doc0 = p0.parse_document().unwrap();
    assert_eq!(p0.delim_encoding, crate::encoding::EncodingKind::Utf8);
    let root_el = doc0.root.as_ref().unwrap();
    assert_eq!(root_el.children.len(), 3);
    match &root_el.children[1] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::String("AB".into()))),
    }
    match &root_el.children[2] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::String("ok".into()))),
    }

    // P0-1b: Unsignaled UTF-16BE child with dynamic byteOrder="littleEndian" restores UTF-16BE delim_encoding.
    let mut b0u = SchemaBuilder::new();
    let mut u_child_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: crate::encoding::EncodingKind::Utf16Be,
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: crate::schema::ir::DfdlProp::parse_with(
            "{ 'littleEndian' }",
            crate::expr::properties::parse_byte_order,
        )
        .unwrap(),
        length_kind: LengthKind::Explicit,
        length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
        length: Some(2),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    u_child_props.ext_mut().unsignaled_utf_bits = 16;
    let u_child = b0u
        .add_term_with_props(
            QName::local("c1"),
            TermKind::Element(CompiledElement {
                name: QName::local("c1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            u_child_props,
        )
        .unwrap();
    let u_tail = b0u
        .add_term_with_props(
            QName::local("c2"),
            TermKind::Element(CompiledElement {
                name: QName::local("c2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Utf16Be,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    let u_seq = b0u
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![u_child, u_tail],
            }),
            ResolvedProperties {
                encoding: crate::encoding::EncodingKind::Utf16Be,
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let u_root = b0u
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(u_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: crate::encoding::EncodingKind::Utf16Be,
                ..Default::default()
            },
        )
        .unwrap();
    b0u.set_root(u_root);
    let sch0u = b0u.build_semantic().unwrap();
    let input0u = [0x41, 0x00, 0x00, 0x2C, 0x00, 0x5A];
    let mut r0u = BitReader::new(
        SliceByteSource::new(&input0u),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc0u = ParserEngine::new(&sch0u, &mut r0u).parse_document().unwrap();
    match &doc0u.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::String("A".into()))),
    }
    match &doc0u.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::String("Z".into()))),
    }

    // P1-1: leadingSkip + alignment precedes bitOrder byte-boundary validation on Sequence and scalar Element.
    for use_nested_seq in [false, true] {
        let mut b1 = SchemaBuilder::new();
        let a_id = b1
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::MostSignificantBitFirst,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(3)),
                    length: Some(3),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let second_member = if use_nested_seq {
            let b_leaf = b1
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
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
                        length_prop: Some(crate::schema::ir::DfdlProp::Constant(8)),
                        length: Some(8),
                        length_units: LengthUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            b1.add_term_with_props(
                QName::local("lsbf_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![b_leaf],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    leading_skip: 5,
                    alignment_units: AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap()
        } else {
            b1.add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    leading_skip: 5,
                    alignment_units: AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(8)),
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let top_seq = b1
            .add_term(
                QName::local("top"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id, second_member],
                }),
            )
            .unwrap();
        let r1 = b1
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(top_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b1.set_root(r1);
        let sch1 = b1.build_semantic().unwrap();
        let mut br1 = BitReader::new(
            SliceByteSource::new(&[0b101_00000, 0x42]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc1 = ParserEngine::new(&sch1, &mut br1).parse_document().unwrap();
        let children = &doc1.root.as_ref().unwrap().children;
        match &children[0] {
            InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedInt(5))),
        }
        match &children[1] {
            InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedByte(0x42))),
        }
    }

    // P1-2: Dynamic byteOrder expression evaluates for prefixed xs:string whose binary prefix inherits byteOrder.
    let mut b2 = SchemaBuilder::new();
    let bo_id = b2
        .add_term_with_props(
            QName::local("bo"),
            TermKind::Element(CompiledElement {
                name: QName::local("bo"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
    let pfx_str_id = b2
        .add_term_with_props(
            QName::local("s"),
            TermKind::Element(CompiledElement {
                name: QName::local("s"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                byte_order_prop: crate::schema::ir::DfdlProp::parse_with(
                    "{ ../bo }",
                    crate::expr::properties::parse_byte_order,
                )
                .unwrap(),
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    name: "xs:unsignedShort".into(),
                    representation: Representation::Binary,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    byte_order: None,
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let seq2 = b2
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![bo_id, pfx_str_id],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let r2 = b2
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq2),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b2.set_root(r2);
    let sch2 = b2.build_semantic().unwrap();
    let mut br2 = BitReader::new(
        SliceByteSource::new(b"littleEndian,\x05\x00hello"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc2 = ParserEngine::new(&sch2, &mut br2).parse_document().unwrap();
    match &doc2.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::String("hello".into()))),
    }
}


/// Regression tests for Wave PU21 (Domain 4: lax int exp, boolean equal-length, lax inf affixes, V/P affixes, pattern SDEs, dynamic distinctness).
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu21_domain4_parser() {
    use crate::encoding::EncodingKind;
    use crate::expr::parse_expr;
    use crate::expr::properties::PropertyStore;
    use crate::expr::properties::entities::text_boolean_requires_equal_length;
    use crate::infoset::{DfdlSimpleType, DfdlValue, ElementState};
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, Representation,
        ResolvedProperties, TextPadKind, TextTrimKind,
    };

    // P1-22 (TDML-governed): 0.E0 lax int accepts "1.0E1" while #,##0.### rejects "2.0".
    {
        let mut store = PropertyStore::new();
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store.set_property("textStandardDecimalSeparator", ".").unwrap();
        store.set_property("textNumberPattern", "0.E0").unwrap();
        store.set_property("textNumberCheckPolicy", "lax").unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"1.0E1"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::Int(10)));

        let mut store2 = PropertyStore::new();
        store2.set_property("representation", "text").unwrap();
        store2.set_property("lengthKind", "delimited").unwrap();
        store2.set_property("textStandardDecimalSeparator", ".").unwrap();
        store2.set_property("textStandardGroupingSeparator", ",").unwrap();
        store2.set_property("textNumberPattern", "#,##0.###").unwrap();
        store2.set_property("textNumberCheckPolicy", "lax").unwrap();
        let props2 = store2.to_resolved_properties(None).unwrap();
        let mut b2 = SchemaBuilder::new();
        let r2 = b2
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props2,
            )
            .unwrap();
        b2.set_root(r2);
        let sch2 = b2.build_semantic().unwrap();
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"2.0"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch2, &mut rd2).parse_document().is_err());
    }

    // P1-24: text_boolean_requires_equal_length under Implicit + PadChar + TrimKind::None.
    {
        let p_req = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            text_pad_kind: TextPadKind::PadChar,
            text_trim_kind: TextTrimKind::None,
            ..Default::default()
        };
        assert!(text_boolean_requires_equal_length(&p_req));
        let p_trim = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            text_pad_kind: TextPadKind::PadChar,
            text_trim_kind: TextTrimKind::PadChar,
            ..Default::default()
        };
        assert!(!text_boolean_requires_equal_length(&p_trim));

        let mut store = PropertyStore::new();
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "implicit").unwrap();
        store.set_property("textPadKind", "padChar").unwrap();
        store.set_property("textTrimKind", "none").unwrap();
        store.set_property("textBooleanTrueRep", "true").unwrap();
        store.set_property("textBooleanFalseRep", "no").unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"true"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P1-27: lax float matches textStandardInfinityRep with pattern affixes / bare sign.
    {
        let mut store = PropertyStore::new();
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store.set_property("textStandardDecimalSeparator", ".").unwrap();
        store.set_property("textStandardGroupingSeparator", ",").unwrap();
        store.set_property("textNumberPattern", "$#,##0.0").unwrap();
        store.set_property("textNumberCheckPolicy", "lax").unwrap();
        store.set_property("textStandardInfinityRep", "INF").unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"$INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::Float(f32::INFINITY)));

        let mut rd_neg = BitReader::new(
            SliceByteSource::new(b"-$INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_neg = ParserEngine::new(&sch, &mut rd_neg).parse_document().unwrap();
        assert_eq!(doc_neg.root.unwrap().state, ElementState::Value(DfdlValue::Float(f32::NEG_INFINITY)));

        let mut rd_bare = BitReader::new(
            SliceByteSource::new(b"+INF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd_bare).parse_document().is_err());
    }

    // P1-28: has_vp permits decimal separator inside pattern affix when body has no decimal sep.
    {
        let mut store = PropertyStore::new();
        store.set_property("representation", "text").unwrap();
        store.set_property("lengthKind", "delimited").unwrap();
        store.set_property("textNumberPattern", "'.'0V0").unwrap();
        store.set_property("textNumberCheckPolicy", "strict").unwrap();
        let props = store.to_resolved_properties(None).unwrap();
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b".12"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::Decimal("1.2".into()))
        );
    }

    // P1-30: SDEs for invalid quotes, unquoted currency, invalid pad placement / V+P combo, empty Inf/NaN.
    for bad_pat in ["'abc0", "¤0", "0* 0", "* 0V0", "* 0P"] {
        let mut s = PropertyStore::new();
        s.set_property("textNumberPattern", bad_pat).unwrap();
        let err = s.to_resolved_properties(None).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition, "pattern '{}' must fail with SDE", bad_pat);
    }
    for prop_name in ["textStandardNaNRep", "textStandardInfinityRep"] {
        for bad_val in ["", "%ES;"] {
            let mut s = PropertyStore::new();
            s.set_property(prop_name, bad_val).unwrap();
            let err = s.to_resolved_properties(None).unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition, "{}='{}' must fail with SDE", prop_name, bad_val);
        }
    }

    // P2-8: Static resolution skips expression separator; runtime distinctness checks resolved value + ignoreCase.
    {
        let mut dyn_store = PropertyStore::new();
        dyn_store.set_property("textStandardDecimalSeparator", "{ ../sep }").unwrap();
        dyn_store.set_property("textStandardGroupingSeparator", ",").unwrap();
        assert!(dyn_store.to_resolved_properties(None).is_ok());

        let mut b = SchemaBuilder::new();
        let sep_el = b
            .add_term_with_props(
                QName::local("sep"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sep"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(String::from("|"))),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut num_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        num_props.text_number_extras_mut().text_standard_decimal_separator_prop =
            DfdlProp::expression("{ ../sep }", parse_expr("../sep").unwrap());
        num_props.text_number_extras_mut().text_standard_decimal_separator_explicit = true;
        num_props.text_number_extras_mut().text_standard_grouping_separator_prop =
            DfdlProp::Constant(String::from(","));
        num_props.text_number_extras_mut().text_standard_grouping_separator_explicit = true;
        let num_el = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                num_props,
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![sep_el, num_el],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b",|12"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        // ignoreCase="yes" collides dynamic "d" against "D" decimal separator; ignoreCase="no" allows it.
        for ignore_case in [true, false] {
            let mut b_ic = SchemaBuilder::new();
            let mut p_ic = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ignore_case,
                ..Default::default()
            };
            p_ic.text_number_extras_mut().text_number_pattern = Some(String::from("0.0E0"));
            p_ic.text_number_extras_mut().text_standard_decimal_separator_prop =
                DfdlProp::Constant(String::from("D"));
            p_ic.text_number_extras_mut().text_standard_decimal_separator_explicit = true;
            p_ic.text_number_extras_mut().text_standard_exponent_rep_prop = Some(
                DfdlProp::expression("{ 'd' }", parse_expr("'d'").unwrap()),
            );
            let r_ic = b_ic
                .add_term_with_props(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_ic,
                )
                .unwrap();
            b_ic.set_root(r_ic);
            let sch_ic = b_ic.build_semantic().unwrap();
            let mut rd_ic = BitReader::new(
                SliceByteSource::new(b"1D2d1"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let res = ParserEngine::new(&sch_ic, &mut rd_ic).parse_document();
            if ignore_case {
                assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
            } else {
                assert_eq!(
                    res.unwrap().root.unwrap().state,
                    ElementState::Value(DfdlValue::Decimal("12".into()))
                );
            }
        }
    }
}
