#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;

    #[test]
    fn test_unparser_validation_and_scalar_edge_cases() {
        use crate::infoset::DfdlSimpleType;
        let default_props = ResolvedProperties::default();

        // 1. validate_unparse_value negative when decimalSigned is no (lines 3388-3403)
        let mut props_unsigned = ResolvedProperties {
            decimal_signed: false,
            ..Default::default()
        };
        assert!(validate_unparse_value(&DfdlValue::Int(-5), &DfdlSimpleType::Int, &props_unsigned, None).is_err());
        props_unsigned.binary_number_rep = crate::schema::ir::BinaryNumberRep::Packed;
        assert!(validate_unparse_value(&DfdlValue::Int(-5), &DfdlSimpleType::Int, &props_unsigned, None).is_err());

        // 2. validate_unparse_value negative when textStandardBase != 10 (lines 3405-3417)
        let props_base16 = ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            text_standard_base: 16,
            ..Default::default()
        };
        assert!(validate_unparse_value(&DfdlValue::Int(-5), &DfdlSimpleType::Int, &props_base16, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::Int(15), &DfdlSimpleType::Int, &props_base16, None).is_ok());

        // 3. validate_unparse_value integer type bounds checks (lines 3441-3580)
        // Long
        let val_huge = DfdlValue::String("9999999999999999999999999999".into());
        assert!(validate_unparse_value(&val_huge, &DfdlSimpleType::Long, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::Long(42), &DfdlSimpleType::Long, &default_props, None).is_ok());

        // Short
        let val_bad_short = DfdlValue::String("999999".into());
        assert!(validate_unparse_value(&val_bad_short, &DfdlSimpleType::Short, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::Short(42), &DfdlSimpleType::Short, &default_props, None).is_ok());

        // Byte
        let val_bad_byte = DfdlValue::String("999".into());
        assert!(validate_unparse_value(&val_bad_byte, &DfdlSimpleType::Byte, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::Byte(42), &DfdlSimpleType::Byte, &default_props, None).is_ok());

        // UnsignedLong
        let val_neg = DfdlValue::String("-1".into());
        assert!(validate_unparse_value(&val_neg, &DfdlSimpleType::UnsignedLong, &default_props, None).is_err());
        assert!(validate_unparse_value(&val_huge, &DfdlSimpleType::UnsignedLong, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::UnsignedLong(42), &DfdlSimpleType::UnsignedLong, &default_props, None).is_ok());

        // UnsignedInt
        assert!(validate_unparse_value(&val_neg, &DfdlSimpleType::UnsignedInt, &default_props, None).is_err());
        assert!(validate_unparse_value(&val_huge, &DfdlSimpleType::UnsignedInt, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::UnsignedInt(42), &DfdlSimpleType::UnsignedInt, &default_props, None).is_ok());

        // UnsignedShort
        assert!(validate_unparse_value(&val_neg, &DfdlSimpleType::UnsignedShort, &default_props, None).is_err());
        assert!(validate_unparse_value(&val_bad_short, &DfdlSimpleType::UnsignedShort, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::UnsignedShort(42), &DfdlSimpleType::UnsignedShort, &default_props, None).is_ok());

        // UnsignedByte
        assert!(validate_unparse_value(&val_neg, &DfdlSimpleType::UnsignedByte, &default_props, None).is_err());
        assert!(validate_unparse_value(&val_bad_byte, &DfdlSimpleType::UnsignedByte, &default_props, None).is_err());
        assert!(validate_unparse_value(&DfdlValue::UnsignedByte(42), &DfdlSimpleType::UnsignedByte, &default_props, None).is_ok());

        // 4. unparse_binary_value String branches (hex, integer, raw) (lines 2638-2679)
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder.add_term_with_props(crate::types::QName::local("root"), TermKind::Element(elem), ResolvedProperties::default()).unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // Hex string unparsing
        let mut w_hex = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_hex = UnparserEngine::new(&schema, &mut w_hex);
            let mut hex_props = default_props.clone();
            hex_props.representation = Representation::Binary;
            u_hex.unparse_binary_value(&DfdlValue::String("ABCD".into()), &hex_props).unwrap();
        }
        assert_eq!(w_hex.into_sink().into_vec(), alloc::vec![0xAB, 0xCD]);

        // Integer string binary unparsing
        let mut w_int = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_int = UnparserEngine::new(&schema, &mut w_int);
            let mut int_props = default_props.clone();
            int_props.representation = Representation::Binary;
            int_props.length = Some(32);
            int_props.length_units = crate::schema::ir::LengthUnits::Bits;
            u_int.unparse_binary_value(&DfdlValue::String("305419896".into()), &int_props).unwrap();
        }
        assert_eq!(w_int.into_sink().into_vec(), alloc::vec![0x12, 0x34, 0x56, 0x78]);

        // Raw string binary unparsing
        let mut w_raw = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_raw = UnparserEngine::new(&schema, &mut w_raw);
            let mut raw_props = default_props.clone();
            raw_props.representation = Representation::Binary;
            u_raw.unparse_binary_value(&DfdlValue::String("xyz".into()), &raw_props).unwrap();
        }
        assert_eq!(w_raw.into_sink().into_vec(), b"xyz");

        // 5. Delimited text padding with text_output_min_length (lines 2970-3012)
        let props_pad_r = ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            text_pad_char: "#".into(),
            text_output_min_length: 5,
            text_string_justification: crate::schema::ir::TextJustification::Right,
            ..Default::default()
        };
        let mut w_pr = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_pr = UnparserEngine::new(&schema, &mut w_pr);
            u_pr.unparse_text_value(&DfdlValue::String("hi".into()), &props_pad_r).unwrap();
        }
        assert_eq!(w_pr.into_sink().into_vec(), b"###hi");

        let mut props_pad_c = props_pad_r.clone();
        props_pad_c.text_string_justification = crate::schema::ir::TextJustification::Center;
        let mut w_pc = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_pc = UnparserEngine::new(&schema, &mut w_pc);
            u_pc.unparse_text_value(&DfdlValue::String("hi".into()), &props_pad_c).unwrap();
        }
        assert_eq!(w_pc.into_sink().into_vec(), b"##hi#");

        let mut props_pad_l = props_pad_r.clone();
        props_pad_l.text_string_justification = crate::schema::ir::TextJustification::Left;
        props_pad_l.text_trim_kind = crate::schema::ir::TextTrimKind::Head;
        let mut w_pl = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut u_pl = UnparserEngine::new(&schema, &mut w_pl);
            u_pl.unparse_text_value(&DfdlValue::String("hi".into()), &props_pad_l).unwrap();
        }
        assert_eq!(w_pl.into_sink().into_vec(), b"###hi");
    }

    #[test]
    fn test_unparse_document_sequence_delimiters_and_suppression() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let e1 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("f1"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e2 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("f2"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e3 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("f3"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let p_txt = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let id1 = builder.add_term_with_props(e1.name.clone(), TermKind::Element(e1), p_txt.clone()).unwrap();
        let id2 = builder.add_term_with_props(e2.name.clone(), TermKind::Element(e2), p_txt.clone()).unwrap();
        let id3 = builder.add_term_with_props(e3.name.clone(), TermKind::Element(e3), p_txt.clone()).unwrap();

        let seq = crate::schema::ir::CompiledSequence {
            members: alloc::vec![id1, id2, id3],
        };
        let p_seq = ResolvedProperties {
            initiator_prop: Some("[".into()),
            separator_prop: Some(",".into()),
            separator_position: crate::schema::ir::SeparatorPosition::Infix,
            terminator_prop: Some("]".into()),
            separator_suppression_policy: crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty,
            ..Default::default()
        };
        let seq_id = builder.add_term_with_props(crate::types::QName::local("seq"), TermKind::Sequence(seq), p_seq).unwrap();

        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder.add_term_with_props(root_elem.name.clone(), TermKind::Element(root_elem), ResolvedProperties::default()).unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // 1. All elements present
        let mut root_val = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_val.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("f1"), crate::infoset::state::ElementState::Value(DfdlValue::String("hello".into())))
        )).unwrap();
        root_val.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("f2"), crate::infoset::state::ElementState::Value(DfdlValue::Int(42)))
        )).unwrap();
        root_val.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("f3"), crate::infoset::state::ElementState::Value(DfdlValue::String("world".into())))
        )).unwrap();
        let doc1 = crate::infoset::InfosetDocument::with_root(root_val);

        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser1 = UnparserEngine::new(&schema, &mut writer1);
        unparser1.unparse_document(&doc1).unwrap();
        writer1.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer1.into_sink().as_slice()).unwrap(), "[hello,42,world]");

        // 2. Trailing elements omitted -> suppressed by TrailingEmpty
        let mut root_val2 = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_val2.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("f1"), crate::infoset::state::ElementState::Value(DfdlValue::String("hello".into())))
        )).unwrap();
        let doc2 = crate::infoset::InfosetDocument::with_root(root_val2);

        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema, &mut writer2);
        unparser2.unparse_document(&doc2).unwrap();
        writer2.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer2.into_sink().as_slice()).unwrap(), "[hello]");
    }

    #[test]
    fn test_unparse_document_layers_and_nils() {
        crate::kernel::layer::init_test_layers();
        // 1. TwoByteSwap layer
        let mut b1 = crate::schema::builder::SchemaBuilder::new();
        let el = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("body"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let p_el = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            ..Default::default()
        };
        let id_el = b1.add_term_with_props(el.name.clone(), TermKind::Element(el), p_el).unwrap();
        let seq = crate::schema::ir::CompiledSequence { members: alloc::vec![id_el] };
        let mut p_seq = ResolvedProperties::default();
        p_seq.ext_mut().layer = Some("twoByteSwap".into());
        let id_seq = b1.add_term_with_props(crate::types::QName::local("seq"), TermKind::Sequence(seq), p_seq).unwrap();
        let root = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(id_seq),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = b1.add_term_with_props(root.name.clone(), TermKind::Element(root), ResolvedProperties::default()).unwrap();
        b1.set_root(root_id);
        let schema1 = b1.build().unwrap();

        let mut root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_elem.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("body"), crate::infoset::state::ElementState::Value(DfdlValue::String("ABCD".into())))
        )).unwrap();
        let doc1 = crate::infoset::InfosetDocument::with_root(root_elem);

        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser1 = UnparserEngine::new(&schema1, &mut writer1);
        unparser1.unparse_document(&doc1).unwrap();
        writer1.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer1.into_sink().as_slice()).unwrap(), "BADC");

        // 2. Nillable element with literalValue
        let mut b2 = crate::schema::builder::SchemaBuilder::new();
        let nil_el = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("item"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: true,
            default_value: None,
        };
        let mut p_nil = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            nil_kind: crate::schema::ir::NilKind::LiteralValue,
            ..Default::default()
        };
        p_nil.nil_value_prop = Some("NIL".into());
        let id_nil = b2.add_term_with_props(nil_el.name.clone(), TermKind::Element(nil_el), p_nil).unwrap();
        b2.set_root(id_nil);
        let schema2 = b2.build().unwrap();

        let mut nil_item = crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("item"), crate::infoset::state::ElementState::Nil);
        nil_item.nil_attribute = Some(true);
        let doc2 = crate::infoset::InfosetDocument::with_root(nil_item);

        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);
        unparser2.unparse_document(&doc2).unwrap();
        writer2.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer2.into_sink().as_slice()).unwrap(), "NIL");
    }

    #[test]
    fn test_unparse_document_choice_branches() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let b1 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("optA"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let b2 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("optB"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let p = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let id1 = b.add_term_with_props(b1.name.clone(), TermKind::Element(b1), p.clone()).unwrap();
        let id2 = b.add_term_with_props(b2.name.clone(), TermKind::Element(b2), p).unwrap();

        let choice = crate::schema::ir::CompiledChoice {
            branches: alloc::vec![id1, id2],
        };
        let ch_id = b.add_term_with_props(crate::types::QName::local("ch"), TermKind::Choice(choice), ResolvedProperties::default()).unwrap();
        let root = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(ch_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = b.add_term_with_props(root.name.clone(), TermKind::Element(root), ResolvedProperties::default()).unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();

        // Select branch optB
        let mut root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_elem.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("optB"), crate::infoset::state::ElementState::Value(DfdlValue::Int(99)))
        )).unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(root_elem);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer.into_sink().as_slice()).unwrap(), "99");
    }

    #[test]
    fn test_unparse_forward_and_chained_ovc_suspensions() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        b.define_variable(
            crate::types::QName::local("v_late"),
            crate::infoset::DfdlSimpleType::Int,
            None,
        );

        let hdr_a_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ ./../hdr_b + 1 }").unwrap()),
            ..Default::default()
        };
        let hdr_a_id = b
            .add_term_with_props(
                crate::types::QName::local("hdr_a"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("hdr_a"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ $v_late * 2 }").unwrap()),
            ..Default::default()
        };
        let hdr_b_id = b
            .add_term_with_props(
                crate::types::QName::local("hdr_b"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("hdr_b"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(1),
            set_variables_compiled: alloc::vec![(
                crate::types::QName::local("v_late"),
                None,
                String::from("{ . }"),
            )],
            ..Default::default()
        };
        let tail_id = b
            .add_term_with_props(
                crate::types::QName::local("tail"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("tail"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
                crate::types::QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_a_id, hdr_b_id, tail_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();

        let mut root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("tail"),
                    crate::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(10)),
                ),
            ))
            .unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(root_elem);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.into_sink().as_slice(), &[21, 20, 10]);
    }

    #[test]
    fn test_unparse_circular_ovc_suspension_reports_deadlock() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let a_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ ./../b + 1 }").unwrap()),
            ..Default::default()
        };
        let b_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(1),
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ ./../a + 1 }").unwrap()),
            ..Default::default()
        };
        let a_id = b
            .add_term_with_props(
                crate::types::QName::local("a"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("a"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
                crate::types::QName::local("b"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("b"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
                crate::types::QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![a_id, b_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();

        let root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        let doc = crate::infoset::InfosetDocument::with_root(root_elem);
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let err = unparser.unparse_document(&doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    #[test]
    fn test_measure_element_content_bits_with_cache_memoizes() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let child_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            ..Default::default()
        };
        let child_id = b
            .add_term_with_props(
                crate::types::QName::local("c"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("c"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedShort),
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
                crate::types::QName::local("s"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![child_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();

        let mut root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("c"),
                    crate::infoset::state::ElementState::Value(DfdlValue::UnsignedShort(42)),
                ),
            ))
            .unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(root_elem.clone());
        let path = crate::types::InfosetPath::parse("/root");
        let cache = core::cell::RefCell::new(crate::expr::eval::context::ContentLengthCache::new());
        let b1 = crate::kernel::unparser::element::measure_element_content_bits_with_cache(
            &schema,
            Some(&doc),
            &root_elem,
            &path,
            None,
            Some(&cache),
        )
        .unwrap();
        let b2 = crate::kernel::unparser::element::measure_element_content_bits_with_cache(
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
        let mut b = crate::schema::builder::SchemaBuilder::new();
        b.define_variable(
            crate::types::QName::local("hdrLen"),
            crate::infoset::DfdlSimpleType::UnsignedInt,
            None,
        );
        let ovc_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(16),
            length_units: crate::schema::ir::LengthUnits::Bits,
            output_value_calc_prop: Some(
                crate::schema::ir::DfdlProp::parse_str("{ $hdrLen }").unwrap(),
            ),
            ..Default::default()
        };
        let hdr_size_id = b
            .add_term_with_props(
                crate::types::QName::local("hdrSize"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("hdrSize"),
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::UnsignedShort,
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
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(24),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        let payload_id = b
            .add_term_with_props(
                crate::types::QName::local("payload"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("payload"),
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::UnsignedInt,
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
                crate::types::QName::local("contentsSeq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![hdr_size_id, payload_id],
                }),
            )
            .unwrap();
        let contents_id = b
            .add_term(
                crate::types::QName::local("contents"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("contents"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(contents_id);
        let schema = b.build().unwrap();

        let mut contents_elem =
            crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("contents"));
        contents_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("payload"),
                    crate::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(1)),
                ),
            ))
            .unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(contents_elem.clone());
        let path = crate::types::InfosetPath::parse("/contents");
        let measured_bits = crate::kernel::unparser::element::measure_element_content_bits(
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
        use crate::schema::ir::{AlignmentUnits, LengthKind, LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy};

        // 1. Suspended OVC (1-byte unsignedByte) followed by 4-byte aligned unsignedByte:
        // Stream layout: [lead: 1B = 0x11] [ovc_byte: 1B = 0x42] [align=4 pad: 2B = 0xEE, 0xEE] [target: 1B = 0x42]
        let mut b = crate::schema::builder::SchemaBuilder::new();
        b.define_variable(
            crate::types::QName::local("afterVar"),
            crate::infoset::DfdlSimpleType::UnsignedByte,
            None,
        );
        let lead_id = b
            .add_term_with_props(
                crate::types::QName::local("lead"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("lead"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
            crate::schema::ir::DfdlProp::parse_str("{ $afterVar }").unwrap(),
        );
        let ovc_id = b
            .add_term_with_props(
                crate::types::QName::local("ovc_byte"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("ovc_byte"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
            crate::types::QName::local("afterVar"),
            Some(crate::expr::parse_expr("0x42").unwrap_or_else(|_| crate::expr::parse_expr("66").unwrap())),
            String::from("66"),
        ));
        let target_id = b
            .add_term_with_props(
                crate::types::QName::local("target"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("target"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedByte),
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
                crate::types::QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![lead_id, ovc_id, target_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build().unwrap();

        let mut root_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        root_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("lead"),
                    crate::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x11)),
                ),
            ))
            .unwrap();
        root_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("target"),
                    crate::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x42)),
                ),
            ))
            .unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(root_elem);
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        // Byte 0: 0x11 (lead), Byte 1: 0x42 (ovc_byte), Bytes 2..4: 0xEE, 0xEE (align to 4), Byte 4: 0x42 (target)
        assert_eq!(writer.into_sink().into_vec(), alloc::vec![0x11, 0x42, 0xEE, 0xEE, 0x42]);

        // 2. TrailingEmpty separator suppression with repeated QName: first `item` present, second optional `item` absent
        let mut bs = crate::schema::builder::SchemaBuilder::new();
        let req_item = bs
            .add_term_with_props(
                crate::types::QName::local("item"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("item"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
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
                crate::types::QName::local("item"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("item"),
                    type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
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
                crate::types::QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![req_item, opt_item],
                }),
                s_props,
            )
            .unwrap();
        let sr_id = bs
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(s_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bs.set_root(sr_id);
        let schema_s = bs.build().unwrap();

        let mut sr_elem = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("root"));
        sr_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("item"),
                    crate::infoset::state::ElementState::Value(DfdlValue::String("A".into())),
                ),
            ))
            .unwrap();
        let doc_s = crate::infoset::InfosetDocument::with_root(sr_elem);
        let mut w_s = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_s = UnparserEngine::new(&schema_s, &mut w_s);
        u_s.unparse_document(&doc_s).unwrap();
        w_s.flush().unwrap();
        assert_eq!(w_s.into_sink().into_vec(), b"A");
    }
