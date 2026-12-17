#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

    #[test]
    fn test_unparser_validation_and_scalar_edge_cases() {
        use crate::infoset::DfdlSimpleType;
        let default_props = ResolvedProperties::default();

        // 1. validate_unparse_value negative when decimalSigned is no (xs:decimal only; xs:int ignores decimalSigned)
        let mut props_unsigned = ResolvedProperties {
            decimal_signed: false,
            ..Default::default()
        };
        assert!(validate_unparse_value(&DfdlValue::Int(-5), &DfdlSimpleType::Int, &props_unsigned, None).is_ok());
        assert!(validate_unparse_value(&DfdlValue::Decimal("-5".into()), &DfdlSimpleType::Decimal, &props_unsigned, None).is_ok());
        props_unsigned.text_number_rep = crate::schema::ir::TextNumberRep::Zoned;
        assert!(validate_unparse_value(&DfdlValue::Decimal("-5".into()), &DfdlSimpleType::Decimal, &props_unsigned, None).is_err());
        props_unsigned.representation = crate::schema::ir::Representation::Binary;
        props_unsigned.binary_number_rep = crate::schema::ir::BinaryNumberRep::Packed;
        assert!(validate_unparse_value(&DfdlValue::Decimal("-5".into()), &DfdlSimpleType::Decimal, &props_unsigned, None).is_err());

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
        // Hex string unparsing
        let mut w_hex = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut hex_props = default_props.clone();
            hex_props.representation = Representation::Binary;
            let (sch_hex, rid_hex) = crate::kernel::unparser::tests::build_test_term_schema(hex_props, DfdlSimpleType::String, false);
            let mut u_hex = UnparserEngine::new(&sch_hex, &mut w_hex);
            u_hex.unparse_binary_value_with_plan(None, &DfdlValue::String("ABCD".into()), sch_hex.semantic_term(rid_hex).unwrap(), None).unwrap();
        }
        assert_eq!(w_hex.into_sink().into_vec(), alloc::vec![0xAB, 0xCD]);

        // Integer string binary unparsing
        let mut w_int = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut int_props = default_props.clone();
            int_props.representation = Representation::Binary;
            int_props.length = Some(32);
            int_props.length_units = crate::schema::ir::LengthUnits::Bits;
            let (sch_int, rid_int) = crate::kernel::unparser::tests::build_test_term_schema(int_props, DfdlSimpleType::String, false);
            let mut u_int = UnparserEngine::new(&sch_int, &mut w_int);
            u_int.unparse_binary_value_with_plan(None, &DfdlValue::String("305419896".into()), sch_int.semantic_term(rid_int).unwrap(), None).unwrap();
        }
        assert_eq!(w_int.into_sink().into_vec(), alloc::vec![0x12, 0x34, 0x56, 0x78]);

        // Raw string binary unparsing
        let mut w_raw = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let mut raw_props = default_props.clone();
            raw_props.representation = Representation::Binary;
            let (sch_raw, rid_raw) = crate::kernel::unparser::tests::build_test_term_schema(raw_props, DfdlSimpleType::String, false);
            let mut u_raw = UnparserEngine::new(&sch_raw, &mut w_raw);
            u_raw.unparse_binary_value_with_plan(None, &DfdlValue::String("xyz".into()), sch_raw.semantic_term(rid_raw).unwrap(), None).unwrap();
        }
        assert_eq!(w_raw.into_sink().into_vec(), b"xyz");

        // 5. Delimited string padding with xs:minLength facet (textOutputMinLength is numeric/bool/cal only)
        let props_pad_r = ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Delimited,
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            text_pad_char: "#".into(),
            facets: crate::schema::ir::SimpleTypeFacets {
                min_length: Some(5),
                ..Default::default()
            },
            text_string_justification: crate::schema::ir::TextJustification::Right,
            ..Default::default()
        };
        let mut w_pr = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let (sch_pr, rid_pr) = crate::kernel::unparser::tests::build_test_term_schema(props_pad_r.clone(), DfdlSimpleType::String, false);
            let mut u_pr = UnparserEngine::new(&sch_pr, &mut w_pr);
            u_pr.unparse_text_value_for_type_with_trunc(&DfdlValue::String("hi".into()), sch_pr.semantic_term(rid_pr).unwrap(), None, true).unwrap();
        }
        assert_eq!(w_pr.into_sink().into_vec(), b"###hi");

        let mut props_pad_c = props_pad_r.clone();
        props_pad_c.text_string_justification = crate::schema::ir::TextJustification::Center;
        let mut w_pc = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let (sch_pc, rid_pc) = crate::kernel::unparser::tests::build_test_term_schema(props_pad_c, DfdlSimpleType::String, false);
            let mut u_pc = UnparserEngine::new(&sch_pc, &mut w_pc);
            u_pc.unparse_text_value_for_type_with_trunc(&DfdlValue::String("hi".into()), sch_pc.semantic_term(rid_pc).unwrap(), None, true).unwrap();
        }
        assert_eq!(w_pc.into_sink().into_vec(), b"##hi#");

        let mut props_pad_l = props_pad_r.clone();
        props_pad_l.text_string_justification = crate::schema::ir::TextJustification::Left;
        props_pad_l.text_trim_kind = crate::schema::ir::TextTrimKind::Head;
        let mut w_pl = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        {
            let (sch_pl, rid_pl) = crate::kernel::unparser::tests::build_test_term_schema(props_pad_l, DfdlSimpleType::String, false);
            let mut u_pl = UnparserEngine::new(&sch_pl, &mut w_pl);
            u_pl.unparse_text_value_for_type_with_trunc(&DfdlValue::String("hi".into()), sch_pl.semantic_term(rid_pl).unwrap(), None, true).unwrap();
        }
        assert_eq!(w_pl.into_sink().into_vec(), b"###hi");
    }


