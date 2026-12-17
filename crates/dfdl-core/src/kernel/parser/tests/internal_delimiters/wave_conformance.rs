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

/// Wave PU14 parser conformance tests: P0-9, P1-16..P1-19, P1-21, P2-8, P2-10..P2-12.
#[test]
fn test_wave_pu14_delimiters_escapes_nils_parser() {
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        CompiledEscapeScheme, EscapeKind, GenerateEscapeBlock, TextPadKind, TextTrimKind,
    };

    // P0-9: EscapeBlock is ignored on non-xs:string elements (e.g., xs:int).
    let mut b0 = SchemaBuilder::new();
    let esc_blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    let num_el = b0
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
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                escape_scheme: Some(alloc::boxed::Box::new(esc_blk)),
                ..Default::default()
            },
        )
        .unwrap();
    b0.set_root(num_el);
    let sch0 = b0.build_semantic().unwrap();
    let mut rd0 = BitReader::new(
        SliceByteSource::new(b"[42]"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(ParserEngine::new(&sch0, &mut rd0).parse_document().is_err());

    // P1-16 + P1-17: be.starts_with(eec) and reject trailing non-pad after escapeBlockEnd.
    let mut b1 = SchemaBuilder::new();
    let blk_scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("<".into()),
        escape_block_end: Some("!!".into()),
        escape_escape_character: Some("!".into()),
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    let blk_el = b1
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
                escape_scheme: Some(alloc::boxed::Box::new(blk_scheme)),
                ..Default::default()
            },
        )
        .unwrap();
    b1.set_root(blk_el);
    let sch1 = b1.build_semantic().unwrap();
    let mut rd1_ok = BitReader::new(
        SliceByteSource::new(b"<a!x!!"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc1 = ParserEngine::new(&sch1, &mut rd1_ok).parse_document().unwrap();
    assert_eq!(
        doc1.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("a!x".into()))
    );
    let mut rd1_err = BitReader::new(
        SliceByteSource::new(b"<abc!!tail"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err1 = ParserEngine::new(&sch1, &mut rd1_err).parse_document().unwrap_err();
    assert_eq!(err1.kind, DFDLErrorKind::Parse);
    assert!(err1.message.as_str().contains("trailing characters after escapeBlockEnd"));

    // P1-18: raw pad trimmed BEFORE EscapeCharacter unescaping ("  / foo  " -> " foo").
    let mut b2 = SchemaBuilder::new();
    let esc_ch = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some("/".into()),
        ..Default::default()
    };
    let s2 = b2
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
                text_pad_kind: TextPadKind::PadChar,
                text_trim_kind: TextTrimKind::PadChar,
                text_string_justification: crate::schema::ir::TextJustification::Center,
                text_pad_char: " ".into(),
                escape_scheme: Some(alloc::boxed::Box::new(esc_ch)),
                ..Default::default()
            },
        )
        .unwrap();
    b2.set_root(s2);
    let sch2 = b2.build_semantic().unwrap();
    let mut rd2 = BitReader::new(
        SliceByteSource::new(b"  / foo  "),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc2 = ParserEngine::new(&sch2, &mut rd2).parse_document().unwrap();
    assert_eq!(
        doc2.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String(" foo".into()))
    );

    // P1-21: hexBinary EndOfParent with lengthUnits="characters" & UTF-16 reads all remaining bytes.
    let mut b3 = SchemaBuilder::new();
    let hb3 = b3
        .add_term_with_props(
            QName::local("hb"),
            TermKind::Element(CompiledElement {
                name: QName::local("hb"),
                type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                encoding: crate::encoding::EncodingKind::Utf16Be,
                length_kind: LengthKind::EndOfParent,
                length_units: LengthUnits::Characters,
                ..Default::default()
            },
        )
        .unwrap();
    b3.set_root(hb3);
    let sch3 = b3.build_semantic().unwrap();
    let mut rd3 = BitReader::new(
        SliceByteSource::new(&[0xDE, 0xAD, 0xBE]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc3 = ParserEngine::new(&sch3, &mut rd3).parse_document().unwrap();
    assert_eq!(
        doc3.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::HexBinary(vec![0xDE, 0xAD, 0xBE]))
    );

    // P2-8: xs:string lengthKind="implicit" without length/maxLength facet raises SDE (props.length ignored).
    let mut b4 = SchemaBuilder::new();
    let s4 = b4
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
                length_kind: LengthKind::Implicit,
                length_prop: Some(crate::schema::ir::DfdlProp::Constant(4)),
                length: Some(4),
                ..Default::default()
            },
        )
        .unwrap();
    b4.set_root(s4);
    let sch4 = b4.build_semantic().unwrap();
    let mut rd4 = BitReader::new(
        SliceByteSource::new(b"abcd"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        ParserEngine::new(&sch4, &mut rd4).parse_document().unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-10: standalone %WSP*; in separator rejected as SDE.
    assert_eq!(
        crate::expr::properties::entities::validate_dfdl_property_entities_evaluated(
            "separator",
            "%WSP*;"
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-11: streaming ByteSource with peek_slice() == None scans simple ASCII delimiters.
    struct NoPeekSource<'a>(&'a [u8], usize);
    impl<'a> crate::io::traits::ByteSource for NoPeekSource<'a> {
        fn read_byte(&mut self) -> DFDLResult<u8> {
            let b = self.0.get(self.1).copied().ok_or_else(|| {
                DFDLError::new_static(DFDLErrorKind::Parse, "EOF")
            })?;
            self.1 = self.1.saturating_add(1);
            Ok(b)
        }
        fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
            for slot in buf.iter_mut() {
                *slot = self.read_byte()?;
            }
            Ok(())
        }
        fn position(&self) -> crate::types::BitOffset {
            crate::types::BitOffset(self.1.saturating_mul(8))
        }
        fn set_position(&mut self, pos: crate::types::BitOffset) -> DFDLResult<()> {
            self.1 = pos.0 / 8;
            Ok(())
        }
        fn remaining_bytes(&self) -> usize {
            self.0.len().saturating_sub(self.1)
        }
    }
    let mut b5 = SchemaBuilder::new();
    let a5 = b5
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
                terminator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    b5.set_root(a5);
    let sch5 = b5.build_semantic().unwrap();
    let mut rd5 = BitReader::new(
        NoPeekSource(b"hello,", 0),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc5 = ParserEngine::new(&sch5, &mut rd5).parse_document().unwrap();
    assert_eq!(
        doc5.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("hello".into()))
    );

    // P2-12: non-ISO-8859-1 hexBinary with lengthKind="pattern" fails schema build with SDE.
    let mut b6 = SchemaBuilder::new();
    let mut pat_props = ResolvedProperties {
        representation: Representation::Binary,
        encoding: crate::encoding::EncodingKind::Utf8,
        length_kind: LengthKind::Pattern,
        ..Default::default()
    };
    pat_props.ext_mut().length_pattern = Some(".*".into());
    let bad_pat = b6
        .add_term_with_props(
            QName::local("hb"),
            TermKind::Element(CompiledElement {
                name: QName::local("hb"),
                type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            pat_props,
        )
        .unwrap();
    b6.set_root(bad_pat);
    assert_eq!(b6.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
}


/// Regression tests for Wave PU20 (Domain 3: delimiters, escape schemes, nils).
#[test]
fn test_wave_pu20_domain3_parser() {
    use crate::encoding::EncodingKind;
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        CompiledDelimToken, CompiledDelimiter, CompiledEscapeScheme, DfdlProp,
        EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind, TextJustification,
        TextTrimKind,
    };

    // P0-7 (TDML-governed DelimitedTests.tdml::delimsCheck): %WSP*; matches non-whitespace
    // suffixes after greedy whitespace, whereas %WSP*;%NL; greedily consumes '\n' and fails.
    {
        let compiled =
            CompiledDelimiter::compile("ab%WSP*;c", &EncodingKind::Utf8).unwrap();
        let tokens = &compiled.alternatives[0];
        let mut rd = BitReader::new(
            SliceByteSource::new(b"ab   cd"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::match_compiled_tokens_on(
            &mut rd,
            &EncodingKind::Utf8,
            tokens,
            false,
            compiled.nl_candidates.as_deref(),
        )
        .unwrap();
        assert_eq!(rd.position().0, 6 * 8);

        let nl_delim =
            CompiledDelimiter::compile("ab%WSP*;%NL;", &EncodingKind::Utf8).unwrap();
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"ab   \n"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(
            ParserEngine::match_compiled_tokens_on(
                &mut rd2,
                &EncodingKind::Utf8,
                &nl_delim.alternatives[0],
                false,
                nl_delim.nl_candidates.as_deref(),
            )
            .is_err()
        );
    }

    // P1-17: Unmappable character in non-UTF-8 delimiter compiles to Unmatchable and does not match '?'
    {
        let compiled =
            CompiledDelimiter::compile("€", &EncodingKind::Ascii).unwrap();
        assert!(matches!(
            compiled.alternatives[0].as_slice(),
            [CompiledDelimToken::Unmatchable]
        ));
        let mut rd = BitReader::new(
            SliceByteSource::new(b"?"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(
            ParserEngine::match_compiled_tokens_on(
                &mut rd,
                &EncodingKind::Ascii,
                &compiled.alternatives[0],
                false,
                None,
            )
            .is_err()
        );
    }

    // P0-8 (TDML-governed DFDL-7-089R SimpleTypes.tdml::padding_escape): raw pad trimmed before unescaping
    {
        let mut props = ResolvedProperties::default();
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        props.text_pad_char = String::from("\\");
        props.text_trim_kind = TextTrimKind::PadChar;
        props.text_string_justification = TextJustification::Center;
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(String::from("/")),
            escape_escape_character: Some(String::from("[")),
            ..Default::default()
        }));
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
            SliceByteSource::new(br"\\\word/\\\"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("word")))
        );
    }

    // P1-13 & P1-21: literal escapeCharacter="{{" and escapeCharacterPolicy="delimiters"
    {
        let mut store = crate::expr::properties::PropertyStore::new();
        store.set_property("escapeKind", "escapeCharacter").unwrap();
        store.set_property("escapeCharacter", "{{").unwrap();
        store.set_property("escapeCharacterPolicy", "delimiters").unwrap();
        let resolved = store.to_resolved_properties(None).unwrap();
        let esc = resolved.escape_scheme.as_deref().unwrap();
        assert_eq!(esc.escape_character.as_deref(), Some("{"));
        assert_eq!(esc.escape_character_policy, EscapeCharacterPolicy::Delimiters);

        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties::default();
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        props.terminator_prop = Some(DfdlProp::Constant(String::from(",")));
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some(String::from("/")),
            ..Default::default()
        }));
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
            SliceByteSource::new(b"a/b/,c,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("a/b,c")))
        );
    }

    // P1-15: %#rFF; raw byte entity pad character trimmed before UTF-8 malformed input check
    {
        let mut store = crate::expr::properties::PropertyStore::new();
        store.set_property("textStringPadCharacter", "%#rFF;").unwrap();
        store.set_property("textTrimKind", "padChar").unwrap();
        store.set_property("textPadKind", "padChar").unwrap();
        store.set_property("lengthKind", "explicit").unwrap();
        store.set_property("length", "4").unwrap();
        store.set_property("lengthUnits", "bytes").unwrap();
        store.set_property("encodingErrorPolicy", "error").unwrap();
        let resolved = store.to_resolved_properties(None).unwrap();
        assert_eq!(resolved.text_pad_char, "%#rFF;");

        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                resolved,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hi\xFF\xFF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("hi")))
        );
    }

    // P1-18 & P1-19: literalCharacter nil validation + binary unused bits + logicalValue SDE
    {
        let mut fmt_store = crate::expr::properties::PropertyStore::new();
        fmt_store.set_property("nilKind", "literalCharacter").unwrap();
        fmt_store.set_property("nilValue", "nil %ES;").unwrap();
        assert!(fmt_store.to_resolved_properties(None).is_ok());

        fmt_store.set_property("nillable", "true").unwrap();
        assert!(fmt_store.to_resolved_properties(None).is_err());

        // Binary 17-bit LiteralCharacter nil skips remaining 1 unused bit
        let mut bin_props = ResolvedProperties::default();
        bin_props.representation = Representation::Binary;
        bin_props.encoding = EncodingKind::Ascii;
        bin_props.length_kind = LengthKind::Explicit;
        bin_props.length_prop = Some(DfdlProp::Constant(17));
        bin_props.length_units = LengthUnits::Bits;
        bin_props.nil_kind = NilKind::LiteralCharacter;
        bin_props.nil_value_prop = Some(DfdlProp::Constant(String::from("-")));
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"--\x00"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut builder = InfosetBuilder::new();
        ParserEngine::new(&sch, &mut rd)
            .parse_term(r, &mut builder)
            .unwrap();
        assert_eq!(rd.position().0, 17);
        let doc = builder.build().unwrap();
        assert!(doc.root.unwrap().state.is_nil());

        // logicalValue rejects invalid nilValue token for xs:int with SDE
        let mut lv_props = ResolvedProperties::default();
        lv_props.representation = Representation::Text;
        lv_props.encoding = EncodingKind::Utf8;
        lv_props.length_kind = LengthKind::Delimited;
        lv_props.nil_kind = NilKind::LogicalValue;
        lv_props.nil_value_prop = Some(DfdlProp::Constant(String::from("not_an_int")));
        let mut b2 = SchemaBuilder::new();
        let r2 = b2
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                lv_props,
            )
            .unwrap();
        b2.set_root(r2);
        let sch2 = b2.build_semantic().unwrap();
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"42"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch2, &mut rd2).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P2-5: outer bounded element preserves terminator context so inner documentFinalTerminatorCanBeMissing stays false
    {
        let mut b = SchemaBuilder::new();
        let mut inner_props = ResolvedProperties::default();
        inner_props.representation = Representation::Text;
        inner_props.encoding = EncodingKind::Utf8;
        inner_props.length_kind = LengthKind::Delimited;
        inner_props.terminator_prop = Some(DfdlProp::Constant(String::from(";")));
        inner_props.document_final_terminator_can_be_missing = true;
        let inner = b
            .add_term_with_props(
                QName::local("inner"),
                TermKind::Element(CompiledElement {
                    name: QName::local("inner"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                inner_props,
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let mut box_props = ResolvedProperties::default();
        box_props.representation = Representation::Text;
        box_props.encoding = EncodingKind::Utf8;
        box_props.length_kind = LengthKind::Explicit;
        box_props.length_prop = Some(DfdlProp::Constant(2));
        box_props.length_units = LengthUnits::Bytes;
        box_props.terminator_prop = Some(DfdlProp::Constant(String::from(".")));
        let box_el = b
            .add_term_with_props(
                QName::local("box"),
                TermKind::Element(CompiledElement {
                    name: QName::local("box"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                box_props,
            )
            .unwrap();
        b.set_root(box_el);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hi."),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd).parse_document().is_err());
    }

    // P2-7: EscapeBlock where escapeBlockEnd starts with escapeEscapeCharacter
    {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties::default();
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        props.terminator_prop = Some(DfdlProp::Constant(String::from(",")));
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_escape_character: Some(String::from("#")),
            escape_block_start: Some(String::from("[")),
            escape_block_end: Some(String::from("##")),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        }));
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
            SliceByteSource::new(b"[a####,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("a#")))
        );
    }
}


#[test]
fn test_wave_pu32_domain3_parser() {
    use crate::encoding::EncodingKind;
    use crate::expr::properties::entities::validate_dfdl_property_entities;
    use crate::infoset::ElementState;
    use crate::infoset::tree::InfosetNode;
    use crate::schema::ir::{
        CompiledEscapeScheme, EmptyValueDelimiterPolicy, EscapeCharacterPolicy, EscapeKind,
        NilKind, NilValueDelimiterPolicy, SeparatorPosition,
    };

    // P1-13: bounded explicit xs:string with escapeCharacterPolicy="delimiters" in a `,`-separated
    // sequence must NOT strip `/` before `,`!
    {
        let mut b = SchemaBuilder::new();
        let s = b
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
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(5),
                    escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![s] }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    separator_prop: Some(",".into()),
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
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a/,bc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let InfosetNode::Element(ref c0) = doc.root.unwrap().children[0];
        assert_eq!(c0.state, ElementState::Value(DfdlValue::String(String::from("a/,bc"))));
    }

    // P1-14: Static terminator="%WSP*;" / ", %ES;" / "%WSP*;%WSP*;" on Delimited fails SDE;
    // separator="%WSP*;%WSP*;" fails SDE; initiator="%ES; DATA=" and explicit terminator="%WSP*;" pass.
    {
        for bad_term in ["%WSP*;", ", %ES;", "%WSP*;%WSP*;"] {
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(bad_term.into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(e);
            assert_eq!(b.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }
        assert_eq!(
            validate_dfdl_property_entities("separator", "%WSP*;%WSP*;").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert!(validate_dfdl_property_entities("initiator", "%ES; DATA=").is_ok());

        let mut b_exp = SchemaBuilder::new();
        let e_exp = b_exp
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(3),
                    terminator_prop: Some("%WSP*;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        b_exp.set_root(e_exp);
        assert!(b_exp.build_semantic().is_ok());
    }

    // P1-15: Raw byte mixing SDE + valid multi-alt + %% + EBCDIC %#r6B; escape round-trip
    {
        assert_eq!(
            validate_dfdl_property_entities("terminator", "END%#r00;").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            validate_dfdl_property_entities("terminator", "%#r00;%NL;").unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert!(validate_dfdl_property_entities("terminator", "%#r00;%#r0A; END").is_ok());
        assert!(validate_dfdl_property_entities("terminator", "%%#r00;").is_ok());
    }

    // P2-6: Complex nillable NilKind/nilValue SDE & EVDP/NVDP missing delimiter SDE
    {
        // Complex nillable with non-LiteralValue or non-%ES; -> SDE
        for (nk, nv) in [
            (NilKind::LiteralCharacter, "%ES;"),
            (NilKind::LiteralValue, "NIL"),
        ] {
            let mut b = SchemaBuilder::new();
            let seq = b
                .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: alloc::vec![] }))
                .unwrap();
            let props = ResolvedProperties {
                nil_kind: nk,
                nil_value_prop: Some(nv.into()),
                ..Default::default()
            };
            let r = b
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
                    props,
                )
                .unwrap();
            b.set_root(r);
            assert_eq!(b.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }

        // EVDP Initiator/Terminator without matching delimiter -> SDE
        for evdp in [EmptyValueDelimiterPolicy::Initiator, EmptyValueDelimiterPolicy::Terminator] {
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
                        empty_value_delimiter_policy: evdp,
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(r);
            assert_eq!(b.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }

        // NVDP Initiator/Terminator without matching delimiter -> SDE; Both with empty passes
        for nvdp in [NilValueDelimiterPolicy::Initiator, NilValueDelimiterPolicy::Terminator] {
            let mut b = SchemaBuilder::new();
            let props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                nil_value_delimiter_policy: nvdp,
                nil_value_prop: Some("%ES;".into()),
                ..Default::default()
            };
            let r = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            b.set_root(r);
            assert_eq!(b.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
        }
    }

    // P2-7: Required empty simple element with evdp="terminator" + documentFinalTerminatorCanBeMissing="yes"
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Terminator,
            document_final_terminator_can_be_missing: true,
            ..Default::default()
        };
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
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::String(String::new())));
    }
}


#[test]
fn test_wave_pu38_domain3_delims() {
    use crate::encoding::EncodingKind;
    use crate::kernel::parser::delimiters::delim_starts_with_char;

    assert!(delim_starts_with_char("%#r61;", '/', false, &EncodingKind::Ebcdic));
    assert!(!delim_starts_with_char("%#r2F;", '/', false, &EncodingKind::Ebcdic));
    assert!(delim_starts_with_char("%#r00;%#r2F;", '/', false, &EncodingKind::Utf16Be));
    assert!(!delim_starts_with_char("%#r00;%#r41;", '/', false, &EncodingKind::Utf16Be));
    assert!(!delim_starts_with_char("%#rE9;", 'é', false, &EncodingKind::Utf8));
    assert!(delim_starts_with_char("%#rC3;%#rA9;", 'é', false, &EncodingKind::Utf8));
    assert!(delim_starts_with_char("%#rE9;", 'é', false, &EncodingKind::Iso8859_1));
}


