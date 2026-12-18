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
    fn test_wave_pu24_domain1_io_and_framing() {
        use crate::encoding::EncodingKind;
        use crate::infoset::tree::{InfosetDocument, InfosetElement};
        use crate::infoset::ElementState;
        use crate::io::sink::VecByteSink;
        use crate::io::BitWriter;
        use crate::kernel::unparser::UnparserEngine;
        use crate::schema::ir::{
            AlignmentKind, AlignmentUnits, BinaryNumberRep, ColdExtProperties, DfdlProp,
            LengthUnits, PrefixLengthDescriptor, SequenceKind, TextJustification, TextPadKind,
        };

        fn child_val(n: &InfosetElement, i: usize) -> &ElementState {
            match &n.children[i] {
                InfosetNode::Element(el) => &el.state,
            }
        }

        // 1. P0-1: LayerParseInput::InPlace 0-based alignment + mid-byte exit symmetry.
        crate::kernel::layer::init_test_layers();
        let p_bin_u8 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            alignment: 1,
            alignment_units: AlignmentUnits::Bytes,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        let p_bin_u16_align2 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(2),
            length_units: LengthUnits::Bytes,
            alignment: 2,
            alignment_units: AlignmentUnits::Bytes,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        let mut b_p01 = SchemaBuilder::new();
        b_p01.define_variable(
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("//"))),
        );
        let b_id = b_p01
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
                p_bin_u8.clone(),
            )
            .unwrap();
        let c_id = b_p01
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_bin_u16_align2,
            )
            .unwrap();
        let layer_seq_props = ResolvedProperties {
            ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                layer: Some(String::from("boundaryMark")),
                ..Default::default()
            })),
            ..Default::default()
        };
        let layer_seq_id = b_p01
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![b_id, c_id],
                }),
                layer_seq_props,
            )
            .unwrap();
        let a_id = b_p01
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_bin_u8.clone(),
            )
            .unwrap();
        let root_seq_id = b_p01
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id, layer_seq_id],
                }),
            )
            .unwrap();
        let root_p01 = b_p01
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_p01.set_root(root_p01);
        let sch_p01 = b_p01.build_semantic().unwrap();
        let wire_p01 = [0x01, 0x02, 0x00, 0x03, 0x04, b'/', b'/'];
        let mut rd_p01 = BitReader::new(
            SliceByteSource::new(&wire_p01),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01)
            .parse_document()
            .unwrap();
        let root_node = doc_p01.root.as_ref().unwrap();
        assert_eq!(*child_val(root_node, 0), ElementState::Value(DfdlValue::UnsignedByte(1)));
        assert_eq!(*child_val(root_node, 1), ElementState::Value(DfdlValue::UnsignedByte(2)));
        assert_eq!(*child_val(root_node, 2), ElementState::Value(DfdlValue::UnsignedShort(772)));
        let mut wr = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p01, &mut wr)
            .unparse_document(&doc_p01)
            .unwrap();
        wr.flush().unwrap();
        assert_eq!(wr.into_sink().into_vec(), wire_p01);

        // Unbounded InPlace layer (stlOk1) exiting mid-byte skips to byte boundary symmetrically.
        let mut b_unb = SchemaBuilder::new();
        let p_5bits = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(5),
            length_units: LengthUnits::Bits,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        let in_id = b_unb
            .add_term_with_props(
                QName::local("in5"),
                TermKind::Element(CompiledElement {
                    name: QName::local("in5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_5bits,
            )
            .unwrap();
        let unb_props = ResolvedProperties {
            ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                layer: Some(String::from("stlOk1")),
                ..Default::default()
            })),
            ..Default::default()
        };
        let unb_seq = b_unb
            .add_term_with_props(
                QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![in_id],
                }),
                unb_props,
            )
            .unwrap();
        let after_id = b_unb
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    name: QName::local("after"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_bin_u8.clone(),
            )
            .unwrap();
        let rseq_unb = b_unb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![unb_seq, after_id],
                }),
            )
            .unwrap();
        let root_unb = b_unb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq_unb),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_unb.set_root(root_unb);
        let sch_unb = b_unb.build_semantic().unwrap();
        let mut rd_unb = BitReader::new(
            SliceByteSource::new(&[0b1010_1000, 0xAA]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_unb = ParserEngine::new(&sch_unb, &mut rd_unb)
            .parse_document()
            .unwrap();
        let uroot = doc_unb.root.as_ref().unwrap();
        assert_eq!(*child_val(uroot, 0), ElementState::Value(DfdlValue::UnsignedByte(21)));
        assert_eq!(*child_val(uroot, 1), ElementState::Value(DfdlValue::UnsignedByte(0xAA)));
        let mut wr_unb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_unb, &mut wr_unb)
            .unparse_document(&doc_unb)
            .unwrap();
        wr_unb.flush().unwrap();
        assert_eq!(wr_unb.into_sink().into_vec(), &[0b1010_1000, 0xAA]);

        // 2. P0-2: Odd-nibble (12-bit) BCD/packed/ibm4690Packed prefixLengthType round-trip.
        for rep in [
            BinaryNumberRep::Bcd,
            BinaryNumberRep::Packed,
            BinaryNumberRep::Ibm4690Packed,
        ] {
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            desc.binary_number_rep = rep;
            desc.length_units = LengthUnits::Bits;
            desc.length = Some(12);
            desc.is_signed = false;
            desc.byte_order = Some(ByteOrder::BigEndian);
            let mut b_p02 = SchemaBuilder::new();
            let p_p02 = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bits,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            let el_p02 = b_p02
                .add_term_with_props(
                    QName::local("v"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("v"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_p02,
                )
                .unwrap();
            b_p02.set_root(el_p02);
            let sch_p02 = b_p02.build_semantic().unwrap();
            let wire = match rep {
                BinaryNumberRep::Bcd => [0x00, 0x4F],
                BinaryNumberRep::Packed => [0x04, 0xCF],
                BinaryNumberRep::Ibm4690Packed => [0xF0, 0x4F],
                BinaryNumberRep::Binary => continue,
            };
            let mut rd = BitReader::new(
                SliceByteSource::new(&wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch_p02, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::UnsignedByte(15)));
            let mut wr_p02 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_p02, &mut wr_p02).unparse_document(&doc).unwrap();
            wr_p02.flush().unwrap();
            let unparsed_p02 = wr_p02.into_sink().into_vec();
            let expected_unparsed = match rep {
                BinaryNumberRep::Bcd => [0x00, 0x80, 0xF0],
                BinaryNumberRep::Packed => [0x08, 0xF0, 0xF0],
                BinaryNumberRep::Ibm4690Packed => [0xFF, 0x80, 0xF0],
                BinaryNumberRep::Binary => continue,
            };
            assert_eq!(unparsed_p02, &expected_unparsed);
            let mut rd_rt = BitReader::new(
                SliceByteSource::new(&unparsed_p02),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            rd_rt.set_bit_limit(Some(20));
            let doc_rt = ParserEngine::new(&sch_p02, &mut rd_rt).parse_document().unwrap();
            assert_eq!(doc_rt.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::UnsignedByte(15)));
        }

        // 3. P1-2: >64-bit (128-bit) binary prefixLengthType unparse + parse round-trip.
        for bo in [ByteOrder::BigEndian, ByteOrder::LittleEndian] {
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:nonNegativeInteger");
            desc.length_units = LengthUnits::Bytes;
            desc.length = Some(16);
            desc.byte_order = Some(bo);
            desc.is_signed = false;
            let mut b_p12 = SchemaBuilder::new();
            let p_p12 = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            let el_p12 = b_p12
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
                    p_p12,
                )
                .unwrap();
            b_p12.set_root(el_p12);
            let sch_p12 = b_p12.build_semantic().unwrap();
            let mut expected = if bo == ByteOrder::BigEndian {
                let mut v = vec![0u8; 15];
                v.push(2);
                v
            } else {
                let mut v = vec![2u8];
                v.extend_from_slice(&[0u8; 15]);
                v
            };
            expected.extend_from_slice(b"hi");
            let mut rd = BitReader::new(
                SliceByteSource::new(&expected),
                BitOrder::MostSignificantBitFirst,
                bo,
            );
            let doc = ParserEngine::new(&sch_p12, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hi".into())));
            let mut wr_p12 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, bo);
            UnparserEngine::new(&sch_p12, &mut wr_p12).unparse_document(&doc).unwrap();
            wr_p12.flush().unwrap();
            assert_eq!(wr_p12.into_sink().into_vec(), expected);
        }

        // 4. P1-3: UTF-8 lengthUnits="characters" text prefixLengthType (multi-byte pad '°').
        {
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            desc.representation = Representation::Text;
            desc.encoding = Some(EncodingKind::Utf8);
            desc.length_units = LengthUnits::Characters;
            desc.length = Some(3);
            desc.pad_char = Some('°');
            desc.text_pad_kind = Some(TextPadKind::PadChar);
            desc.text_number_justification = Some(TextJustification::Right);
            let mut b_p13 = SchemaBuilder::new();
            let p_p13 = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Characters,
                prefix_includes_prefix_length: true,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            let el_p13 = b_p13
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
                    p_p13,
                )
                .unwrap();
            b_p13.set_root(el_p13);
            let sch_p13 = b_p13.build_semantic().unwrap();
            let wire = "°°8hello".as_bytes();
            let mut rd = BitReader::new(
                SliceByteSource::new(wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch_p13, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hello".into())));
            let mut wr_p13 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_p13, &mut wr_p13).unparse_document(&doc).unwrap();
            wr_p13.flush().unwrap();
            assert_eq!(wr_p13.into_sink().into_vec(), wire);
        }

        // 5. P1-4: LengthKind::Pattern enforces MTA before peeking bytes.
        {
            let mut b_p14 = SchemaBuilder::new();
            let flag_props = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(3),
                length_units: LengthUnits::Bits,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                ..Default::default()
            };
            let flag_id = b_p14
                .add_term_with_props(
                    QName::local("flag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("flag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    flag_props,
                )
                .unwrap();
            let pat_props = ResolvedProperties {
                representation: Representation::Binary,
                encoding: EncodingKind::Iso8859_1,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                length_kind: LengthKind::Pattern,
                ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                    length_pattern: Some(String::from("[A-Z]+")),
                    ..Default::default()
                })),
                ..Default::default()
            };
            let pat_id = b_p14
                .add_term_with_props(
                    QName::local("payload"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("payload"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pat_props,
                )
                .unwrap();
            let seq_id = b_p14
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![flag_id, pat_id],
                    }),
                )
                .unwrap();
            let root_id = b_p14
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b_p14.set_root(root_id);
            let sch_p14 = b_p14.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(&[0b101_00000, b'A', b'B']),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch_p14, &mut rd).parse_document().unwrap();
            assert_eq!(
                *child_val(doc.root.as_ref().unwrap(), 1),
                ElementState::Value(DfdlValue::HexBinary(vec![b'A', b'B']))
            );
        }

        // 6. P1-5: precheck_sequence_bit_order_boundaries with byte-aligned LSBF switch + 4-bit leadingSkip.
        {
            let mut b_p15 = SchemaBuilder::new();
            let e1_props = ResolvedProperties {
                representation: Representation::Binary,
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                leading_skip: 4,
                length_kind: LengthKind::Explicit,
                length: Some(4),
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            let e2_props = ResolvedProperties {
                representation: Representation::Binary,
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                length_kind: LengthKind::Explicit,
                length: Some(8),
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            let e1 = b_p15
                .add_term_with_props(
                    QName::local("e1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    e1_props,
                )
                .unwrap();
            let e2 = b_p15
                .add_term_with_props(
                    QName::local("e2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e2"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    e2_props,
                )
                .unwrap();
            let seq = b_p15
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![e1, e2],
                    }),
                    ResolvedProperties {
                        sequence_kind: SequenceKind::Ordered,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = b_p15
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
            b_p15.set_root(root);
            let sch = b_p15.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(&[0xA0, 0xFF]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let mut wr_p15 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut wr_p15).unparse_document(&doc).unwrap();
            wr_p15.flush().unwrap();
            assert_eq!(wr_p15.into_sink().into_vec(), &[0xA0, 0xFF]);
        }

        // 7. P1-6: Dynamic byteOrder not evaluated on xs:string with dynamic UTF-8 or inherited binary repr.
        for (rep, enc_prop) in [
            (
                Representation::Text,
                DfdlProp::<EncodingKind>::parse_with("{ 'UTF-8' }", |s| {
                    EncodingKind::parse_name(s).map_err(Into::into)
                })
                .unwrap(),
            ),
            (Representation::Binary, DfdlProp::Constant(EncodingKind::Utf8)),
        ] {
            let mut b_p16 = SchemaBuilder::new();
            let p_p16 = ResolvedProperties {
                representation: rep,
                encoding: EncodingKind::Utf8,
                encoding_prop: enc_prop,
                byte_order_prop: DfdlProp::parse_with("{ $unsetVar }", |_| Ok(ByteOrder::BigEndian))
                    .unwrap(),
                length_kind: LengthKind::Explicit,
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            let el = b_p16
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
                    p_p16,
                )
                .unwrap();
            b_p16.set_root(el);
            let sch = b_p16.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hi".into())));
            let mut wr_p16 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut wr_p16).unparse_document(&doc).unwrap();
            wr_p16.flush().unwrap();
            assert_eq!(wr_p16.into_sink().into_vec(), b"hi");
        }

        // 8. P2-1: Inherently-MSBF ICAO-6-BIT delimiter/prefix symmetry under outer LSBF.
        {
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            desc.encoding = Some(EncodingKind::Icao);
            desc.length_units = LengthUnits::Characters;
            desc.length = Some(1);
            let mut b_p21 = SchemaBuilder::new();
            let p_p21 = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Icao,
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Characters,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                initiator_prop: Some(DfdlProp::Constant(String::from("A"))),
                terminator_prop: Some(DfdlProp::Constant(String::from("Z"))),
                ..Default::default()
            };
            let el = b_p21
                .add_term_with_props(
                    QName::local("icao"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("icao"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_p21,
                )
                .unwrap();
            b_p21.set_root(el);
            let sch = b_p21.build_semantic().unwrap();
            let doc_in = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("icao"),
                ElementState::Value(DfdlValue::String("BC".into())),
            ));
            let mut wr_p21 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            UnparserEngine::new(&sch, &mut wr_p21).unparse_document(&doc_in).unwrap();
            wr_p21.flush().unwrap();
            let wire = wr_p21.into_sink().into_vec();
            let mut rd = BitReader::new(
                SliceByteSource::new(&wire),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            rd.set_bit_limit(Some(30));
            let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(parsed.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("BC".into())));
        }
    }



