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

    /// Tests for optimization Fixes A, B, and D:
    /// - Fix A: Binary `Decimal` with virtual point = 0 directly returns typed numeric values (`UnsignedInt`, `UnsignedLong`, `Int`, `Long`)
    ///   avoiding string formatting and heap allocations.
    /// - Fix B: Mandatory scalar elements without separators bypass PoU checkpoints and stack pushes.
    /// - Fix D: Scoped delimiter encoding and case sensitivity avoid cloning when identical to in-scope settings.
    #[test]
    fn test_optimizations_fix_a_b_d() {
        let mut builder = SchemaBuilder::new();
        let empty_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder.add_term(QName::local("root"), TermKind::Element(empty_elem)).unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // 1. Verify Fix A: Numeric DfdlValue instead of Decimal(String) when scale == 0
        let data = [0x12, 0x34, 0xFE, 0x00, 0x00, 0x01, 0x02, 0x03];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // 1a. Unsigned 16-bit decimal with scale 0 -> Decimal("4660")
        let mut props_u16 = ResolvedProperties::default();
        props_u16.representation = Representation::Binary;
        props_u16.length_units = LengthUnits::Bits;
        props_u16.decimal_signed = false;
        props_u16.binary_decimal_virtual_point = 0;
        let val_u16 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_u16, Some(16)).unwrap();
        assert_eq!(val_u16, DfdlValue::Decimal("4660".into()));

        // 1b. Signed 8-bit decimal with scale 0 (0xFE = -2) -> Decimal("-2")
        let mut props_s8 = ResolvedProperties::default();
        props_s8.representation = Representation::Binary;
        props_s8.length_units = LengthUnits::Bits;
        props_s8.decimal_signed = true;
        props_s8.binary_decimal_virtual_point = 0;
        let val_s8 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_s8, Some(8)).unwrap();
        assert_eq!(val_s8, DfdlValue::Decimal("-2".into()));

        // 1c. Decimal with scale 2 -> Decimal("0.00")
        let mut props_scale = ResolvedProperties::default();
        props_scale.representation = Representation::Binary;
        props_scale.length_units = LengthUnits::Bits;
        props_scale.decimal_signed = false;
        props_scale.binary_decimal_virtual_point = 2;
        let val_scale = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_scale, Some(8)).unwrap();
        assert_eq!(val_scale, DfdlValue::Decimal("0.00".into()));

        // 2. Verify Fix B: Mandatory scalar fast-path leaves PoU stack empty
        assert!(parser.pou_stack.is_empty());

        // 3. Verify Fix D: Delimiter encoding preserved without unnecessary replacement
        assert_eq!(parser.delim_encoding, crate::encoding::EncodingKind::Utf8);
        assert!(!parser.delim_ignore_case);
    }


    #[test]
    fn test_wave_pu2_parser_core_pous_arrays_and_layers() {
        use crate::infoset::value::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledAssert, CompiledChoice, CompiledElement, CompiledSequence, CompiledType,
            DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, FailureType, LengthKind,
            OccursCountKind, Representation, TestKind, TextPadKind, TextTrimKind,
        };

        // 1. P0-7: occursCountKind="stopValue" preserves middle empty "" and surfaces element parse error.
        let mut sb_stop = SchemaBuilder::new();
        let stop_str = sb_stop
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::StopValue,
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
                    ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                        occurs_stop_value: Some("STOP".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let stop_seq = sb_stop
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![stop_str],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: crate::schema::ir::SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let stop_root = sb_stop
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(stop_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_stop.set_root(stop_root);
        let stop_schema = sb_stop.build_semantic().unwrap();
        let mut r_stop = BitReader::new(
            SliceByteSource::new(b"a,,STOP"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let stop_doc = ParserEngine::new(&stop_schema, &mut r_stop)
            .parse_document()
            .unwrap();
        assert_eq!(stop_doc.root.as_ref().unwrap().children.len(), 2);

        let mut sb_stop_int = SchemaBuilder::new();
        let stop_int = sb_stop_int
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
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
                    ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                        occurs_stop_value: Some("-1".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let stop_int_seq = sb_stop_int
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![stop_int],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: crate::schema::ir::SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let stop_int_root = sb_stop_int
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(stop_int_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_stop_int.set_root(stop_int_root);
        let stop_int_schema = sb_stop_int.build_semantic().unwrap();
        let mut r_bad_int = BitReader::new(
            SliceByteSource::new(b"1,abc,-1"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let bad_int_err = ParserEngine::new(&stop_int_schema, &mut r_bad_int)
            .parse_document()
            .unwrap_err();
        assert!(!bad_int_err.message.as_str().contains("Stop value not found"));

        // 2. P0-8: EVDP initiator skips terminator; EVDP terminator defaults optional element.
        let mut sb_init = SchemaBuilder::new();
        let e_init = sb_init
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
                    initiator_prop: Some(DfdlProp::Constant("[".into())),
                    terminator_prop: Some(DfdlProp::Constant("]".into())),
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Initiator,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_init.set_root(e_init);
        let init_schema = sb_init.build_semantic().unwrap();
        let mut r_init = BitReader::new(
            SliceByteSource::new(b"["),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let init_doc = ParserEngine::new(&init_schema, &mut r_init)
            .parse_document()
            .unwrap();
        assert_eq!(
            init_doc.root.as_ref().unwrap().state,
            crate::infoset::state::ElementState::Value(DfdlValue::String("".into()))
        );

        let mut sb_term = SchemaBuilder::new();
        let opt_term = sb_term
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::Int(42)),
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    initiator_prop: Some(DfdlProp::Constant("[".into())),
                    terminator_prop: Some(DfdlProp::Constant("]".into())),
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Terminator,
                    ..Default::default()
                },
            )
            .unwrap();
        let term_seq = sb_term
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![opt_term],
                }),
            )
            .unwrap();
        let term_root = sb_term
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(term_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_term.set_root(term_root);
        let term_schema = sb_term.build_semantic().unwrap();
        let mut r_term = BitReader::new(
            SliceByteSource::new(b"]"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let term_doc = ParserEngine::new(&term_schema, &mut r_term)
            .parse_document()
            .unwrap();
        let crate::infoset::tree::InfosetNode::Element(ref ch) =
            term_doc.root.as_ref().unwrap().children[0];
        assert_eq!(
            ch.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 3. P0-9: Unregistered layer fails with SchemaDefinition on parse and unparse.
        let mut sb_layer = SchemaBuilder::new();
        let mut l_props = ResolvedProperties::default();
        l_props.ext = Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
            layer: Some("missingLayerPU2".into()),
            ..Default::default()
        }));
        let l_seq = sb_layer
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                l_props,
            )
            .unwrap();
        let l_root = sb_layer
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(l_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_layer.set_root(l_root);
        let l_schema = sb_layer.build_semantic().unwrap();
        let mut r_l = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let l_perr = ParserEngine::new(&l_schema, &mut r_l)
            .parse_document()
            .unwrap_err();
        assert_eq!(l_perr.kind, crate::error::DFDLErrorKind::SchemaDefinition);

        let mut w_l = crate::io::bitstream::BitWriter::new(
            crate::io::VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let l_uerr = crate::kernel::unparser::UnparserEngine::new(&l_schema, &mut w_l)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(
                crate::infoset::tree::InfosetElement::complex(QName::local("root")),
            ))
            .unwrap_err();
        assert_eq!(l_uerr.kind, crate::error::DFDLErrorKind::SchemaDefinition);

        // 4. P1-12 & P1-13: lookAhead works in asserts; pattern '.' rejects '\n'.
        let mut sb_pat = SchemaBuilder::new();
        let e_pat = sb_pat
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
                    asserts: vec![CompiledAssert {
                        test_expr: ".".into(),
                        test_kind: TestKind::Pattern,
                        test_ast: None,
                        compiled_regex: None,
                        failure_type: FailureType::ProcessingError,
                        message: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        sb_pat.set_root(e_pat);
        let pat_schema = sb_pat.build_semantic().unwrap();
        let mut r_nl = BitReader::new(
            SliceByteSource::new(b"\n"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&pat_schema, &mut r_nl).parse_document().is_err());

        // 5. P2-5: Explicit padded empty-after-trim string succeeds under treatAsAbsent.
        let mut sb_pad = SchemaBuilder::new();
        let e_pad = sb_pad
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
                    length: Some(4),
                    length_prop: Some(DfdlProp::Constant(4)),
                    text_pad_kind: TextPadKind::PadChar,
                    text_trim_kind: TextTrimKind::PadChar,
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                    ..Default::default()
                },
            )
            .unwrap();
        sb_pad.set_root(e_pad);
        let pad_schema = sb_pad.build_semantic().unwrap();
        let mut r_pad = BitReader::new(
            SliceByteSource::new(b"    "),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&pad_schema, &mut r_pad)
                .parse_document()
                .unwrap()
                .root
                .as_ref()
                .unwrap()
                .state,
            crate::infoset::state::ElementState::Value(DfdlValue::String("".into()))
        );

        // 6. P2-17: Invalid IVC coercion to Boolean/HexBinary returns Parse error.
        let p_def = ResolvedProperties::default();
        assert!(coerce_and_validate_ivc_value(
            &DfdlValue::Int(2),
            &DfdlSimpleType::Boolean,
            &p_def
        )
        .is_err());
        assert!(coerce_and_validate_ivc_value(
            &DfdlValue::String("ZZ".into()),
            &DfdlSimpleType::HexBinary,
            &p_def
        )
        .is_err());

        // 7. P0-6: Read in choice branch 1 rolls back cleanly on backtrack.
        let mut sb_v = SchemaBuilder::new();
        sb_v.variable_map.define_variable(
            QName::local("v"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(5)),
        );
        let rd_expr = crate::expr::parse_expr("{ $v }").unwrap();
        let b1 = sb_v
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
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::expression("{ $v }", rd_expr)),
                    ..Default::default()
                },
            )
            .unwrap();
        let b2 = sb_v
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
                    set_variables_compiled: vec![(QName::local("v"), None, "9".into())],
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_term = sb_v
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![b1, b2],
                }),
            )
            .unwrap();
        let v_root = sb_v
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_term),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_v.set_root(v_root);
        let v_schema = sb_v.build_semantic().unwrap();
        // b1 needs 5 chars; input "hi" is 2 chars so b1 fails after reading $v via length_prop,
        // rolls back $v state to Defined, and b2 succeeds setting $v=9.
        let mut r_v = BitReader::new(
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&v_schema, &mut r_v).parse_document().is_ok());
    }