#[test]
fn test_wave_pu34_binary_and_calendar_unparse() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        BinaryCalendarRep, BinaryNumberRep, CompiledElement, CompiledType, DfdlProp, LengthKind,
        LengthUnits, Representation, ResolvedProperties, TermKind,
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
    let run_p = |sch: &crate::schema::semantic::SemanticSchema, wire: &[u8]| -> crate::error::DFDLResult<InfosetDocument> {
        let mut br = crate::io::bitstream::BitReader::new(
            crate::io::SliceByteSource::new(wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(sch, &mut br).parse_document()
    };

    // 1. P1-26: Invalid calendarTimeZone on bcd / ibm4690Packed raises SchemaDefinition during parse.
    let mut p_bcd_bad_tz = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    p_bcd_bad_tz.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    p_bcd_bad_tz.calendar_mut().calendar_pattern_kind_explicit = true;
    p_bcd_bad_tz.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
    p_bcd_bad_tz.calendar_mut().calendar_time_zone_prop = Some(DfdlProp::Constant("Not/A_Zone".into()));
    {
        let mut b = SchemaBuilder::new();
        let root = b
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
                p_bcd_bad_tz.clone(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let err = run_p(&sch, &[0x20, 0x24, 0x05, 0x01]).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        let mut p_ibm_bad_tz = p_bcd_bad_tz;
        p_ibm_bad_tz.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Ibm4690Packed;
        let mut b2 = SchemaBuilder::new();
        let root2 = b2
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
                p_ibm_bad_tz,
            )
            .unwrap();
        b2.set_root(root2);
        let sch2 = b2.build_semantic().unwrap();
        let err2 = run_p(&sch2, &[0x20, 0x24, 0x05, 0x01]).unwrap_err();
        assert_eq!(err2.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 2. P1-29 & P1-30 on binary unparser.
    {
        let run_props_bin = |val: &DfdlValue, p: ResolvedProperties, st: DfdlSimpleType| -> DFDLResult<()> {
            let term = crate::schema::ir::CompiledTerm {
                id: crate::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(st),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(p),
            };
            let hir = crate::schema::ir::CompiledSchema::new_for_test(
                crate::schema::types::NodeId(0),
                alloc::vec![term],
                crate::expr::variables::VariableMap::new(),
            );
            let s = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);
            let mut bw2 = crate::io::bitstream::BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut e2 = UnparserEngine::new(&s, &mut bw2);
            let sterm = s.semantic_term(crate::schema::types::NodeId(0)).unwrap();
            e2.unparse_binary_value_with_plan(
                s.codec_plan(crate::schema::types::NodeId(0)),
                val,
                sterm,
                Some(st),
            )
        };

        // P1-29: lengthKind="pattern" disallowed for binary number & binary calendar unparse -> SDE.
        let p_pat_int = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_pat_int.clone(), DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        let mut p_pat_cal = p_pat_int;
        p_pat_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        p_pat_cal.calendar_mut().calendar_pattern_kind_explicit = true;
        p_pat_cal.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
        assert_eq!(
            run_props_bin(
                &DfdlValue::Date("2024-05-01".into()),
                p_pat_cal,
                DfdlSimpleType::Date,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-30: static invalid lengths -> SDE, dynamic runtime expression -> Unparse Error.
        let p_dec0 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(0),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        assert_eq!(
            run_props_bin(
                &DfdlValue::Decimal("0".into()),
                p_dec0,
                DfdlSimpleType::Decimal,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        let p_bcd7_static = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Bcd,
            length_kind: LengthKind::Explicit,
            length: Some(7),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_bcd7_static, DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        let p_bcd7_dyn = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Bcd,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bits,
            length_prop: Some(DfdlProp::expression("{ 7 }", crate::expr::parser::parse_expr("7").unwrap())),
            ..Default::default()
        };
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_bcd7_dyn, DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // 3. P2-16: Text calendar unparse passes props.in_scope_namespaces when evaluating dynamic calendarLanguage.
    {
        let mut b = SchemaBuilder::new();
        let lang_qname = QName::with_namespace("urn:test:cal", "lang", Some("p"));
        b.define_variable(
            lang_qname,
            DfdlSimpleType::String,
            Some(DfdlValue::String("en-US".into())),
        );
        let lang_expr = crate::expr::parser::parse_expr("$p:lang").unwrap();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            in_scope_namespaces: alloc::vec![("p".into(), "urn:test:cal".into())],
            ..Default::default()
        };
        props.calendar_mut().calendar_pattern_kind_explicit = true;
        props.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("MMMM yyyy".into()));
        props.calendar_mut().calendar_language_prop = Some(DfdlProp::expression("{ $p:lang }", lang_expr));
        let root = b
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
                props,
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let doc = InfosetElement::simple(QName::local("d"), ElementState::Value(DfdlValue::Date("2024-03-01".into())));
        let bytes = run_u(&sch, &InfosetDocument::with_root(doc)).unwrap();
        assert_eq!(bytes, b"March 2024");
    }
}


#[test]
fn test_wave_pu47_domain6_unparser() {
    use crate::encoding::EncodingKind;
    use crate::infoset::DfdlSimpleType;
    use crate::schema::ir::{
        CalendarCheckPolicy, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
        DfdlPropExpr, EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, NilKind,
        OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy,
        TextPadKind, Utf16Width,
    };
    use crate::types::QName;

    // 1. P1-26 & P1-27 & P1-31 & P1-33 & P2-16: measurement context, unparsed_start_bits forwarding,
    // implicit/hexBinary contentLength, valueLength empty escapeBlock & nil complex, placeholder.
    let mut sb = SchemaBuilder::new();
    let utf8_tag_expr = crate::expr::parse_expr("$utf8Tag").unwrap();
    let utf8_ovc_tag = sb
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
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(2),
                length_prop: Some(DfdlProp::Constant(2)),
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ $utf8Tag }".into(),
                    ast: utf8_tag_expr,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    sb.define_variable(QName::local("utf8Tag"), DfdlSimpleType::String, None);
    let hdr_el = sb
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                name: QName::local("hdr"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(4),
                length_prop: Some(DfdlProp::Constant(4)),
                ..Default::default()
            },
        )
        .unwrap();
    let body_clen_expr = crate::expr::parse_expr("dfdl:contentLength(../body, 'bytes')").unwrap();
    let outer_len = sb
        .add_term_with_props(
            QName::local("outerLen"),
            TermKind::Element(CompiledElement {
                name: QName::local("outerLen"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ dfdl:contentLength(../body, 'bytes') }".into(),
                    ast: body_clen_expr,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let hdr_len_ref = crate::expr::parse_expr("dfdl:contentLength(../../hdr, 'bytes')").unwrap();
    let inner_hdr_len = sb
        .add_term_with_props(
            QName::local("innerHdrLen"),
            TermKind::Element(CompiledElement {
                name: QName::local("innerHdrLen"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ dfdl:contentLength(../../hdr, 'bytes') }".into(),
                    ast: hdr_len_ref,
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let body_seq = sb
        .add_term(
            QName::local("bseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![inner_hdr_len, utf8_ovc_tag],
            }),
        )
        .unwrap();
    let body_el = sb
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                name: QName::local("body"),
                type_ir: CompiledType::Complex(body_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let tail_el = sb
        .add_term_with_props(
            QName::local("tail"),
            TermKind::Element(CompiledElement {
                name: QName::local("tail"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                set_variables_compiled: alloc::vec![(
                    QName::local("utf8Tag"),
                    Some(crate::expr::parse_expr("'€€'").unwrap()),
                    "{ '€€' }".into(),
                )],
                ..Default::default()
            },
        )
        .unwrap();
    let root_seq = sb
        .add_term(
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![hdr_el, outer_len, body_el, tail_el],
            }),
        )
        .unwrap();
    let root_el = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(root_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root_el);
    let sch = sb.build_semantic().unwrap();
    let mut r_el = InfosetElement::complex(QName::local("root"));
    r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("hdr"),
        ElementState::Value(DfdlValue::Int(7)),
    )))
    .unwrap();
    let mut b_inst = InfosetElement::complex(QName::local("body"));
    b_inst
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("innerHdrLen"),
            ElementState::NoValue,
        )))
        .unwrap();
    b_inst
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("tag"),
            ElementState::NoValue,
        )))
        .unwrap();
    r_el.try_add_child(InfosetNode::Element(b_inst)).unwrap();
    r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("tail"),
        ElementState::Value(DfdlValue::Int(9)),
    )))
    .unwrap();
    let doc = InfosetDocument::with_root(r_el);
    let mut bw = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch, &mut bw).unparse_document(&doc).unwrap();
    let out = bw.into_sink().into_vec();
    assert_eq!(out[4], 7);
    assert_eq!(out[5], 4);
    assert_eq!(&out[6..12], "€€".as_bytes());

    // P1-28 & P2-18: Dynamic Postfix separator suspension + hidden parsed array minOccurs=2.
    let mut sb_p = SchemaBuilder::new();
    let hidden_arr = sb_p
        .add_term_with_props(
            QName::local("h"),
            TermKind::Element(CompiledElement {
                name: QName::local("h"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 2,
                max_occurs: None,
                is_nillable: false,
                default_value: Some(DfdlValue::String("Z".into())),
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Parsed,
                is_hidden: true,
                ..Default::default()
            },
        )
        .unwrap();
    let sep_el = sb_p
        .add_term_with_props(
            QName::local("sep"),
            TermKind::Element(CompiledElement {
                name: QName::local("sep"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ ';' }".into(),
                    ast: crate::expr::parse_expr("';'").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let inner_seq = sb_p
        .add_term_with_props(
            QName::local("iseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![hidden_arr],
            }),
            ResolvedProperties {
                separator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: "{ sep }".into(),
                    ast: crate::expr::parse_expr("sep").unwrap(),
                }))),
                separator_position: SeparatorPosition::Postfix,
                separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                ..Default::default()
            },
        )
        .unwrap();
    let outer_seq = sb_p
        .add_term(
            QName::local("oseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![inner_seq, sep_el],
            }),
        )
        .unwrap();
    let root_p = sb_p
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
    sb_p.set_root(root_p);
    let sch_p = sb_p.build_semantic().unwrap();
    let mut bw_p = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_p, &mut bw_p)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::complex(QName::local("root"))))
        .unwrap();
    assert_eq!(bw_p.into_sink().into_vec(), b"Z;Z;;");

    // P2-15 / P0-6: Unparse date validation follows proleptic ISO-8601 / XSD 1.1 year numbering
    // consistently in both Strict and Lax (0000 and -0004 are leap; -0001, -0002, and -0000 are rejected).
    let mut strict_cal = ResolvedProperties::default();
    strict_cal.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Strict;
    let mut lax_cal = ResolvedProperties::default();
    lax_cal.calendar_mut().calendar_check_policy = CalendarCheckPolicy::Lax;
    assert!(validate_unparse_value(
        &DfdlValue::Date("0000-01-01".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_ok());
    assert!(validate_unparse_value(
        &DfdlValue::Date("0000-01-01".into()),
        &DfdlSimpleType::Date,
        &lax_cal,
        None
    )
    .is_ok());
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0004-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_ok());
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0001-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_err());
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0000-01-01".into()),
        &DfdlSimpleType::Date,
        &lax_cal,
        None
    )
    .is_err());
    assert!(validate_unparse_value(
        &DfdlValue::Date("-0002-02-29".into()),
        &DfdlSimpleType::Date,
        &strict_cal,
        None
    )
    .is_err());

    // P2-16: valueLength on Empty escapeBlock="always" string = 2 & nilled explicit complex = 0 (for %ES;).
    let mut sb_vl = SchemaBuilder::new();
    let mut esc_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    esc_props.escape_scheme = Some(Box::new(crate::schema::ir::CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        generate_escape_block: GenerateEscapeBlock::Always,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        ..Default::default()
    }));
    let esc_el = sb_vl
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
            esc_props,
        )
        .unwrap();
    let nil_child = sb_vl
        .add_term(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    let nil_seq = sb_vl
        .add_term(
            QName::local("nseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![nil_child],
            }),
        )
        .unwrap();
    let nil_cx = sb_vl
        .add_term_with_props(
            QName::local("nc"),
            TermKind::Element(CompiledElement {
                name: QName::local("nc"),
                type_ir: CompiledType::Complex(nil_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(5),
                length_prop: Some(DfdlProp::Constant(5)),
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some("%ES;".into()),
                fill_byte: 0x20,
                ..Default::default()
            },
        )
        .unwrap();
    let vl_seq = sb_vl
        .add_term(
            QName::local("vseq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![esc_el, nil_cx],
            }),
        )
        .unwrap();
    let vl_root = sb_vl
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(vl_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_vl.set_root(vl_root);
    let sch_vl = sb_vl.build_semantic().unwrap();
    let mut vl_r = InfosetElement::complex(QName::local("root"));
    vl_r.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("e"),
        ElementState::Empty,
    )))
    .unwrap();
    vl_r.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("nc"),
        ElementState::Nil,
    )))
    .unwrap();
    let vl_doc = InfosetDocument::with_root(vl_r);
    let root_path = crate::types::InfosetPath::parse("/root");
    let mut vl_ctx = crate::expr::eval::ExprContext::new(Some(&vl_doc), &root_path, &[]);
    vl_ctx.schema = Some(&sch_vl);
    assert_eq!(
        crate::expr::eval_expr(&crate::expr::parse_expr("dfdl:valueLength(e, 'bytes')").unwrap(), &mut vl_ctx).unwrap(),
        DfdlValue::Long(2)
    );
    assert_eq!(
        crate::expr::eval_expr(&crate::expr::parse_expr("dfdl:valueLength(nc, 'bytes')").unwrap(), &mut vl_ctx).unwrap(),
        DfdlValue::Long(0)
    );
    assert_eq!(
        crate::expr::eval_expr(&crate::expr::parse_expr("dfdl:contentLength(nc, 'bytes')").unwrap(), &mut vl_ctx).unwrap(),
        DfdlValue::Long(5)
    );
    let _ = (TextPadKind::None, Utf16Width::Fixed);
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
        let schema1 = b1.build_semantic().unwrap();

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
        let schema2 = b2.build_semantic().unwrap();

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
fn test_wave_pu36_domain1_unparser() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        AlignmentUnits, CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind,
        LengthUnits, PrefixLengthDescriptor, Representation, ResolvedProperties, TermKind,
    };
    use crate::types::QName;

    // 1. P0-1 (a): 3-bit MSBF prefix field + prefixed element with Packed8BitLsbf prefix -> RSDE on bitOrder switch.
    {
        let mut sb = SchemaBuilder::new();
        let bits3 = sb
            .add_term_with_props(
                QName::local("b3"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b3"),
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
                    alignment_units: AlignmentUnits::Bits,
                    alignment: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        let pfx_lsbf = PrefixLengthDescriptor {
            name: "pfx_lsbf".into(),
            representation: Representation::Text,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            encoding: Some(EncodingKind::Packed8BitLsbf),
            text_pad_kind: Some(crate::schema::ir::TextPadKind::None),
            ..Default::default()
        };
        let s = sb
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
                    encoding: EncodingKind::Packed8BitMsbf,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(Box::new(pfx_lsbf)),
                    alignment_units: AlignmentUnits::Bits,
                    alignment: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bits3, s],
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
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.children.push(crate::infoset::tree::InfosetNode::Element(
            InfosetElement::simple(QName::local("b3"), ElementState::Value(DfdlValue::UnsignedByte(5))),
        ));
        r_el.children.push(crate::infoset::tree::InfosetNode::Element(
            InfosetElement::simple(QName::local("s"), ElementState::Value(DfdlValue::String("abc".into()))),
        ));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = UnparserEngine::new(&sch, &mut bw).unparse_document(&doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 2. P0-1 (b): Byte-aligned prefixed element with Packed8BitReverse prefix -> inverted LSBF byte, round-trips.
    {
        let mut sb = SchemaBuilder::new();
        let pfx_rev = PrefixLengthDescriptor {
            name: "pfx_rev".into(),
            representation: Representation::Text,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            encoding: Some(EncodingKind::Packed8BitReverse),
            text_pad_kind: Some(crate::schema::ir::TextPadKind::None),
            ..Default::default()
        };
        let s = sb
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
                    prefix_length_type: Some(Box::new(pfx_rev)),
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(s);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String("xyz".into())),
        ));
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw).unparse_document(&doc).unwrap();
        bw.flush().unwrap();
        let wire = bw.into_sink().into_vec();
        assert_eq!(wire[0], 255u8 - b'3');
        assert_eq!(&wire[1..], b"xyz");
        let mut rd = crate::io::BitReader::new(
            crate::io::SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            parsed.root.unwrap().state,
            ElementState::Value(DfdlValue::String("xyz".into()))
        );
    }

    // 3. P1-5: Layer unparse sub-engine propagates sequence_depth, measuring_length, and suppress_stop_value_side_effects.
    {
        crate::kernel::layer::init_test_layers();
        let mut sb = SchemaBuilder::new();
        let a_expr = "{ ../../tail + 1 }";
        let a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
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
                    output_value_calc_prop: Some(DfdlProp::expression(
                        a_expr,
                        crate::expr::parse_expr(a_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut lseq_props = ResolvedProperties::default();
        lseq_props.ext_mut().layer = Some("stlOk1".into());
        let lseq = sb
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a],
                }),
                lseq_props,
            )
            .unwrap();
        let wrapped = sb
            .add_term_with_props(
                QName::local("wrapped"),
                TermKind::Element(CompiledElement {
                    name: QName::local("wrapped"),
                    type_ir: CompiledType::Complex(lseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let len_expr = "{ dfdl:contentLength(../wrapped, 'bytes') }";
        let len = sb
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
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
                    output_value_calc_prop: Some(DfdlProp::expression(
                        len_expr,
                        crate::expr::parse_expr(len_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let tail = sb
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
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
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len, wrapped, tail],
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
        let mut r_el = InfosetElement::complex(QName::local("root"));
        let mut w_el = InfosetElement::complex(QName::local("wrapped"));
        w_el.children
            .push(crate::infoset::tree::InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::NoValue,
            )));
        r_el.children
            .push(crate::infoset::tree::InfosetNode::Element(w_el));
        r_el.children.push(crate::infoset::tree::InfosetNode::Element(
            InfosetElement::simple(
                QName::local("tail"),
                ElementState::Value(DfdlValue::UnsignedShort(41)),
            ),
        ));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw).unparse_document(&doc).unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), alloc::vec![2, 0x00, 42, 0x00, 41]);
    }
}



