#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use crate::infoset::DfdlSimpleType;
use crate::schema::semantic::SemanticSchema;
#[allow(unused_imports)]
use alloc::boxed::Box;

#[test]
fn test_wave_pu12_domain1_unparser() {
    use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType};
    use crate::schema::ir::{
        AlignmentKind, BinaryNumberRep, LengthKind, LengthUnits, PrefixLengthDescriptor,
        Representation, TextJustification, TextPadKind,
    };

    // P1-2: Dynamic byteOrder evaluates for binary prefixLengthType on xs:string, xs:hexBinary, and Complex.
    let mut b2 = SchemaBuilder::new();
    let pfx_le_inheriting = PrefixLengthDescriptor {
        name: "xs:unsignedShort".into(),
        representation: Representation::Binary,
        length: Some(2),
        length_units: LengthUnits::Bytes,
        byte_order: None,
        ..Default::default()
    };
    let bo_id = b2
        .add_term_with_props(
            crate::types::QName::local("bo"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("bo"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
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
    let s_id = b2
        .add_term_with_props(
            crate::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("s"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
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
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    let hb_id = b2
        .add_term_with_props(
            crate::types::QName::local("hb"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("hb"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                byte_order_prop: crate::schema::ir::DfdlProp::parse_with(
                    "{ ../bo }",
                    crate::expr::properties::parse_byte_order,
                )
                .unwrap(),
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    let cx_inner = b2
        .add_term_with_props(
            crate::types::QName::local("inner"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("inner"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    let cx_seq = b2
        .add_term(
            crate::types::QName::local("cx_seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![cx_inner],
            }),
        )
        .unwrap();
    let cx_id = b2
        .add_term_with_props(
            crate::types::QName::local("cx"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("cx"),
                type_ir: CompiledType::Complex(cx_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                byte_order_prop: crate::schema::ir::DfdlProp::parse_with(
                    "{ ../bo }",
                    crate::expr::properties::parse_byte_order,
                )
                .unwrap(),
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq2 = b2
        .add_term_with_props(
            crate::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![bo_id, s_id, hb_id, cx_id],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let r2 = b2
        .add_term(
            crate::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("root"),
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
    let mut doc2_root = InfosetElement::complex(crate::types::QName::local("root"));
    doc2_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("bo"),
            ElementState::Value(DfdlValue::String("littleEndian".into())),
        )))
        .unwrap();
    doc2_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("s"),
            ElementState::Value(DfdlValue::String("hi".into())),
        )))
        .unwrap();
    doc2_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("hb"),
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])),
        )))
        .unwrap();
    let mut cx_el = InfosetElement::complex(crate::types::QName::local("cx"));
    cx_el
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("inner"),
            ElementState::Value(DfdlValue::String("xy".into())),
        )))
        .unwrap();
    doc2_root.try_add_child(InfosetNode::Element(cx_el)).unwrap();
    let mut w2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch2, &mut w2)
        .unparse_document(&crate::infoset::InfosetDocument::with_root(doc2_root))
        .unwrap();
    assert_eq!(
        w2.into_sink().into_vec(),
        b"littleEndian,\x02\x00hi,\x02\x00\xAB\xCD,\x02\x00xy"
    );

    // P1-3: Non-byte-multiple lengthUnits="bits" text & Packed/BCD/IBM4690 prefixes.
    let mut w_bits_txt = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let txt12_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bits,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: "xs:unsignedInt".into(),
            representation: Representation::Text,
            length: Some(12),
            length_units: LengthUnits::Bits,
            text_pad_kind: Some(TextPadKind::PadChar),
            pad_char: Some('0'),
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        let (s_txt12, rid_txt12) = crate::kernel::unparser::tests::build_test_term_schema(
            txt12_props.clone(),
            DfdlSimpleType::String,
            false,
        );
        let mut eng = UnparserEngine::new(&s_txt12, &mut w_bits_txt);
        eng.write_prefix_length(5, s_txt12.semantic_term(rid_txt12).unwrap())
            .unwrap();
        assert_eq!(eng.writer.position().0, 12);
        eng.writer.write_bits(0xF, 4).unwrap();
    }
    assert_eq!(w_bits_txt.into_sink().into_vec(), alloc::vec![b'5', 0x0F]);
    let mut w_bits_ovf = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let (s_txt12, rid_txt12) = crate::kernel::unparser::tests::build_test_term_schema(
            txt12_props,
            DfdlSimpleType::String,
            false,
        );
        assert_eq!(
            UnparserEngine::new(&s_txt12, &mut w_bits_ovf)
                .write_prefix_length(12, s_txt12.semantic_term(rid_txt12).unwrap())
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    for (rep, expected_bytes) in [
        (BinaryNumberRep::Packed, alloc::vec![0x05, 0xFF]),
        (BinaryNumberRep::Bcd, alloc::vec![0x00, 0x5F]),
        (BinaryNumberRep::Ibm4690Packed, alloc::vec![0xFF, 0x5F]),
    ] {
        let mut w_nib = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let nib_props = ResolvedProperties {
            length_kind: LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                name: "xs:unsignedInt".into(),
                representation: Representation::Binary,
                binary_number_rep: rep,
                length: Some(12),
                length_units: LengthUnits::Bits,
                ..Default::default()
            })),
            ..Default::default()
        };
        {
            let (s_nib, rid_nib) = crate::kernel::unparser::tests::build_test_term_schema(
                nib_props,
                DfdlSimpleType::String,
                false,
            );
            let mut eng = UnparserEngine::new(&s_nib, &mut w_nib);
            eng.write_prefix_length(5, s_nib.semantic_term(rid_nib).unwrap())
                .unwrap();
            assert_eq!(eng.writer.position().0, 12);
            eng.writer.write_bits(0xF, 4).unwrap();
        }
        assert_eq!(w_nib.into_sink().into_vec(), expected_bytes);
    }

    // P1-4: count_payload_length_units ignores synthetic sub-writer leading offset bits for characters.
    let mut b4 = SchemaBuilder::new();
    let pad4 = b4
        .add_term_with_props(
            crate::types::QName::local("pad4"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("pad4"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(4)),
                length: Some(4),
                length_units: LengthUnits::Bits,
                ..Default::default()
            },
        )
        .unwrap();
    let c_ch = b4
        .add_term_with_props(
            crate::types::QName::local("c"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("c"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                alignment: 1,
                alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(1)),
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    let p_seq = b4
        .add_term(
            crate::types::QName::local("pseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![c_ch],
            }),
        )
        .unwrap();
    let p_cx = b4
        .add_term_with_props(
            crate::types::QName::local("pcx"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("pcx"),
                type_ir: CompiledType::Complex(p_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: crate::encoding::EncodingKind::Ascii,
                alignment: 1,
                alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Characters,
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    name: "xs:unsignedByte".into(),
                    representation: Representation::Binary,
                    length: Some(4),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let seq4 = b4
        .add_term(
            crate::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![pad4, p_cx],
            }),
        )
        .unwrap();
    let r4 = b4
        .add_term(
            crate::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("root"),
                type_ir: CompiledType::Complex(seq4),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b4.set_root(r4);
    let sch4 = b4.build_semantic().unwrap();
    let mut doc4 = InfosetElement::complex(crate::types::QName::local("root"));
    doc4.try_add_child(InfosetNode::Element(InfosetElement::simple(
        crate::types::QName::local("pad4"),
        ElementState::Value(DfdlValue::UnsignedInt(0xA)),
    )))
    .unwrap();
    let mut pcx4 = InfosetElement::complex(crate::types::QName::local("pcx"));
    pcx4.try_add_child(InfosetNode::Element(InfosetElement::simple(
        crate::types::QName::local("c"),
        ElementState::Value(DfdlValue::String("A".into())),
    )))
    .unwrap();
    doc4.try_add_child(InfosetNode::Element(pcx4)).unwrap();
    let mut w4 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch4, &mut w4)
        .unparse_document(&crate::infoset::InfosetDocument::with_root(doc4))
        .unwrap();
    // 4-bit 0xA + 4-bit char count 1 (not 2 despite bit-offset-4 sub-writer padding!) + b'A' (0x41).
    assert_eq!(w4.into_sink().into_vec(), alloc::vec![0xA1, 0x41]);

    // P1-5: Nested prefix bit_order validation, binary-outer/text-inner, and complex alignment replay.
    // P1-5a: nested desc.bit_order non-byte-boundary RSDE.
    let mut w5_bo = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    w5_bo.write_bits(0b101, 3).unwrap();
    let nested_bo_props = ResolvedProperties {
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bytes,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: "xs:int".into(),
            representation: Representation::Text,
            bit_order: Some(BitOrder::LeastSignificantBitFirst),
            nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            })),
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        let (s_nbo, rid_nbo) = crate::kernel::unparser::tests::build_test_term_schema(
            nested_bo_props,
            DfdlSimpleType::String,
            false,
        );
        assert_eq!(
            UnparserEngine::new(&s_nbo, &mut w5_bo)
                .write_prefix_length(5, s_nbo.semantic_term(rid_nbo).unwrap())
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // P1-5b: binary-outer + text-inner nested prefix.
    let bin_outer_props = ResolvedProperties {
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bytes,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: "xs:unsignedShort".into(),
            representation: Representation::Binary,
            length: Some(2),
            length_units: LengthUnits::Bytes,
            nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                name: "xs:unsignedByte".into(),
                representation: Representation::Text,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            })),
            ..Default::default()
        })),
        ..Default::default()
    };
    let mut w5_bo2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let (s_bo2, rid_bo2) = crate::kernel::unparser::tests::build_test_term_schema(
            bin_outer_props,
            DfdlSimpleType::String,
            false,
        );
        UnparserEngine::new(&s_bo2, &mut w5_bo2)
            .write_prefix_length(5, s_bo2.semantic_term(rid_bo2).unwrap())
            .unwrap();
    }
    assert_eq!(w5_bo2.into_sink().into_vec(), alloc::vec![b'2', 0x00, 0x05]);

    // P1-5c: complex element with nested text prefix carrying alignment shift triggers replay.
    let mut b5c = SchemaBuilder::new();
    let a5c = b5c
        .add_term_with_props(
            crate::types::QName::local("a"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("a"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    let b5c_child = b5c
        .add_term_with_props(
            crate::types::QName::local("b"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("b"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                alignment: 4,
                alignment_units: crate::schema::ir::AlignmentUnits::Bytes,
                alignment_kind: AlignmentKind::Automatic,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(8)),
                length: Some(8),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    let seq5c = b5c
        .add_term(
            crate::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![a5c, b5c_child],
            }),
        )
        .unwrap();
    let r5c = b5c
        .add_term_with_props(
            crate::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("root"),
                type_ir: CompiledType::Complex(seq5c),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    name: "xs:int".into(),
                    representation: Representation::Text,
                    length_units: LengthUnits::Bytes,
                    nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        name: "xs:unsignedByte".into(),
                        representation: Representation::Binary,
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    b5c.set_root(r5c);
    let sch5c = b5c.build_semantic().unwrap();
    let mut doc5c = InfosetElement::complex(crate::types::QName::local("root"));
    doc5c
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("a"),
            ElementState::Value(DfdlValue::String("XY".into())),
        )))
        .unwrap();
    doc5c
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            crate::types::QName::local("b"),
            ElementState::Value(DfdlValue::String("12345678".into())),
        )))
        .unwrap();
    let mut w5c = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch5c, &mut w5c)
        .unparse_document(&crate::infoset::InfosetDocument::with_root(doc5c))
        .unwrap();
    // Pass 0 estimates 1-byte inner + 1-byte outer ("10") -> a at byte 2..4 -> 0 pad -> b 8B -> len=10 ->
    // Pass 1 replays at 1-byte inner (2) + 2-byte outer ("13") -> a at byte 3..5 -> 3 fill bytes -> b at byte 8..16!
    assert_eq!(
        w5c.into_sink().into_vec(),
        b"\x0213XY\x00\x00\x0012345678"
    );

    // P2-1: Non-divisible prefixIncludesPrefixLength="yes" raises SDE, while "no" succeeds.
    let mut w_p21 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let p21_yes = ResolvedProperties {
        encoding: crate::encoding::EncodingKind::Utf16Be,
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Characters,
        prefix_includes_prefix_length: true,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: "xs:unsignedByte".into(),
            representation: Representation::Binary,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        let (s_p21_yes, rid_p21_yes) = crate::kernel::unparser::tests::build_test_term_schema(
            p21_yes.clone(),
            DfdlSimpleType::String,
            false,
        );
        assert_eq!(
            UnparserEngine::new(&s_p21_yes, &mut w_p21)
                .write_prefix_length(2, s_p21_yes.semantic_term(rid_p21_yes).unwrap())
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
    let p21_no = ResolvedProperties {
        prefix_includes_prefix_length: false,
        ..p21_yes
    };
    let mut w_p21_no = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let (s_p21_no, rid_p21_no) = crate::kernel::unparser::tests::build_test_term_schema(
            p21_no,
            DfdlSimpleType::String,
            false,
        );
        UnparserEngine::new(&s_p21_no, &mut w_p21_no)
            .write_prefix_length(2, s_p21_no.semantic_term(rid_p21_no).unwrap())
            .unwrap();
    }
    assert_eq!(w_p21_no.into_sink().into_vec(), alloc::vec![0x02]);

    // P2-2: unparse_bounded_nil_bytes enforces encodingErrorPolicy="error" on pad_char.
    let mut b22 = SchemaBuilder::new();
    let nil_el_err = b22
        .add_term_with_props(
            crate::types::QName::local("n"),
            TermKind::Element(CompiledElement {
                name: crate::types::QName::local("n"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                encoding_error_policy_error: true,
                length_kind: LengthKind::Explicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(3)),
                length: Some(3),
                length_units: LengthUnits::Bytes,
                nil_kind: crate::schema::ir::NilKind::LiteralValue,
                nil_value_prop: Some("N".into()),
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: "é".into(),
                text_string_justification: TextJustification::Right,
                ..Default::default()
            },
        )
        .unwrap();
    b22.set_root(nil_el_err);
    let sch22_err = b22.build_semantic().unwrap();
    let nil_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
        crate::types::QName::local("n"),
        ElementState::Nil,
    ));
    let mut w22_err = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err22 = UnparserEngine::new(&sch22_err, &mut w22_err)
        .unparse_document(&nil_doc)
        .unwrap_err();
    assert_eq!(err22.kind, DFDLErrorKind::Unparse);
    assert!(err22.message.as_str().contains("UnmappableCharacterException"));
}


