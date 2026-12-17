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

    /// Verifies comprehensive delimiter parsing, tokenization, whitespace matching,
    /// carriage return / line feed sequences, character references, and in-scope terminators.
    #[test]
    fn test_delimiters_extended_coverage() {
        let schema = dummy_schema();

        // 1. Tokenizing hexadecimal and raw character reference entities
        // Verifies %#x and %#r syntax along with invalid entity rejection.
        let tok_hex = parse_single_delim_tokens("%#x41;").unwrap();
        assert_eq!(tok_hex, vec![DelimToken::CharRef(0x41)]);
        let tok_raw = parse_single_delim_tokens("%#r42;").unwrap();
        assert_eq!(tok_raw, vec![DelimToken::RawByte(0x42)]);
        assert!(parse_single_delim_tokens("%#xZZ;").is_err());
        assert!(parse_single_delim_tokens("%#r;").is_err());
        assert!(parse_single_delim_tokens("%unterminated").is_err());

        // 2. DelimToken::NL matching CRLF, standalone CR, and LF in bitstream
        // Validates that carriage returns consume following newlines when present,
        // or successfully roll back if not followed by a newline byte.
        let nl_crlf = b"\r\nREST";
        let src_crlf = SliceByteSource::new(nl_crlf);
        let mut r_crlf = BitReader::new(src_crlf, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_crlf = ParserEngine::new(&schema, &mut r_crlf);
        assert!(eng_crlf.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        assert_eq!(r_crlf.position().0, 16);

        let nl_cr_only = b"\rREST";
        let src_cr = SliceByteSource::new(nl_cr_only);
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        assert_eq!(r_cr.position().0, 8);

        // 3. DelimToken::WSPStar and DelimToken::WSPPlus matching spaces and CRLF
        // Ensures star and plus whitespace quantifiers correctly consume CR+LF combos
        // as well as single CR characters without advancing past non-newline bytes.
        let wsp_data = b" \t\r\n\rX";
        let src_wsp = SliceByteSource::new(wsp_data);
        let mut r_wsp = BitReader::new(src_wsp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wsp = ParserEngine::new(&schema, &mut r_wsp);
        assert!(eng_wsp.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());
        assert_eq!(r_wsp.position().0, 40); // 5 bytes: space, tab, CR, LF, CR

        let wspp_data = b"\r\n ";
        let src_wspp = SliceByteSource::new(wspp_data);
        let mut r_wspp = BitReader::new(src_wspp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wspp = ParserEngine::new(&schema, &mut r_wspp);
        assert!(eng_wspp.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());
        assert_eq!(r_wspp.position().0, 24);

        let wspp_cr_only = b"\r ";
        let src_wcr = SliceByteSource::new(wspp_cr_only);
        let mut r_wcr = BitReader::new(src_wcr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wcr = ParserEngine::new(&schema, &mut r_wcr);
        assert!(eng_wcr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 4. DelimToken::CharRef multi-byte UTF-8 matching and mismatch
        // Tests character references for non-ASCII Unicode code points (e.g. Euro sign).
        let euro_bytes = "€".as_bytes(); // 0xE2, 0x82, 0xAC
        let src_euro = SliceByteSource::new(euro_bytes);
        let mut r_euro = BitReader::new(src_euro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_euro = ParserEngine::new(&schema, &mut r_euro);
        let euro_tok = DelimToken::CharRef(0x20AC);
        assert!(eng_euro.match_single_delim_tokens_with_case(core::slice::from_ref(&euro_tok), false).is_ok());

        let bad_euro_bytes = [0xE2, 0x00, 0x00];
        let src_beuro = SliceByteSource::new(&bad_euro_bytes);
        let mut r_beuro = BitReader::new(src_beuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_beuro = ParserEngine::new(&schema, &mut r_beuro);
        assert!(eng_beuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // 5. In-scope terminator length precedence and detection
        // Tests terminator inspection to ensure longer terminators take priority over separators.
        let input_term = b"long_term_data";
        let src_term = SliceByteSource::new(input_term);
        let mut r_term = BitReader::new(src_term, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_term = ParserEngine::new(&schema, &mut r_term);
        eng_term.push_in_scope_terminator("long_term".into(), false, "UTF-8".into());
        assert!(eng_term.is_in_scope_terminator_longer(32)); // 32 bits = 4 bytes, terminator is 9 bytes
        assert!(!eng_term.is_in_scope_terminator_longer(100)); // 100 bits > 9 bytes
        assert!(eng_term.peek_any_in_scope_delimiter());
        eng_term.in_scope_terminators.pop();

        // 6. String token matching for NL variants and WSP combinations
        // Validates string-based delimiter matching across all supported line ending variants.
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\r\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\rA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{0085}A", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{2028}A", false));
        assert!(!match_delim_tokens_against_str(&[DelimToken::NL], "X", false));

        // WSPPlus and WSPStar matching string tokens
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "   END", false));
        assert!(!match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "NO_WSP", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::Literal(b"END".to_vec())], "END", false));

        // 7. match_dfdl_string_literal fallback on invalid delimiter entity expression
        // When entity parsing fails, it falls back to raw or unescaped string comparisons
        // across case-sensitive and case-insensitive policies.
        assert!(match_dfdl_string_literal("%invalidEntity;", "%invalidEntity;", false));
        assert!(match_dfdl_string_literal("%invalidEntity;", "%INVALIDENTITY;", true));
        assert!(!match_dfdl_string_literal("%invalidEntity;", "other", false));

        // 8. Delimiter matching with non-UTF8 bytes under single-byte encoding
        // Ensures non-UTF-8 literal bytes are passed unmodified without decoding errors.
        let non_utf8_data = [0xFF];
        let src_non_utf8 = SliceByteSource::new(&non_utf8_data);
        let mut r_non_utf8 = BitReader::new(src_non_utf8, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_non_utf8 = ParserEngine::new(&schema, &mut r_non_utf8);
        eng_non_utf8.delim_encoding = "ISO-8859-1".into();
        assert!(eng_non_utf8.match_single_delim_tokens_with_case(&[DelimToken::Literal(vec![0xFF])], false).is_ok());

        // 9. Delimiter expression evaluation failure
        // An unparsable expression inside curly braces should propagate an error.
        let builder_err = crate::infoset::tree::InfosetBuilder::new();
        assert!(eng_non_utf8.evaluate_delimiter_str("{invalid syntax +++}", &builder_err).is_err());
    }


    #[test]
    fn test_compiled_delimiter_non_utf8_and_entities() {
        use crate::encoding::EncodingKind;
        use crate::schema::ir::CompiledDelimiter;

        let schema = dummy_schema();

        // 1. UTF-16BE pre-encoded multi-byte delimiter + %NL;
        let enc_u16 = EncodingKind::Utf16Be;
        let compiled_u16 = CompiledDelimiter::compile("END %NL;", &enc_u16).unwrap();
        assert!(compiled_u16.nl_candidates.is_some());

        let data_u16: &[u8] = &[0x00, b'E', 0x00, b'N', 0x00, b'D'];
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(data_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(48)
        );

        let data_nl_u16: &[u8] = &[0x00, b'\r', 0x00, b'\n'];
        let mut r_nl_u16 = BitReader::new(
            SliceByteSource::new(data_nl_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_nl_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(32)
        );

        // 2. EBCDIC pre-encoded comma delimiter (0x6B)
        let enc_ebcdic = EncodingKind::Ebcdic;
        let compiled_ebcdic = CompiledDelimiter::compile(",", &enc_ebcdic).unwrap();
        let data_ebcdic = [0x6Bu8, 0xC1];
        let mut r_ebcdic = BitReader::new(
            SliceByteSource::new(&data_ebcdic),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_e = ParserEngine::new(&schema, &mut r_ebcdic);
        eng_e.delim_encoding = enc_ebcdic.clone();
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                eng_e.reader,
                &enc_ebcdic,
                false,
                &compiled_ebcdic,
            ),
            Some(8)
        );

        // 3. %WSP*; entity + multi-alternative longest match
        let compiled_wsp = CompiledDelimiter::compile(", %WSP*;END", &EncodingKind::Utf8).unwrap();
        let mut r_wsp = BitReader::new(
            SliceByteSource::new(b"  ENDrest"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                &mut r_wsp,
                &EncodingKind::Utf8,
                false,
                &compiled_wsp,
            ),
            Some(40)
        );
    }


    #[test]
    fn test_p0_utf16_delimited_scanning_wsp_nl_and_large_skip_and_end_of_parent() {
        // P0-3: UTF-16BE delimited scanning must step 2 bytes per code unit so U+0100 U+2C00
        // (0x01 0x00 0x2C 0x00) never matches separator "," (0x00 0x2C) at an odd byte offset.
        let mut b_u16 = SchemaBuilder::new();
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let item_id = b_u16
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                core::mem::take(&mut item_props),
            )
            .unwrap();
        let mut seq_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Utf16Be,
            ..Default::default()
        };
        seq_props.separator_prop = Some(crate::schema::ir::DfdlProp::Constant(String::from(",")));
        let seq_id = b_u16
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item_id],
                }),
                seq_props,
            )
            .unwrap();
        let root_u16 = b_u16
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
        b_u16.set_root(root_u16);
        let schema_u16 = b_u16.build_semantic().unwrap();
        let u16_data = [0x01, 0x00, 0x2C, 0x00, 0x00, 0x2C, 0x00, b'A'];
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(&u16_data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_u16 = ParserEngine::new(&schema_u16, &mut r_u16).parse_document().unwrap();
        let children = &doc_u16.root.unwrap().children;
        assert_eq!(children.len(), 2);
        let crate::infoset::tree::InfosetNode::Element(el0) = &children[0];
        assert_eq!(
            el0.state,
            crate::infoset::ElementState::Value(DfdlValue::String("\u{0100}\u{2C00}".into()))
        );

        // P0-4: %NL; and %WSP+; under UTF-16BE, IBM037 EBCDIC, and UTF-8 NBSP/VT/FF
        let mut s_ebcdic = SchemaBuilder::new();
        let ebcdic_id = s_ebcdic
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
                    encoding: crate::encoding::EncodingKind::Ebcdic,
                    ..Default::default()
                },
            )
            .unwrap();
        s_ebcdic.set_root(ebcdic_id);
        let schema_ebc = s_ebcdic.build_semantic().unwrap();
        // IBM037: SP=0x40, HT=0x05, LF=0x25, NEL=0x15
        let ebc_wsp = [0x40u8, 0x05u8];
        let mut r_ebc = BitReader::new(
            SliceByteSource::new(&ebc_wsp),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_ebc = ParserEngine::new(&schema_ebc, &mut r_ebc);
        eng_ebc.delim_encoding = crate::encoding::EncodingKind::Ebcdic;
        assert!(eng_ebc
            .match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false)
            .is_ok());

        let mut s_utf8 = SchemaBuilder::new();
        let u8_id = s_utf8
            .add_term(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        s_utf8.set_root(u8_id);
        let schema_u8 = s_utf8.build_semantic().unwrap();
        // UTF-8 rejects raw 0x85 as %NL;, accepts NBSP (0xC2 0xA0) + VT (0x0B) + FF (0x0C) in %WSP+;
        let mut r_raw85 = BitReader::new(
            SliceByteSource::new(&[0x85u8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema_u8, &mut r_raw85)
            .match_single_delim_tokens_with_case(&[DelimToken::NL], false)
            .is_err());
        let mut r_nbsp = BitReader::new(
            SliceByteSource::new(&[0xC2u8, 0xA0u8, 0x0Bu8, 0x0Cu8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema_u8, &mut r_nbsp)
            .match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false)
            .is_ok());

        // P0-5: leadingSkip=12 bytes (96 bits) and trailingSkip=10 bytes (80 bits) > 64 bits
        let mut b_skip = SchemaBuilder::new();
        let skip_root = b_skip
            .add_term_with_props(
                QName::local("bigskip"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bigskip"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bytes,
                    leading_skip: 12,
                    trailing_skip: 10,
                    ..Default::default()
                },
            )
            .unwrap();
        b_skip.set_root(skip_root);
        let schema_skip = b_skip.build_semantic().unwrap();
        let mut skip_bytes = alloc::vec![0u8; 23];
        skip_bytes[12] = 0x5A;
        let mut r_skip = BitReader::new(
            SliceByteSource::new(&skip_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_skip = ParserEngine::new(&schema_skip, &mut r_skip).parse_document().unwrap();
        assert_eq!(doc_skip.root.unwrap().state, crate::infoset::ElementState::Value(DfdlValue::UnsignedByte(0x5A)));

        // P0-6: lengthKind="endOfParent" for text and binary children inside explicit-length complex parent
        let mut b_eop = SchemaBuilder::new();
        let hd = b_eop
            .add_term_with_props(
                QName::local("hd"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hd"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let tail = b_eop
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
                    length_kind: LengthKind::EndOfParent,
                    length_units: LengthUnits::Characters,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_eop = b_eop
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hd, tail],
                }),
            )
            .unwrap();
        let inner_eop = b_eop
            .add_term_with_props(
                QName::local("inner"),
                TermKind::Element(CompiledElement {
                    name: QName::local("inner"),
                    type_ir: CompiledType::Complex(seq_eop),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(5),
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(5)),
                    ..Default::default()
                },
            )
            .unwrap();
        let after_eop = b_eop
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    name: QName::local("after"),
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
                    length: Some(8),
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(8)),
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq = b_eop
            .add_term(
                QName::local("outer_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_eop, after_eop],
                }),
            )
            .unwrap();
        let root_eop = b_eop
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
        b_eop.set_root(root_eop);
        let schema_eop = b_eop.build_semantic().unwrap();
        let eop_data = b"\x01ABCDtrailing";
        let mut r_eop = BitReader::new(
            SliceByteSource::new(eop_data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_eop = ParserEngine::new(&schema_eop, &mut r_eop).parse_document().unwrap();
        let ch_eop = &doc_eop.root.unwrap().children;
        let crate::infoset::tree::InfosetNode::Element(inner_el) = &ch_eop[0];
        let crate::infoset::tree::InfosetNode::Element(tail_el) = &inner_el.children[1];
        assert_eq!(tail_el.state, crate::infoset::ElementState::Value(DfdlValue::String("ABCD".into())));
        let crate::infoset::tree::InfosetNode::Element(after_el) = &ch_eop[1];
        assert_eq!(after_el.state, crate::infoset::ElementState::Value(DfdlValue::String("trailing".into())));
    }


    #[test]
    fn test_wave_pu1_delim_utf8_subbyte_and_dynamic_framing() {
        use crate::encoding::{Encoding, EncodingKind};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            Representation, Utf16Width,
        };

        // 1. P0-10: match_delim_tokens_against_str must never slice inside multi-byte UTF-8.
        let tok_ascii = parse_single_delim_tokens("a").unwrap();
        assert!(!match_delim_tokens_against_str(&tok_ascii, "é,", false));
        assert!(!match_delim_tokens_against_str(&tok_ascii, "é", true));
        let tok_utf8 = parse_single_delim_tokens("é").unwrap();
        assert!(match_delim_tokens_against_str(&tok_utf8, "é", false));

        // 2. P1-3: BitReader::lookahead_bits works for 65..=128 under LSBF.
        let lsbf_data = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99];
        let mut r_la = BitReader::new(
            SliceByteSource::new(&lsbf_data),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let la72 = r_la.lookahead_bits(0, 72).unwrap();
        assert_eq!(la72 & 0xFF, 0x11);
        assert_eq!(r_la.position().0, 0);

        // 3. P1-5: Sub-byte LengthUnits::Bits consumes trailing ElementUnused bits cleanly.
        let mut sb_sub = SchemaBuilder::new();
        let hex_char = sb_sub
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: QName::local("h"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Hex,
                    encoding_char_bits: Some(4),
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(6),
                    length_prop: Some(DfdlProp::Constant(6)),
                    ..Default::default()
                },
            )
            .unwrap();
        let tail_bits = sb_sub
            .add_term_with_props(
                QName::local("t"),
                TermKind::Element(CompiledElement {
                    name: QName::local("t"),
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
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(2),
                    length_prop: Some(DfdlProp::Constant(2)),
                    ..Default::default()
                },
            )
            .unwrap();
        let sub_seq = sb_sub
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![hex_char, tail_bits],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let sub_root = sb_sub
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(sub_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    alignment: 1,
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_sub.set_root(sub_root);
        let sub_schema = sb_sub.build_semantic().unwrap();
        // Low 4 bits = 0xA ('A'), middle 2 bits = unused 00, top 2 bits = 0b11 (3) => 0xCA.
        let mut r_sub = BitReader::new(
            SliceByteSource::new(&[0xCAu8]),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let sub_doc = ParserEngine::new(&sub_schema, &mut r_sub)
            .parse_document()
            .unwrap();
        let children = &sub_doc.root.as_ref().unwrap().children;
        assert_eq!(children.len(), 2);
        let crate::infoset::tree::InfosetNode::Element(ref e0) = children[0];
        assert_eq!(
            e0.state,
            crate::infoset::state::ElementState::Value(DfdlValue::String("A".into()))
        );
        let crate::infoset::tree::InfosetNode::Element(ref e1) = children[1];
        assert_eq!(
            e1.state,
            crate::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(3))
        );

        // 4. P1-6: Complex LengthUnits::Characters with UTF-16BE + utf16Width="variable" handles surrogate pair.
        let mut sb_u16 = SchemaBuilder::new();
        let u16_inner = sb_u16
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
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::EndOfParent,
                    ext: Some(alloc::boxed::Box::new(
                        crate::schema::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let u16_seq = sb_u16
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![u16_inner],
                }),
                ResolvedProperties {
                    encoding: EncodingKind::Utf16Be,
                    ext: Some(alloc::boxed::Box::new(
                        crate::schema::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let u16_root = sb_u16
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(u16_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    ext: Some(alloc::boxed::Box::new(
                        crate::schema::ir::ColdExtProperties {
                            utf16_width: Utf16Width::Variable,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        sb_u16.set_root(u16_root);
        let u16_schema = sb_u16.build_semantic().unwrap();
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(&[0xD8, 0x3D, 0xDE, 0x00]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let u16_doc = ParserEngine::new(&u16_schema, &mut r_u16)
            .parse_document()
            .unwrap();
        let crate::infoset::tree::InfosetNode::Element(ref ch) =
            u16_doc.root.as_ref().unwrap().children[0];
        assert_eq!(
            ch.state,
            crate::infoset::state::ElementState::Value(DfdlValue::String("😀".into()))
        );

        // 5. P2-2 & P2-3: Sub-byte ICAO/DFI_264 unmappable emits U+FFFD; malformed UTF-16/ASCII detected.
        assert_eq!(EncodingKind::Icao.decode_sub_byte_char(0x3F), '\u{FFFD}');
        assert_eq!(
            EncodingKind::Dfi264Dui001 { bit_width: 6 }.decode_sub_byte_char(0x3F),
            '\u{FFFD}'
        );
        assert!(EncodingKind::Ascii.has_malformed_input(&[0x80]));
        assert!(EncodingKind::Utf16Be.has_malformed_input(&[0xD8, 0x00]));
    }

    #[test]
    fn test_nl_stop_table_utf8_false_positives_and_mirrored_terminators() {
        use crate::encoding::EncodingKind;
        use crate::infoset::InfosetBuilder;
        use crate::schema::ir::LengthKind;

        let mut sb = SchemaBuilder::new();
        let root = sb
            .add_term(
                QName::local("row"),
                TermKind::Element(CompiledElement {
                    name: QName::local("row"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        // 1. %NL; fast stop-table handles all UTF-8 newlines and preserves false-positive
        // stop bytes (`©` 0xC2 0xA9, `—` 0xE2 0x80 0x94).
        let text_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some("%NL;".into()),
            ..Default::default()
        };
        for (wire, expected) in [
            ("alpha\u{00A9}beta\u{2014}gamma\nrest".as_bytes(), "alpha©beta—gamma"),
            ("hello\r\nworld".as_bytes(), "hello"),
            ("hello\rworld".as_bytes(), "hello"),
            ("hello\u{0085}world".as_bytes(), "hello"),
            ("hello\u{2028}world".as_bytes(), "hello"),
        ] {
            let mut r = BitReader::new(
                SliceByteSource::new(wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = ParserEngine::new(&schema, &mut r);
            let builder = InfosetBuilder::new();
            let val = eng
                .parse_text_value(DfdlSimpleType::String, &text_props, None, &builder, None)
                .unwrap();
            assert_eq!(val, DfdlValue::String(expected.into()));
            assert!(eng.match_literal_delimiter("%NL;").is_ok());
        }

        // 2. push_in_scope_terminator_and_delimiter shares one compiled table, sets
        // mirrored_in_delimiters, and skips redundant scanning while preserving enclosing queries.
        let mut r2 = BitReader::new(
            SliceByteSource::new(b"\n"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng2 = ParserEngine::new(&schema, &mut r2);
        eng2.push_in_scope_terminator_and_delimiter("%NL;".into(), false, EncodingKind::Utf8);
        assert_eq!(eng2.in_scope_delimiters.len(), 1);
        assert_eq!(eng2.in_scope_terminators.len(), 1);
        assert!(!eng2.in_scope_delimiters[0].mirrored_in_delimiters);
        assert!(eng2.in_scope_terminators[0].mirrored_in_delimiters);
        assert!(eng2.peek_any_in_scope_delimiter());
        assert!(eng2.peek_any_in_scope_terminator());
        assert!(eng2.is_in_scope_terminator_longer(0));
        eng2.push_in_scope_terminator(";".into(), false, EncodingKind::Utf8);
        assert!(!eng2.in_scope_terminators[1].mirrored_in_delimiters);
    }