#[test]
fn test_wave_pu18_domain1_unparser() {
    use crate::infoset::{DfdlSimpleType, InfosetNode};
    use crate::schema::ir::{
        AlignmentKind, DfdlProp, LengthKind, LengthUnits, NilKind, Representation,
    };
    use crate::schema::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, NodeId,
    };
    use crate::types::QName;

    fn add_child(parent: &mut InfosetElement, child: InfosetElement) {
        parent.try_add_child(InfosetNode::Element(child)).unwrap();
    }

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

    fn run_unparse(schema: &crate::schema::semantic::SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(schema, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok(w.into_sink().into_vec())
    }

    // P0-3a: Layered sequence inside parent sequence continues to subsequent sibling instead of returning early.
    {
        let mut b = SchemaBuilder::new();
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(2)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        let mut layer_props = ResolvedProperties {
            byte_order: ByteOrder::LittleEndian,
            ..Default::default()
        };
        layer_props.ext_mut().layer = Some("twoByteSwap".into());
        let lseq = b
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a],
                }),
                layer_props,
            )
            .unwrap();
        let z = make_elem(
            &mut b,
            "z",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![lseq, z],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(
            &mut r,
            InfosetElement::simple(QName::local("a"), ElementState::Value(DfdlValue::String("AB".into()))),
        );
        add_child(
            &mut r,
            InfosetElement::simple(QName::local("z"), ElementState::Value(DfdlValue::String("Z".into()))),
        );
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(&out, b"BAZ");
    }

    // P0-3b: Zero-branch Choice in a sequence does not skip following siblings or trailing framing.
    {
        let mut b = SchemaBuilder::new();
        let ch = b
            .add_term_with_props(
                QName::local("empty_choice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let z = make_elem(
            &mut b,
            "z",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        );
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ch, z],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(
            &mut r,
            InfosetElement::simple(QName::local("z"), ElementState::Value(DfdlValue::String("Z".into()))),
        );
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(&out, b"Z");
    }

    // P1-3: Manual MTA on delimiter unparsing at bit offset 1 returns Unparse error.
    {
        let mut b = SchemaBuilder::new();
        let hdr = make_elem(
            &mut b,
            "hdr",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                ..Default::default()
            },
        );
        let txt = make_elem(
            &mut b,
            "txt",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            false,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: crate::encoding::EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(DfdlProp::Constant("[".into())),
                alignment_kind: AlignmentKind::Manual,
                ..Default::default()
            },
        );
        let pseq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hdr, txt],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(pseq),
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        add_child(
            &mut r,
            InfosetElement::simple(QName::local("hdr"), ElementState::Value(DfdlValue::UnsignedByte(1))),
        );
        add_child(
            &mut r,
            InfosetElement::simple(QName::local("txt"), ElementState::Value(DfdlValue::String("A".into()))),
        );
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // P1-4: unparse_nil_payload honors encodingErrorPolicy="error" on unencodable nilValue.
    {
        let mut b = SchemaBuilder::new();
        let nil_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Ascii,
            encoding_error_policy_error: true,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(1)),
            length_units: LengthUnits::Characters,
            nil_kind: NilKind::LiteralValue,
            nil_value_prop: Some(DfdlProp::Constant("€".into())),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            true,
            nil_props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }
}