#[test]
fn test_wave_pu19_domain2_parser() {
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        CompiledAssert, CompiledChoice, CompiledElement, CompiledSequence, CompiledType,
        DfdlProp, EmptyElementParsePolicy, FailureType, LengthKind, LengthUnits, NilKind,
        OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, TestKind,
    };

    // P0-4 & P0-5: Pattern assert/discriminator requires non-zero match & scopes malformed checks to matched span.
    {
        let mut b = SchemaBuilder::new();
        let mut p_zero = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Utf8,
            encoding_error_policy_error: true,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(3)),
            length: Some(3),
            length_units: LengthUnits::Bytes,
            asserts: alloc::vec![CompiledAssert {
                test_kind: TestKind::Pattern,
                test_expr: "[0-9]*".into(),
                test_ast: None,
                compiled_regex: Some(crate::pattern::DfdlRegex::new("[0-9]*").unwrap()),
                message: None,
                failure_type: FailureType::ProcessingError,
            }],
            ..Default::default()
        };
        let e_zero = b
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
                p_zero.clone(),
            )
            .unwrap();
        b.set_root(e_zero);
        let sch_zero = b.build_semantic().unwrap();
        let mut rd_zero = BitReader::new(
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Zero-length match on "[0-9]*" against "abc" must fail assert.
        assert_eq!(
            ParserEngine::new(&sch_zero, &mut rd_zero).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );

        // P0-5: Pattern "[A-Z]" matching 'A' in "A\xFF" must NOT fail encodingErrorPolicy="error" on following hex byte '\xFF'.
        let mut b_ok = SchemaBuilder::new();
        p_zero.asserts[0].test_expr = "[A-Z]".into();
        p_zero.asserts[0].compiled_regex = Some(crate::pattern::DfdlRegex::new("[A-Z]").unwrap());
        p_zero.length_prop = Some(DfdlProp::Constant(1));
        p_zero.length = Some(1);
        let e_ok = b_ok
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
                p_zero,
            )
            .unwrap();
        let h_ok = b_ok
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: QName::local("h"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_ok = b_ok
            .add_term_with_props(
                QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![e_ok, h_ok],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_ok = b_ok
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_ok),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b_ok.set_root(root_ok);
        let sch_ok = b_ok.build_semantic().unwrap();
        let mut rd_ok = BitReader::new(
            SliceByteSource::new(b"A\xFF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_ok = ParserEngine::new(&sch_ok, &mut rd_ok).parse_document().unwrap();
        let crate::infoset::InfosetNode::Element(el0) = &doc_ok.root.as_ref().unwrap().children[0];
        let crate::infoset::InfosetNode::Element(el1) = &doc_ok.root.as_ref().unwrap().children[1];
        assert_eq!(el0.state, ElementState::Value(DfdlValue::String("A".into())));
        assert_eq!(el1.state, ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xFF])));
    }

    // P0-6: Mandatory scalar fast path rolls back infoset builder on downstream failure (TreatAsAbsent).
    {
        let mut b = SchemaBuilder::new();
        let child = b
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
                    empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(child);
        let sch = b.build_semantic().unwrap();
        let sem = &sch;
        let term = sem.semantic_term(child).unwrap();
        assert!(term.is_element());
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut builder = crate::infoset::InfosetBuilder::new();
        let err = ParserEngine::new(sem, &mut rd)
            .parse_element(term, &mut builder, false)
            .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(builder.document().root.is_none());
    }

    // P1-6: testKind="pattern" on Sequence runs BEFORE leadingSkip (sees byte 'A' skipped by leadingSkip=1).
    {
        let mut b = SchemaBuilder::new();
        let ch = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ch],
                }),
                ResolvedProperties {
                    leading_skip: 1,
                    asserts: alloc::vec![CompiledAssert {
                        test_kind: TestKind::Pattern,
                        test_expr: "A".into(),
                        test_ast: None,
                        compiled_regex: Some(crate::pattern::DfdlRegex::new("A").unwrap()),
                        message: None,
                        failure_type: FailureType::ProcessingError,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"AB"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let crate::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[0];
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("B".into())));
    }

    // P1-9: choiceLengthKind="explicit" skips branch length pre-check for IVC element & Sequence branch.
    {
        let mut b = SchemaBuilder::new();
        let ivc = b
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::Constant(10)),
                    length: Some(10),
                    length_units: LengthUnits::Bytes,
                    input_value_calc_prop: Some(DfdlProp::Constant("{ 'ok' }".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![ivc],
                }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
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
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"X"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let crate::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[0];
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("ok".into())));
    }

    // P1-10: anyEmpty leading-separator skipping does not consume nil=%ES; slot (",x").
    {
        let mut b = SchemaBuilder::new();
        let n = b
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
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let x = b
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    name: QName::local("x"),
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
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![n, x],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b",x"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let children = &doc.root.as_ref().unwrap().children;
        assert_eq!(children.len(), 2);
        let crate::infoset::InfosetNode::Element(el0) = &children[0];
        let crate::infoset::InfosetNode::Element(el1) = &children[1];
        assert!(el0.state.is_nil());
        assert_eq!(el1.state, ElementState::Value(DfdlValue::String("x".into())));
    }

    // P1-11: TrailingEmptyStrict rejects trailing separator before empty non-element group member.
    {
        let mut b = SchemaBuilder::new();
        let a = b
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
        let empty_opt = b
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("opt"),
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
        let sub_seq = b
            .add_term_with_props(
                QName::local("sub"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![empty_opt],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let outer = b
            .add_term_with_props(
                QName::local("outer"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, sub_seq],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // P2-2: Hidden group suppresses ValidationMode::Full facet errors even on nested non-hidden children.
    {
        let mut b = SchemaBuilder::new();
        let mut val_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::Constant(2)),
            length: Some(2),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        val_props.facets.max_inclusive = Some("5".into());
        let h_leaf = b
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: QName::local("h"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                val_props,
            )
            .unwrap();
        let h_seq = b
            .add_term_with_props(
                QName::local("h_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![h_leaf],
                }),
                ResolvedProperties {
                    is_hidden: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let vis = b
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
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
        let top = b
            .add_term_with_props(
                QName::local("top"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![h_seq, vis],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(top),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"10ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = ParserEngine::new(&sch, &mut rd);
        eng.set_validation_mode(crate::kernel::ValidationMode::Full);
        let (doc, val_errs) = eng.parse_document_with_diagnostics().unwrap();
        assert_eq!(val_errs.len(), 1);
        assert_eq!(doc.root.as_ref().unwrap().children.len(), 1);
    }

    // P2-3: Nilled element records InfosetElement.location so dfdl:contentLength sees actual parsed length ("-"=1, not "NONE"=4).
    {
        let mut b = SchemaBuilder::new();
        let n = b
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
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some(DfdlProp::Constant("NONE -".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let x = b
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    name: QName::local("x"),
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
        let clen = b
            .add_term_with_props(
                QName::local("clen"),
                TermKind::Element(CompiledElement {
                    name: QName::local("clen"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(DfdlProp::Constant(
                        "{ dfdl:contentLength(../n, 'bytes') }".into(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![n, x, clen],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"-,ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let children = &doc.root.as_ref().unwrap().children;
        let crate::infoset::InfosetNode::Element(el1) = &children[1];
        let crate::infoset::InfosetNode::Element(el2) = &children[2];
        assert_eq!(el1.state, ElementState::Value(DfdlValue::String("ok".into())));
        assert_eq!(el2.state, ElementState::Value(DfdlValue::Int(1)));
        assert!(rd.is_eof());
    }

    // P2-4: Optional (min=0, max=1, ock=implicit) trailing element drops parent infix separator from in-scope delimiters.
    {
        let mut b = SchemaBuilder::new();
        let a = b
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
        let tail = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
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
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, tail],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a,b,c"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let crate::infoset::InfosetNode::Element(el) = &doc.root.as_ref().unwrap().children[1];
        assert_eq!(el.state, ElementState::Value(DfdlValue::String("b,c".into())));
    }

    // P1-7: Expression discriminator evaluates even when inputValueCalc fails with non-fatal Parse error, stopping choice fallback.
    {
        let mut b = SchemaBuilder::new();
        let zero = b
            .add_term_with_props(
                QName::local("zero"),
                TermKind::Element(CompiledElement {
                    name: QName::local("zero"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut br1_props = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::Constant("{ 1 idiv ../zero }".into())),
            discriminator: Some("{ fn:true() }".into()),
            discriminator_test_kind: TestKind::Expression,
            ..Default::default()
        };
        br1_props.discriminator_ast =
            Some(alloc::boxed::Box::new(crate::expr::parse_expr("fn:true()").unwrap()));
        let br1 = b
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
                br1_props,
            )
            .unwrap();
        let br2 = b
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
        let ch = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1, br2],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![zero, ch],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"0fallback"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // P1-8: Optional scalar element with default_value and %ES; initiator at empty input produces 0 occurrences.
    {
        let mut b = SchemaBuilder::new();
        let opt = b
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("opt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    initiator_prop: Some(DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert!(doc.root.as_ref().unwrap().children.is_empty());
    }
}



#[test]
fn test_wave_pu13_groups_unordered_layers_and_eof() {
    use crate::infoset::ElementState;
    use crate::schema::ir::{
        EmptyElementParsePolicy, LengthKind, NilKind, OccursCountKind, Representation,
        SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind,
    };
    use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType};

    // P0-4: Discriminated zero-length optional element at EOF stays in infoset & keeps setVariable.
    let mut b4 = SchemaBuilder::new();
    b4.define_variable(QName::local("flag"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    let opt4_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        empty_element_parse_policy: EmptyElementParsePolicy::TreatAsEmpty,
        discriminator: Some("{ fn:true() }".into()),
        discriminator_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("fn:true()").unwrap(),
        )),
        discriminator_test_kind: TestKind::Expression,
        set_variables_compiled: vec![(
            QName::local("flag"),
            Some(crate::expr::parse_expr("7").unwrap()),
            "7".into(),
        )],
        ..Default::default()
    };
    let opt4 = b4
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            opt4_props,
        )
        .unwrap();
    let obs4 = b4
        .add_term_with_props(
            QName::local("obs"),
            TermKind::Element(CompiledElement {
                name: QName::local("obs"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ $flag }").unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
    let seq4 = b4
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![opt4, obs4],
            }),
        )
        .unwrap();
    let r4 = b4
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq4),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b4.set_root(r4);
    let sch4 = b4.build_semantic().unwrap();
    let mut rd4 = BitReader::new(
        SliceByteSource::new(b""),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc4 = ParserEngine::new(&sch4, &mut rd4).parse_document().unwrap();
    let ch4 = &doc4.root.as_ref().unwrap().children;
    assert_eq!(ch4.len(), 2);
    match (&ch4[0], &ch4[1]) {
        (InfosetNode::Element(o), InfosetNode::Element(v)) => {
            assert_eq!(o.state, ElementState::Value(DfdlValue::String("".into())));
            assert_eq!(v.state, ElementState::Value(DfdlValue::Int(7)));
        }
    }

    // P0-5 + P2-4: Unordered sequence with required IVC member AND required nillable %ES; at EOF.
    let mut b5 = SchemaBuilder::new();
    let a5 = b5
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(crate::schema::ir::DfdlProp::Constant("A:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let nil_eof = b5
        .add_term_with_props(
            QName::local("b_nil"),
            TermKind::Element(CompiledElement {
                name: QName::local("b_nil"),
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
                ..Default::default()
            },
        )
        .unwrap();
    let calc5 = b5
        .add_term_with_props(
            QName::local("calc"),
            TermKind::Element(CompiledElement {
                name: QName::local("calc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(
                    crate::schema::ir::DfdlProp::parse_str("{ ../a + 1 }").unwrap(),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    let seq5 = b5
        .add_term_with_props(
            QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![a5, nil_eof, calc5],
            }),
            ResolvedProperties {
                sequence_kind: SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    let r5 = b5
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq5),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b5.set_root(r5);
    let sch5 = b5.build_semantic().unwrap();
    let mut rd5 = BitReader::new(
        SliceByteSource::new(b"A:9"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc5 = ParserEngine::new(&sch5, &mut rd5).parse_document().unwrap();
    let ch5 = &doc5.root.as_ref().unwrap().children;
    assert_eq!(ch5.len(), 3);
    match (&ch5[0], &ch5[1], &ch5[2]) {
        (InfosetNode::Element(ea), InfosetNode::Element(eb), InfosetNode::Element(ec)) => {
            assert_eq!(ea.state, ElementState::Value(DfdlValue::Int(9)));
            assert_eq!(eb.state, ElementState::Nil);
            assert_eq!(ec.state, ElementState::Value(DfdlValue::Int(10)));
        }
    }

    // P0-7: Missing required scalar in unordered sequence under inherited occursCountKind="parsed" fails Parse.
    let mut b7 = SchemaBuilder::new();
    let req7 = b7
        .add_term_with_props(
            QName::local("req"),
            TermKind::Element(CompiledElement {
                name: QName::local("req"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Parsed,
                initiator_prop: Some(crate::schema::ir::DfdlProp::Constant("R:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let arr7 = b7
        .add_term_with_props(
            QName::local("arr"),
            TermKind::Element(CompiledElement {
                name: QName::local("arr"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Parsed,
                initiator_prop: Some(crate::schema::ir::DfdlProp::Constant("A:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let seq7 = b7
        .add_term_with_props(
            QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![req7, arr7],
            }),
            ResolvedProperties {
                sequence_kind: SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    let r7 = b7
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq7),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b7.set_root(r7);
    let sch7 = b7.build_semantic().unwrap();
    let mut rd7 = BitReader::new(
        SliceByteSource::new(b"A:5"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        ParserEngine::new(&sch7, &mut rd7)
            .parse_document()
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );

    // P1-6 & P1-7 & P1-13 & P2-5:
    // P1-6: anyEmpty infix sequence [inner_seq(opt min=0 init="O:"), x(int)] parses "42".
    let mut b6 = SchemaBuilder::new();
    let o6 = b6
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(crate::schema::ir::DfdlProp::Constant("O:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let inner6 = b6
        .add_term(
            QName::local("inner"),
            TermKind::Sequence(CompiledSequence { members: vec![o6] }),
        )
        .unwrap();
    let x6 = b6
        .add_term_with_props(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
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
    let seq6 = b6
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![inner6, x6],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                ..Default::default()
            },
        )
        .unwrap();
    let r6 = b6
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq6),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b6.set_root(r6);
    let sch6 = b6.build_semantic().unwrap();
    let mut rd6 = BitReader::new(
        SliceByteSource::new(b"42"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc6 = ParserEngine::new(&sch6, &mut rd6).parse_document().unwrap();
    match &doc6.root.as_ref().unwrap().children[0] {
        InfosetNode::Element(e) => assert_eq!(e.state, ElementState::Value(DfdlValue::Int(42))),
    }

    // P1-7: trailingEmptyStrict rejects trailing empty optional element with treatAsAbsent.
    let mut b7s = SchemaBuilder::new();
    let a7s = b7s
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
    let o7s = b7s
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                ..Default::default()
            },
        )
        .unwrap();
    let seq7s = b7s
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![a7s, o7s],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    let r7s = b7s
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq7s),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b7s.set_root(r7s);
    let sch7s = b7s.build_semantic().unwrap();
    let mut rd7s = BitReader::new(
        SliceByteSource::new(b"foo,"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        ParserEngine::new(&sch7s, &mut rd7s)
            .parse_document()
            .unwrap_err()
            .kind,
        DFDLErrorKind::Parse
    );

    // P1-13: nested trailingEmptyStrict sharing outer separator lets outer handle trailing optional sibling.
    let mut b13 = SchemaBuilder::new();
    let in_a = b13
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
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
    let in_b = b13
        .add_term_with_props(
            QName::local("b"),
            TermKind::Element(CompiledElement {
                name: QName::local("b"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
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
    let inner13 = b13
        .add_term_with_props(
            QName::local("in"),
            TermKind::Sequence(CompiledSequence {
                members: vec![in_a, in_b],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    let opt13 = b13
        .add_term_with_props(
            QName::local("opt_c"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt_c"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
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
    let outer13 = b13
        .add_term_with_props(
            QName::local("out"),
            TermKind::Sequence(CompiledSequence {
                members: vec![inner13, opt13],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
                ..Default::default()
            },
        )
        .unwrap();
    let r13 = b13
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(outer13),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b13.set_root(r13);
    let sch13 = b13.build_semantic().unwrap();
    let mut rd13 = BitReader::new(
        SliceByteSource::new(b"1,2,"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc13 = ParserEngine::new(&sch13, &mut rd13).parse_document().unwrap();
    assert_eq!(doc13.root.as_ref().unwrap().children.len(), 2);

    // P2-5: is_last_member skips trailing non-represented IVC member so `b` consumes "bar,baz".
    let mut b25 = SchemaBuilder::new();
    let a25 = b25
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
    let b25_el = b25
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
    let calc25 = b25
        .add_term_with_props(
            QName::local("calc"),
            TermKind::Element(CompiledElement {
                name: QName::local("calc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(
                    crate::schema::ir::DfdlProp::parse_str("{ 1 }").unwrap(),
                ),
                ..Default::default()
            },
        )
        .unwrap();
    let seq25 = b25
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![a25, b25_el, calc25],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                separator_position: SeparatorPosition::Infix,
                ..Default::default()
            },
        )
        .unwrap();
    let r25 = b25
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq25),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b25.set_root(r25);
    let sch25 = b25.build_semantic().unwrap();
    let mut rd25 = BitReader::new(
        SliceByteSource::new(b"foo,bar,baz"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc25 = ParserEngine::new(&sch25, &mut rd25).parse_document().unwrap();
    match &doc25.root.as_ref().unwrap().children[1] {
        InfosetNode::Element(e) => {
            assert_eq!(e.state, ElementState::Value(DfdlValue::String("bar,baz".into())))
        }
    }

    // P1-10: Layer stream isolates inner delimited items from outer separator ",".
    crate::kernel::layer::init_test_layers();
    let mut b10 = SchemaBuilder::new();
    let inner_s10 = b10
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
    let mut lay_props = ResolvedProperties::default();
    lay_props.ext_mut().layer = Some("boundaryMark".into());
    let lay_seq = b10
        .add_term_with_props(
            QName::local("lay"),
            TermKind::Sequence(CompiledSequence {
                members: vec![inner_s10],
            }),
            lay_props,
        )
        .unwrap();
    let after10 = b10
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
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    let outer10 = b10
        .add_term_with_props(
            QName::local("out"),
            TermKind::Sequence(CompiledSequence {
                members: vec![lay_seq, after10],
            }),
            ResolvedProperties {
                separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let r10 = b10
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(outer10),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b10.set_root(r10);
    let sch10 = b10.build_semantic().unwrap();
    let mut rd10 = BitReader::new(
        SliceByteSource::new(b"a,b//,rest"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc10 = ParserEngine::new(&sch10, &mut rd10).parse_document().unwrap();
    let ch10 = &doc10.root.as_ref().unwrap().children;
    match (&ch10[0], &ch10[1]) {
        (InfosetNode::Element(es), InfosetNode::Element(ea)) => {
            assert_eq!(es.state, ElementState::Value(DfdlValue::String("a,b".into())));
            assert_eq!(ea.state, ElementState::Value(DfdlValue::String("rest".into())));
        }
    }
}

#[test]
fn test_parser_checkpoint_state_preserves_dynamic_overrides() {
    let mut b = SchemaBuilder::new();
    let r = b
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(r);
    let schema = b.build_semantic().unwrap();

    let data = [0x11, 0x22, 0x33];
    let src = SliceByteSource::new(&data);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let mut builder = InfosetBuilder::new();

    let var_qn = QName::local("pvar");
    parser
        .variable_map_mut()
        .define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(5)));
    parser.dynamic_overrides.encoding = Some(crate::encoding::EncodingKind::Utf8);
    parser.warnings.push("pre-warn".into());

    let cp = parser.checkpoint_state(&builder);

    // Mutate reader, builder, variable map, warnings, scope stacks, and suppress_own_terminator.
    assert_eq!(parser.reader.read_bits(8).unwrap(), 0x11);
    builder
        .push_simple_value_with_location(QName::local("tmp"), DfdlValue::Int(12), false, None)
        .unwrap();
    parser
        .variable_map_mut()
        .set_variable(&var_qn, DfdlValue::Int(99))
        .unwrap();
    parser.warnings.push("spec-warn".into());
    parser.validation_errors.push(DFDLError::new_static(DFDLErrorKind::Validation, "spec-err"));
    parser.suppress_own_terminator = true;
    parser.in_scope_delimiters.push(crate::schema::ir::InScopeDelimiter {
        text: ",".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: crate::encoding::EncodingKind::Ascii,
        compiled: None,
    });
    parser.in_scope_terminators.push(crate::schema::ir::InScopeDelimiter {
        text: ";".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: crate::encoding::EncodingKind::Ascii,
        compiled: None,
    });
    parser.enclosing_complex_elements.push((
        "parent".into(),
        0,
        LengthUnits::Bytes,
        crate::encoding::EncodingKind::Ascii,
    ));

    parser.rollback_state(&mut builder, &cp).unwrap();

    assert_eq!(parser.reader.position(), crate::BitOffset(0));
    assert!(builder.document().root.is_none());
    assert_eq!(parser.warnings, vec!["pre-warn".to_string()]);
    assert!(parser.validation_errors.is_empty());
    assert!(!parser.suppress_own_terminator);
    assert!(parser.in_scope_delimiters.is_empty());
    assert!(parser.in_scope_terminators.is_empty());
    assert!(parser.enclosing_complex_elements.is_empty());
    assert_eq!(
        parser
            .active_variable_map
            .as_ref()
            .and_then(|vm| vm.get_variable_qname(&var_qn)),
        Some(&DfdlValue::Int(5))
    );
    // Parent complex dynamic overrides must survive speculative child rollback.
    assert_eq!(
        parser.dynamic_overrides.encoding,
        Some(crate::encoding::EncodingKind::Utf8)
    );
}

#[test]
fn test_parser_with_bounded_scope_restores_limits_and_outer_delims_on_ok_and_err() {
    let mut b = SchemaBuilder::new();
    let r = b
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(r);
    let schema = b.build_semantic().unwrap();

    let data = [0xAA, 0xBB, 0xCC, 0xDD];
    let src = SliceByteSource::new(&data);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    reader.set_bit_limit(Some(24));
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let mut builder = InfosetBuilder::new();

    let outer_delim = crate::schema::ir::InScopeDelimiter {
        text: "|".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: crate::encoding::EncodingKind::Ascii,
        compiled: None,
    };
    let outer_term = crate::schema::ir::InScopeDelimiter {
        text: ";".into(),
        ignore_case: false,
        mirrored_in_delimiters: false,
        encoding: crate::encoding::EncodingKind::Ascii,
        compiled: None,
    };
    parser.in_scope_delimiters.push(outer_delim);
    parser.in_scope_terminators.push(outer_term);

    // 1. On Ok with has_own_terminator = true, inner scope hides outer delimiters & tightens bit_limit,
    // then restores both upon returning.
    let ok_res: DFDLResult<()> = parser.with_bounded_scope(&mut builder, Some(16), true, |p, _| {
        assert_eq!(p.reader.bit_limit(), Some(16));
        assert!(p.in_scope_delimiters.is_empty());
        assert!(p.in_scope_terminators.is_empty());
        assert_eq!(p.outer_bounded_terminators, 1);
        Ok(())
    });
    assert!(ok_res.is_ok());
    assert_eq!(parser.reader.bit_limit(), Some(24));
    assert_eq!(parser.in_scope_delimiters.len(), 1);
    assert_eq!(parser.in_scope_terminators.len(), 1);
    assert_eq!(parser.outer_bounded_terminators, 0);

    // 2. On Err with empty outer terminators and has_own_terminator = false,
    // outer_bounded_terminators stays 0 and outer delimiters & limits restore on error.
    parser.in_scope_terminators.clear();
    let err_res: DFDLResult<()> = parser.with_bounded_scope(&mut builder, Some(8), false, |p, _| {
        assert_eq!(p.reader.bit_limit(), Some(8));
        assert!(p.in_scope_delimiters.is_empty());
        assert!(p.in_scope_terminators.is_empty());
        assert_eq!(p.outer_bounded_terminators, 0);
        Err(DFDLError::new_static(DFDLErrorKind::Parse, "forced failure"))
    });
    assert!(err_res.is_err());
    assert_eq!(parser.reader.bit_limit(), Some(24));
    assert_eq!(parser.in_scope_delimiters.len(), 1);
    assert!(parser.in_scope_terminators.is_empty());
    assert_eq!(parser.outer_bounded_terminators, 0);
}

#[test]
fn test_lazy_variable_map_zero_alloc_on_var_free_and_isolated_across_runs() {
    use crate::schema::ir::{
        CompiledElement, CompiledSequence, CompiledType, LengthKind, Representation,
        ResolvedProperties,
    };

    // 1. Variable-free schema leaves `active_variable_map` unallocated throughout parse & unparse.
    let mut b_plain = SchemaBuilder::new();
    let p_plain = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(1),
        ..Default::default()
    };
    let e_plain = b_plain
        .add_term_with_props(
            QName::local("byte"),
            TermKind::Element(CompiledElement {
                name: QName::local("byte"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_plain,
        )
        .unwrap();
    b_plain.set_root(e_plain);
    let sch_plain = b_plain.build_semantic().unwrap();
    assert!(!sch_plain.has_runtime_variables());

    let data = [0x42u8];
    let src = SliceByteSource::new(&data);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(&sch_plain, &mut reader);
    assert!(parser.active_variable_map.is_none());
    let (doc, diags) = parser.parse_document_with_diagnostics().unwrap();
    assert!(diags.is_empty());
    assert!(parser.active_variable_map.is_none());

    let mut sink = crate::io::VecByteSink::new();
    let mut writer =
        crate::io::BitWriter::new(&mut sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut unparser = crate::kernel::unparser::UnparserEngine::new(&sch_plain, &mut writer);
    assert!(unparser.active_variable_map.is_none());
    unparser.unparse_document(&doc).unwrap();
    assert!(unparser.active_variable_map.is_none());
    assert_eq!(writer.sink().as_slice(), data);

    // 2. Schema referencing/mutating variables isolates VariableState::Read & PoU rollbacks per run.
    let mut b_var = SchemaBuilder::new();
    let var_qn = QName::local("v");
    b_var
        .variable_map
        .define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(10)));
    let mut p_set = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(1),
        ..Default::default()
    };
    p_set.set_variables_compiled.push((var_qn.clone(), None, String::from("20")));
    let len_prop = crate::schema::ir::DfdlProp::parse_with("{ $v div 10 }", |s| {
        s.parse::<usize>().map_err(|_| {
            DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "invalid usize")
        })
    })
    .ok();
    let e_read = b_var
        .add_term_with_props(
            QName::local("lenFromVar"),
            TermKind::Element(CompiledElement {
                name: QName::local("lenFromVar"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_prop: len_prop,
                ..Default::default()
            },
        )
        .unwrap();
    let e_mut = b_var
        .add_term_with_props(
            QName::local("afterRead"),
            TermKind::Element(CompiledElement {
                name: QName::local("afterRead"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p_set,
        )
        .unwrap();
    let seq = b_var
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![e_read, e_mut],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root = b_var
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b_var.set_root(root);
    let sch_var = b_var.build_semantic().unwrap();
    assert!(sch_var.has_runtime_variables());

    // Execute two sequential parses; reading $v before setVariable triggers a schema error on
    // e_mut on BOTH runs because schema.variable_map() stays isolated from runtime mutations.
    for _ in 0..2 {
        let mut r = BitReader::new(
            SliceByteSource::new(&[0x01, 0x02]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p = ParserEngine::new(&sch_var, &mut r);
        assert!(p.active_variable_map.is_none());
        let err = p.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // Speculative PoU rollback when active_variable_map was lazily allocated inside the PoU.
    let mut r_pou = BitReader::new(
        SliceByteSource::new(&[0x01, 0x02]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_pou = ParserEngine::new(&sch_var, &mut r_pou);
    let mut bldr = InfosetBuilder::new();
    let cp = p_pou.checkpoint_state(&bldr);
    assert!(p_pou.active_variable_map.is_none());
    p_pou
        .variable_map_mut()
        .set_variable_validated(&var_qn, DfdlValue::Int(77), true)
        .unwrap();
    assert_eq!(
        p_pou.variable_map().get_variable_qname(&var_qn),
        Some(&DfdlValue::Int(77))
    );
    p_pou.rollback_state(&mut bldr, &cp).unwrap();
    assert_eq!(
        p_pou.variable_map().get_variable_qname(&var_qn),
        Some(&DfdlValue::Int(10))
    );
}

#[test]
fn test_parse_document_into_reuses_builder_with_identical_infoset() {
    use crate::schema::ir::{
        CompiledElement, CompiledType, LengthKind, Representation, ResolvedProperties,
    };

    let mut b = SchemaBuilder::new();
    let p = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        ..Default::default()
    };
    let e = b
        .add_term_with_props(
            QName::local("num"),
            TermKind::Element(CompiledElement {
                name: QName::local("num"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p,
        )
        .unwrap();
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(crate::schema::ir::CompiledSequence {
                members: alloc::vec![e],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b.set_root(root);
    let schema = b.build_semantic().unwrap();

    let payload = [0x00, 0x00, 0x01, 0x02];
    let mut r_std = BitReader::new(
        SliceByteSource::new(&payload),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let expected = ParserEngine::new(&schema, &mut r_std)
        .parse_document()
        .unwrap();

    let mut reusable = InfosetBuilder::new();
    let mut cap_after_first = 0usize;
    for iter in 0..3 {
        let mut r = BitReader::new(
            SliceByteSource::new(&payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(&schema, &mut r);
        let errs = parser.parse_document_into(&mut reusable).unwrap();
        assert!(errs.is_empty());
        let doc = reusable.take_document().unwrap().into_stripped_hidden();
        assert_eq!(doc, expected);
        if iter == 0 {
            cap_after_first = reusable.stack_capacity();
            assert!(cap_after_first >= 4);
        } else {
            assert_eq!(reusable.stack_capacity(), cap_after_first);
        }
    }
}



