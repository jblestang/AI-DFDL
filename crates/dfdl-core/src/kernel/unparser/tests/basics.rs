#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;

    /// Floats and doubles must be byte-swapped for little-endian output.
    #[test]
    fn test_unparse_binary_float_double_byte_order() {
        let f = DfdlValue::Float(1.0);
        assert_eq!(unparse_binary_bytes(&f, ByteOrder::BigEndian), [0x3F, 0x80, 0, 0]);
        assert_eq!(unparse_binary_bytes(&f, ByteOrder::LittleEndian), [0, 0, 0x80, 0x3F]);
        let d = DfdlValue::Double(1.0);
        assert_eq!(
            unparse_binary_bytes(&d, ByteOrder::LittleEndian),
            [0, 0, 0, 0, 0, 0, 0xF0, 0x3F]
        );
    }

    /// A narrow little-endian xs:int keeps its value; only 32-bit fields are byte-swapped.
    #[test]
    fn test_unparse_int_little_endian_narrow_not_swapped() {
        let one = DfdlValue::Int(1);
        assert_eq!(unparse_binary_bytes_len(&one, ByteOrder::LittleEndian, Some(8)), [1]);
        assert_eq!(
            unparse_binary_bytes_len(&one, ByteOrder::LittleEndian, Some(32)),
            [1, 0, 0, 0]
        );
    }

    #[test]
    fn test_unparse_number_truncation_prohibited_error() {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::Double,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            truncate_specified_length_string: false,
            ..Default::default()
        };
        let val = DfdlValue::Double(0.555);
        let res = unparser.unparse_text_value(&val, &props);
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.message.as_str().contains("cannot truncate"));
    }

    /// Runs `unparse_text_value` on a bare schema and returns the bytes (or the error message).
    fn unparse_text_bytes(
        val: &DfdlValue,
        props: &ResolvedProperties,
        order: crate::io::traits::BitOrder,
    ) -> Result<Vec<u8>, String> {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(sink, order, crate::io::traits::ByteOrder::BigEndian);
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();
        {
            let mut unparser = UnparserEngine::new(&schema, &mut writer);
            unparser
                .unparse_text_value(val, props)
                .map_err(|e| String::from(e.message.as_str()))?;
        }
        writer.flush().unwrap();
        Ok(writer.into_sink().into_vec())
    }

    /// Sub-byte encodings write `cb`-bit groups: "XX" in 5-bit LSBF is 29,29 packed from bit 0.
    #[test]
    fn test_unparse_sub_byte_text_packs_codes() {
        let enc = crate::encoding::EncodingKind::parse_name("X-DFDL-5-BIT-PACKED-LSBF");
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: enc.clone(),
            encoding_char_bits: enc.char_bits(),
            encoding_unit_bits: enc.unit_bits(),
            length_kind: LengthKind::Explicit,
            length: Some(10),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        let lsb = crate::io::traits::BitOrder::LeastSignificantBitFirst;
        let out = unparse_text_bytes(&DfdlValue::String(String::from("XX")), &props, lsb).unwrap();
        assert_eq!(out, [0xBD, 0x03]);
        // Too long for the 2-character budget and truncation is off: error.
        let err = unparse_text_bytes(&DfdlValue::String(String::from("XXX")), &props, lsb);
        assert!(err.unwrap_err().contains("cannot truncate"));
    }

    /// Octal text is 3 bits per digit.
    #[test]
    fn test_unparse_octal_text_three_bits_per_digit() {
        let enc = crate::encoding::EncodingKind::Octal;
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: enc.clone(),
            encoding_char_bits: enc.char_bits(),
            encoding_unit_bits: enc.unit_bits(),
            ..Default::default()
        };
        let msb = crate::io::traits::BitOrder::MostSignificantBitFirst;
        // 101 010 11(pad): "52" then "3" -> 101 010 011 -> 0xA9, 0x80
        let out = unparse_text_bytes(&DfdlValue::String(String::from("523")), &props, msb).unwrap();
        assert_eq!(out, [0xA9, 0x80]);
    }

    /// Unmappable characters: `replace` writes the replacement code, `error` fails the unparse.
    #[test]
    fn test_unparse_sub_byte_encoding_error_policy() {
        let enc = crate::encoding::EncodingKind::Packed7Bit;
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: enc.clone(),
            encoding_char_bits: enc.char_bits(),
            encoding_unit_bits: enc.unit_bits(),
            ..Default::default()
        };
        let msb = crate::io::traits::BitOrder::MostSignificantBitFirst;
        let pound = DfdlValue::String(String::from("\u{A3}"));
        // '?' = 0111111 (7 bits) then flushed with zero padding.
        let out = unparse_text_bytes(&pound, &props, msb).unwrap();
        assert_eq!(out, [0b0111_1110]);
        props.encoding_error_policy_error = true;
        let err = unparse_text_bytes(&pound, &props, msb).unwrap_err();
        assert!(err.contains("UnmappableCharacterException"));
    }

    /// Byte encodings honour encodingErrorPolicy too: `replace` writes '?', `error` fails.
    #[test]
    fn test_unparse_byte_encoding_error_policy() {
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Ascii,
            ..Default::default()
        };
        let msb = crate::io::traits::BitOrder::MostSignificantBitFirst;
        let pound = DfdlValue::String(String::from("\u{A3}"));
        assert_eq!(unparse_text_bytes(&pound, &props, msb).unwrap(), [b'?']);
        props.encoding_error_policy_error = true;
        let err = unparse_text_bytes(&pound, &props, msb).unwrap_err();
        assert!(err.contains("UnmappableCharacterException"));
    }

    #[test]
    fn test_unparse_nil_attribute_validation() {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // 1. Element with nil_attribute: Some(true) on non-nillable element
        let mut unparser1 = UnparserEngine::new(&schema, &mut writer);
        let doc1 = crate::infoset::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                crate::types::QName::local("root"),
                crate::infoset::state::ElementState::Nil,
            )
            .with_nil_attribute(Some(true)),
        );
        let err1 = unparser1.unparse_document(&doc1).unwrap_err();
        assert!(err1
            .message
            .as_str()
            .contains("defines nil property but is not nillable"));

        // 2. Element with nil_attribute: Some(false) on non-nillable element
        let mut unparser2 = UnparserEngine::new(&schema, &mut writer);
        let doc2 = crate::infoset::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                crate::types::QName::local("root"),
                crate::infoset::state::ElementState::Value(DfdlValue::String(
                    alloc::string::String::from("val"),
                )),
            )
            .with_nil_attribute(Some(false)),
        );
        let err2 = unparser2.unparse_document(&doc2).unwrap_err();
        assert!(err2
            .message
            .as_str()
            .contains("defines nil property but is not nillable"));
    }

    #[test]
    fn test_unparse_unexpected_child_and_simple_element_with_children() {

        // 1. Simple element with child elements
        let sink1 = VecByteSink::new();
        let mut writer1 = BitWriter::new(
            sink1,
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        let mut builder = SchemaBuilder::new();
        let simple_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("simple_root"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("simple_root"),
                TermKind::Element(simple_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema1 = builder.build().unwrap();

        let mut unparser1 = UnparserEngine::new(&schema1, &mut writer1);
        let mut bad_simple_elem = crate::infoset::tree::InfosetElement::complex(
            crate::types::QName::local("simple_root"),
        );
        bad_simple_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("child"),
                    crate::infoset::state::ElementState::Value(DfdlValue::Int(1)),
                ),
            ))
            .unwrap();
        let doc1 = crate::infoset::InfosetDocument::with_root(bad_simple_elem);
        let err1 = unparser1.unparse_document(&doc1).unwrap_err();
        assert!(err1.message.as_str().contains("Illegal content"));
        assert!(err1.message.as_str().contains("simple element"));

        // 2. Choice with unexpected child
        let sink2 = VecByteSink::new();
        let mut writer2 = BitWriter::new(
            sink2,
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        let mut builder2 = SchemaBuilder::new();
        let c1_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("c1"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let c1_id = builder2
            .add_term_with_props(
                crate::types::QName::local("c1"),
                TermKind::Element(c1_elem),
                ResolvedProperties::default(),
            )
            .unwrap();

        let c2_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("c2"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let c2_id = builder2
            .add_term_with_props(
                crate::types::QName::local("c2"),
                TermKind::Element(c2_elem),
                ResolvedProperties::default(),
            )
            .unwrap();

        let choice_id = builder2
            .add_term_with_props(
                crate::types::QName::local("choice"),
                TermKind::Choice(crate::schema::ir::CompiledChoice {
                    branches: alloc::vec![c1_id, c2_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let choice_root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root_choice"),
            type_ir: crate::schema::ir::CompiledType::Complex(choice_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let choice_root_id = builder2
            .add_term_with_props(
                crate::types::QName::local("root_choice"),
                TermKind::Element(choice_root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder2.set_root(choice_root_id);
        let schema2 = builder2.build().unwrap();

        let mut unparser2 = UnparserEngine::new(&schema2, &mut writer2);
        let mut bad_choice_elem = crate::infoset::tree::InfosetElement::complex(
            crate::types::QName::local("root_choice"),
        );
        bad_choice_elem
            .try_add_child(crate::infoset::tree::InfosetNode::Element(
                crate::infoset::tree::InfosetElement::simple(
                    crate::types::QName::local("unexpected_branch"),
                    crate::infoset::state::ElementState::Value(DfdlValue::Int(1)),
                ),
            ))
            .unwrap();
        let doc2 = crate::infoset::InfosetDocument::with_root(bad_choice_elem);
        let err2 = unparser2.unparse_document(&doc2).unwrap_err();
        assert!(err2.message.as_str().contains("Found next element"));
        assert!(err2.message.as_str().contains("expected one of"));
        assert!(err2.message.as_str().contains("c1"));
        assert!(err2.message.as_str().contains("c2"));
    }
    /// Padding with an undefined fillByte is a Schema Definition Error (DFDL 12.3.3 / Table 3).
    #[test]
    fn test_fill_byte_value_requires_definition() {
        let mut props = ResolvedProperties {
            fill_byte: 0x20,
            ..ResolvedProperties::default()
        };
        assert_eq!(fill_byte_value(&props).unwrap(), 0x20);
        props.fill_byte_defined = false;
        let err = fill_byte_value(&props).unwrap_err();
        assert!(err.message.as_str().contains("Property fillByte is not defined"));
    }

    /// Verifies that string truncation and padding respect textStringJustification (§13.2).
    #[test]
    fn test_unparse_string_justification_and_truncation() {
        let mut props = ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(5),
            truncate_specified_length_string: true,
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            text_pad_char: String::from("#"),
            ..ResolvedProperties::default()
        };

        // Right justification: truncate left, pad left
        props.text_string_justification = crate::schema::ir::TextJustification::Right;
        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                root_elem.name.clone(),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_simple_value(&DfdlValue::String(String::from("12345678")), &props)
            .unwrap();
        writer.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer.into_sink().as_slice()).unwrap(), "45678");

        // Padding with Right justification
        let mut writer_pad = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_pad = UnparserEngine::new(&schema, &mut writer_pad);
        unparser_pad
            .unparse_simple_value(&DfdlValue::String(String::from("12")), &props)
            .unwrap();
        writer_pad.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer_pad.into_sink().as_slice()).unwrap(), "###12");

        // Center justification: truncation is prohibited by DFDL §13.7.1.3
        props.text_string_justification = crate::schema::ir::TextJustification::Center;
        let mut writer_ctr = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_ctr = UnparserEngine::new(&schema, &mut writer_ctr);
        let err = unparser_ctr
            .unparse_simple_value(&DfdlValue::String(String::from("1234567")), &props)
            .unwrap_err();
        assert!(err.message.as_str().contains("textStringJustification is 'center'"));
        assert!(err.message.as_str().contains("truncateSpecifiedLengthString is 'yes'"));
    }

    /// Verifies that number padding respects textNumberJustification and textNumberPadCharacter (§13.2.1).
    #[test]
    fn test_unparse_text_number_justification_and_padding() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let num_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("num"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("num"),
                TermKind::Element(num_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let mut base_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            ..ResolvedProperties::default()
        };
        base_props.text_number_extras_mut().text_number_pad_character = Some(String::from("x"));

        // 1. Right justification: "xx20"
        let mut props_right = base_props.clone();
        props_right.text_number_justification = crate::schema::ir::TextJustification::Right;
        let mut writer_r = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_r = UnparserEngine::new(&schema, &mut writer_r);
        unparser_r.unparse_simple_value(&DfdlValue::Int(20), &props_right).unwrap();
        writer_r.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer_r.into_sink().as_slice()).unwrap(), "xx20");

        // 2. Left justification: "20xx"
        let mut props_left = base_props.clone();
        props_left.text_number_justification = crate::schema::ir::TextJustification::Left;
        let mut writer_l = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_l = UnparserEngine::new(&schema, &mut writer_l);
        unparser_l.unparse_simple_value(&DfdlValue::Int(20), &props_left).unwrap();
        writer_l.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer_l.into_sink().as_slice()).unwrap(), "20xx");

        // 3. Center justification: "x20x"
        let mut props_ctr = base_props;
        props_ctr.text_number_justification = crate::schema::ir::TextJustification::Center;
        let mut writer_c = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser_c = UnparserEngine::new(&schema, &mut writer_c);
        unparser_c.unparse_simple_value(&DfdlValue::Int(20), &props_ctr).unwrap();
        writer_c.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer_c.into_sink().as_slice()).unwrap(), "x20x");
    }

    /// Verifies measure_element_content_bits accurately measures complex element children bit length with alignment (§17).
    #[test]
    fn test_measure_element_content_bits_complex_alignment() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        // Child 1: binary 4 bits
        let sublen_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("sublength"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut p1 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            length_units: crate::schema::ir::LengthUnits::Bits,
            alignment: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..ResolvedProperties::default()
        };
        p1.fill_byte_defined = true;
        let id1 = builder.add_term_with_props(crate::types::QName::local("sublength"), TermKind::Element(sublen_elem), p1).unwrap();

        // Child 2: binary 5 bits
        let sub1_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("subfield1"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut p2 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(5),
            length_units: crate::schema::ir::LengthUnits::Bits,
            alignment: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..ResolvedProperties::default()
        };
        p2.fill_byte_defined = true;
        let id2 = builder.add_term_with_props(crate::types::QName::local("subfield1"), TermKind::Element(sub1_elem), p2).unwrap();

        // Child 3: binary 4 bits, alignment 8 bits
        let sub2_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("subfield2"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut p3 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            length_units: crate::schema::ir::LengthUnits::Bits,
            alignment: 8,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..ResolvedProperties::default()
        };
        p3.fill_byte_defined = true;
        let id3 = builder.add_term_with_props(crate::types::QName::local("subfield2"), TermKind::Element(sub2_elem), p3).unwrap();

        let seq_id = builder.add_term_with_props(
            crate::types::QName::local("seq"),
            TermKind::Sequence(crate::schema::ir::CompiledSequence { members: alloc::vec![id1, id2, id3] }),
            ResolvedProperties::default(),
        ).unwrap();

        let payload_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("payload"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let payload_id = builder.add_term_with_props(crate::types::QName::local("payload"), TermKind::Element(payload_elem), ResolvedProperties::default()).unwrap();
        builder.set_root(payload_id);
        let schema = builder.build().unwrap();

        let mut payload_node = crate::infoset::tree::InfosetElement::complex(crate::types::QName::local("payload"));
        payload_node.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("sublength"), crate::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(5)))
        )).unwrap();
        payload_node.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("subfield1"), crate::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(21)))
        )).unwrap();
        payload_node.try_add_child(crate::infoset::tree::InfosetNode::Element(
            crate::infoset::tree::InfosetElement::simple(crate::types::QName::local("subfield2"), crate::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(10)))
        )).unwrap();

        let path = crate::types::InfosetPath::root();
        let bits = measure_element_content_bits(&schema, None, &payload_node, &path, None).unwrap();
        // 4 bits (sublength) + 5 bits (subfield1) + 7 bits (alignment padding to 8) + 4 bits (subfield2) = 20 bits
        assert_eq!(bits, 20);
    }

    /// Verifies that textNumberRoundingMode="roundUnnecessary" errors when rounding is needed (§13.7.1.4).
    #[test]
    fn test_unparse_number_rounding_unnecessary() {
        let mut props = ResolvedProperties::default();
        props.text_number_extras_mut().text_number_pattern = Some(String::from("##.##;"));
        props.text_number_extras_mut().text_number_rounding_explicit = true;
        props.text_number_extras_mut().text_number_rounding_mode =
            crate::schema::ir::TextNumberRoundingMode::RoundUnnecessary;
        // 0.125 needs rounding to fit 2 fractional digits -> error
        let err = validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.125")), &props).unwrap_err();
        assert!(err.message.as_str().contains("rounding is required"));
        assert!(err.message.as_str().contains("roundUnnecessary"));

        // 0.12 needs no rounding -> ok
        assert!(validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.12")), &props).is_ok());
        // 0.1200 trailing zeros -> ok
        assert!(validate_text_number_rounding(&DfdlValue::Decimal(String::from("0.1200")), &props).is_ok());
    }

    /// Verifies root element namespace validation during unparsing.
    #[test]
    fn test_unparse_root_element_namespace_mismatch() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::with_namespace(
                "http://example.com",
                "root",
                None,
            ),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                root_elem.name.clone(),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        // Document has unqualified root {}root instead of {http://example.com}root
        let unqual_elem = crate::infoset::tree::InfosetElement::simple(
            crate::types::QName::local("root"),
            crate::infoset::state::ElementState::Value(DfdlValue::String(String::from("ok"))),
        );
        let doc = crate::infoset::InfosetDocument::with_root(unqual_elem);
        let err = unparser.unparse_document(&doc).unwrap_err();
        assert!(err.message.as_str().contains("expected element start '{http://example.com}root'"));
        assert!(err.message.as_str().contains("received '{}root'"));
    }

    /// Verifies binary decimal unparsing, virtual scale point, and minimum length bounds (§13.7).
    #[test]
    fn test_unparse_binary_decimal_signedness_and_bounds() {
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Decimal),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                root_elem.name.clone(),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // 1. Unsigned binary decimal with 0 bits length -> error
        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser1 = UnparserEngine::new(&schema, &mut writer1);
        let props_u = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            decimal_signed: false,
            length: Some(0),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..ResolvedProperties::default()
        };
        let err1 = unparser1.unparse_simple_value(&DfdlValue::Decimal(String::from("1")), &props_u).unwrap_err();
        assert!(err1.message.as_str().contains("unsigned binary number: minimum length is 1 bit(s), but 0 out of range"));

        // 2. Signed binary decimal with 1 bit when disallow_signed_integer_length_1bit is true -> error
        let mut sb_disallow = SchemaBuilder::new();
        sb_disallow.set_disallow_signed_integer_length_1bit(true);
        let dummy_el = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("dummy"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let d_id = sb_disallow
            .add_term(crate::types::QName::local("dummy"), TermKind::Element(dummy_el))
            .unwrap();
        sb_disallow.set_root(d_id);
        let schema_disallow = sb_disallow.build().unwrap();
        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema_disallow, &mut writer2);
        let props_s = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            decimal_signed: true,
            length: Some(1),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..ResolvedProperties::default()
        };
        let err2 = unparser2.unparse_simple_value(&DfdlValue::Decimal(String::from("1")), &props_s).unwrap_err();
        assert!(err2.message.as_str().contains("signed binary number: minimum length is 2 bit(s), but 1 out of range"));

        // 3. Binary decimal unparsing with virtual decimal point
        let mut writer3 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser3 = UnparserEngine::new(&schema, &mut writer3);
        let props_scale = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            decimal_signed: false,
            length: Some(16),
            length_units: crate::schema::ir::LengthUnits::Bits,
            binary_decimal_virtual_point: 2,
            ..ResolvedProperties::default()
        };
        // "12.34" * 10^2 = 1234 (0x04D2)
        unparser3.unparse_simple_value(&DfdlValue::Decimal(String::from("12.34")), &props_scale).unwrap();
        writer3.flush().unwrap();
        assert_eq!(writer3.into_sink().into_vec().as_slice(), &[0x04, 0xD2]);
    }

    #[test]
    fn test_unparser_unexpected_child_element_clark_notation() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use crate::schema::ir::CompiledSequence;

        let mut builder = SchemaBuilder::new();
        let child_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::with_namespace("http://example.com", "expected_child", None),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let child_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: crate::schema::ir::LengthUnits::Characters,
            ..Default::default()
        };
        let child_id = builder
            .add_term_with_props(
                crate::types::QName::with_namespace("http://example.com", "expected_child", None),
                TermKind::Element(child_elem),
                child_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term(
                crate::types::QName::local("sequence"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![child_id],
                }),
            )
            .unwrap();

        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::with_namespace("http://example.com", "root", None),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(
                crate::types::QName::with_namespace("http://example.com", "root", None),
                TermKind::Element(root_elem),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let mut root_infoset = InfosetElement::complex(crate::types::QName::with_namespace("http://example.com", "root", None));
        let expected_child = InfosetElement::simple(
            crate::types::QName::with_namespace("http://example.com", "expected_child", None),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("data"))),
        );
        let unexpected_child = InfosetElement::simple(
            crate::types::QName::local("extra"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("boom"))),
        );
        root_infoset.children.push(InfosetNode::Element(expected_child));
        root_infoset.children.push(InfosetNode::Element(unexpected_child));
        let doc = InfosetDocument::with_root(root_infoset);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);

        let err = unparser.unparse_document(&doc).unwrap_err();
        let err_msg = err.message.as_str();
        assert!(err_msg.contains("expected element end for '{http://example.com}root'"), "msg: {}", err_msg);
        assert!(err_msg.contains("received element start '{}extra'"), "msg: {}", err_msg);
    }
