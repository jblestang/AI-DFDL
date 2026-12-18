#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::*;
use crate::encoding::EncodingKind;
#[allow(unused_imports)]
use alloc::boxed::Box;

    /// Verifies comprehensive edge cases for delimiter tokenizing, binary numbers, calendar trimming,
    /// strict integer boundary conversions, zoned text numeric parsing, and choice dispatch key variants.
    #[test]
    fn test_parser_edge_cases_and_delimiters_extended() {
        let schema = dummy_schema();

        // 1. Delimiter token parsing errors: invalid hex entity and unknown entity name
        // §6.3.1 Character entity references must specify valid hexadecimal or decimal codepoints.
        assert!(parse_single_delim_tokens("%#xGGGG;").is_err());
        assert!(parse_single_delim_tokens("%nonExistentDfdlEntity;").is_err());

        // 2. Binary sign extension edge cases (§13.7.1.1)
        // Tests 1-bit signed integers, full 64-bit boundaries, and 8-bit sign extension.
        assert_eq!(sign_extend(1, 1), 1);
        assert_eq!(sign_extend(0, 1), 0);
        assert_eq!(sign_extend(0x80, 8), -128);
        assert_eq!(sign_extend(0x7F, 8), 127);
        assert_eq!(sign_extend(0x8000_0000_0000_0000, 64), i64::MIN);
        assert_eq!(sign_extend(0x7FFF_FFFF_FFFF_FFFF, 64), i64::MAX);

        // 3. DelimToken::CharRef matching with multi-byte UTF-8 mismatch and invalid unicode
        // Tests character reference matching against bitstream where trailing bytes do not match.
        let euro_tok = DelimToken::CharRef(0x20AC); // Euro symbol: 0xE2 0x82 0xAC
        let mismatched_euro = [0xE2, 0x00, 0x00];
        let src_meuro = SliceByteSource::new(&mismatched_euro);
        let mut r_meuro = BitReader::new(src_meuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_meuro = ParserEngine::new(&schema, &mut r_meuro);
        assert!(eng_meuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // DelimToken::CharRef with codepoint above Unicode maximum (0x110000)
        let invalid_char_tok = DelimToken::CharRef(0x11_0000);
        let valid_bytes = [0x41, 0x42];
        let src_inv = SliceByteSource::new(&valid_bytes);
        let mut r_inv = BitReader::new(src_inv, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_inv = ParserEngine::new(&schema, &mut r_inv);
        // CharRef with invalid Unicode char falls through safely
        let _ = eng_inv.match_single_delim_tokens_with_case(&[invalid_char_tok], false);

        // 4. DelimToken::NL, WSPStar, and WSPPlus CR not followed by LF
        // Validates that carriage return not followed by linefeed triggers checkpoint rollback.
        let cr_only_data = b"\rX";
        let src_cr = SliceByteSource::new(cr_only_data);
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        // NL matches \r followed by non-\n by rolling back second byte
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());

        // WSPStar with CR followed by non-LF
        let src_wsp_cr = SliceByteSource::new(cr_only_data);
        let mut r_wsp_cr = BitReader::new(src_wsp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wsp_cr = ParserEngine::new(&schema, &mut r_wsp_cr);
        assert!(eng_wsp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());

        // WSPPlus with CR followed by non-LF
        let src_wspp_cr = SliceByteSource::new(cr_only_data);
        let mut r_wspp_cr = BitReader::new(src_wspp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wspp_cr = ParserEngine::new(&schema, &mut r_wspp_cr);
        assert!(eng_wspp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 5. Binary seconds rejects Delimited and parses Explicit 4-byte (§13.13)
        let bin_sec_data = [0x00, 0x00, 0x00, 0x01, b';', b'A'];
        let src_bin_sec = SliceByteSource::new(&bin_sec_data);
        let mut r_bin_sec = BitReader::new(src_bin_sec, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bin_sec = ParserEngine::new(&schema, &mut r_bin_sec);
        eng_bin_sec.push_in_scope_delimiter(";".into(), false, EncodingKind::Utf8);
        let mut props_bin_sec = ResolvedProperties::default();
        props_bin_sec.representation = Representation::Binary;
        props_bin_sec.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinarySeconds;
        props_bin_sec.length_kind = LengthKind::Delimited;
        assert!(eng_bin_sec.parse_binary_value(DfdlSimpleType::DateTime, &props_bin_sec, None).is_err());
        props_bin_sec.length_kind = LengthKind::Explicit;
        let sec_val = eng_bin_sec.parse_binary_value(DfdlSimpleType::DateTime, &props_bin_sec, Some(4));
        assert!(sec_val.is_ok());

        // 6. Strict integer bounds with i64::MIN and padding
        // Tests minimum signed 64-bit integer literal and custom character padding.
        assert_eq!(parse_strict_int_i64("-9223372036854775808", None, ".", ",", None, TextTrimKind::None), Some(i64::MIN));
        assert_eq!(parse_strict_int_i64("###42###", None, ".", ",", Some("#"), TextTrimKind::Both), Some(42));
        assert_eq!(parse_strict_int_i64("###42", None, ".", ",", Some("#"), TextTrimKind::Head), Some(42));
        assert_eq!(parse_strict_int_i64("42###", None, ".", ",", Some("#"), TextTrimKind::Tail), Some(42));
        assert_eq!(parse_strict_int_i64("#####", None, ".", ",", Some("#"), TextTrimKind::Both), None);

        // 7. Calendar text trimming and prohibited timezone forms (§13.11)
        // Validates pad trimming on date inputs and rejection of prohibited -00:00 timezone.
        assert!(parse_calendar_from_text("###2023-10-10###", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("###2023-10-10", None, Some("#"), TextTrimKind::Head, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("2023-10-10###", None, Some("#"), TextTrimKind::Tail, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("#####", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert!(parse_calendar_from_text("2023-10-10-00:00", None, None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
    }


    #[test]
    fn test_wave_pu4a_scalars_booleans_and_hexbinary() {
        use crate::encoding::EncodingKind;
        use crate::infoset::{ElementState, InfosetDocument, InfosetElement};
        use crate::io::{BitWriter, VecByteSink};
        use crate::kernel::unparser::UnparserEngine;
        use crate::schema::ir::{
            CompiledElement, DfdlProp, LengthKind, LengthUnits, Representation,
            ResolvedProperties, SimpleTypeFacets, TermKind, TextPadKind,
        };
        use crate::schema::SchemaBuilder;

        let sch = dummy_schema();
        let builder = crate::infoset::InfosetBuilder::new();

        // P0-21 & P2-14: Custom boolean reps must not fall back to parse_flexible_bool or match raw entities.
        {
            let mut b_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                ignore_case: false,
                ..Default::default()
            };
            b_props.boolean_mut().text_boolean_true_rep_prop =
                Some(DfdlProp::Constant("N %SP;T".into()));
            b_props.boolean_mut().text_boolean_false_rep_prop =
                Some(DfdlProp::Constant("Y".into()));

            for bad in &[b"n".as_slice(), b"true".as_slice(), b"%SP;T".as_slice()] {
                let mut r = BitReader::new(
                    SliceByteSource::new(bad),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut eng = ParserEngine::new(&sch, &mut r);
                assert!(eng
                    .parse_text_value(DfdlSimpleType::Boolean, &b_props, None, &builder, None)
                    .is_err());
            }
            let mut r_sp = BitReader::new(
                SliceByteSource::new(b" T"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let val_sp = ParserEngine::new(&sch, &mut r_sp)
                .parse_text_value(DfdlSimpleType::Boolean, &b_props, None, &builder, None)
                .unwrap();
            assert_eq!(val_sp, DfdlValue::Boolean(true));
        }

        // P1-27 & P2-13: textStandardBase != 10 (date passthrough, >38-digit big dec, float SDE, zero rep, "-0" uint).
        {
            let mut cal_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                text_standard_base: 16,
                ..Default::default()
            };
            cal_props.calendar_mut().calendar_pattern_prop =
                Some(DfdlProp::Constant("yyyyMMdd".into()));
            let mut sb_cal = SchemaBuilder::new();
            let cal_root = sb_cal
                .add_term_with_props(
                    QName::local("d"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("d"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    cal_props,
                )
                .unwrap();
            sb_cal.set_root(cal_root);
            let sch_cal = sb_cal.build_semantic().unwrap();
            let cal_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("d"),
                ElementState::Value(DfdlValue::Date("2026-12-04".into())),
            ));
            let mut w_cal = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_cal, &mut w_cal)
                .unparse_document(&cal_doc)
                .unwrap();
            assert_eq!(w_cal.into_sink().into_vec(), b"20261204");

            // >38-digit integer Decimal unparses in base 16 cleanly.
            let mut sb_big = SchemaBuilder::new();
            let big_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                text_standard_base: 16,
                ..Default::default()
            };
            let big_root = sb_big
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Integer),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    big_props.clone(),
                )
                .unwrap();
            sb_big.set_root(big_root);
            let sch_big = sb_big.build_semantic().unwrap();
            let big_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("n"),
                ElementState::Value(DfdlValue::Decimal(String::from(
                    "340282366920938463463374607431768211456",
                ))),
            ));
            let mut w_big = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_big, &mut w_big)
                .unparse_document(&big_doc)
                .unwrap();
            assert_eq!(w_big.into_sink().into_vec(), b"100000000000000000000000000000000");

            // Float with base 16 returns SDE on parse.
            let mut base16_zero_props = big_props;
            base16_zero_props.text_number_extras_mut().text_standard_zero_rep =
                Some(String::from("ZERO"));
            let mut r_f = BitReader::new(
                SliceByteSource::new(b"10"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert_eq!(
                ParserEngine::new(&sch, &mut r_f)
                    .parse_text_value(
                        DfdlSimpleType::Float,
                        &base16_zero_props,
                        None,
                        &builder,
                        None,
                    )
                    .unwrap_err()
                    .kind,
                crate::error::DFDLErrorKind::SchemaDefinition
            );

            // textStandardZeroRep ignored under base != 10.
            let mut r_z = BitReader::new(
                SliceByteSource::new(b"ZERO"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r_z)
                .parse_text_value(
                    DfdlSimpleType::Int,
                    &base16_zero_props,
                    None,
                    &builder,
                    None,
                )
                .is_err());

            // P2-13: "-0" in base 10 accepted for UnsignedInt and NonNegativeInteger.
            let b10_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                text_standard_base: 10,
                ..Default::default()
            };
            for (st, exp) in [
                (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(0)),
                (
                    DfdlSimpleType::NonNegativeInteger,
                    DfdlValue::Decimal(String::from("0")),
                ),
            ] {
                let mut r_m0 = BitReader::new(
                    SliceByteSource::new(b"-0"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                assert_eq!(
                    ParserEngine::new(&sch, &mut r_m0)
                        .parse_text_value(st, &b10_props, None, &builder, None)
                        .unwrap(),
                    exp
                );
            }
        }

        // P1-29 & P1-30: Float overflow parse error & trailing dot on xs:decimal.
        {
            let b10_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                ..Default::default()
            };
            let mut r_ovf = BitReader::new(
                SliceByteSource::new(b"1e40"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut r_ovf)
                .parse_text_value(DfdlSimpleType::Float, &b10_props, None, &builder, None)
                .is_err());

            let mut r_dot = BitReader::new(
                SliceByteSource::new(b"123."),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert_eq!(
                ParserEngine::new(&sch, &mut r_dot)
                    .parse_text_value(DfdlSimpleType::Decimal, &b10_props, None, &builder, None)
                    .unwrap(),
                DfdlValue::Decimal(String::from("123"))
            );
        }

        // P1-32a, P1-32b & P0-22: dynamic boolean padding, delimited hexBinary bits, tail truncation, delimited minLength.
        {
            let mut b_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(5usize)),
                text_pad_kind: TextPadKind::PadChar,
                text_trim_kind: TextTrimKind::PadChar,
                ..Default::default()
            };
            b_props.boolean_mut().text_boolean_justification =
                crate::schema::ir::TextJustification::Right;
            b_props.boolean_mut().text_boolean_true_rep_prop =
                Some(DfdlProp::parse_str("{ 'YES' }").unwrap());
            b_props.boolean_mut().text_boolean_false_rep_prop =
                Some(DfdlProp::parse_str("{ 'NO' }").unwrap());

            let mut sb_b = SchemaBuilder::new();
            let b_root = sb_b
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    b_props,
                )
                .unwrap();
            sb_b.set_root(b_root);
            let sch_b = sb_b.build_semantic().unwrap();
            let mut r_b = BitReader::new(
                SliceByteSource::new(b"   NO"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_b = ParserEngine::new(&sch_b, &mut r_b).parse_document().unwrap();
            assert_eq!(
                doc_b.root.unwrap().state,
                ElementState::Value(DfdlValue::Boolean(false))
            );

            // Delimited xs:hexBinary with lengthUnits="bits" stops at delimiter.
            let mut sb_hb = SchemaBuilder::new();
            let hb = sb_hb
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
                        length_kind: LengthKind::Delimited,
                        length_units: LengthUnits::Bits,
                        terminator_prop: Some(DfdlProp::Constant("|".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_hb.set_root(hb);
            let sch_hb = sb_hb.build_semantic().unwrap();
            let mut r_hb = BitReader::new(
                SliceByteSource::new(b"\xAB\xCD|"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_hb = ParserEngine::new(&sch_hb, &mut r_hb).parse_document().unwrap();
            assert_eq!(
                doc_hb.root.unwrap().state,
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]))
            );

            // Unparse 4-bit hexBinary rejects non-zero low bits in tail byte (MSBF).
            let mut sb_hb_unp = SchemaBuilder::new();
            let hb_unp_id = sb_hb_unp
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
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length_prop: Some(DfdlProp::Constant(4usize)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_hb_unp.set_root(hb_unp_id);
            let sch_hb_unp = sb_hb_unp.build_semantic().unwrap();
            let bad_hb_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xF1])),
            ));
            let mut w_hb_bad = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(UnparserEngine::new(&sch_hb_unp, &mut w_hb_bad)
                .unparse_document(&bad_hb_doc)
                .is_err());

            // P0-22: delimited xs:hexBinary with minLength=2 unparses 4 bytes cleanly.
            let mut sb_hb_delim = SchemaBuilder::new();
            let hb_delim_id = sb_hb_delim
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
                        length_kind: LengthKind::Delimited,
                        facets: SimpleTypeFacets {
                            min_length: Some(2),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_hb_delim.set_root(hb_delim_id);
            let sch_hb_delim = sb_hb_delim.build_semantic().unwrap();
            let ok_hb_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![1, 2, 3, 4])),
            ));
            let mut w_hb_ok = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&sch_hb_delim, &mut w_hb_ok)
                .unparse_document(&ok_hb_doc)
                .unwrap();
            assert_eq!(w_hb_ok.into_sink().into_vec(), alloc::vec![1, 2, 3, 4]);
        }

        // Wave PU6 parser regressions (P0-6, P1-3, P1-5, P1-8, P1-9, P1-10, P2-2).
        {
            use crate::encoding::EncodingKind;
            use crate::schema::ir::{
                AlignmentKind, AlignmentUnits, CompiledSequence, LengthUnits,
                PrefixLengthDescriptor,
            };

            // P0-6: Sub-byte 4-bit binary prefix + MTA before UTF-8 string parses cleanly.
            let mut sb_pmta = SchemaBuilder::new();
            let mut pmta_props = ResolvedProperties {
                representation: Representation::Text,
                alignment: 1,
                alignment_units: AlignmentUnits::Bytes,
                alignment_kind: AlignmentKind::Automatic,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            pmta_props.prefix_length_type = Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                name: "u4".into(),
                representation: Representation::Binary,
                length: Some(4),
                length_units: LengthUnits::Bits,
                ..Default::default()
            }));
            let pmta_id = sb_pmta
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
                    pmta_props,
                )
                .unwrap();
            sb_pmta.set_root(pmta_id);
            let sch_pmta = sb_pmta.build_semantic().unwrap();
            let mut r_pmta = BitReader::new(
                SliceByteSource::new(b"\x20hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_pmta = ParserEngine::new(&sch_pmta, &mut r_pmta).parse_document().unwrap();
            assert_eq!(
                doc_pmta.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("hi".into()))
            );

            // P1-3: Sequence with bitOrder=LSBF and leadingSkip=4 bits from byte boundary switches before skip.
            let mut sb_seqbo = SchemaBuilder::new();
            let b4_id = sb_seqbo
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
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(4),
                        length_prop: Some(DfdlProp::Constant(4)),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seqbo_id = sb_seqbo
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence { members: vec![b4_id] }),
                    ResolvedProperties {
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        leading_skip: 4,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_seqbo = sb_seqbo
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(seqbo_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_seqbo.set_root(root_seqbo);
            let sch_seqbo = sb_seqbo.build_semantic().unwrap();
            let mut r_seqbo = BitReader::new(
                SliceByteSource::new(&[0x50]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_seqbo = ParserEngine::new(&sch_seqbo, &mut r_seqbo).parse_document().unwrap();
            let b_val = match &doc_seqbo.root.as_ref().unwrap().children[0] {
                crate::infoset::InfosetNode::Element(e) => &e.state,
            };
            assert_eq!(*b_val, ElementState::Value(DfdlValue::UnsignedByte(5)));

            // P1-8: UTF-8 encodingErrorPolicy="replace" inside 12-bit bit_limit emits U+FFFD cleanly.
            let mut sb_lim = SchemaBuilder::new();
            let u8_id = sb_lim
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq_lim = sb_lim
                .add_term(QName::local("sq"), TermKind::Sequence(CompiledSequence { members: vec![u8_id] }))
                .unwrap();
            let box_lim = sb_lim
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        type_ir: CompiledType::Complex(seq_lim),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(12),
                        length_prop: Some(DfdlProp::Constant(12)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_lim.set_root(box_lim);
            let sch_lim = sb_lim.build_semantic().unwrap();
            let mut r_lim = BitReader::new(
                SliceByteSource::new(&[0xC3, 0xA9]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut b_lim = crate::infoset::InfosetBuilder::new();
            ParserEngine::new(&sch_lim, &mut r_lim)
                .parse_term(box_lim, &mut b_lim)
                .unwrap();
            let doc_lim = b_lim.document();
            assert_eq!(r_lim.position().0, 12);
            let inner_state = match &doc_lim.root.as_ref().unwrap().children[0] {
                crate::infoset::InfosetNode::Element(e) => &e.state,
            };
            assert_eq!(*inner_state, ElementState::Value(DfdlValue::String("\u{FFFD}".into())));

            // P1-10: Sub-byte 7-bit nilValue skips trailing unused_bits (16 bits = 2*7 + 2 unused).
            let mut sb_sn = SchemaBuilder::new();
            let sn_id = sb_sn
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
                        encoding: EncodingKind::Packed7Bit,
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(2),
                        length_prop: Some(DfdlProp::Constant(2)),
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("NA".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_sn.set_root(sn_id);
            let sch_sn = sb_sn.build_semantic().unwrap();
            let mut w_sn = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            w_sn.write_bits(u64::from(b'N'), 7).unwrap();
            w_sn.write_bits(u64::from(b'A'), 7).unwrap();
            w_sn.write_bits(0, 2).unwrap();
            w_sn.flush().unwrap();
            let bytes_sn = w_sn.into_sink().into_vec();
            let mut r_sn = BitReader::new(
                SliceByteSource::new(&bytes_sn),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            let doc_sn = ParserEngine::new(&sch_sn, &mut r_sn).parse_document().unwrap();
            assert_eq!(doc_sn.root.as_ref().unwrap().state, ElementState::Nil);
            assert!(r_sn.is_eof());
        }

        // Wave PU7 regressions (P0-8..P0-10, P1-12..P1-25, P2-4..P2-9, P2-11).
        {
            use crate::schema::ir::{
                CompiledAssert, PrefixLengthDescriptor, SeparatorSuppressionPolicy,
            };
            // P0-8: Outer in-scope delimiters suspended inside bounded explicit-length complex element.
            let mut sb_b = SchemaBuilder::new();
            let inner_s = sb_b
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
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let box_seq = sb_b
                .add_term(QName::local("bsq"), TermKind::Sequence(CompiledSequence { members: vec![inner_s] }))
                .unwrap();
            let box_el = sb_b
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        type_ir: CompiledType::Complex(box_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(5),
                        length_prop: Some(DfdlProp::Constant(5)),
                        ..Default::default()
                    },
                )
                .unwrap();
            let tail_el = sb_b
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
            let outer_sq = sb_b
                .add_term_with_props(
                    QName::local("root_seq"),
                    TermKind::Sequence(CompiledSequence { members: vec![box_el, tail_el] }),
                    ResolvedProperties {
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root_b = sb_b
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(outer_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_b.set_root(root_b);
            let sch_b = sb_b.build_semantic().unwrap();
            let mut r_b = BitReader::new(
                SliceByteSource::new(b"ab,cd,ef"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_b = ParserEngine::new(&sch_b, &mut r_b).parse_document().unwrap();
            let root_ch = &doc_b.root.as_ref().unwrap().children;
            let crate::infoset::InfosetNode::Element(box_node) = &root_ch[0];
            let crate::infoset::InfosetNode::Element(inner_node) = &box_node.children[0];
            assert_eq!(inner_node.state, ElementState::Value(DfdlValue::String("ab,cd".into())));
            let crate::infoset::InfosetNode::Element(tail_node) = &root_ch[1];
            assert_eq!(tail_node.state, ElementState::Value(DfdlValue::String("ef".into())));

            // P0-9: Non-fatal runtime errors (invalid cast / fn:error()) in IVC backtrack across Choice.
            for (ivc_expr, input_bytes, expected_fallback) in [
                ("{ xs:int(../s) }", b"abc".as_slice(), "abc"),
                (
                    "{ if (../s eq 'bad') then fn:error() else 1 }",
                    b"bad".as_slice(),
                    "bad",
                ),
            ] {
                let mut sb_ivc = SchemaBuilder::new();
                let s_el = sb_ivc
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
                            length_units: LengthUnits::Characters,
                            length_prop: Some(DfdlProp::Constant(3)),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                let b1_el = sb_ivc
                    .add_term_with_props(
                        QName::local("b1"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("b1"),
                            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            input_value_calc_prop: Some(DfdlProp::parse_str(ivc_expr).unwrap()),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                let b1 = sb_ivc
                    .add_term(
                        QName::local("b1_seq"),
                        TermKind::Sequence(CompiledSequence {
                            members: vec![s_el, b1_el],
                        }),
                    )
                    .unwrap();
                let b2 = sb_ivc
                    .add_term_with_props(
                        QName::local("b2"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("b2"),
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
                let ch_ivc = sb_ivc
                    .add_term(
                        QName::local("ch"),
                        TermKind::Choice(crate::schema::ir::CompiledChoice {
                            branches: vec![b1, b2],
                        }),
                    )
                    .unwrap();
                let rt_ivc = sb_ivc
                    .add_term(
                        QName::local("r"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("r"),
                            type_ir: CompiledType::Complex(ch_ivc),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                    )
                    .unwrap();
                sb_ivc.set_root(rt_ivc);
                let sch_ivc = sb_ivc.build_semantic().unwrap();
                let mut r_ivc = BitReader::new(
                    SliceByteSource::new(input_bytes),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let doc_ivc = ParserEngine::new(&sch_ivc, &mut r_ivc).parse_document().unwrap();
                let crate::infoset::InfosetNode::Element(fb) =
                    &doc_ivc.root.as_ref().unwrap().children[0];
                assert_eq!(fb.name.local_name, "b2");
                assert_eq!(
                    fb.state,
                    ElementState::Value(DfdlValue::String(expected_fallback.into()))
                );
            }

            // P0-10: emptyValueDelimiterPolicy="none" and "terminator" reject initiator on empty
            // defaulted simple elements "[]", while normal zero-length xs:string "()" succeeds.
            for evdp_mode in [
                crate::schema::ir::EmptyValueDelimiterPolicy::None,
                crate::schema::ir::EmptyValueDelimiterPolicy::Terminator,
            ] {
                let mut sb_ev = SchemaBuilder::new();
                let ev_el = sb_ev
                    .add_term_with_props(
                        QName::local("s"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("s"),
                            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: Some(DfdlValue::Int(42)),
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            length_kind: LengthKind::Delimited,
                            initiator_prop: Some(DfdlProp::Constant("[".into())),
                            terminator_prop: Some(DfdlProp::Constant("]".into())),
                            empty_value_delimiter_policy: evdp_mode,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                sb_ev.set_root(ev_el);
                let sch_ev = sb_ev.build_semantic().unwrap();
                let mut r_ev = BitReader::new(
                    SliceByteSource::new(b"[]"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let err = ParserEngine::new(&sch_ev, &mut r_ev).parse_document().unwrap_err();
                assert_eq!(err.kind, DFDLErrorKind::Parse);
            }
            {
                let mut sb_ev_str = SchemaBuilder::new();
                let ev_str_el = sb_ev_str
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
                            initiator_prop: Some(DfdlProp::Constant("(".into())),
                            terminator_prop: Some(DfdlProp::Constant(")".into())),
                            empty_value_delimiter_policy:
                                crate::schema::ir::EmptyValueDelimiterPolicy::None,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                sb_ev_str.set_root(ev_str_el);
                let sch_ev_str = sb_ev_str.build_semantic().unwrap();
                let mut r_ev_str = BitReader::new(
                    SliceByteSource::new(b"()"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let doc_ev_str = ParserEngine::new(&sch_ev_str, &mut r_ev_str)
                    .parse_document()
                    .unwrap();
                assert_eq!(
                    doc_ev_str.root.as_ref().unwrap().state,
                    ElementState::Value(DfdlValue::String(String::new()))
                );
            }

            // P1-18: emptyElementParsePolicy="treatAsAbsent" preserves nilled %ES; element.
            let mut sb_na = SchemaBuilder::new();
            let na_el = sb_na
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
                        length_kind: LengthKind::Delimited,
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("%ES;".into()),
                        empty_element_parse_policy: crate::schema::ir::EmptyElementParsePolicy::TreatAsAbsent,
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_na.set_root(na_el);
            let sch_na = sb_na.build_semantic().unwrap();
            let mut r_na = BitReader::new(
                SliceByteSource::new(b""),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_na = ParserEngine::new(&sch_na, &mut r_na).parse_document().unwrap();
            assert_eq!(doc_na.root.as_ref().unwrap().state, ElementState::Nil);

            // P1-20: separatorSuppressionPolicy="never" optional scalar after prior item fails at EOF without trailing sep.
            let mut sb_ssp = SchemaBuilder::new();
            let a_el = sb_ssp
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let b_opt = sb_ssp
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
            let sq_ssp = sb_ssp
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![a_el, b_opt] }),
                    ResolvedProperties {
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Infix,
                        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                        ..Default::default()
                    },
                )
                .unwrap();
            let rt_ssp = sb_ssp
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(sq_ssp),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_ssp.set_root(rt_ssp);
            let sch_ssp = sb_ssp.build_semantic().unwrap();
            let mut r_ssp = BitReader::new(
                SliceByteSource::new(b"hello"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch_ssp, &mut r_ssp).parse_document().is_err());

            // P1-21: occursCountKind="stopValue" skips element assert on stop value sentinel.
            let mut sb_sv = SchemaBuilder::new();
            let sv_el = sb_sv
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        occurs_count_kind: OccursCountKind::StopValue,
                        asserts: vec![CompiledAssert {
                            test_expr: "{ . gt 0 }".into(),
                            test_kind: crate::schema::ir::TestKind::Expression,
                            test_ast: Some(crate::expr::parse_expr(". gt 0").unwrap()),
                            compiled_regex: None,
                            message: Some("must be positive".into()),
                            failure_type: crate::schema::ir::FailureType::ProcessingError,
                        }],
                        ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                            occurs_stop_value: Some("-1".into()),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )
                .unwrap();
            let sq_sv = sb_sv
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![sv_el] }),
                    ResolvedProperties {
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            let rt_sv = sb_sv
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(sq_sv),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_sv.set_root(rt_sv);
            let sch_sv = sb_sv.build_semantic().unwrap();
            let mut r_sv = BitReader::new(
                SliceByteSource::new(b"10,20,-1"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_sv = ParserEngine::new(&sch_sv, &mut r_sv).parse_document().unwrap();
            assert_eq!(doc_sv.root.as_ref().unwrap().children.len(), 2);

            // P1-22 & P1-23: Recursive LE nested prefixLengthType parse & invalid dynamic length rejection.
            let mut sb_np = SchemaBuilder::new();
            let inner_np = PrefixLengthDescriptor {
                name: "u8".into(),
                representation: Representation::Binary,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            let outer_np = PrefixLengthDescriptor {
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
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
            let mut wire_np = alloc::vec![1u8, b'a'];
            wire_np.extend_from_slice(b"0123456789");
            let mut r_np = BitReader::new(
                SliceByteSource::new(&wire_np),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_np = ParserEngine::new(&sch_np, &mut r_np).parse_document().unwrap();
            assert_eq!(
                doc_np.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("0123456789".into()))
            );

            // P1-23: Dynamic length expression returning float or fractional decimal fails with SDE instead of 0.
            let mut sb_dl = SchemaBuilder::new();
            let dl_el = sb_dl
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
                        length_prop: Some(DfdlProp::expression(
                            "{ xs:double(2.5) }",
                            crate::expr::parse_expr("xs:double(2.5)").unwrap(),
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_dl.set_root(dl_el);
            let sch_dl = sb_dl.build_semantic().unwrap();
            let mut r_dl = BitReader::new(
                SliceByteSource::new(b"hello"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err_dl = ParserEngine::new(&sch_dl, &mut r_dl).parse_document().unwrap_err();
            assert_eq!(err_dl.kind, DFDLErrorKind::SchemaDefinition);

            // P2-9 (Daffodil TDML-governed, Facets.tdml::scalarElementsExtra):
            // 1-member infix-separated sequence keeps `,` in scope for its scalar member,
            // while a 2-member sequence removes it for the final scalar member.
            let mut sb_sm = SchemaBuilder::new();
            let sm_a = sb_sm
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let sm_sq = sb_sm
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![sm_a] }),
                    ResolvedProperties {
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: crate::schema::ir::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            let sm_inner = sb_sm
                .add_term(
                    QName::local("inner"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("inner"),
                        type_ir: CompiledType::Complex(sm_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            let sm_extra = sb_sm
                .add_term_with_props(
                    QName::local("extra"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("extra"),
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
            let sm_outer_sq = sb_sm
                .add_term(
                    QName::local("outer_sq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![sm_inner, sm_extra],
                    }),
                )
                .unwrap();
            let sm_rt = sb_sm
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(sm_outer_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_sm.set_root(sm_rt);
            let sch_sm = sb_sm.build_semantic().unwrap();
            let mut r_sm = BitReader::new(
                SliceByteSource::new(b"hello,world"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_sm = ParserEngine::new(&sch_sm, &mut r_sm).parse_document().unwrap();
            let root_kids = &doc_sm.root.as_ref().unwrap().children;
            let crate::infoset::InfosetNode::Element(inner_node) = &root_kids[0];
            let crate::infoset::InfosetNode::Element(a_node) = &inner_node.children[0];
            let crate::infoset::InfosetNode::Element(extra_node) = &root_kids[1];
            assert_eq!(a_node.state, ElementState::Value(DfdlValue::String("hello".into())));
            assert_eq!(
                extra_node.state,
                ElementState::Value(DfdlValue::String(",world".into()))
            );

            // P2-5: UTF-8 multi-byte nilValue under lengthKind="endOfParent" lengthUnits="characters".
            let mut sb_eop = SchemaBuilder::new();
            let eop_el = sb_eop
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
                        length_kind: LengthKind::EndOfParent,
                        length_units: LengthUnits::Characters,
                        nil_kind: crate::schema::ir::NilKind::LiteralValue,
                        nil_value_prop: Some("é".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_eop.set_root(eop_el);
            let sch_eop = sb_eop.build_semantic().unwrap();
            let mut r_eop = BitReader::new(
                SliceByteSource::new("é".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_eop = ParserEngine::new(&sch_eop, &mut r_eop).parse_document().unwrap();
            assert_eq!(doc_eop.root.as_ref().unwrap().state, ElementState::Nil);

            // P2-4: BitReader::reaches_document_eof_after_bytes accurate before consuming bytes.
            let r_eof = BitReader::new(
                SliceByteSource::new(b"abcd"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(!r_eof.reaches_document_eof_after_bytes(3));
            assert!(r_eof.reaches_document_eof_after_bytes(4));
        }
    }

    #[test]
    fn test_ascii_integer_fast_path_semantics_and_errors() {
        use crate::encoding::EncodingKind;
        use crate::infoset::InfosetBuilder;
        use crate::schema::ir::LengthKind;

        let mut sb = SchemaBuilder::new();
        let root = sb
            .add_term(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        let builder = InfosetBuilder::new();
        let base_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };

        let parse_scalar = |st: DfdlSimpleType, props: &ResolvedProperties, txt: &str| {
            let mut r = BitReader::new(
                SliceByteSource::new(txt.as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            ParserEngine::new(&schema, &mut r).parse_text_value(st, props, None, &builder, None)
        };

        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "42").unwrap(), DfdlValue::Int(42));
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "0").unwrap(), DfdlValue::Int(0));
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "-7").unwrap(), DfdlValue::Int(-7));
        assert_eq!(parse_scalar(DfdlSimpleType::Long, &base_props, "-9223372036854775808").unwrap(), DfdlValue::Long(i64::MIN));
        assert_eq!(parse_scalar(DfdlSimpleType::Short, &base_props, "-32768").unwrap(), DfdlValue::Short(i16::MIN));
        assert_eq!(parse_scalar(DfdlSimpleType::Byte, &base_props, "127").unwrap(), DfdlValue::Byte(127));
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedInt, &base_props, "42").unwrap(), DfdlValue::UnsignedInt(42));
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedLong, &base_props, "0").unwrap(), DfdlValue::UnsignedLong(0));
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedShort, &base_props, "65535").unwrap(), DfdlValue::UnsignedShort(65535));
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedByte, &base_props, "255").unwrap(), DfdlValue::UnsignedByte(255));

        // Negative rejected on unsigned & overflow falls back to standard error path.
        assert!(parse_scalar(DfdlSimpleType::UnsignedInt, &base_props, "-1").is_err());
        let ovf = parse_scalar(DfdlSimpleType::Byte, &base_props, "200").unwrap_err();
        assert!(ovf.to_string().contains("out of range"));

        // textStandardZeroRep="NIL" bypasses ASCII fast path when configured.
        let mut z_props = base_props.clone();
        z_props.text_number_extras_mut().text_standard_zero_rep = Some("NIL".into());
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &z_props, "NIL").unwrap(), DfdlValue::Int(0));
    }
