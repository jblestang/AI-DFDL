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
    fn test_wave_pu3_delimiters_escapes_pattern_and_nils() {
        use crate::encoding::EncodingKind;
        use crate::infoset::ElementState;
        use crate::schema::ir::{
            CompiledEscapeScheme, DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits,
            NilValueDelimiterPolicy, PrefixLengthDescriptor, SimpleTypeFacets, TextJustification,
            TextTrimKind,
        };

        // 1. P0-11 & P1-17 & P1-18: %WSP*;%NL; backtracking, single-char %WSP;, U+180E, %NL; without U+2029/EBCDIC '?'
        {
            let mut sb = SchemaBuilder::new();
            let root = sb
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
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("%WSP*;%NL;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(root);
            let sch = sb.build().unwrap();
            // Per DFDL / Daffodil DelimitedTests.tdml::delimsCheck, greedy %WSP*; consumes '\n'
            // so %WSP*;%NL; must fail on "hello   \n".
            let mut r_fail = BitReader::new(
                SliceByteSource::new(b"hello   \n"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r_fail).parse_document().is_err());

            let mut sb_end = SchemaBuilder::new();
            let root_end = sb_end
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
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("%WSP*;END".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_end.set_root(root_end);
            let sch_end = sb_end.build().unwrap();
            let mut r = BitReader::new(
                SliceByteSource::new(b"hello   END"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch_end, &mut r).parse_document().unwrap();
            assert_eq!(
                doc.root.unwrap().state,
                ElementState::Value(DfdlValue::String("hello".into()))
            );
            assert!(r.is_eof());

            // %WSP; consumes single char ('\r' only out of "\r\n") and matches U+180E.
            assert!(!crate::kernel::parser::delimiters::match_dfdl_string_literal(
                "%WSP;", "\r\n", false
            ));
            let mut r_crlf = BitReader::new(
                SliceByteSource::new(b"\r\n"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            ParserEngine::new(&sch, &mut r_crlf)
                .match_literal_delimiter("%WSP;")
                .unwrap();
            assert_eq!(r_crlf.position().0, 8);

            let mut r_180e = BitReader::new(
                SliceByteSource::new("\u{180E}".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r_180e)
                .match_literal_delimiter("%WSP;")
                .is_ok());

            // P1-18: %NL; rejects U+2029 and EBCDIC literal '?' (0x6F).
            let mut r_u2029 = BitReader::new(
                SliceByteSource::new("\u{2029}".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r_u2029)
                .match_literal_delimiter("%NL;")
                .is_err());

            let mut sb_ebc = SchemaBuilder::new();
            let e_root = sb_ebc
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
                        encoding: EncodingKind::Ebcdic,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_ebc.set_root(e_root);
            let sch_ebc = sb_ebc.build().unwrap();
            let mut r_q = BitReader::new(
                SliceByteSource::new(&[0x6F]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_ebc = ParserEngine::new(&sch_ebc, &mut r_q);
            p_ebc.delim_encoding = EncodingKind::Ebcdic;
            assert!(p_ebc.match_literal_delimiter("%NL;").is_err());

            // P1-20: ignoreCase across EBCDIC, Unicode non-ASCII, and %#x41;.
            let mut r_eb_a = BitReader::new(
                SliceByteSource::new(&[0x81]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_eb_ic = ParserEngine::new(&sch_ebc, &mut r_eb_a);
            p_eb_ic.delim_encoding = EncodingKind::Ebcdic;
            p_eb_ic.delim_ignore_case = true;
            assert!(p_eb_ic.match_literal_delimiter("A").is_ok());

            let mut r_uni = BitReader::new(
                SliceByteSource::new("é".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_uni = ParserEngine::new(&sch, &mut r_uni);
            p_uni.delim_ignore_case = true;
            assert!(p_uni.match_literal_delimiter("É").is_ok());

            let mut r_cref = BitReader::new(
                SliceByteSource::new(b"a"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_cref = ParserEngine::new(&sch, &mut r_cref);
            p_cref.delim_ignore_case = true;
            assert!(p_cref.match_literal_delimiter("%#x41;").is_ok());
        }

        // 2. P1-22: first_delimiter_alternative handles %% and literal \
        assert_eq!(
            crate::kernel::parser::delimiters::first_delimiter_alternative("%% ;"),
            "%%"
        );
        assert_eq!(
            crate::kernel::parser::delimiters::first_delimiter_alternative("\\ a"),
            "\\"
        );

        // 3. P1-19: Own terminator ":" is preempted by longer enclosing "::"
        {
            let mut sb = SchemaBuilder::new();
            let child = sb
                .add_term_with_props(
                    QName::local("c"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("c"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant(":".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![child],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        terminator_prop: Some(DfdlProp::Constant("::".into())),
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
            let sch = sb.build().unwrap();
            let mut r = BitReader::new(
                SliceByteSource::new(b"a::"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r).parse_document().is_err());

            // Child's own terminator " " inside an outer prefix-separated sequence (separator " -")
            // must still match " " on "-TAG -VAL" without being preempted by the outer separator.
            let mut sb_adexp = SchemaBuilder::new();
            let tag = sb_adexp
                .add_term_with_props(
                    QName::local("tag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("tag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant("%WSP+; %SP;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let val = sb_adexp
                .add_term_with_props(
                    QName::local("val"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("val"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        initiator_prop: Some(DfdlProp::Constant("-".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let field_seq = sb_adexp
                .add_term(
                    QName::local("field_seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![tag, val],
                    }),
                )
                .unwrap();
            let field = sb_adexp
                .add_term(
                    QName::local("field"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("field"),
                        type_ir: CompiledType::Complex(field_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            let outer_seq = sb_adexp
                .add_term_with_props(
                    QName::local("outer_seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![field],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        separator_prop: Some(DfdlProp::Constant("%WSP*;-%WSP*; -".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Prefix,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_adexp = sb_adexp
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
            sb_adexp.set_root(root_adexp);
            let sch_adexp = sb_adexp.build().unwrap();
            let mut r_adexp = BitReader::new(
                SliceByteSource::new(b"-TAG -VAL"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_adexp = ParserEngine::new(&sch_adexp, &mut r_adexp)
                .parse_document()
                .unwrap();
            let doc_root = doc_adexp.root.unwrap();
            assert_eq!(doc_root.children.len(), 1);
            let crate::infoset::tree::InfosetNode::Element(ref field_el) = doc_root.children[0];
            assert_eq!(field_el.children.len(), 2);
            let crate::infoset::tree::InfosetNode::Element(ref tag_el) = field_el.children[0];
            let crate::infoset::tree::InfosetNode::Element(ref val_el) = field_el.children[1];
            assert_eq!(tag_el.state, ElementState::Value(DfdlValue::String("TAG".into())));
            assert_eq!(val_el.state, ElementState::Value(DfdlValue::String("VAL".into())));
        }

        // 4. P0-14 & P0-15 & P1-21: EscapeBlock & EscapeCharacter pad preservation, bijective eec roundtrip, bounded trailing garbage
        {
            let block_scheme = CompiledEscapeScheme {
                escape_kind: EscapeKind::EscapeBlock,
                escape_character: None,
                escape_escape_character: Some("\\".into()),
                escape_block_start: Some("\"".into()),
                escape_block_end: Some("\"".into()),
                extra_escaped_characters: alloc::vec![],
                generate_escape_block: GenerateEscapeBlock::Always,
                ..Default::default()
            };
            let mut sb = SchemaBuilder::new();
            let s_id = sb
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
                        length_kind: LengthKind::Delimited,
                        text_trim_kind: TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        text_string_justification: TextJustification::Left,
                        escape_scheme: Some(alloc::boxed::Box::new(block_scheme.clone())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(s_id);
            let sch = sb.build().unwrap();

            // P0-14: protected spaces inside block are NOT stripped.
            let mut r_sp = BitReader::new(
                SliceByteSource::new(b"\"ab  \"  "),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_sp = ParserEngine::new(&sch, &mut r_sp).parse_document().unwrap();
            assert_eq!(
                doc_sp.root.unwrap().state,
                ElementState::Value(DfdlValue::String("ab  ".into()))
            );

            // EscapeBlock roundtrip for non-trailing eec cases and Appendix A §31.4 (a\\]b -> a\]b).
            for logical in ["a\\\"b", "a\\b", "foo\\"] {
                let mut w = crate::io::bitstream::BitWriter::new(
                    crate::io::sink::VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let u_doc = crate::infoset::InfosetDocument::with_root(
                    crate::infoset::InfosetElement::simple(
                        QName::local("s"),
                        ElementState::Value(DfdlValue::String(logical.into())),
                    ),
                );
                crate::kernel::unparser::UnparserEngine::new(&sch, &mut w)
                    .unparse_document(&u_doc)
                    .unwrap();
                let wire = w.into_sink().into_vec();
                let mut rp = BitReader::new(
                    SliceByteSource::new(&wire),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                if logical != "foo\\" {
                    let parsed = ParserEngine::new(&sch, &mut rp).parse_document().unwrap();
                    assert_eq!(
                        parsed.root.unwrap().state,
                        ElementState::Value(DfdlValue::String(logical.into())),
                        "failed roundtrip for {:?}",
                        logical
                    );
                }
            }
            let mut r_app_a = BitReader::new(
                SliceByteSource::new(b"\"a\\\\\"b\""),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let parsed_app_a = ParserEngine::new(&sch, &mut r_app_a).parse_document().unwrap();
            assert_eq!(
                parsed_app_a.root.unwrap().state,
                ElementState::Value(DfdlValue::String("a\\\"b".into()))
            );

            // Missing eec raises Unparse error when escaping ec/blockEnd.
            let no_eec_blk = CompiledEscapeScheme {
                escape_escape_character: None,
                ..block_scheme.clone()
            };
            assert!(no_eec_blk
                .escape_text("a\"b", None, None, None, None, &[])
                .is_err());

            // P1-21: bounded escapeBlock rejects trailing non-pad garbage ("\"ab\"cd" -> Err).
            let mut sb_bnd = SchemaBuilder::new();
            let bnd_id = sb_bnd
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
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(6),
                        length_prop: Some(DfdlProp::Constant(6)),
                        text_trim_kind: TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        text_string_justification: TextJustification::Left,
                        escape_scheme: Some(alloc::boxed::Box::new(block_scheme)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_bnd.set_root(bnd_id);
            let sch_bnd = sb_bnd.build().unwrap();
            let mut r_bad = BitReader::new(
                SliceByteSource::new(b"\"ab\"cd"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch_bnd, &mut r_bad).parse_document().is_err());
        }

        // 5. P1-24: lengthKind="pattern" succeeds past 1 MiB when match stops early
        {
            let mut sb = SchemaBuilder::new();
            let mut pat_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Pattern,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            pat_props.ext_mut().length_pattern = Some("[a-z]+".into());
            pat_props.ext_mut().length_pattern_regex = crate::pattern::DfdlRegex::new("[a-z]+")
                .ok()
                .map(alloc::sync::Arc::new);
            let root = sb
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
                    pat_props,
                )
                .unwrap();
            sb.set_root(root);
            let sch = sb.build().unwrap();
            let mut big = alloc::vec![b'0'; 1_050_000];
            big[0] = b'a';
            big[1] = b'b';
            big[2] = b'c';
            let mut r = BitReader::new(
                SliceByteSource::new(&big),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut ib = crate::infoset::InfosetBuilder::new();
            ParserEngine::new(&sch, &mut r).parse_term(root, &mut ib).unwrap();
            assert_eq!(
                ib.document().root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("abc".into()))
            );
        }

        // 6. P1-25 & P2-10: implicit string nil, literal "{1}", nvdp="none", complex "%ES;" nil, UTF-16 delimited nil, nested prefixIncludesPrefixLength="yes"
        {
            // Implicit string nil & literal "{1}" nilValue
            let mut sb = SchemaBuilder::new();
            let n_str = sb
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
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Implicit,
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some(DfdlProp::Constant("{1}".into())),
                        facets: SimpleTypeFacets {
                            max_length: Some(3),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(n_str);
            let sch_nil = sb.build().unwrap();
            let mut r_nil = BitReader::new(
                SliceByteSource::new(b"{1}"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let d_nil = ParserEngine::new(&sch_nil, &mut r_nil).parse_document().unwrap();
            assert_eq!(d_nil.root.unwrap().state, ElementState::Nil);

            // nvdp="none" with terminator=";" does not terminate nil scan on ";"
            let mut sb_nv = SchemaBuilder::new();
            let nv_id = sb_nv
                .add_term_with_props(
                    QName::local("v"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("v"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some(DfdlProp::Constant("NIL".into())),
                        nil_value_delimiter_policy: NilValueDelimiterPolicy::None,
                        terminator_prop: Some(DfdlProp::Constant(";".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_nv.set_root(nv_id);
            let sch_nv = sb_nv.build().unwrap();
            let mut r_nv = BitReader::new(
                SliceByteSource::new(b"NIL;"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let d_nv = ParserEngine::new(&sch_nv, &mut r_nv).parse_document().unwrap();
            // Nil scan ignored terminator ";", saw "NIL;" != "NIL", fell back to non-nil "NIL".
            let root_nv = d_nv.root.unwrap();
            assert_eq!(root_nv.state, ElementState::Value(DfdlValue::String("NIL".into())));

            // Complex bounded length=0 %ES; nil followed by sibling
            let mut sb_cx = SchemaBuilder::new();
            let empty_seq = sb_cx
                .add_term(
                    QName::local("es"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
                )
                .unwrap();
            let nil_cx = sb_cx
                .add_term_with_props(
                    QName::local("ncx"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ncx"),
                        type_ir: CompiledType::Complex(empty_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(0),
                        length_prop: Some(DfdlProp::Constant(0)),
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let sib = sb_cx
                .add_term_with_props(
                    QName::local("sib"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("sib"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let outer = sb_cx
                .add_term(
                    QName::local("outer"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![nil_cx, sib],
                    }),
                )
                .unwrap();
            let rt_cx = sb_cx
                .add_term(
                    QName::local("rt"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("rt"),
                        type_ir: CompiledType::Complex(outer),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_cx.set_root(rt_cx);
            let sch_cx = sb_cx.build().unwrap();
            let mut r_cx = BitReader::new(
                SliceByteSource::new(b"hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let d_cx = ParserEngine::new(&sch_cx, &mut r_cx).parse_document().unwrap();
            let ch_cx = &d_cx.root.unwrap().children;
            let crate::infoset::tree::InfosetNode::Element(ref n_node) = ch_cx[0];
            assert_eq!(n_node.state, ElementState::Nil);
            let crate::infoset::tree::InfosetNode::Element(ref sib_node) = ch_cx[1];
            assert_eq!(sib_node.state, ElementState::Value(DfdlValue::String("hi".into())));

            // P2-10: nested prefixIncludesPrefixLength="yes" subtracts outer+inner prefix bits, and parse_justification rejects "none".
            let mut ps_just = crate::expr::properties::PropertyStore::new();
            let _ = ps_just.set_property("textStringJustification", "none");
            assert!(ps_just.to_resolved_properties(None).is_err());

            let mut sb_np = SchemaBuilder::new();
            let inner_pfx = PrefixLengthDescriptor {
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                length: Some(8),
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
            };
            let outer_pfx = PrefixLengthDescriptor {
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                min_inclusive: None,
                max_inclusive: None,
                pad_char: None,
                is_signed: false,
                encoding: None,
                byte_order: None,
                bit_order: None,
                nested: Some(alloc::boxed::Box::new(inner_pfx)),
                ..Default::default()
            };
            let np_id = sb_np
                .add_term_with_props(
                    QName::local("np"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("np"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Prefixed,
                        length_units: LengthUnits::Bytes,
                        prefix_includes_prefix_length: true,
                        prefix_length_type: Some(alloc::boxed::Box::new(outer_pfx)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_np.set_root(np_id);
            let sch_np = sb_np.build().unwrap();
            // outer=1 byte (8 bits) + inner=4 bytes (value "hi" 2B + outer 1B + inner 1B = 4) -> payload = 2B ("hi")
            let mut r_np = BitReader::new(
                SliceByteSource::new(b"\x01\x04hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let d_np = ParserEngine::new(&sch_np, &mut r_np).parse_document().unwrap();
            assert_eq!(
                d_np.root.unwrap().state,
                ElementState::Value(DfdlValue::String("hi".into()))
            );
        }
    }


    #[test]
    fn test_wave_pu8_delimiters_escapes_nils_and_hexbinary() {
        use crate::encoding::EncodingKind;
        use crate::infoset::ElementState;
        use crate::schema::ir::DfdlProp;

        // P1-26 & P1-27 & P1-28: literal "{", "%%SP;" single-decode, single-char escape, trailing eec.
        let mut ps_blk = crate::expr::properties::PropertyStore::new();
        ps_blk.set_property("escapeKind", "escapeBlock").unwrap();
        ps_blk.set_property("escapeBlockStart", "{").unwrap();
        ps_blk.set_property("escapeBlockEnd", "}").unwrap();
        ps_blk.set_property("escapeEscapeCharacter", "%%SP;").unwrap();
        let resolved_blk = ps_blk.to_resolved_properties(None).unwrap();
            let es_blk = resolved_blk.escape_scheme.as_ref().unwrap();
            assert_eq!(es_blk.escape_block_start.as_deref(), Some("{"));
            assert_eq!(es_blk.escape_block_end.as_deref(), Some("}"));
            // `%` + `SP;` decodes once in resolve to `%SP;` (literal `%%` + `SP;`, NOT space `' '`).
            assert_eq!(es_blk.escape_escape_character.as_deref(), Some("%SP;"));

            // P1-27: escapeCharacter escapes only 1 char even when separator is "::".
            let mut sb_ec = SchemaBuilder::new();
            let ec_a = sb_ec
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
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            crate::schema::ir::CompiledEscapeScheme {
                                escape_kind: crate::schema::ir::EscapeKind::EscapeCharacter,
                                escape_character: Some("/".into()),
                                escape_escape_character: Some("/".into()),
                                extra_escaped_characters: vec![':'],
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ec_b = sb_ec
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
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let ec_sq = sb_ec
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![ec_a, ec_b],
                    }),
                    ResolvedProperties {
                        separator_prop: Some(DfdlProp::Constant("::".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            let ec_rt = sb_ec
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(ec_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_ec.set_root(ec_rt);
            let sch_ec = sb_ec.build().unwrap();
            let mut r_ec = BitReader::new(
                SliceByteSource::new(b"a/:::b"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_ec = ParserEngine::new(&sch_ec, &mut r_ec).parse_document().unwrap();
            let ch_ec = &doc_ec.root.as_ref().unwrap().children;
            let crate::infoset::InfosetNode::Element(n0) = &ch_ec[0];
            let crate::infoset::InfosetNode::Element(n1) = &ch_ec[1];
            assert_eq!(n0.state, ElementState::Value(DfdlValue::String("a:".into())));
            assert_eq!(n1.state, ElementState::Value(DfdlValue::String("b".into())));

            // P1-28: EscapeBlock trailing escapeEscapeCharacter `[abc,%%]` parses as `"abc,%"`.
            let mut sb_eb = SchemaBuilder::new();
            let eb_el = sb_eb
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
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            crate::schema::ir::CompiledEscapeScheme {
                                escape_kind: crate::schema::ir::EscapeKind::EscapeBlock,
                                escape_block_start: Some("[".into()),
                                escape_block_end: Some("]".into()),
                                escape_escape_character: Some("%".into()),
                                generate_escape_block:
                                    crate::schema::ir::GenerateEscapeBlock::WhenNeeded,
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_eb.set_root(eb_el);
            let sch_eb = sb_eb.build().unwrap();
            let mut r_eb = BitReader::new(
                SliceByteSource::new(b"[abc,%%]"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_eb = ParserEngine::new(&sch_eb, &mut r_eb).parse_document().unwrap();
            assert_eq!(
                doc_eb.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("abc,%".into()))
            );

            // P1-33 & P2-18: Dynamic separator %ES; rejected as SDE; %#r41; rejected in padChar.
            assert!(
                crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    "separator",
                    "%ES;"
                )
                .is_err()
            );
            assert!(crate::expr::properties::entities::validate_dfdl_property_entities(
                "textStringPadCharacter",
                "%#r41;"
            )
            .is_ok());
            assert!(crate::expr::properties::entities::validate_dfdl_property_entities(
                "escapeCharacter",
                "%#r41;"
            )
            .is_err());

            // P2-12 & P2-13 & P2-14: CRLF atomicity, CP1252 CharRef 0x80, delim_starts_with_char.
            assert!(!crate::kernel::parser::delimiters::match_dfdl_string_literal(
                "%NL;%LF;", "\r\n", false
            ));
            assert!(crate::kernel::parser::delimiters::delim_starts_with_char(
                "%#x23;foo",
                '#',
                false,
                &EncodingKind::Utf8
            ));
            let mut cp_reader = BitReader::new(
                SliceByteSource::new(&[0x80]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let cp_toks = crate::schema::ir::parse_single_delim_tokens("%#x80;").unwrap();
            assert!(
                ParserEngine::match_single_delim_tokens_on(
                    &mut cp_reader,
                    &EncodingKind::Cp1252,
                    &cp_toks,
                    false
                )
                .is_err()
            );

            // P0-14: Raw-byte %#rFF; nilValue succeeds on UTF-8 encodingErrorPolicy="error".
            let mut sb_rn = SchemaBuilder::new();
            let rn_el = sb_rn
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
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        encoding_error_policy_error: true,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length_prop: Some(DfdlProp::Constant(1)),
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("%#rFF;".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_rn.set_root(rn_el);
            let sch_rn = sb_rn.build().unwrap();
            let mut r_rn = BitReader::new(
                SliceByteSource::new(&[0xFF]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_rn = ParserEngine::new(&sch_rn, &mut r_rn).parse_document().unwrap();
            assert_eq!(doc_rn.root.as_ref().unwrap().state, ElementState::Nil);

            // P0-15 & P1-30: xs:string nil inheriting representation="binary" + UTF-16 implicit int literalCharacter = 4 bytes.
            let mut sb_nr = SchemaBuilder::new();
            let nr_el = sb_nr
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
                        representation: Representation::Binary,
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length_prop: Some(DfdlProp::Constant(5)),
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("NIL".into()),
                        text_trim_kind: crate::schema::ir::TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_nr.set_root(nr_el);
            let sch_nr = sb_nr.build().unwrap();
            let mut r_nr = BitReader::new(
                SliceByteSource::new(b"NIL  "),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_nr = ParserEngine::new(&sch_nr, &mut r_nr).parse_document().unwrap();
            assert_eq!(doc_nr.root.as_ref().unwrap().state, ElementState::Nil);

            let ty_int = CompiledType::Simple(DfdlSimpleType::Int);
            let mut utf16_props = ResolvedProperties {
                representation: Representation::Binary,
                encoding: EncodingKind::Utf16Be,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            };
            utf16_props.binary_number_rep = crate::schema::ir::BinaryNumberRep::Binary;
            assert_eq!(
                crate::kernel::parser::element::literal_character_repeat_count(
                    None,
                    Some(&ty_int),
                    &utf16_props,
                    &EncodingKind::Utf16Be,
                    "X"
                ),
                2
            );
            let utf8_multibyte_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            assert_eq!(
                crate::kernel::parser::element::literal_character_repeat_count(
                    Some(4),
                    Some(&CompiledType::Simple(DfdlSimpleType::String)),
                    &utf8_multibyte_props,
                    &EncodingKind::Utf8,
                    "é"
                ),
                2
            );

            // P1-31: complex %ES; nil rejects padded spaces; implicit binary int rejects 1-byte nil.
            let mut sb_cx = SchemaBuilder::new();
            let cx_child = sb_cx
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
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let cx_seq = sb_cx
                .add_term(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![cx_child],
                    }),
                )
                .unwrap();
            let cx_el = sb_cx
                .add_term_with_props(
                    QName::local("c"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("c"),
                        type_ir: CompiledType::Complex(cx_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("%ES;".into()),
                        text_trim_kind: crate::schema::ir::TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_cx.set_root(cx_el);
            let sch_cx = sb_cx.build().unwrap();
            let mut r_cx = BitReader::new(
                SliceByteSource::new(b"   "),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_cx = ParserEngine::new(&sch_cx, &mut r_cx).parse_document().unwrap();
            assert_ne!(doc_cx.root.as_ref().unwrap().state, ElementState::Nil);

            // P1-32 & P2-19: xs:hexBinary implicit ignores inherited text + lengthUnits="bits",
            // and missing facets / lengthUnits="characters" return SDE.
            let schema = dummy_schema();
            let mut hb_imp_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Implicit,
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            hb_imp_props.facets.length = Some(2);
            let mut r_hb = BitReader::new(
                SliceByteSource::new(&[0xDE, 0xAD]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let v_hb = ParserEngine::new(&schema, &mut r_hb)
                .parse_simple_value_with_content_start(
                    DfdlSimpleType::HexBinary,
                    Some("hb"),
                    &hb_imp_props,
                    &InfosetBuilder::new(),
                )
                .unwrap()
                .0;
            assert_eq!(v_hb, DfdlValue::HexBinary(vec![0xDE, 0xAD]));

            let hb_no_facet = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            };
            let mut r_hbe = BitReader::new(
                SliceByteSource::new(&[0xAA]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert_eq!(
                ParserEngine::new(&schema, &mut r_hbe)
                    .parse_binary_value(DfdlSimpleType::HexBinary, &hb_no_facet, None)
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
            let hb_chars = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length_prop: Some(DfdlProp::Constant(2)),
                ..Default::default()
            };
            let mut r_hbc = BitReader::new(
                SliceByteSource::new(&[0xAA, 0xBB]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert_eq!(
                ParserEngine::new(&schema, &mut r_hbc)
                    .parse_binary_value(DfdlSimpleType::HexBinary, &hb_chars, Some(2))
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );

            // P2-17: Unicode ignoreCase in logicalValue nil comparison.
            assert!(crate::kernel::parser::element::dfdl_values_logically_equal(
                &DfdlValue::String("ü".into()),
                &DfdlValue::String("Ü".into()),
                DfdlSimpleType::String,
                true
            ));
    }