/// Regression tests for Wave PU20 (Domain 3: pad bytes, string minLength units, nils, empty escape blocks).
#[test]
fn test_wave_pu20_domain3_unparser() {
    use crate::QName;
    use crate::encoding::EncodingKind;
    use crate::infoset::DfdlSimpleType;
    use crate::schema::ir::{
        CompiledElement, CompiledEscapeScheme, CompiledType, DfdlProp, EscapeKind,
        GenerateEscapeBlock, LengthUnits, NilKind, TextPadKind,
    };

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

    // P1-15: %#rFF; raw byte pad character writes 0xFF bytes cleanly under UTF-8 + encodingErrorPolicy="error"
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            encoding_error_policy_error: true,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(4)),
            length_units: LengthUnits::Characters,
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: String::from("%#rFF;"),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("hi"))),
        );
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(bytes, b"hi\xFF\xFF");
    }

    // P1-16: Delimited xs:string with UTF-16BE and minLength="3" pads 2 chars (4 bytes)
    {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: String::from(" "),
            ..Default::default()
        };
        props.facets.min_length = Some(3);
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("a"))),
        );
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(bytes, b"\x00a\x00 \x00 ");
    }

    // P1-18: Binary 17-bit LiteralCharacter nil emits trailing fill bits
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(17)),
            length_units: LengthUnits::Bits,
            fill_byte: 0xFF,
            nil_kind: NilKind::LiteralCharacter,
            nil_value_prop: Some(DfdlProp::Constant(String::from("-"))),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            true,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(bytes, b"--\x80");
    }

    // P1-19: LogicalValue nil refuses truncation even with truncateSpecifiedLengthString="yes"
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(2)),
            length_units: LengthUnits::Bytes,
            truncate_specified_length_string: true,
            nil_kind: NilKind::LogicalValue,
            nil_value_prop: Some(DfdlProp::Constant(String::from("NONE"))),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            true,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // P1-20: Empty xs:string with EscapeBlock + generateEscapeBlock="always" is not treated as empty representation
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            escape_scheme: Some(Box::new(CompiledEscapeScheme {
                escape_kind: EscapeKind::EscapeBlock,
                escape_block_start: Some(String::from("<")),
                escape_block_end: Some(String::from(">")),
                generate_escape_block: GenerateEscapeBlock::Always,
                ..Default::default()
            })),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut w);
        let empty_el = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::new())),
        );
        assert!(!eng.is_empty_infoset_element(&empty_el, root));
    }
}


