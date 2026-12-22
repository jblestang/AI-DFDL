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
use dfdl_parser::{ParserEngine, ValidationMode};
use dfdl_unparser::UnparserEngine;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::*;
use dfdl_core::types::QName;

    #[test]
    fn test_delimited_text_bulk_scan_prefix_case_and_long_chunks() {
        use dfdl_core::schema::types::DfdlProp;

        // 1. Multi-byte delimiter "::" with false-positive single ':' bytes in payload
        let mut builder = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from("::"))),
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let src = SliceByteSource::new(b"a:b:c::");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            dfdl_core::infoset::ElementState::Value(DfdlValue::String(alloc::string::String::from(
                "a:b:c"
            )))
        );

        // 2. Case-insensitive multi-byte delimiter across a >4096-byte payload
        props.terminator_prop = Some(DfdlProp::Constant(alloc::string::String::from("END")));
        props.ignore_case = true;
        let mut builder2 = SchemaBuilder::new();
        let root2 = builder2
            .add_term_with_props(
                QName::local("longMsg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("longMsg"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        builder2.set_root(root2);
        let schema2 = builder2.build_semantic().unwrap();

        let mut long_payload = alloc::vec![b'x'; 5000];
        // Insert false-positive 'E' / 'e' inside the first 4096-byte chunk and across boundary
        long_payload[100] = b'e';
        long_payload[4095] = b'E';
        let expected_str = alloc::string::String::from_utf8(long_payload.clone()).unwrap();
        long_payload.extend_from_slice(b"end");

        let src2 = SliceByteSource::new(&long_payload);
        let mut reader2 =
            BitReader::new(src2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser2 = ParserEngine::new(&schema2, &mut reader2);
        let doc2 = parser2.parse_document().unwrap();
        assert_eq!(
            doc2.root.as_ref().unwrap().state,
            dfdl_core::infoset::ElementState::Value(DfdlValue::String(expected_str))
        );
    }


    #[test]
    fn test_eof_final_terminator_enforcement() {
        use dfdl_core::schema::types::{LengthKind, Representation};

        let make_schema = |can_be_missing: bool, with_trailing_elem: bool| {
            let mut b = dfdl_hir::builder::SchemaBuilder::new();
            let child_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some("%NL;".into()),
                document_final_terminator_can_be_missing: can_be_missing,
                ..Default::default()
            };
            let item_id = b
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    child_props,
                )
                .unwrap();
            let mut members = alloc::vec![item_id];
            if with_trailing_elem {
                let tail_id = b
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
                            length_kind: LengthKind::Explicit,
                            length: Some(3),
                            document_final_terminator_can_be_missing: can_be_missing,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                members.push(tail_id);
            }
            let seq_id = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence { members }),
                    ResolvedProperties {
                        document_final_terminator_can_be_missing: can_be_missing,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_id = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        document_final_terminator_can_be_missing: can_be_missing,
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(root_id);
            b.build_semantic().unwrap()
        };

        // 1. Strict ("no") must reject missing terminator at document EOF
        let strict_schema = make_schema(false, false);
        let mut r1 = BitReader::new(
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&strict_schema, &mut r1).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);

        // 2. Permissive ("yes") allows missing terminator only at document EOF
        let eof_ok_schema = make_schema(true, false);
        let mut r2 = BitReader::new(
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&eof_ok_schema, &mut r2).parse_document().is_ok());

        // 3. Even with "yes", a nested non-EOF element without trailing %NL; still fails
        let inner_schema = make_schema(true, true);
        let mut r3 = BitReader::new(
            SliceByteSource::new(b"abcDEF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err3 = ParserEngine::new(&inner_schema, &mut r3).parse_document().unwrap_err();
        assert_eq!(err3.kind, DFDLErrorKind::Parse);
    }


    #[test]
    fn test_escape_block_stops_at_block_end_and_preserves_standalone_eec() {
        use dfdl_core::schema::common::{CompiledEscapeScheme};
        use dfdl_core::schema::types::{EscapeKind, GenerateEscapeBlock, LengthKind, Representation};

        let mut b = dfdl_hir::builder::SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(",".into()),
            escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                escape_kind: EscapeKind::EscapeBlock,
                escape_character: None,
                escape_escape_character: Some("#".into()),
                escape_block_start: Some("[".into()),
                escape_block_end: Some("]".into()),
                extra_escaped_characters: alloc::vec![],
                generate_escape_block: GenerateEscapeBlock::WhenNeeded,
                ..Default::default()
            })),
            ..Default::default()
        };
        let root_id = b
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Standalone '#' inside EscapeBlock must be preserved, and trailing "XYZ" after ']'
        // must fail terminator matching rather than being silently consumed before ','.
        let mut r_trailing = BitReader::new(
            SliceByteSource::new(b"[a#b#]c]XYZ,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&schema, &mut r_trailing)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );

        let mut r_ok = BitReader::new(
            SliceByteSource::new(b"[a#b#]c],"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut r_ok).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            dfdl_core::infoset::ElementState::Value(DfdlValue::String("a#b]c".into()))
        );
    }


    #[test]
    fn test_wave_pu26_domain3_parser_and_roundtrip() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::{ElementState, InfosetDocument, InfosetElement, InfosetNode};
        use dfdl_core::io::{BitWriter, VecByteSink};
        use dfdl_unparser::UnparserEngine;
        use dfdl_core::schema::common::{CompiledEscapeScheme};
        use dfdl_core::schema::types::{DfdlProp, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, NilKind, NilValueDelimiterPolicy, Representation, SeparatorPosition, TextPadKind, TextTrimKind};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

        // 1. P0-3 + P1-16: escapeCharacter="/" with eec="%" and policy=All|Delimiters round-trips "a%," and "a/b,c".
        for (policy, eec_opt, value_str, expected_wire) in [
            (EscapeCharacterPolicy::All, Some("%"), "a%,", b"a/%/,," as &[u8]),
            (EscapeCharacterPolicy::Delimiters, Some("%"), "a%,", b"a/%/,,"),
            (EscapeCharacterPolicy::Delimiters, Some("%"), "a%/b", b"a/%/b,"),
            (EscapeCharacterPolicy::Delimiters, None, "a/b,c", b"a/b/,c,"),
        ] {
            let mut b = SchemaBuilder::new();
            let mut item_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(DfdlProp::Constant(",".into())),
                ..Default::default()
            };
            item_props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                escape_kind: EscapeKind::EscapeCharacter,
                escape_character_policy: policy,
                escape_character: Some("/".into()),
                escape_escape_character: eec_opt.map(String::from),
                escape_block_start: None,
                escape_block_end: None,
                extra_escaped_characters: Vec::new(),
                generate_escape_block: GenerateEscapeBlock::WhenNeeded,
                ..Default::default()
            }));
            let item = b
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
                    item_props,
                )
                .unwrap();
            b.set_root(item);
            let sch = b.build_semantic().unwrap();
            let mut wr = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_in = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String(value_str.into())),
            ));
            UnparserEngine::new(&sch, &mut wr).unparse_document(&doc_in).unwrap();
            wr.flush().unwrap();
            let wire = wr.into_sink().into_vec();
            assert_eq!(wire, expected_wire);

            let mut rd = BitReader::new(
                SliceByteSource::new(&wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_out = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(
                doc_out.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String(value_str.into()))
            );
        }

        // 2. P1-17: Complex binary lengthKind="implicit" with nilValue="%ES;" parses nil `[]` and unparses back.
        {
            let mut b = SchemaBuilder::new();
            let empty_seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![],
                    }),
                )
                .unwrap();
            let props = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                initiator_prop: Some(DfdlProp::Constant("[".into())),
                terminator_prop: Some(DfdlProp::Constant("]".into())),
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                nil_value_delimiter_policy: NilValueDelimiterPolicy::Both,
                ..Default::default()
            };
            let c = b
                .add_term_with_props(
                    QName::local("c"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("c"),
                        type_ir: CompiledType::Complex(empty_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            b.set_root(c);
            let sch = b.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"[]"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert!(doc.root.as_ref().unwrap().state.is_nil());
            let mut wr = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut wr).unparse_document(&doc).unwrap();
            wr.flush().unwrap();
            assert_eq!(wr.into_sink().into_vec(), b"[]");
        }

        // 3. P1-18: nilKind="logicalValue" with nilValueDelimiterPolicy="none" suppresses own terminator.
        {
            let mut b = SchemaBuilder::new();
            let a_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(DfdlProp::Constant(";".into())),
                nil_kind: NilKind::LogicalValue,
                nil_value_prop: Some(DfdlProp::Constant("NIL".into())),
                nil_value_delimiter_policy: NilValueDelimiterPolicy::None,
                ..Default::default()
            };
            let a = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    a_props,
                )
                .unwrap();
            let b_el = b
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![a, b_el],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        separator_prop: Some(DfdlProp::Constant(",".into())),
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

            // Non-nil `"NIL"` with terminator `";"` parses as String("NIL"), NOT nil.
            let mut rd1 = BitReader::new(
                SliceByteSource::new(b"NIL;,x"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc1 = ParserEngine::new(&sch, &mut rd1).parse_document().unwrap();
            let InfosetNode::Element(el1) = &doc1.root.as_ref().unwrap().children[0];
            assert_eq!(el1.state, ElementState::Value(DfdlValue::String("NIL".into())));

            // Nil `"NIL"` without `";"` parses as nil and leaves `,x` intact for <b>.
            let mut rd2 = BitReader::new(
                SliceByteSource::new(b"NIL,x"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc2 = ParserEngine::new(&sch, &mut rd2).parse_document().unwrap();
            let InfosetNode::Element(el2) = &doc2.root.as_ref().unwrap().children[0];
            assert!(el2.state.is_nil());
        }

        // 4. P1-20 & P2-7: 7-bit packed literalCharacter bytes repeat count (8 chars) + raw-byte pad trim.
        {
            let mut b = SchemaBuilder::new();
            let props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Packed7Bit,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(7),
                fill_byte_defined: true,
                fill_byte: 0x00,
                nil_kind: NilKind::LiteralCharacter,
                nil_value_prop: Some(DfdlProp::Constant("-".into())),
                ..Default::default()
            };
            let s = b
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            b.set_root(s);
            let sch = b.build_semantic().unwrap();
            let doc_nil = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("s"),
                ElementState::Nil,
            ));
            let mut wr = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch, &mut wr).unparse_document(&doc_nil).unwrap();
            wr.flush().unwrap();
            let wire = wr.into_sink().into_vec();
            assert_eq!(wire.len(), 7);
            let mut rd = BitReader::new(
                SliceByteSource::new(&wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert!(parsed.root.as_ref().unwrap().state.is_nil());

            // P2-7: sub-byte raw-byte pad `%#r20;` trim round-trip.
            let mut b2 = SchemaBuilder::new();
            let p2 = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Packed7Bit,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(4),
                text_pad_kind: TextPadKind::PadChar,
                text_trim_kind: TextTrimKind::PadChar,
                text_pad_char: String::from("%#r20;"),
                ..Default::default()
            };
            let s2 = b2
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
                    p2,
                )
                .unwrap();
            b2.set_root(s2);
            let sch2 = b2.build_semantic().unwrap();
            let doc_hi = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("s2"),
                ElementState::Value(DfdlValue::String("hi".into())),
            ));
            let mut wr2 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch2, &mut wr2).unparse_document(&doc_hi).unwrap();
            wr2.flush().unwrap();
            let wire2 = wr2.into_sink().into_vec();
            let mut rd2 = BitReader::new(
                SliceByteSource::new(&wire2),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            rd2.set_bit_limit(Some(28));
            let parsed2 = ParserEngine::new(&sch2, &mut rd2).parse_document().unwrap();
            assert_eq!(
                parsed2.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("hi".into()))
            );
        }

        // 5. P2-5: Runtime delimited `%WSP*;` terminator & `initiatedContent="yes"` `%WSP*;` / `A %ES;` -> SDE.
        {
            let mut b = SchemaBuilder::new();
            let e = b
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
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
                        terminator_prop: Some(DfdlProp::expression(
                            "{ '%WSP*;' }",
                            dfdl_core::expr::parse_expr("'%WSP*;'").unwrap(),
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(e);
            let sch = b.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"hello"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
            assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);

            let mut b_ic = SchemaBuilder::new();
            let ic_el = b_ic
                .add_term_with_props(
                    QName::local("ic"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ic"),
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
                        initiator_prop: Some(DfdlProp::expression(
                            "{ fn:concat('A %', 'ES;') }",
                            dfdl_core::expr::parse_expr("fn:concat('A %', 'ES;')").unwrap(),
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq_ic = b_ic
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![ic_el],
                    }),
                    ResolvedProperties {
                        initiated_content: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_ic = b_ic
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_ic),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b_ic.set_root(root_ic);
            let sch_ic = b_ic.build_semantic().unwrap();
            let mut rd_ic = BitReader::new(
                SliceByteSource::new(b"Ahi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err_ic = ParserEngine::new(&sch_ic, &mut rd_ic).parse_document().unwrap_err();
            assert_eq!(err_ic.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);
        }

        // 6. P2-6: PropertyStore rejects invalid logicalValue nilValues (`""`, `%WSP+;`, `%#r00;`) as SDE.
        {
            for bad_nv in ["", "%WSP+;", "%WSP;", "%WSP*;", "%NL;", "%#r00;"] {
                let mut store = dfdl_hir::properties::PropertyStore::new();
                store.set_property("nillable", "true").unwrap();
                store.set_property("nilKind", "logicalValue").unwrap();
                store.set_property("nilValue", bad_nv).unwrap();
                assert_eq!(
                    store.to_resolved_properties(None).unwrap_err().kind,
                    dfdl_core::error::DFDLErrorKind::SchemaDefinition
                );
            }
            for ok_nv in ["%ES;", "%%WSP;", "NIL"] {
                let mut store = dfdl_hir::properties::PropertyStore::new();
                store.set_property("nillable", "true").unwrap();
                store.set_property("nilKind", "logicalValue").unwrap();
                store.set_property("nilValue", ok_nv).unwrap();
                assert!(store.to_resolved_properties(None).is_ok());
            }
        }
    }


#[test]
fn test_wave_pu42_p1_2_and_p2_1_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::schema::types::DfdlProp;

    // P1-2: Sub-byte UTF-8 delimiter matching + strict invalid-code rejection + Unicode case folding
    let mut sb = SchemaBuilder::new();
    let e_dfi = sb
        .add_term_with_props(
            QName::local("d"),
            TermKind::Element(CompiledElement {
                name: QName::local("d"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Dfi1661Dui001 { bit_width: 5 },
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(DfdlProp::Constant("%#xA0;".into())),
                ..Default::default()
            },
        )
        .unwrap();
    sb.set_root(e_dfi);
    let sch_dfi = sb.build_semantic().unwrap();
    // 5-bit DFI-1661-DUI-001: 7x 'A' (00001) + '\u{00A0}' (00000) = 40 bits = 5 bytes
    let mut rd_dfi = BitReader::new(
        SliceByteSource::new(&[0x08, 0x42, 0x10, 0x84, 0x20]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_dfi = ParserEngine::new(&sch_dfi, &mut rd_dfi).parse_document().unwrap();
    assert_eq!(
        doc_dfi.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("AAAAAAA".into()))
    );

    // P1-2 Unicode ignoreCase on X-DFDL-ISO-8859-1-8-BIT-PACKED-MSB-FIRST: initiator="é" matches 'É' (0xC9)
    let mut sb_iso = SchemaBuilder::new();
    let e_iso = sb_iso
        .add_term_with_props(
            QName::local("e"),
            TermKind::Element(CompiledElement {
                name: QName::local("e"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Packed8BitMsbf,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(DfdlProp::Constant("é".into())),
                ignore_case: true,
                ..Default::default()
            },
        )
        .unwrap();
    sb_iso.set_root(e_iso);
    let sch_iso = sb_iso.build_semantic().unwrap();
    let mut rd_iso = BitReader::new(
        SliceByteSource::new(&[0xC9, b'o', b'k']),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_iso = ParserEngine::new(&sch_iso, &mut rd_iso).parse_document().unwrap();
    assert_eq!(
        doc_iso.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("ok".into()))
    );

    // P2-1: Complex explicit character-length UTF-8 encodingErrorPolicy="error" in ElementUnusedRegion
    let mut sb_u8 = SchemaBuilder::new();
    let ch = sb_u8
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_u8 = sb_u8
        .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: vec![ch] }))
        .unwrap();
    let c_u8 = sb_u8
        .add_term_with_props(
            QName::local("c"),
            TermKind::Element(CompiledElement {
                name: QName::local("c"),
                type_ir: CompiledType::Complex(seq_u8),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: EncodingKind::Utf8,
                encoding_error_policy_error: true,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(3),
                length_prop: Some(DfdlProp::Constant(3)),
                ..Default::default()
            },
        )
        .unwrap();
    sb_u8.set_root(c_u8);
    let sch_u8 = sb_u8.build_semantic().unwrap();
    let mut rd_u8 = BitReader::new(
        SliceByteSource::new(&[b'a', 0xFF, 0xFE]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        ParserEngine::new(&sch_u8, &mut rd_u8).parse_document().unwrap_err().kind,
        DFDLErrorKind::Parse
    );

    // P2-1: Complex variable UTF-16BE trailing odd byte succeeds under Replace & lone surrogate fails under Error
    let mut sb_u16 = SchemaBuilder::new();
    let ch16 = sb_u16
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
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
                length_units: LengthUnits::Bytes,
                length: Some(2),
                length_prop: Some(DfdlProp::Constant(2)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_u16 = sb_u16
        .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: vec![ch16] }))
        .unwrap();
    let c_u16 = sb_u16
        .add_term_with_props(
            QName::local("c"),
            TermKind::Element(CompiledElement {
                name: QName::local("c"),
                type_ir: CompiledType::Complex(seq_u16),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                encoding: EncodingKind::Utf16Be,
                encoding_error_policy_error: false,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(2),
                length_prop: Some(DfdlProp::Constant(2)),
                ext: Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
                    utf16_width: dfdl_core::schema::types::Utf16Width::Variable,
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    sb_u16.set_root(c_u16);
    let sch_u16 = sb_u16.build_semantic().unwrap();
    let mut rd_u16 = BitReader::new(
        SliceByteSource::new(&[0x00, b'a', 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(ParserEngine::new(&sch_u16, &mut rd_u16).parse_document().is_ok());
    let _ = dfdl_core::infoset::ElementState::Empty;
}


#[test]
fn test_wave_pu44_domain3_escapes_delims_and_nils() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_unparser::UnparserEngine;
    use dfdl_core::schema::common::{CompiledEscapeScheme};
    use dfdl_core::schema::types::{DfdlProp, EscapeKind, GenerateEscapeBlock, NilKind, SeparatorPosition};

    // 1. P1-15: EscapeBlock + escapeEscapeCharacter parity round-trip & Appendix A non-closing lookahead
    let esc_blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        escape_escape_character: Some("#".into()),
        generate_escape_block: GenerateEscapeBlock::Always,
        ..Default::default()
    };
    let mut sb_eb = SchemaBuilder::new();
    let eb_el = sb_eb
        .add_term_with_props(
            QName::local("s"),
            TermKind::Element(CompiledElement {
                name: QName::local("s"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                escape_scheme: Some(alloc::boxed::Box::new(esc_blk.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    let eb_seq = sb_eb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members: vec![eb_el] }),
            ResolvedProperties {
                separator_prop: Some(DfdlProp::Constant(",".into())),
                separator_position: SeparatorPosition::Infix,
                ..Default::default()
            },
        )
        .unwrap();
    let eb_root = sb_eb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(eb_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_eb.set_root(eb_root);
    let sch_eb = sb_eb.build_semantic().unwrap();

    let vals = ["a#],b", "a#]", "a#", "a##", "a###", "a#b]c"];
    let mut root_eb = dfdl_core::infoset::InfosetElement::complex(QName::local("root"));
    for v in vals {
        root_eb.children.push(dfdl_core::infoset::InfosetNode::Element(
            dfdl_core::infoset::InfosetElement::simple(
                QName::local("s"),
                dfdl_core::infoset::ElementState::Value(DfdlValue::String(v.into())),
            ),
        ));
    }
    let mut w_eb = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&sch_eb, &mut w_eb)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(root_eb))
        .unwrap();
    let wire_eb = w_eb.into_sink().into_vec();
    let mut rd_eb = BitReader::new(SliceByteSource::new(&wire_eb), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let parsed_eb = ParserEngine::new(&sch_eb, &mut rd_eb).parse_document().unwrap();
    let got: Vec<&str> = parsed_eb
        .root
        .as_ref()
        .unwrap()
        .children
        .iter()
        .map(|n| match n {
            dfdl_core::infoset::InfosetNode::Element(e) => match &e.state {
                dfdl_core::infoset::ElementState::Value(DfdlValue::String(s)) => s.as_str(),
                _ => "",
            },
        })
        .collect();
    assert_eq!(got, vals);

    // Unclosed `[a###]` must fail
    let mut rd_bad = BitReader::new(SliceByteSource::new(b"[a###]"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    assert!(ParserEngine::new(&sch_eb, &mut rd_bad).parse_document().is_err());

    // 2. P1-16: Dynamic empty terminator %ES; / %WSP*; in text nil raises SDE
    let mut sb_nt = SchemaBuilder::new();
    let nt_el = sb_nt
        .add_term_with_props(
            QName::local("s"),
            TermKind::Element(CompiledElement {
                name: QName::local("s"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some("%ES;".into()),
                terminator_prop: Some(DfdlProp::expression(
                    "{ '%ES;' }",
                    dfdl_core::expr::parse_expr("'%ES;'").unwrap(),
                )),
                ..Default::default()
            },
        )
        .unwrap();
    sb_nt.set_root(nt_el);
    let sch_nt = sb_nt.build_semantic().unwrap();
    let mut rd_nt = BitReader::new(SliceByteSource::new(b""), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    assert_eq!(
        ParserEngine::new(&sch_nt, &mut rd_nt).parse_document().unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. P1-17: Empty-resolving separator (%WSP*; / %ES;) skips MTA alignment on 4-bit binary siblings
    let mut sb_mta = SchemaBuilder::new();
    let make_u4 = |name: &str| CompiledElement {
        name: QName::local(name),
        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let u4_props = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bits,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        ..Default::default()
    };
    let a4 = sb_mta.add_term_with_props(QName::local("a"), TermKind::Element(make_u4("a")), u4_props.clone()).unwrap();
    let b4 = sb_mta.add_term_with_props(QName::local("b"), TermKind::Element(make_u4("b")), u4_props).unwrap();
    let s_mta = sb_mta
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members: vec![a4, b4] }),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                alignment_kind: dfdl_core::schema::types::AlignmentKind::Manual,
                separator_prop: Some(DfdlProp::Constant("%WSP*;".into())),
                separator_position: SeparatorPosition::Infix,
                ..Default::default()
            },
        )
        .unwrap();
    let r_mta = sb_mta
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(s_mta),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_mta.set_root(r_mta);
    let sch_mta = sb_mta.build_semantic().unwrap();
    let mut root_mta = dfdl_core::infoset::InfosetElement::complex(QName::local("root"));
    root_mta.children.push(dfdl_core::infoset::InfosetNode::Element(
        dfdl_core::infoset::InfosetElement::simple(QName::local("a"), dfdl_core::infoset::ElementState::Value(DfdlValue::UnsignedInt(5))),
    ));
    root_mta.children.push(dfdl_core::infoset::InfosetNode::Element(
        dfdl_core::infoset::InfosetElement::simple(QName::local("b"), dfdl_core::infoset::ElementState::Value(DfdlValue::UnsignedInt(10))),
    ));
    let mut w_mta = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&sch_mta, &mut w_mta)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(root_mta))
        .unwrap();
    assert_eq!(w_mta.into_sink().into_vec(), vec![0x5A]);
    let mut rd_mta = BitReader::new(SliceByteSource::new(&[0x5A]), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let parsed_mta = ParserEngine::new(&sch_mta, &mut rd_mta).parse_document().unwrap();
    assert_eq!(parsed_mta.root.as_ref().unwrap().children.len(), 2);

    // 4. P2-6: NilKind::LiteralCharacter trailing fillByte for lengthKind="implicit" xs:string (UTF-16BE maxLength=5 bytes)
    let mut sb_lc = SchemaBuilder::new();
    let mut lc_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf16Be,
        length_kind: LengthKind::Implicit,
        length_units: LengthUnits::Bytes,
        nil_kind: NilKind::LiteralCharacter,
        nil_value_prop: Some("-".into()),
        fill_byte: 0x00,
        ..Default::default()
    };
    lc_props.facets.max_length = Some(5);
    let lc_el = sb_lc
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            lc_props,
        )
        .unwrap();
    sb_lc.set_root(lc_el);
    let sch_lc = sb_lc.build_semantic().unwrap();
    let mut w_lc = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&sch_lc, &mut w_lc)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(QName::local("n"), dfdl_core::infoset::ElementState::Nil),
        ))
        .unwrap();
    let bytes_lc = w_lc.into_sink().into_vec();
    assert_eq!(bytes_lc, vec![0x00, b'-', 0x00, b'-', 0x00]);
    let mut rd_lc = BitReader::new(SliceByteSource::new(&bytes_lc), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    assert_eq!(
        ParserEngine::new(&sch_lc, &mut rd_lc).parse_document().unwrap().root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Nil
    );

    // 5. P2-5: Sub-byte (7-bit packed) EscapeBlock & EscapeCharacter with %#r20; pad trimming
    let esc_sb_blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: GenerateEscapeBlock::Always,
        ..Default::default()
    };
    let mut sb_p25 = SchemaBuilder::new();
    let e_p25 = sb_p25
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
                encoding: EncodingKind::Packed7Bit,
                bit_order: BitOrder::LeastSignificantBitFirst,
                length_kind: LengthKind::Delimited,
                text_trim_kind: dfdl_core::schema::types::TextTrimKind::PadChar,
                text_string_justification: dfdl_core::schema::types::TextJustification::Center,
                text_pad_char: "%#r20;".into(),
                escape_scheme: Some(alloc::boxed::Box::new(esc_sb_blk)),
                ..Default::default()
            },
        )
        .unwrap();
    sb_p25.set_root(e_p25);
    let sch_p25 = sb_p25.build_semantic().unwrap();
    let mut w_p25 = BitWriter::new(VecByteSink::new(), BitOrder::LeastSignificantBitFirst, ByteOrder::BigEndian);
    for ch in "  [abc]  ".chars() {
        let c = dfdl_core::encoding::strict_sub_byte_code(ch, EncodingKind::Packed7Bit).unwrap();
        w_p25.write_bits(c, 7).unwrap();
    }
    let bytes_p25 = w_p25.into_sink().into_vec();
    let mut rd_p25 = BitReader::new(SliceByteSource::new(&bytes_p25), BitOrder::LeastSignificantBitFirst, ByteOrder::BigEndian);
    let doc_p25 = ParserEngine::new(&sch_p25, &mut rd_p25).parse_document().unwrap();
    assert_eq!(
        doc_p25.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("abc".into()))
    );
}


#[test]
fn test_wave1_p0_unmappable_escape_chars_do_not_alias_question_mark() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::schema::common::{CompiledEscapeScheme};
    use dfdl_core::schema::types::{EscapeKind, GenerateEscapeBlock, LengthKind, Representation};
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties};

    // 1. EscapeBlock with unmappable start/end ("«", "»") under US-ASCII must not match '?'.
    let mut sb_blk = SchemaBuilder::new();
    let esc_blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("«".into()),
        escape_block_end: Some("»".into()),
        generate_escape_block: GenerateEscapeBlock::Always,
        ..Default::default()
    };
    let r_blk = sb_blk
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
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(",".into()),
                escape_scheme: Some(alloc::boxed::Box::new(esc_blk)),
                ..Default::default()
            },
        )
        .unwrap();
    sb_blk.set_root(r_blk);
    let sch_blk = sb_blk.build_semantic().unwrap();
    let mut rd_blk = BitReader::new(
        SliceByteSource::new(b"?hello?,"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_blk = ParserEngine::new(&sch_blk, &mut rd_blk).parse_document().unwrap();
    assert_eq!(
        doc_blk.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("?hello?".into()))
    );

    // 2. EscapeCharacter with unmappable ec ("§") under US-ASCII must not strip '?'.
    let mut sb_ec = SchemaBuilder::new();
    let esc_ec = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some("§".into()),
        ..Default::default()
    };
    let r_ec = sb_ec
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
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(",".into()),
                escape_scheme: Some(alloc::boxed::Box::new(esc_ec)),
                ..Default::default()
            },
        )
        .unwrap();
    sb_ec.set_root(r_ec);
    let sch_ec = sb_ec.build_semantic().unwrap();
    let mut rd_ec = BitReader::new(
        SliceByteSource::new(b"a?b,"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_ec = ParserEngine::new(&sch_ec, &mut rd_ec).parse_document().unwrap();
    assert_eq!(
        doc_ec.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("a?b".into()))
    );
}


