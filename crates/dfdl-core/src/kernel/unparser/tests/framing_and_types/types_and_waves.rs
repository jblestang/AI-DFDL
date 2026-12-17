#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use crate::infoset::DfdlSimpleType;
use alloc::vec;

    #[test]
    fn test_wave_pu3_unparse_raw_byte_pad_minlen_and_escape() {
        use crate::encoding::EncodingKind;
        use crate::schema::ir::{
            CompiledEscapeScheme, DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits, NilKind,
            SimpleTypeFacets, TextJustification, TextPadKind,
        };

        // 1. P0-12: terminator="%#rFF;" emits literal raw byte 0xFF independent of UTF-8 / UTF-16BE / US-ASCII error policy.
        for enc in [EncodingKind::Utf8, EncodingKind::Utf16Be, EncodingKind::Ascii] {
            let mut sb = SchemaBuilder::new();
            let id = sb
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: enc.clone(),
                        encoding_error_policy_error: true,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("%#rFF;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(id);
            let sch = sb.build_semantic().unwrap();
            let doc = crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String("A".into())),
                ),
            );
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
            let expected = match enc {
                EncodingKind::Utf16Be => alloc::vec![0x00, b'A', 0xFF],
                _ => alloc::vec![b'A', 0xFF],
            };
            assert_eq!(w.into_sink().into_vec(), expected);
        }

        // 2. P0-13: Multi-byte UTF-16BE center/right padChar preserves 2-byte character alignment and places unused fillByte at end.
        {
            let mut sb = SchemaBuilder::new();
            let center_id = sb
                .add_term_with_props(
                    crate::types::QName::local("c"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("c"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf16Be,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(10),
                        length_prop: Some(DfdlProp::Constant(10)),
                        text_pad_kind: TextPadKind::PadChar,
                        text_pad_char: " ".into(),
                        text_string_justification: TextJustification::Center,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(center_id);
            let sch_c = sb.build_semantic().unwrap();
            let mut w_c = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_c, &mut w_c)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("c"),
                        ElementState::Value(DfdlValue::String("ab".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(
                w_c.into_sink().into_vec(),
                alloc::vec![0x00, 0x20, 0x00, 0x20, 0x00, b'a', 0x00, b'b', 0x00, 0x20]
            );

            let mut sb_r = SchemaBuilder::new();
            let right_id = sb_r
                .add_term_with_props(
                    crate::types::QName::local("r"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("r"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf16Be,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(9),
                        length_prop: Some(DfdlProp::Constant(9)),
                        text_pad_kind: TextPadKind::PadChar,
                        text_pad_char: " ".into(),
                        text_string_justification: TextJustification::Right,
                        fill_byte: 0xEE,
                        fill_byte_defined: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_r.set_root(right_id);
            let sch_r = sb_r.build_semantic().unwrap();
            let mut w_r = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_r, &mut w_r)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("r"),
                        ElementState::Value(DfdlValue::String("ab".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(
                w_r.into_sink().into_vec(),
                alloc::vec![0x00, 0x20, 0x00, 0x20, 0x00, b'a', 0x00, b'b', 0xEE]
            );
        }

        // 3. P1-23: textOutputMinLength does not pad xs:string and DOES pad sub-byte delimited xs:int
        {
            let mut sb = SchemaBuilder::new();
            let sid = sb
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        text_pad_kind: TextPadKind::PadChar,
                        text_output_min_length: 5,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(sid);
            let sch = sb.build_semantic().unwrap();
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut w)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("hi".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(w.into_sink().into_vec(), b"hi");

            let mut sb_sub = SchemaBuilder::new();
            let mut sub_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Hex,
                length_kind: LengthKind::Delimited,
                length_units: LengthUnits::Characters,
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: "0".into(),
                text_number_justification: TextJustification::Right,
                text_output_min_length: 3,
                ..Default::default()
            };
            sub_props.text_number_extras_mut().text_number_pad_character = Some("0".into());
            let sub_id = sb_sub
                .add_term_with_props(
                    crate::types::QName::local("n"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("n"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    sub_props,
                )
                .unwrap();
            sb_sub.set_root(sub_id);
            let sch_sub = sb_sub.build_semantic().unwrap();
            let mut w_sub = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_sub, &mut w_sub)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("n"),
                        ElementState::Value(DfdlValue::Int(7)),
                    ),
                ))
                .unwrap();
            // 3 hex nibbles "007" = 0x00, 0x70 (MSB-aligned flush)
            assert_eq!(w_sub.into_sink().into_vec(), alloc::vec![0x00, 0x70]);
        }

        // 4. P1-25 & P2-9: nil unparse numeric pad/minLen + implicit literalCharacter repeat; runtime ec vs active delimiter SDE
        {
            let mut sb = SchemaBuilder::new();
            let mut nid_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some(DfdlProp::Constant("-".into())),
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: "0".into(),
                text_number_justification: TextJustification::Right,
                text_output_min_length: 3,
                ..Default::default()
            };
            nid_props.text_number_extras_mut().text_number_pad_character = Some("0".into());
            let nid = sb
                .add_term_with_props(
                    crate::types::QName::local("n"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("n"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    nid_props,
                )
                .unwrap();
            sb.set_root(nid);
            let sch = sb.build_semantic().unwrap();
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut w)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("n"),
                        ElementState::Nil,
                    ),
                ))
                .unwrap();
            assert_eq!(w.into_sink().into_vec(), b"00-");

            let mut sb_lc = SchemaBuilder::new();
            let lc_id = sb_lc
                .add_term_with_props(
                    crate::types::QName::local("lc"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("lc"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Implicit,
                        nil_kind: NilKind::LiteralCharacter,
                        nil_value_prop: Some(DfdlProp::Constant("*".into())),
                        facets: SimpleTypeFacets {
                            max_length: Some(3),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_lc.set_root(lc_id);
            let sch_lc = sb_lc.build_semantic().unwrap();
            let mut w_lc = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_lc, &mut w_lc)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("lc"),
                        ElementState::Nil,
                    ),
                ))
                .unwrap();
            assert_eq!(w_lc.into_sink().into_vec(), b"***");

            // P2-9 / P1-47: Dynamic expression escapeCharacter resolved against active delimiter raises Unparse error
            let mut sb_cf = SchemaBuilder::new();
            let cf_id = sb_cf
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("#".into())),
                        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                            escape_kind: EscapeKind::EscapeCharacter,
                            escape_character: Some("{ '#' }".into()),
                            escape_escape_character: Some("/".into()),
                            escape_block_start: None,
                            escape_block_end: None,
                            extra_escaped_characters: alloc::vec![],
                            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_cf.set_root(cf_id);
            let sch_cf = sb_cf.build_semantic().unwrap();
            let mut w_cf = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err = UnparserEngine::new(&sch_cf, &mut w_cf)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("a".into())),
                    ),
                ))
                .unwrap_err();
            assert_eq!(err.kind, crate::error::DFDLErrorKind::Unparse);
        }

        // Wave PU6 unparser & IO regressions (P0-1, P0-4, P0-6, P0-7, P1-1, P1-2, P1-4, P1-6, P1-7).
        {
            // P0-1: Unaligned multi-byte fill keeps full bytes byte-aligned (start bit 3, 13 bits of 0x5A).
            let mut w_fill = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            w_fill.write_bits(0b101, 3).unwrap();
            write_fill_padding(&mut w_fill, 0x5A, 13).unwrap();
            w_fill.flush().unwrap();
            assert_eq!(w_fill.into_sink().into_vec(), alloc::vec![0xBA, 0x5A]);

            // P0-7: Genuine PUA U+E000 preserved on core round-trip.
            let mut sb_pua = SchemaBuilder::new();
            let pua_id = sb_pua
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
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
            sb_pua.set_root(pua_id);
            let sch_pua = sb_pua.build_semantic().unwrap();
            let pua_doc = crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String(alloc::string::String::from("\u{E000}"))),
                ),
            );
            let mut w_pua = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_pua, &mut w_pua).unparse_document(&pua_doc).unwrap();
            assert_eq!(w_pua.into_sink().into_vec(), "\u{E000}".as_bytes());

            // P0-6: Unparsing UTF-8 string with 4-bit binary prefix emits prefix=2 + 4 MTA fill + "hi".
            let mut sb_pfx = SchemaBuilder::new();
            let mut pfx_props = ResolvedProperties {
                representation: Representation::Text,
                alignment: 1,
                alignment_units: crate::schema::ir::AlignmentUnits::Bytes,
                alignment_kind: crate::schema::ir::AlignmentKind::Automatic,
                length_kind: LengthKind::Prefixed,
                length_units: crate::schema::ir::LengthUnits::Bytes,
                fill_byte: 0x00,
                fill_byte_defined: true,
                ..Default::default()
            };
            pfx_props.prefix_length_type = Some(alloc::boxed::Box::new(
                crate::schema::ir::PrefixLengthDescriptor {
                    name: "u4".into(),
                    representation: Representation::Binary,
                    length: Some(4),
                    length_units: crate::schema::ir::LengthUnits::Bits,
                    ..Default::default()
                },
            ));
            let pfx_id = sb_pfx
                .add_term_with_props(
                    crate::types::QName::local("p"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("p"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pfx_props,
                )
                .unwrap();
            sb_pfx.set_root(pfx_id);
            let sch_pfx = sb_pfx.build_semantic().unwrap();
            let mut w_pfx = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_pfx, &mut w_pfx)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("p"),
                        ElementState::Value(DfdlValue::String("hi".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(w_pfx.into_sink().into_vec(), alloc::vec![0x20, b'h', b'i']);

            // P1-2: Dynamic outputNewLine rejects invalid strings such as "%NL;" or "abc".
            let mut sb_onl = SchemaBuilder::new();
            let onl_id = sb_onl
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("%NL;".into())),
                        ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                            output_new_line_prop: Some(
                                DfdlProp::parse_str("{ '%NL;' }").unwrap(),
                            ),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_onl.set_root(onl_id);
            let sch_onl = sb_onl.build_semantic().unwrap();
            let mut w_onl = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err_onl = UnparserEngine::new(&sch_onl, &mut w_onl)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("a".into())),
                    ),
                ))
                .unwrap_err();
            assert_eq!(err_onl.kind, crate::error::DFDLErrorKind::SchemaDefinition);

            // P1-7: Truncated UTF-8 right-justified textPadKind="none" puts fillByte AFTER content.
            let mut sb_trunc = SchemaBuilder::new();
            let tr_id = sb_trunc
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(3),
                        length_prop: Some(DfdlProp::Constant(3)),
                        text_pad_kind: crate::schema::ir::TextPadKind::None,
                        text_string_justification: crate::schema::ir::TextJustification::Right,
                        truncate_specified_length_string: true,
                        fill_byte: 0x00,
                        fill_byte_defined: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_trunc.set_root(tr_id);
            let sch_trunc = sb_trunc.build_semantic().unwrap();
            let mut w_trunc = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_trunc, &mut w_trunc)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("\u{20AC}a".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(w_trunc.into_sink().into_vec(), alloc::vec![b'a', 0x00, 0x00]);

            // P1-6: Sub-byte lengthUnits="bits" + textPadKind="none" emits ElementUnused fillByte bits.
            let mut sb_sub = SchemaBuilder::new();
            let sub_id = sb_sub
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: "X-DFDL-US-ASCII-7-BIT-PACKED".into(),
                        encoding_prop: DfdlProp::Constant("X-DFDL-US-ASCII-7-BIT-PACKED".into()),
                        bit_order: crate::io::traits::BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(14),
                        length_prop: Some(DfdlProp::Constant(14)),
                        text_pad_kind: crate::schema::ir::TextPadKind::None,
                        fill_byte: 0x55,
                        fill_byte_defined: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_sub.set_root(sub_id);
            let sch_sub = sb_sub.build_semantic().unwrap();
            let mut w_sub = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            UnparserEngine::new(&sch_sub, &mut w_sub)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("A".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(w_sub.into_sink().into_vec(), alloc::vec![0xC1, 0x15]);

            // Wave PU7 P1-22: Nested prefixLengthType unparse with text outer + binary inner + base-16.
            let mut sb_np = SchemaBuilder::new();
            let inner_np = crate::schema::ir::PrefixLengthDescriptor {
                name: "u8".into(),
                representation: Representation::Binary,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            let outer_np = crate::schema::ir::PrefixLengthDescriptor {
                name: "txtHex".into(),
                representation: Representation::Text,
                length_units: LengthUnits::Bytes,
                text_standard_base: Some(16),
                nested: Some(alloc::boxed::Box::new(inner_np)),
                ..Default::default()
            };
            let mut np_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            np_props.prefix_length_type = Some(alloc::boxed::Box::new(outer_np));
            let np_id = sb_np
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    np_props,
                )
                .unwrap();
            sb_np.set_root(np_id);
            let sch_np = sb_np.build_semantic().unwrap();
            let mut w_np = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let payload_10 = "0123456789";
            UnparserEngine::new(&sch_np, &mut w_np)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String(payload_10.into())),
                    ),
                ))
                .unwrap();
            // inner binary byte = 1 (outer hex text "a" = 1 byte), outer hex text = b"a", payload = 10 bytes.
            let mut expected_np = alloc::vec![1, b'a'];
            expected_np.extend_from_slice(payload_10.as_bytes());
            assert_eq!(w_np.into_sink().into_vec(), expected_np);
        }
    }

    #[test]
    fn test_wave_pu8_unparser_choice_delim_prefix_pad_nils_and_hexbinary() {
        use crate::encoding::EncodingKind;
        use crate::schema::ir::{DfdlProp, LengthUnits, NilKind};

        // P1-29: Choice terminator `;` is pushed onto active_delimiters for branch escaping.
        let mut sb_ch = SchemaBuilder::new();
            let ch_s = sb_ch
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            crate::schema::ir::CompiledEscapeScheme {
                                escape_kind: crate::schema::ir::EscapeKind::EscapeCharacter,
                                escape_character: Some("/".into()),
                                escape_escape_character: Some("%".into()),
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch_id = sb_ch
                .add_term_with_props(
                    crate::types::QName::local("ch"),
                    TermKind::Choice(crate::schema::ir::CompiledChoice { branches: vec![ch_s] }),
                    ResolvedProperties {
                        terminator_prop: Some(DfdlProp::Constant(";".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch_rt = sb_ch
                .add_term(
                    crate::types::QName::local("r"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("r"),
                        type_ir: crate::schema::ir::CompiledType::Complex(ch_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_ch.set_root(ch_rt);
            let sch_ch = sb_ch.build_semantic().unwrap();
            let mut r_root = crate::infoset::InfosetElement::complex(crate::types::QName::local("r"));
            r_root.children.push(crate::infoset::InfosetNode::Element(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String("a;b".into())),
                ),
            ));
            let mut w_ch = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_ch, &mut w_ch)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(r_root))
                .unwrap();
            assert_eq!(w_ch.into_sink().into_vec(), b"a/;b;");

            // P2-16: Center-justified text prefix puts odd extra pad char on LEFT.
            let mut sb_pf = SchemaBuilder::new();
            let pf_desc = crate::schema::ir::PrefixLengthDescriptor {
                name: "p4".into(),
                representation: Representation::Text,
                length: Some(4),
                length_units: LengthUnits::Characters,
                text_pad_kind: Some(crate::schema::ir::TextPadKind::PadChar),
                pad_char: Some('0'),
                text_number_justification: Some(crate::schema::ir::TextJustification::Center),
                ..Default::default()
            };
            let mut pf_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            pf_props.prefix_length_type = Some(alloc::boxed::Box::new(pf_desc));
            let pf_el = sb_pf
                .add_term_with_props(
                    crate::types::QName::local("s"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("s"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pf_props,
                )
                .unwrap();
            sb_pf.set_root(pf_el);
            let sch_pf = sb_pf.build_semantic().unwrap();
            let mut w_pf = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_pf, &mut w_pf)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("s"),
                        ElementState::Value(DfdlValue::String("123".into())),
                    ),
                ))
                .unwrap();
            assert_eq!(w_pf.into_sink().into_vec(), b"0030123");

            // P0-14: Raw-byte %#rFF; nilValue pads to explicit length; escaped "%%#r41;" is literal "%#r41;".
            let mut sb_rn = SchemaBuilder::new();
            let rn_el = sb_rn
                .add_term_with_props(
                    crate::types::QName::local("n"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("n"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length_prop: Some(DfdlProp::Constant(3)),
                        nil_kind: NilKind::LiteralValue,
                        nil_value_prop: Some("%#rFF;".into()),
                        text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
                        text_pad_char: "*".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_rn.set_root(rn_el);
            let sch_rn = sb_rn.build_semantic().unwrap();
            let mut w_rn = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_rn, &mut w_rn)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("n"),
                        ElementState::Nil,
                    ),
                ))
                .unwrap();
            assert_eq!(w_rn.into_sink().into_vec(), vec![0xFF, b'*', b'*']);

            // P1-32 & P2-15: xs:hexBinary delimited minLength=2 pads empty value even under TextPadKind::None;
            // xs:string ignores textOutputMinLength in empty check.
            let mut sb_hb = SchemaBuilder::new();
            let mut hb_props = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Delimited,
                text_pad_kind: crate::schema::ir::TextPadKind::None,
                fill_byte_defined: true,
                fill_byte: 0x00,
                ..Default::default()
            };
            hb_props.facets.min_length = Some(2);
            let hb_el = sb_hb
                .add_term_with_props(
                    crate::types::QName::local("h"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: crate::types::QName::local("h"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    hb_props,
                )
                .unwrap();
            sb_hb.set_root(hb_el);
            let sch_hb = sb_hb.build_semantic().unwrap();
            let mut w_hb = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_hb, &mut w_hb)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        crate::types::QName::local("h"),
                        ElementState::Value(DfdlValue::HexBinary(vec![])),
                    ),
                ))
                .unwrap();
            assert_eq!(w_hb.into_sink().into_vec(), vec![0x00, 0x00]);
    }

    #[test]
    fn test_wave_pu42_domain1_bitstream_prefix_subbyte_and_alignment() {
        use crate::encoding::EncodingKind;
        use crate::kernel::parser::ParserEngine;
        use crate::io::{BitReader, SliceByteSource};
        use crate::schema::ir::{
            AlignmentKind, AlignmentUnits, BinaryNumberRep, CompiledElement, CompiledSequence,
            CompiledType, DfdlProp, LengthKind, LengthUnits, NilKind, PrefixLengthDescriptor,
            Representation,
        };

        let implicit_ext = || {
            Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                alignment_is_implicit: true,
                ..Default::default()
            }))
        };

        // 1. P0-1: Nested sub-byte text prefixLengthType (6-bit packed ASCII, lengthUnits="bytes", 1-byte inner binary prefix)
        let inner_pfx = PrefixLengthDescriptor {
            name: "innerLen".into(),
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            length_units: LengthUnits::Bytes,
            length: Some(1),
            encoding: Some(EncodingKind::Utf8),
            byte_order: Some(ByteOrder::BigEndian),
            prefix_includes_prefix_length: false,
            ..Default::default()
        };
        let outer_pfx = PrefixLengthDescriptor {
            name: "outerLen".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Bytes,
            length: None,
            encoding: Some(EncodingKind::Packed6Bit),
            prefix_includes_prefix_length: false,
            fill_byte: Some(0x00),
            nested: Some(alloc::boxed::Box::new(inner_pfx)),
            ..Default::default()
        };
        let mut sb_p01 = SchemaBuilder::new();
        let el_p01 = sb_p01
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(outer_pfx)),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p01.set_root(el_p01);
        let sch_p01 = sb_p01.build_semantic().unwrap();
        let val_12 = alloc::string::String::from("0123456789ab");
        let mut w_p01 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p01, &mut w_p01)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String(val_12.clone())),
                ),
            ))
            .unwrap();
        let bytes_p01 = w_p01.into_sink().into_vec();
        assert_eq!(bytes_p01.len(), 15);
        assert_eq!(bytes_p01[0], 2);
        let mut rd_p01 = BitReader::new(
            SliceByteSource::new(&bytes_p01),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01).parse_document().unwrap();
        assert_eq!(
            doc_p01.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String(val_12))
        );

        // 2. P0-2: Prefixed simple element convergence loop & RSDE on non-byte-aligned bitOrder switch
        let inner_text = PrefixLengthDescriptor {
            name: "inTxt".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Characters,
            length: Some(2),
            encoding: Some(EncodingKind::Packed6BitMsbf),
            pad_char: Some('0'),
            text_number_justification: Some(crate::schema::ir::TextJustification::Right),
            ..Default::default()
        };
        let outer_6 = PrefixLengthDescriptor {
            name: "out6".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Characters,
            length: None,
            encoding: Some(EncodingKind::Packed6BitMsbf),
            bit_order: Some(BitOrder::MostSignificantBitFirst),
            nested: Some(alloc::boxed::Box::new(inner_text.clone())),
            ..Default::default()
        };
        let mut sb_p02_err = SchemaBuilder::new();
        let el_p02_err = sb_p02_err
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Packed5BitLsbf,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    alignment_kind: AlignmentKind::Manual,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Characters,
                    prefix_length_type: Some(alloc::boxed::Box::new(outer_6.clone())),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p02_err.set_root(el_p02_err);
        let sch_p02_err = sb_p02_err.build_semantic().unwrap();
        let mut w_p02_err = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // "ABCDE" (5 chars -> outer="5" (6b) + inner="01" (12b) = 18 bits -> non-byte-aligned LSBF switch RSDE)
        let res_p02_err = UnparserEngine::new(&sch_p02_err, &mut w_p02_err).unparse_document(
            &crate::infoset::InfosetDocument::with_root(crate::infoset::InfosetElement::simple(
                crate::types::QName::local("s"),
                ElementState::Value(DfdlValue::String("ABCDE".into())),
            )),
        );
        assert_eq!(res_p02_err.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // 16 chars "ABCDEFGHIJKLMNOP": inner="02" (12b) + outer="16" (12b) = 24 bits (byte-aligned!) -> converges & round-trips
        let mut sb_p02_ok = SchemaBuilder::new();
        let el_p02_ok = sb_p02_ok
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Packed5BitLsbf,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    alignment_kind: AlignmentKind::Manual,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Characters,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("NIL".into()),
                    prefix_length_type: Some(alloc::boxed::Box::new(outer_6)),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p02_ok.set_root(el_p02_ok);
        let sch_p02_ok = sb_p02_ok.build_semantic().unwrap();
        let mut w_p02_ok = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p02_ok, &mut w_p02_ok)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String("ABCDEFGHABCDEFGH".into())),
                ),
            ))
            .unwrap();
        let bytes_p02_ok = w_p02_ok.into_sink().into_vec();
        let mut rd_p02_ok = BitReader::new(
            SliceByteSource::new(&bytes_p02_ok),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_p02_ok = ParserEngine::new(&sch_p02_ok, &mut rd_p02_ok).parse_document().unwrap();
        assert_eq!(
            doc_p02_ok.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("ABCDEFGHABCDEFGH".into()))
        );

        // 3. P1-1: Complex nilKind="literalValue" sub-byte unparsing
        let mut sb_p11 = SchemaBuilder::new();
        let c_child = sb_p11
            .add_term(
                crate::types::QName::local("x"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("x"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let c_seq = sb_p11
            .add_term(
                crate::types::QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: vec![c_child] }),
            )
            .unwrap();
        let c_nil = sb_p11
            .add_term_with_props(
                crate::types::QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("n"),
                    type_ir: CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Packed6BitLsbf,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    length_kind: LengthKind::Delimited,
                    length_units: LengthUnits::Bits,
                    terminator_prop: Some(DfdlProp::Constant(",".into())),
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    fill_byte: 0x00,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p11.set_root(c_nil);
        let sch_p11 = sb_p11.build_semantic().unwrap();
        let mut w_p11 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p11, &mut w_p11)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(crate::types::QName::local("n"), ElementState::Nil),
            ))
            .unwrap();
        let bytes_p11 = w_p11.into_sink().into_vec();
        assert_eq!(bytes_p11, vec![0x2C]);
        let mut rd_p11 = BitReader::new(
            SliceByteSource::new(&bytes_p11),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut b_p11 = crate::infoset::InfosetBuilder::new();
        let mut pe_p11 = ParserEngine::new(&sch_p11, &mut rd_p11);
        pe_p11.parse_term(c_nil, &mut b_p11).unwrap();
        assert_eq!(pe_p11.reader_position(), 6);
        let doc_p11 = b_p11.build().unwrap();
        assert_eq!(doc_p11.root.as_ref().unwrap().state, ElementState::Nil);
        if sch_p11
            .semantic_term(c_nil)
            .is_some_and(|t| t.complex_child_id().is_some())
        {
            let make_lit_sch = |nil_v: &str| {
                let mut sb = SchemaBuilder::new();
                let rt = sb
                    .add_term_with_props(
                        crate::types::QName::local("n"),
                        TermKind::Element(CompiledElement {
                            name: crate::types::QName::local("n"),
                            type_ir: CompiledType::Simple(DfdlSimpleType::String),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: true,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            encoding: EncodingKind::Packed6BitLsbf,
                            bit_order: BitOrder::LeastSignificantBitFirst,
                            length_kind: LengthKind::Explicit,
                            length: Some(24),
                            length_prop: Some(DfdlProp::Constant(24)),
                            length_units: LengthUnits::Bits,
                            nil_kind: NilKind::LiteralValue,
                            nil_value_prop: Some(nil_v.into()),
                            fill_byte: 0x00,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                sb.set_root(rt);
                (sb.build_semantic().unwrap(), rt)
            };
            let mut w_p11_lit = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let (sch_lit, rt_lit) = make_lit_sch("NIL");
            UnparserEngine::new(&sch_lit, &mut w_p11_lit)
                .unparse_nil_payload_for_term(sch_lit.semantic_term(rt_lit).unwrap(), "NIL")
                .unwrap();
            assert_eq!(w_p11_lit.position().0, 24);
            let bytes_lit = w_p11_lit.into_sink().into_vec();
            assert_ne!(bytes_lit, b"NIL");
            let mut w_p11_es = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let (sch_es, rt_es) = make_lit_sch("%ES;");
            UnparserEngine::new(&sch_es, &mut w_p11_es)
                .unparse_nil_payload_for_term(sch_es.semantic_term(rt_es).unwrap(), "%ES;")
                .unwrap();
            assert_eq!(w_p11_es.position().0, 24);
        }

        // 4. P1-3: prefixIncludesPrefixLength="yes" with lengthUnits="characters" & differing prefix encoding
        let pfx_utf16 = PrefixLengthDescriptor {
            name: "u16len".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Characters,
            length: Some(2),
            encoding: Some(EncodingKind::Utf16Be),
            ..Default::default()
        };
        let mut sb_p13 = SchemaBuilder::new();
        let el_p13 = sb_p13
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Characters,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_utf16)),
                    prefix_includes_prefix_length: true,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p13.set_root(el_p13);
        let sch_p13 = sb_p13.build_semantic().unwrap();
        let mut w_p13 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p13, &mut w_p13)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String("€é".into())),
                ),
            ))
            .unwrap();
        let bytes_p13 = w_p13.into_sink().into_vec();
        let mut rd_p13 = BitReader::new(
            SliceByteSource::new(&bytes_p13),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_p13 = ParserEngine::new(&sch_p13, &mut rd_p13).parse_document().unwrap();
        assert_eq!(
            doc_p13.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("€é".into()))
        );

        // 5. P1-4: Text prefixLengthType with textPadKind="none" strips inherited parent fillByte
        let pfx_none = PrefixLengthDescriptor {
            name: "np".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Bytes,
            length: Some(4),
            text_pad_kind: Some(crate::schema::ir::TextPadKind::None),
            fill_byte: None,
            ..Default::default()
        };
        let mut sb_p14 = SchemaBuilder::new();
        let el_p14 = sb_p14
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_none)),
                    fill_byte: b'X',
                    fill_byte_defined: true,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p14.set_root(el_p14);
        let sch_p14 = sb_p14.build_semantic().unwrap();
        let mut w_p14 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p14, &mut w_p14)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::InfosetElement::simple(
                    crate::types::QName::local("s"),
                    ElementState::Value(DfdlValue::String("hello".into())),
                ),
            ))
            .unwrap();
        let bytes_p14 = w_p14.into_sink().into_vec();
        assert_eq!(&bytes_p14, b"5XXXhello");
        let mut rd_p14 = BitReader::new(
            SliceByteSource::new(&bytes_p14),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_p14 = ParserEngine::new(&sch_p14, &mut rd_p14).parse_document().unwrap();
        assert_eq!(
            doc_p14.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hello".into()))
        );

        // 6. P1-5: Dynamic byteOrder="{ ../bo }" must NOT be evaluated on Complex root
        let bo_ast = crate::expr::parse_expr("../bo").unwrap();
        let bo_prop = crate::schema::ir::DfdlProp::<ByteOrder>::expression("{ ../bo }", bo_ast);
        let mut sb_p15 = SchemaBuilder::new();
        let bo_el = sb_p15
            .add_term_with_props(
                crate::types::QName::local("bo"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("bo"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(9),
                    length_prop: Some(DfdlProp::Constant(9)),
                    byte_order_prop: bo_prop.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let n_el = sb_p15
            .add_term_with_props(
                crate::types::QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    byte_order_prop: bo_prop.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_p15 = sb_p15
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: vec![bo_el, n_el] }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    byte_order_prop: bo_prop.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let root_p15 = sb_p15
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(seq_p15),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    byte_order_prop: bo_prop,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p15.set_root(root_p15);
        let sch_p15 = sb_p15.build_semantic().unwrap();
        let mut root_node = crate::infoset::InfosetElement::complex(crate::types::QName::local("root"));
        root_node.children.push(crate::infoset::InfosetNode::Element(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("bo"),
                ElementState::Value(DfdlValue::String("bigEndian".into())),
            ),
        ));
        root_node.children.push(crate::infoset::InfosetNode::Element(
            crate::infoset::InfosetElement::simple(
                crate::types::QName::local("n"),
                ElementState::Value(DfdlValue::Int(1)),
            ),
        ));
        let mut w_p15 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_p15, &mut w_p15)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(root_node))
            .unwrap();
        assert_eq!(&w_p15.into_sink().into_vec(), b"bigEndian\x00\x00\x00\x01");

        // 7. P1-6: Complex alignment="implicit" inherits GroupRef -> Sequence alignment > 255 bits (512 bits)
        let mut sb_p16 = SchemaBuilder::new();
        let inner_seq_p16 = sb_p16
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                ResolvedProperties {
                    alignment: 64,
                    alignment_units: AlignmentUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let gref_p16 = sb_p16
            .add_term_with_props(
                crate::types::QName::local("g"),
                TermKind::GroupRef(inner_seq_p16),
                ResolvedProperties {
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        let c_p16 = sb_p16
            .add_term_with_props(
                crate::types::QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("c"),
                    type_ir: CompiledType::Complex(gref_p16),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    ext: implicit_ext(),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_p16.set_root(c_p16);
        let sch_p16 = sb_p16.build().unwrap();
        assert_eq!(sch_p16.get_term(c_p16).unwrap().properties.alignment_in_bits(), 512);
    }

    #[test]
    fn test_wave1_p0_binary_boolean_unparse_no_collision() {
        use crate::infoset::InfosetDocument;
        use crate::io::{BitReader, source::SliceByteSource};
        use crate::kernel::parser::ParserEngine;
        use crate::schema::ir::{
            BinaryBooleanRep, CompiledElement, CompiledType, DfdlProp, LengthKind,
            Representation, ResolvedProperties,
        };

        // P0-5: Binary boolean with falseRep=1 and unspecified trueRep does not collide on unparse.
        let mut sb_b = SchemaBuilder::new();
        let mut b_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length_units: crate::schema::ir::LengthUnits::Bits,
            length: Some(8),
            length_prop: Some(DfdlProp::Constant(8)),
            ..Default::default()
        };
        b_props.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(1);
        let b_el = sb_b
            .add_term_with_props(
                crate::types::QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("flag"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                b_props,
            )
            .unwrap();
        sb_b.set_root(b_el);
        let sch_b = sb_b.build_semantic().unwrap();
        let mut wb_true = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch_b, &mut wb_true)
            .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
                crate::types::QName::local("flag"),
                ElementState::Value(DfdlValue::Boolean(true)),
            )))
            .unwrap();
        let bytes_true = wb_true.into_sink().into_vec();
        assert_eq!(bytes_true, vec![0xFE]);
        let mut rd_true = BitReader::new(SliceByteSource::new(&bytes_true), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert_eq!(
            ParserEngine::new(&sch_b, &mut rd_true).parse_document().unwrap().root.unwrap().state,
            ElementState::Value(DfdlValue::Boolean(true))
        );
        let mut wb_false = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch_b, &mut wb_false)
            .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
                crate::types::QName::local("flag"),
                ElementState::Value(DfdlValue::Boolean(false)),
            )))
            .unwrap();
        let bytes_false = wb_false.into_sink().into_vec();
        assert_eq!(bytes_false, vec![0x01]);
        let mut rd_false = BitReader::new(SliceByteSource::new(&bytes_false), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert_eq!(
            ParserEngine::new(&sch_b, &mut rd_false).parse_document().unwrap().root.unwrap().state,
            ElementState::Value(DfdlValue::Boolean(false))
        );
    }