#[test]
fn test_unparse_binary_bcd_time_precompiled_and_fallback_patterns() {
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use crate::io::bitstream::BitWriter;
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        BinaryCalendarRep, CompiledCalendarPattern, CompiledElement, CompiledType, DfdlProp,
        LengthKind, LengthUnits, Representation, ResolvedProperties, TermKind,
    };
    use crate::types::QName;

    let make_bcd_time_schema = |pat: &str, precompiled: Option<CompiledCalendarPattern>| {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        let cal = props.calendar_mut();
        cal.calendar_pattern_kind_explicit = true;
        cal.calendar_pattern_prop = Some(DfdlProp::Constant(String::from(pat)));
        cal.compiled_calendar_pattern = precompiled;
        cal.binary_calendar_rep = BinaryCalendarRep::Bcd;
        let elem = CompiledElement {
            name: QName::local("t"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Time),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root = b
            .add_term_with_props(QName::local("t"), TermKind::Element(elem), props)
            .unwrap();
        b.set_root(root);
        b.build_semantic().unwrap()
    };

    let unparse_bytes = |sch: &crate::schema::semantic::SemanticSchema, doc: &InfosetDocument| {
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(sch, &mut writer);
        unparser.unparse_document(doc)?;
        writer.flush()?;
        Ok::<_, crate::error::DFDLError>(writer.into_sink().into_vec())
    };

    // 1. Precompiled valid BCD xs:time pattern ("hhmmss")
    let compiled_ok = CompiledCalendarPattern::compile("hhmmss", None).unwrap();
    let sch_pre = make_bcd_time_schema("hhmmss", Some(compiled_ok));
    let doc_ok = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time(String::from("01:02:03"))),
    ));
    assert_eq!(unparse_bytes(&sch_pre, &doc_ok).unwrap(), alloc::vec![0x01, 0x02, 0x03]);

    // 2. Fallback (no precompiled pattern) valid BCD xs:time pattern ("hhmmss")
    let sch_fb = make_bcd_time_schema("hhmmss", None);
    assert_eq!(unparse_bytes(&sch_fb, &doc_ok).unwrap(), alloc::vec![0x01, 0x02, 0x03]);

    // 3. Precompiled pattern invalid for xs:time ("yyyyHH" contains date symbol 'y') -> SchemaDefinition error
    let compiled_bad_type = CompiledCalendarPattern::compile("yyyyHH", None).unwrap();
    let sch_bad_pre = make_bcd_time_schema("yyyyHH", Some(compiled_bad_type));
    let err_pre = unparse_bytes(&sch_bad_pre, &doc_ok).unwrap_err();
    assert_eq!(err_pre.kind, DFDLErrorKind::SchemaDefinition);

    // 4. Precompiled pattern with non-digit literal token ("hh-mm-ss") -> SchemaDefinition error
    let compiled_lit = CompiledCalendarPattern::compile("hh-mm-ss", None).unwrap();
    let sch_lit_pre = make_bcd_time_schema("hh-mm-ss", Some(compiled_lit));
    let err_lit = unparse_bytes(&sch_lit_pre, &doc_ok).unwrap_err();
    assert_eq!(err_lit.kind, DFDLErrorKind::SchemaDefinition);

    // 5. Fallback invalid pattern -> SchemaDefinition error
    let sch_bad_fb = make_bcd_time_schema("yyyy-MM-dd", None);
    let err_fb = unparse_bytes(&sch_bad_fb, &doc_ok).unwrap_err();
    assert_eq!(err_fb.kind, DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_try_current_infoset_path_key_parity() {
    use alloc::borrow::Cow;
    use crate::io::{bitstream::BitWriter, sink::VecByteSink, traits::{BitOrder, ByteOrder}};
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use crate::types::{InfosetPath, QName};

    let mut b = SchemaBuilder::new();
    let r = b
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b.set_root(r);
    let sch = b.build_semantic().unwrap();
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = UnparserEngine::new(&sch, &mut writer);

    // 1. Empty root path -> "/"
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );

    // 2. Unprefixed, Clark-namespaced, and indexed path steps
    engine.path_stack.push(("root", None, None));
    engine
        .path_stack
        .push(("item", Some(Cow::Borrowed("urn:demo")), Some(3)));
    engine.path_stack.push(("leaf", None, Some(1)));
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );

    // 3. Non-empty base_path (relative & absolute)
    engine.base_path = InfosetPath::parse("/envelope[1]");
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );
    engine.base_path = InfosetPath::parse("rel/..[2]");
    assert_eq!(
        engine.try_current_infoset_path_key().unwrap(),
        alloc::format!("{}", engine.try_current_infoset_path().unwrap())
    );
}