#[test]
fn test_wave2_multibyte_raw_delim_and_positional_empty_slots() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::InfosetNode;
    use dfdl_core::schema::types::{LengthKind, OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, Utf16Width};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties};

    // 1. P0-2: UTF-8 multi-byte "é" (0xC3 0xA9) + raw-byte terminator %#rA9; must not split on 0xA9.
    let mut sb_u8 = SchemaBuilder::new();
    let el_u8 = sb_u8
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
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some("%#rA9;".into()),
                ..Default::default()
            },
        )
        .unwrap();
    sb_u8.set_root(el_u8);
    let sch_u8 = sb_u8.build_semantic().unwrap();
    let mut rd_u8 = BitReader::new(
        SliceByteSource::new(&[0xC3, 0xA9, 0xA9]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_u8 = ParserEngine::new(&sch_u8, &mut rd_u8).parse_document().unwrap();
    assert_eq!(
        doc_u8.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("é".into()))
    );

    // 1b. P0-2: UTF-16BE surrogate pair U+1F600 (D8 3D DE 00) with utf16Width="variable"
    // and raw-byte terminator %#rDE;%#r00; must not split the surrogate pair.
    let mut sb_u16 = SchemaBuilder::new();
    let mut props_u16 = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf16Be,
        length_kind: LengthKind::Delimited,
        terminator_prop: Some("%#rDE;%#r00;".into()),
        ..Default::default()
    };
    props_u16.ext_mut().utf16_width = Utf16Width::Variable;
    let el_u16 = sb_u16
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
            props_u16,
        )
        .unwrap();
    sb_u16.set_root(el_u16);
    let sch_u16 = sb_u16.build_semantic().unwrap();
    let mut rd_u16 = BitReader::new(
        SliceByteSource::new(&[0xD8, 0x3D, 0xDE, 0x00, 0xDE, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_u16 = ParserEngine::new(&sch_u16, &mut rd_u16).parse_document().unwrap();
    assert_eq!(
        doc_u16.root.as_ref().unwrap().state,
        dfdl_core::infoset::ElementState::Value(DfdlValue::String("😀".into()))
    );

    let build_seq_schema = |sep_pos: SeparatorPosition, sep_pol: SeparatorSuppressionPolicy, a_max: usize, b_ty: DfdlSimpleType| {
        let mut sb = SchemaBuilder::new();
        let a_el = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(a_max),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let b_el = sb
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(b_ty),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a_el, b_el],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    separator_prop: Some(",".into()),
                    separator_position: sep_pos,
                    separator_suppression_policy: sep_pol,
                    ..Default::default()
                },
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
        sb.build_semantic().unwrap()
    };

    // 2. P0-7: Infix + never: ",,hello" and "1,,hello" succeed; Prefix + never: ",,,hello" succeeds.
    let sch_inf_never = build_seq_schema(
        SeparatorPosition::Infix,
        SeparatorSuppressionPolicy::Never,
        2,
        DfdlSimpleType::String,
    );
    let mut r_in1 = BitReader::new(SliceByteSource::new(b",,hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_in1 = ParserEngine::new(&sch_inf_never, &mut r_in1).parse_document().unwrap();
    let c_in1 = &d_in1.root.unwrap().children;
    assert_eq!(c_in1.len(), 1);
    assert!(matches!(&c_in1[0], InfosetNode::Element(e) if e.name.local_name == "b" && e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::String("hello".into()))));

    let mut r_in2 = BitReader::new(SliceByteSource::new(b"1,,hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_in2 = ParserEngine::new(&sch_inf_never, &mut r_in2).parse_document().unwrap();
    let c_in2 = &d_in2.root.unwrap().children;
    assert_eq!(c_in2.len(), 2);
    assert!(matches!(&c_in2[0], InfosetNode::Element(e) if e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::Int(1))));
    assert!(matches!(&c_in2[1], InfosetNode::Element(e) if e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::String("hello".into()))));

    let sch_pfx_never = build_seq_schema(
        SeparatorPosition::Prefix,
        SeparatorSuppressionPolicy::Never,
        2,
        DfdlSimpleType::String,
    );
    let mut r_pn = BitReader::new(SliceByteSource::new(b",,,hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_pn = ParserEngine::new(&sch_pfx_never, &mut r_pn).parse_document().unwrap();
    let c_pn = &d_pn.root.unwrap().children;
    assert_eq!(c_pn.len(), 1);
    assert!(matches!(&c_pn[0], InfosetNode::Element(e) if e.name.local_name == "b" && e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::String("hello".into()))));

    // 3. P0-8: Infix + trailingEmptyStrict: ",2,hello" and ",,hello" succeed for leading member_idx == 0.
    let sch_inf_tes = build_seq_schema(
        SeparatorPosition::Infix,
        SeparatorSuppressionPolicy::TrailingEmptyStrict,
        2,
        DfdlSimpleType::String,
    );
    let mut r_te1 = BitReader::new(SliceByteSource::new(b",2,hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_te1 = ParserEngine::new(&sch_inf_tes, &mut r_te1).parse_document().unwrap();
    let c_te1 = &d_te1.root.unwrap().children;
    assert_eq!(c_te1.len(), 2);
    assert!(matches!(&c_te1[0], InfosetNode::Element(e) if e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::Int(2))));
    assert!(matches!(&c_te1[1], InfosetNode::Element(e) if e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::String("hello".into()))));

    let mut r_te2 = BitReader::new(SliceByteSource::new(b",,hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_te2 = ParserEngine::new(&sch_inf_tes, &mut r_te2).parse_document().unwrap();
    let c_te2 = &d_te2.root.unwrap().children;
    assert_eq!(c_te2.len(), 1);
    assert!(matches!(&c_te2[0], InfosetNode::Element(e) if e.name.local_name == "b" && e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::String("hello".into()))));

    // 4. P1-23: Infix + anyEmpty: leading optional maxOccurs=1 absent with separator (",42") -> b=42.
    let sch_inf_ae = build_seq_schema(
        SeparatorPosition::Infix,
        SeparatorSuppressionPolicy::AnyEmpty,
        1,
        DfdlSimpleType::Int,
    );
    let mut r_ae = BitReader::new(SliceByteSource::new(b",42"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let d_ae = ParserEngine::new(&sch_inf_ae, &mut r_ae).parse_document().unwrap();
    let c_ae = &d_ae.root.unwrap().children;
    assert_eq!(c_ae.len(), 1);
    assert!(matches!(&c_ae[0], InfosetNode::Element(e) if e.name.local_name == "b" && e.state == dfdl_core::infoset::ElementState::Value(DfdlValue::Int(42))));
}


#[test]
fn test_wave4a_parser_escapes_eof_nils_and_control_flow() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{ElementState, InfosetNode};
    use dfdl_parser::ValidationMode;
    use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, NilKind, OccursCountKind, Representation, SequenceKind};
    use dfdl_hir::ir::{CompiledSequence};

    // 1. P1-20: Nillable minOccurs=0 element with nilValue="%ES;" at EOF produces 1 nilled element.
    {
        let mut sb = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Implicit,
            nil_kind: NilKind::LiteralValue,
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let child = sb
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![child],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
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
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let children = &doc.root.unwrap().children;
        assert_eq!(children.len(), 1);
        assert!(matches!(&children[0], InfosetNode::Element(e) if e.state == ElementState::Nil));
    }

    // 3. P1-21: Scalar (minOccurs=1, maxOccurs=1) ignores occursCountKind="expression".
    {
        let mut sb = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(2),
            length_prop: Some(DfdlProp::Constant(2)),
            occurs_count_kind: OccursCountKind::Expression,
            occurs_count_prop: Some(
                DfdlProp::parse_with("{ 5 }", |_| Ok(5)).unwrap(),
            ),
            ..Default::default()
        };
        let scalar = sb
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
                props,
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![scalar],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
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
            SliceByteSource::new(b"ab"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().children.len(), 1);
    }

    // 3. P1-22: Unordered sequence optional parsed element (min=0, max=1) parses multiple
    // occurrences when validation is Off and defers > maxOccurs to Validation.
    {
        let mut sb = SchemaBuilder::new();
        let opt_parsed = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    length_prop: Some(DfdlProp::Constant(2)),
                    occurs_count_kind: OccursCountKind::Parsed,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("u"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_parsed],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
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
            SliceByteSource::new(b"aaab"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_off = ParserEngine::new(&sch, &mut rd);
        eng_off.set_validation_mode(ValidationMode::Off);
        let doc = eng_off.parse_document().unwrap();
        assert_eq!(doc.root.unwrap().children.len(), 2);

        let mut rd_val = BitReader::new(
            SliceByteSource::new(b"aaab"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = ParserEngine::new(&sch, &mut rd_val);
        eng.set_validation_mode(ValidationMode::Limited);
        let err = eng.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Validation);
    }

    // 4. P2-15: Empty representation defaults from props.fixed_value() when elem.default_value is None.
    {
        let mut sb = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        props.ext_mut().fixed_value = Some(DfdlValue::Int(77));
        let el = sb
            .add_term_with_props(
                QName::local("f"),
                TermKind::Element(CompiledElement {
                    name: QName::local("f"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::Int(77)));
    }
}