#[allow(clippy::too_many_lines)]
#[test]
fn test_wave_pu36_domain1_parser() {
    use crate::encoding::EncodingKind;
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        CompiledAssert, CompiledChoice, DfdlProp, FailureType, LengthKind, LengthUnits,
        PrefixLengthDescriptor, Representation, TestKind,
    };

    // 1. P1-1: lengthKind="pattern" respects encodingErrorPolicy="error" on non-match & 0-length match.
    for pat in ["[a-z]+", "[a-z]*"] {
        let mut sb = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            encoding_error_policy_error: true,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        props.ext_mut().length_pattern = Some(pat.into());
        let p_el = sb
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        let tail = sb
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![p_el, tail],
                }),
            )
            .unwrap();
        let r = sb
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
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        let mut rd_bad = BitReader::new(
            SliceByteSource::new(&[0xFF, b'a']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd_bad).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);

        // Valid char '9' followed by malformed byte should not falsely fail non-match.
        let mut rd_ok = BitReader::new(
            SliceByteSource::new(&[b'9', 0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
        let root_ok = doc_ok.root.unwrap();
        let crate::infoset::tree::InfosetNode::Element(p_node) = &root_ok.children[0];
        assert_eq!(p_node.state, ElementState::Value(DfdlValue::String(String::new())));
    }
    {
        let mut sb = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            encoding_error_policy_error: true,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        props.ext_mut().length_pattern = Some("[a-z]*".into());
        let r = sb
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
                props,
            )
            .unwrap();
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        let mut rd_empty = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_empty = ParserEngine::new(&sch, &mut rd_empty).parse_document().unwrap();
        assert_eq!(
            doc_empty.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::new()))
        );
    }

    // 2. P1-2: evaluate_pattern_match & peek_first_pattern_char enforce required_bit_order() & RSDE.
    {
        let mut sb = SchemaBuilder::new();
        let b1 = sb
            .add_term_with_props(
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    encoding: EncodingKind::HexLsbf,
                    discriminator: Some("AB".into()),
                    discriminator_test_kind: TestKind::Pattern,
                    ..Default::default()
                },
            )
            .unwrap();
        let b2 = sb
            .add_term_with_props(
                QName::local("b2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = sb
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![b1, b2],
                }),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    encoding: EncodingKind::HexLsbf,
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xBA]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let root_el = doc.root.unwrap();
        match &root_el.children[0] {
            crate::infoset::tree::InfosetNode::Element(el) => assert_eq!(el.name.local_name, "b1"),
        }
        assert_eq!(rd.bit_order(), BitOrder::MostSignificantBitFirst);
    }
    {
        for pat in ["A", "."] {
            let mut sb = SchemaBuilder::new();
            let pre = sb
                .add_term_with_props(
                    QName::local("pre"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("pre"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length: Some(3),
                        length_units: LengthUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            let aft = sb
                .add_term_with_props(
                    QName::local("aft"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("aft"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length: Some(8),
                        length_units: LengthUnits::Bits,
                        encoding: EncodingKind::HexLsbf,
                        asserts: alloc::vec![CompiledAssert {
                            test_kind: TestKind::Pattern,
                            test_expr: pat.into(),
                            test_ast: None,
                            compiled_regex: None,
                            failure_type: FailureType::ProcessingError,
                            message: None,
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![pre, aft],
                    }),
                )
                .unwrap();
            let root = sb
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
            sb.set_root(root);
            let sch = sb.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(&[0xAB, 0xCD]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }
    }

    // 3. P1-3: read_prefix_length_desc honors desc.text_number_pattern on parse.
    {
        let mut sb = SchemaBuilder::new();
        let pfx_l000 = PrefixLengthDescriptor {
            name: "l000".into(),
            representation: Representation::Text,
            length: Some(4),
            length_units: LengthUnits::Bytes,
            encoding: Some(EncodingKind::Ascii),
            text_number_pattern: Some("L000;-L000".into()),
            ..Default::default()
        };
        let el = sb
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
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_l000)),
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();

        let mut rd_ok = BitReader::new(
            SliceByteSource::new(b"L005hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
        assert_eq!(
            doc_ok.root.unwrap().state,
            ElementState::Value(DfdlValue::String("hello".into()))
        );

        let mut rd_bad = BitReader::new(
            SliceByteSource::new(b"X005hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch, &mut rd_bad).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );

        let mut rd_neg = BitReader::new(
            SliceByteSource::new(b"-L03hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch, &mut rd_neg).parse_document().unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // 4. P1-4: enclosing_complex_elements uses dynamic effective encoding for contentLength(..., 'characters').
    {
        let mut sb = SchemaBuilder::new();
        let enc = sb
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let payload = sb
            .add_term_with_props(
                QName::local("payload"),
                TermKind::Element(CompiledElement {
                    name: QName::local("payload"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_len_expr = "{ dfdl:contentLength(.., 'characters') }";
        let ch_len = sb
            .add_term_with_props(
                QName::local("ch_len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ch_len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Long),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(DfdlProp::expression(
                        ch_len_expr,
                        crate::expr::parse_expr(ch_len_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let bseq = sb
            .add_term(
                QName::local("bseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![payload, ch_len],
                }),
            )
            .unwrap();
        let pfx_u8 = PrefixLengthDescriptor {
            name: "u8".into(),
            representation: Representation::Binary,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        let enc_expr_str = "{ ../enc }";
        let body = sb
            .add_term_with_props(
                QName::local("body"),
                TermKind::Element(CompiledElement {
                    name: QName::local("body"),
                    type_ir: CompiledType::Complex(bseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    encoding: EncodingKind::Utf8,
                    encoding_prop: DfdlProp::expression(
                        enc_expr_str,
                        crate::expr::parse_expr(enc_expr_str).unwrap(),
                    ),
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_u8)),
                    ..Default::default()
                },
            )
            .unwrap();
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![enc, body],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"UTF-16BE");
        bytes.push(8);
        bytes.extend_from_slice(&[0x00, b'A', 0x00, b'B', 0x00, b'C', 0x00, b'D']);
        let mut rd = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let body_el = match &doc.root.unwrap().children[1] {
            crate::infoset::tree::InfosetNode::Element(e) => e.clone(),
        };
        match &body_el.children[1] {
            crate::infoset::tree::InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::Long(4)));
            }
        }
    }

    // 5. P2-3: Layer parse BitReader uses eff_byte_order for Transformed layer.
    {
        crate::kernel::layer::init_test_layers();
        let mut sb = SchemaBuilder::new();
        let bo_flag = sb
            .add_term_with_props(
                QName::local("bo_flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bo_flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length: Some(12),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let bo_raw = "{ ../bo_flag }";
        let bo_expr = DfdlProp::expression(bo_raw, crate::expr::parse_expr(bo_raw).unwrap());
        let val = sb
            .add_term_with_props(
                QName::local("val"),
                TermKind::Element(CompiledElement {
                    name: QName::local("val"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    byte_order: ByteOrder::BigEndian,
                    byte_order_prop: bo_expr.clone(),
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut lseq_props = ResolvedProperties {
            byte_order: ByteOrder::BigEndian,
            byte_order_prop: bo_expr,
            ..Default::default()
        };
        lseq_props.ext_mut().layer = Some("identityTransformed".into());
        let lseq = sb
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![val],
                }),
                lseq_props,
            )
            .unwrap();
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bo_flag, lseq],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut input = b"littleEndian".to_vec();
        input.extend_from_slice(&[0x34, 0x12]);
        let mut rd = BitReader::new(
            SliceByteSource::new(&input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        match &doc.root.unwrap().children[1] {
            crate::infoset::tree::InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedShort(0x1234)));
            }
        }
    }
}