#[test]
fn test_bcd_hhmmss_parse_and_unparse_fast_path_parity() {
    use crate::infoset::{DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement};
    use crate::io::{
        bitstream::{BitReader, BitWriter},
        sink::VecByteSink,
        source::SliceByteSource,
        traits::{BitOrder, ByteOrder},
    };
    use crate::kernel::ParserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        BinaryCalendarRep, CalendarCheckPolicy, CompiledElement, CompiledType, DfdlProp,
        LengthKind, LengthUnits, Representation, ResolvedProperties, TermKind,
    };
    use crate::types::QName;

    let make_schema = |pat: &str, tz: Option<&str>, policy: CalendarCheckPolicy| {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        let cal = props.calendar_mut();
        cal.calendar_pattern_kind_explicit = true;
        cal.calendar_pattern_prop = Some(DfdlProp::Constant(String::from(pat)));
        cal.binary_calendar_rep = BinaryCalendarRep::Bcd;
        cal.calendar_check_policy = policy;
        if let Some(z) = tz {
            cal.calendar_time_zone_prop = Some(DfdlProp::Constant(String::from(z)));
        }
        let root = b
            .add_term_with_props(
                QName::local("t"),
                TermKind::Element(CompiledElement {
                    name: QName::local("t"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Time),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(root);
        b.build_semantic().unwrap()
    };

    // HHmmss roundtrip across edge hours 00:00:00, 01:02:03, 12:00:00, 13:05:09, 23:59:59.
    let sch_24 = make_schema("HHmmss", Some("UTC"), CalendarCheckPolicy::Strict);
    for (wire, expected_iso) in [
        ([0x00u8, 0x00, 0x00], "00:00:00"),
        ([0x01, 0x02, 0x03], "01:02:03"),
        ([0x12, 0x00, 0x00], "12:00:00"),
        ([0x13, 0x05, 0x09], "13:05:09"),
        ([0x23, 0x59, 0x59], "23:59:59"),
    ] {
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch_24, &mut r).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().map(|e| &e.state),
            Some(&ElementState::Value(DfdlValue::Time(String::from(expected_iso))))
        );
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_24, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), wire);
    }

    // hhmmss parse (12 -> 00, 01 -> 01) and unparse (00 -> 12, 13 -> 01).
    let sch_12 = make_schema("hhmmss", Some("UTC"), CalendarCheckPolicy::Strict);
    for (wire, expected_iso, expected_reunparse) in [
        ([0x12u8, 0x00, 0x00], "00:00:00", [0x12u8, 0x00, 0x00]),
        ([0x01, 0x02, 0x03], "01:02:03", [0x01, 0x02, 0x03]),
    ] {
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch_12, &mut r).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().map(|e| &e.state),
            Some(&ElementState::Value(DfdlValue::Time(String::from(expected_iso))))
        );
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_12, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), expected_reunparse);
    }
    // 13:05:09 unparses as 010509 under hhmmss, matching general calendar formatter.
    let doc_pm = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time(String::from("13:05:09"))),
    ));
    let mut w_pm = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_12, &mut w_pm).unparse_document(&doc_pm).unwrap();
    assert_eq!(w_pm.into_sink().into_vec(), [0x01, 0x05, 0x09]);

    // Out-of-range digits (e.g. 99:00:00) cleanly fail in Strict, roll over in Lax, and 24:00:00 unparses via fallback.
    let mut r_bad = BitReader::new(
        SliceByteSource::new(&[0x99, 0x00, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(ParserEngine::new(&sch_24, &mut r_bad).parse_document().is_err());

    let sch_lax = make_schema("HHmmss", Some("UTC"), CalendarCheckPolicy::Lax);
    let mut r_lax = BitReader::new(
        SliceByteSource::new(&[0x99, 0x00, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_lax = ParserEngine::new(&sch_lax, &mut r_lax).parse_document().unwrap();
    assert_eq!(
        doc_lax.root.as_ref().map(|e| &e.state),
        Some(&ElementState::Value(DfdlValue::Time(String::from("03:00:00"))))
    );
    let doc_24 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time(String::from("24:00:00"))),
    ));
    let mut w_24 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_24, &mut w_24).unparse_document(&doc_24).unwrap();
    assert_eq!(w_24.into_sink().into_vec(), [0x00, 0x00, 0x00]);
}