#[test]
fn test_wave_pu32_domain3_unparser() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        CompiledElement, CompiledEscapeScheme, CompiledSequence, CompiledType,
        EscapeCharacterPolicy, EscapeKind, LengthKind, LengthUnits, NilKind, Representation,
        ResolvedProperties, SeparatorPosition, SeparatorSuppressionPolicy, TermKind,
        TextJustification, TextPadKind,
    };
    use crate::types::QName;

    let run_u = |sch: &crate::schema::semantic::SemanticSchema, doc: &InfosetDocument| -> crate::error::DFDLResult<Vec<u8>> {
        let sink = VecByteSink::new();
        let mut bw = crate::io::bitstream::BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(sch, &mut bw).unparse_document(doc)?;
        bw.flush()?;
        Ok(bw.into_sink().into_vec())
    };

    // 1. P1-12: EscapeCharacterPolicy::Delimiters advances by best_len + checks extraEscaped first
    for (policy, txt, expected_wire) in [
        (EscapeCharacterPolicy::Delimiters, "a:::b", b"a/:::b::".as_slice()),
        (EscapeCharacterPolicy::Delimiters, "a::::b", b"a/::/::b::".as_slice()),
        (EscapeCharacterPolicy::Delimiters, "a/:::b", b"a%//:::b::".as_slice()),
        (EscapeCharacterPolicy::All, "a:::b", b"a/:/::b::".as_slice()),
    ] {
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some("::".into()),
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        escape_escape_character: Some("%".into()),
                        escape_character_policy: policy,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from(txt))),
        ));
        let wire = run_u(&sch, &doc).unwrap();
        assert_eq!(wire.as_slice(), expected_wire);
        let mut rd = crate::io::bitstream::BitReader::new(
            crate::io::SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            parsed.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from(txt)))
        );
    }

    // 2. P1-15: EBCDIC separator="%#r6B;" escapes ',' (0x6B) and NOT 'k' (0x92), round-tripping "a,k"
    {
        let mut b = SchemaBuilder::new();
        let s1 = b
            .add_term_with_props(
                QName::local("s1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    length_kind: LengthKind::Delimited,
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let s2 = b
            .add_term_with_props(
                QName::local("s2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![s1, s2] }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    separator_prop: Some("%#r6B;".into()),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.children = alloc::vec![
            InfosetNode::Element(InfosetElement::simple(
                QName::local("s1"),
                ElementState::Value(DfdlValue::String(String::from("a,k"))),
            )),
            InfosetNode::Element(InfosetElement::simple(
                QName::local("s2"),
                ElementState::Value(DfdlValue::String(String::from("z"))),
            )),
        ];
        let doc = InfosetDocument::with_root(root_el);
        let wire = run_u(&sch, &doc).unwrap();
        assert_eq!(wire, crate::encoding::encode_text_string("a/,k,z", &EncodingKind::Ebcdic));
        let mut rd = crate::io::bitstream::BitReader::new(
            crate::io::SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let InfosetNode::Element(ref p0) = parsed.root.unwrap().children[0];
        assert_eq!(p0.state, ElementState::Value(DfdlValue::String(String::from("a,k"))));
    }

    // 3. P1-16: is_empty_infoset_element on padded/binary/hexBinary/WSP* nils
    {
        let mut b = SchemaBuilder::new();
        let fixed_pad_nil_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(3),
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: String::from("_"),
            text_string_justification: TextJustification::Left,
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let e_pad = b
            .add_term_with_props(
                QName::local("pad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pad"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                fixed_pad_nil_props,
            )
            .unwrap();

        let bin_nil_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            nil_value_prop: Some("%#r00;".into()),
            ..Default::default()
        };
        let e_bin = b
            .add_term_with_props(
                QName::local("bin"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bin"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                bin_nil_props,
            )
            .unwrap();

        let wsp_nil_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            nil_value_prop: Some("%WSP*;".into()),
            ..Default::default()
        };
        let e_wsp = b
            .add_term_with_props(
                QName::local("wsp"),
                TermKind::Element(CompiledElement {
                    name: QName::local("wsp"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                wsp_nil_props,
            )
            .unwrap();

        let hex_log_nil_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            nil_kind: NilKind::LogicalValue,
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let e_hex = b
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                hex_log_nil_props,
            )
            .unwrap();

        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![e_pad, e_bin, e_wsp, e_hex],
                }),
                ResolvedProperties {
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let sink = VecByteSink::new();
        let mut bw = crate::io::bitstream::BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut bw);
        let nil_el = |name: &str| InfosetElement::simple(QName::local(name), ElementState::Nil);
        assert!(!eng.is_empty_infoset_element(&nil_el("pad"), e_pad));
        assert!(!eng.is_empty_infoset_element(&nil_el("bin"), e_bin));
        assert!(eng.is_empty_infoset_element(&nil_el("wsp"), e_wsp));
        assert!(eng.is_empty_infoset_element(&nil_el("hx"), e_hex));
    }

    // 4. P1-17: nil_attribute == Some(true) on complex succeeds; with Value or children -> Unparse Error
    {
        let mut b = SchemaBuilder::new();
        let c_child = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![c_child] }),
            )
            .unwrap();
        let cx_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                cx_props,
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let ok_el = InfosetElement::complex(QName::local("root")).with_nil_attribute(Some(true));
        assert_eq!(run_u(&sch, &InfosetDocument::with_root(ok_el)).unwrap(), b"[]");

        let mut bad_children_el =
            InfosetElement::complex(QName::local("root")).with_nil_attribute(Some(true));
        bad_children_el.children = alloc::vec![InfosetNode::Element(InfosetElement::simple(
            QName::local("c"),
            ElementState::Value(DfdlValue::String(String::from("x"))),
        ))];
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(bad_children_el)).unwrap_err().kind,
            DFDLErrorKind::Unparse
        );

        let bad_val_el = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("x"))),
        )
        .with_nil_attribute(Some(true));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(bad_val_el)).unwrap_err().kind,
            DFDLErrorKind::Unparse
        );
    }

    // 5. P2-8: apply_escape_scheme_for_elem splits multi-alt delimiter, walks grandparent ignoreCase,
    // and stops at a bounded LengthKind::Explicit ancestor.
    {
        let mut b = SchemaBuilder::new();
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(", ;".into()),
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq = b
            .add_term(
                QName::local("iseq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![leaf] }),
            )
            .unwrap();
        let mid = b
            .add_term_with_props(
                QName::local("mid"),
                TermKind::Element(CompiledElement {
                    name: QName::local("mid"),
                    type_ir: CompiledType::Complex(inner_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(10),
                    terminator_prop: Some("end".into()),
                    ignore_case: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq = b
            .add_term_with_props(
                QName::local("oseq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![mid] }),
                ResolvedProperties {
                    separator_prop: Some("OUTER".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let path = crate::types::InfosetPath::parse("/root/mid/leaf");
        let leaf_term = sch.semantic_term(leaf).unwrap();
        let esc = crate::expr::eval::navigation::apply_escape_scheme_for_elem(
            "a,b;END OUTER",
            Some(&sch),
            leaf_term,
            &path,
            None,
        );
        assert_eq!(esc, "a/,b/;END OUTER");
    }
}


