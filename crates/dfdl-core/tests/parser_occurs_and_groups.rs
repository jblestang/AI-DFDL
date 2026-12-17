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
use dfdl_core::kernel::parser::{ParserEngine, ValidationMode};
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::*;
use dfdl_core::types::QName;

    #[test]
    fn test_optional_repeating_complex_with_mandatory_ivc_at_eof() {
        let mut builder = SchemaBuilder::new();
        let mut missing_props = ResolvedProperties::default();
        missing_props.length_kind = LengthKind::Explicit;
        missing_props.length_units = LengthUnits::Bytes;
        missing_props.length_prop = Some(dfdl_core::schema::ir::DfdlProp::Constant(1));
        missing_props.occurs_count_kind = OccursCountKind::Implicit;
        let missing_id = builder
            .add_term_with_props(
                QName::local("missing"),
                TermKind::Element(CompiledElement {
                    name: QName::local("missing"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                missing_props,
            )
            .unwrap();

        let mut ivc_props = ResolvedProperties::default();
        ivc_props.length_kind = LengthKind::Implicit;
        ivc_props.input_value_calc_prop =
            Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ ../missing }").unwrap());
        let ivc_id = builder
            .add_term_with_props(
                QName::local("ivcMissing"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivcMissing"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ivc_props,
            )
            .unwrap();

        let rep_seq_id = builder
            .add_term_with_props(
                QName::local("rep_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![missing_id, ivc_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let mut rep_props = ResolvedProperties::default();
        rep_props.length_kind = LengthKind::Implicit;
        rep_props.occurs_count_kind = OccursCountKind::Implicit;
        let rep_id = builder
            .add_term_with_props(
                QName::local("rep"),
                TermKind::Element(CompiledElement {
                    name: QName::local("rep"),
                    type_ir: CompiledType::Complex(rep_seq_id),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                rep_props,
            )
            .unwrap();

        let root_seq_id = builder
            .add_term_with_props(
                QName::local("root_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![rep_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let mut root_props = ResolvedProperties::default();
        root_props.length_kind = LengthKind::Implicit;
        let root_id = builder
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                root_props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        assert!(schema.term_has_representation(rep_id));
        assert!(!schema.term_requires_representation(rep_id));
        assert!(schema.term_has_required_zero_repr_work(rep_id));

        let src = SliceByteSource::new(b"");
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err.message.as_str().contains("does not exist"));
    }


    #[test]
    fn test_occurs_count_kind_stop_value_parse() {
        use dfdl_core::schema::ir::{LengthKind, OccursCountKind, Representation};

        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(",".into()),
            occurs_count_kind: OccursCountKind::StopValue,
            ..Default::default()
        };
        item_props.ext_mut().occurs_stop_value = Some("STOP".into());
        let item_id = b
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
                item_props,
            )
            .unwrap();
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
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item_id, tail_id],
                }),
            )
            .unwrap();
        let root_id = b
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
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut r = BitReader::new(
            SliceByteSource::new(b"a,b,STOP,after"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut r).parse_document().unwrap();
        let children = &doc.root.as_ref().unwrap().children;
        assert_eq!(children.len(), 3);
        let values: alloc::vec::Vec<_> = children
            .iter()
            .map(|dfdl_core::infoset::InfosetNode::Element(e)| e.state.clone())
            .collect();
        assert_eq!(
            values,
            alloc::vec![
                dfdl_core::infoset::ElementState::Value(DfdlValue::String("a".into())),
                dfdl_core::infoset::ElementState::Value(DfdlValue::String("b".into())),
                dfdl_core::infoset::ElementState::Value(DfdlValue::String("after".into())),
            ]
        );

        let mut r_missing = BitReader::new(
            SliceByteSource::new(b"a,b,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&schema, &mut r_missing).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }


    #[test]
    fn test_use_nil_for_default_and_unordered_parsed_min_occurs() {
        use dfdl_core::schema::ir::{
            LengthKind, OccursCountKind, Representation, SequenceKind, SeparatorPosition,
        };

        // 1. useNilForDefault="yes" on empty nillable simple element with default value
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let mut nil_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(",".into()),
            ..Default::default()
        };
        nil_props.ext_mut().use_nil_for_default = true;
        let nil_id = b
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("opt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: Some(DfdlValue::String("fallback".into())),
                }),
                nil_props,
            )
            .unwrap();
        b.set_root(nil_id);
        let schema = b.build_semantic().unwrap();

        let mut r = BitReader::new(
            SliceByteSource::new(b","),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut r).parse_document().unwrap();
        assert_eq!(doc.root.as_ref().unwrap().state, dfdl_core::infoset::ElementState::Nil);

        // 2. Unordered sequence: occursCountKind="parsed" with parsed_cnt < minOccurs records Validation error only
        let mut bu = dfdl_core::schema::builder::SchemaBuilder::new();
        let a_id = bu
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 2,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Parsed,
                    initiator_prop: Some("a:".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = bu
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a_id],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root_id = bu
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
        bu.set_root(root_id);
        let u_schema = bu.build_semantic().unwrap();

        // Under ValidationMode::Off, parsed < minOccurs must succeed (validation-only per §16.1.4)
        let mut ru_off = BitReader::new(
            SliceByteSource::new(b"a:7"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_u = ParserEngine::new(&u_schema, &mut ru_off).parse_document().unwrap();
        assert_eq!(doc_u.root.as_ref().unwrap().children.len(), 1);

        // Under ValidationMode::Full, it reports DFDLErrorKind::Validation (not Parse)
        let mut ru = BitReader::new(
            SliceByteSource::new(b"a:7"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut pu = ParserEngine::new(&u_schema, &mut ru);
        pu.set_validation_mode(dfdl_core::kernel::ValidationMode::Full);
        let val_err = pu.parse_document().unwrap_err();
        assert_eq!(val_err.kind, DFDLErrorKind::Validation);
    }


    #[test]
    fn test_choice_length_explicit_character_units_parse() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::schema::ir::{CompiledChoice, LengthKind, LengthUnits, Representation};

        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        // Choice length 4 bytes, branch 3 characters in UTF-16BE (= 6 bytes > 4 bytes):
        // static character-unit pre-check must reject this branch rather than multiplying by 8.
        let b1 = b
            .add_term_with_props(
                QName::local("wide"),
                TermKind::Element(CompiledElement {
                    name: QName::local("wide"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf16Be,
                    encoding_unit_bits: 16,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(3),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![b1],
                }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: Some(4),
                    ..Default::default()
                },
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut r = BitReader::new(
            SliceByteSource::new(&[0, b'a', 0, b'b', 0, b'c']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&schema, &mut r).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }


    /// Verifies Wave C4A P0-17 parser behavior: `occursCountKind="expression"` with fewer
    /// occurrences than `minOccurs` is a validation error (not parse error), and bounded /
    /// sub-byte `escapeScheme` strips escapes properly.
    #[test]
    fn test_wave_c4a_p0_17_expr_occurs_and_bounded_sub_byte_escape() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::schema::ir::{CompiledEscapeScheme, EscapeKind, LengthUnits};

        // 1. occursCountKind="expression" < minOccurs produces ValidationError under Limited, Ok under Off.
        let mut b = SchemaBuilder::new();
        let cnt_id = b
            .add_term_with_props(
                QName::local("cnt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("cnt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut arr_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(1)),
            length_units: LengthUnits::Bytes,
            occurs_count_kind: OccursCountKind::Expression,
            ..Default::default()
        };
        arr_props.occurs_count_prop = Some(
            dfdl_core::schema::ir::DfdlProp::parse_with("{ ../cnt }", |s| {
                s.parse::<usize>().map_err(|_| {
                    DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "invalid usize")
                })
            })
            .unwrap(),
        );
        let arr_id = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 2,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                arr_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: vec![cnt_id, arr_id] }),
            )
            .unwrap();
        let root_id = b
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
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut r_off = BitReader::new(
            SliceByteSource::new(&[1u8, 9u8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_off = ParserEngine::new(&schema, &mut r_off);
        eng_off.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        assert!(eng_off.parse_document().is_ok());

        let mut r_lim = BitReader::new(
            SliceByteSource::new(&[1u8, 9u8]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_lim = ParserEngine::new(&schema, &mut r_lim);
        eng_lim.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
        let err_lim = eng_lim.parse_document().unwrap_err();
        assert_eq!(err_lim.kind, DFDLErrorKind::Validation);

        // 2. Explicit-length bounded text with EscapeCharacter unescaping and sub-byte delimited escape.
        let mut be = SchemaBuilder::new();
        let mut bounded_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(6),
            length_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(6)),
            length_units: LengthUnits::Characters,
            terminator_prop: Some(",".into()),
            ..Default::default()
        };
        bounded_props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("\\".into()),
            ..Default::default()
        }));
        let bound_id = be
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
                bounded_props,
            )
            .unwrap();
        // Sub-byte ICAO delimited string with escapeCharacter '9' escaping terminator 'Z'.
        let mut sub_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Icao,
            encoding_prop: dfdl_core::schema::ir::DfdlProp::Constant(EncodingKind::Icao),
            encoding_char_bits: Some(6),
            encoding_unit_bits: 1,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Delimited,
            length_units: LengthUnits::Characters,
            terminator_prop: Some("Z".into()),
            ..Default::default()
        };
        sub_props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("9".into()),
            ..Default::default()
        }));
        let sub_id = be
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
                sub_props,
            )
            .unwrap();
        let tail2_id = be
            .add_term_with_props(
                QName::local("pad2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pad2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    alignment: 1,
                    alignment_units: dfdl_core::schema::ir::AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    length_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(2)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let eseq = be
            .add_term(
                QName::local("eseq"),
                TermKind::Sequence(CompiledSequence { members: vec![bound_id, sub_id, tail2_id] }),
            )
            .unwrap();
        let eroot = be
            .add_term(
                QName::local("eroot"),
                TermKind::Element(CompiledElement {
                    name: QName::local("eroot"),
                    type_ir: CompiledType::Complex(eseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        be.set_root(eroot);
        let esc_schema = be.build_semantic().unwrap();

        // Encode "A9ZBZ": ICAO codes A=1, '9'=57, 'Z'=26, B=2, 'Z'=26 -> 5 * 6 = 30 bits MSB-first.
        let mut enc_buf = Vec::new();
        enc_buf.extend_from_slice(b"a\\,b\\,,");
        // Pack codes [1, 57, 26, 2, 26] MSBF into 4 bytes (+ 2 pad bits for tail2_id).
        let packed: u32 = (1 << 26) | (57 << 20) | (26 << 14) | (2 << 8) | (26 << 2);
        enc_buf.extend_from_slice(&packed.to_be_bytes());
        let mut re = BitReader::new(
            SliceByteSource::new(&enc_buf),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_esc = ParserEngine::new(&esc_schema, &mut re).parse_document().unwrap();
        let vals: Vec<_> = doc_esc
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .take(2)
            .filter_map(|c| match c {
                InfosetNode::Element(el) => match &el.state {
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(s)) => Some(s.clone()),
                    _ => None,
                },
            })
            .collect();
        assert_eq!(vals, vec!["a,b,", "AZB"]);
    }


#[test]
fn test_wave_pu31_domain2_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::ElementState;
    use dfdl_core::infoset::tree::InfosetNode;
    use dfdl_core::schema::ir::{
        AlignmentKind, AlignmentUnits, SeparatorPosition, SeparatorSuppressionPolicy,
        SequenceKind, TestKind,
    };

        // P1-5: GroupRef initiator/terminator & initiatedContent="yes" discrimination
        {
            let mut b = SchemaBuilder::new();
            let inner = b
                .add_term_with_props(
                    QName::local("inner"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("inner"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let target_seq = b
                .add_term(
                    QName::local("tseq"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![inner] }),
                )
                .unwrap();
            let gref = b
                .add_term_with_props(
                    QName::local("gref"),
                    TermKind::GroupRef(target_seq),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        initiator_prop: Some("[".into()),
                        terminator_prop: Some("]".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let fallback = b
                .add_term_with_props(
                    QName::local("fb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("fb"),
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
                        initiator_prop: Some("[".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![gref, fallback] }),
                    ResolvedProperties { initiated_content: true, ..Default::default() },
                )
                .unwrap();
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b.set_root(root);
            let sch = b.build_semantic().unwrap();
            let mut rd_ok = BitReader::new(
                SliceByteSource::new(b"[42]"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
            let InfosetNode::Element(ref c0) = doc.root.unwrap().children[0];
            assert_eq!(c0.state, ElementState::Value(DfdlValue::Int(42)));
            // Matched `[` discriminates branch 0; missing `]` must fail instead of falling back to `fb`.
            let mut rd_bad = BitReader::new(
                SliceByteSource::new(b"[42"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut rd_bad).parse_document().is_err());
        }

        // P1-6: Interior zero-length group requires postfix separator under trailingEmpty / trailingEmptyStrict
        for pol in [SeparatorSuppressionPolicy::TrailingEmpty, SeparatorSuppressionPolicy::TrailingEmptyStrict] {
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let opt = b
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(1),
                        initiator_prop: Some(":".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let inner_seq = b
                .add_term(
                    QName::local("isq"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![opt] }),
                )
                .unwrap();
            let c = b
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let outer_seq = b
                .add_term_with_props(
                    QName::local("osq"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![a, inner_seq, c] }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        separator_prop: Some(",".into()),
                        separator_position: SeparatorPosition::Postfix,
                        separator_suppression_policy: pol,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = b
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
            b.set_root(root);
            let sch = b.build_semantic().unwrap();
            let mut rd_bad = BitReader::new(
                SliceByteSource::new(b"hello,world,"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch, &mut rd_bad).parse_document().is_err());
            let mut rd_ok = BitReader::new(
                SliceByteSource::new(b"hello,,world,"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
            let ch = &doc.root.unwrap().children;
            assert_eq!(ch.len(), 2);
            let InfosetNode::Element(ref c1) = ch[1];
            assert_eq!(c1.state, ElementState::Value(DfdlValue::String(String::from("world"))));
        }

        // P1-7: leadingSkip on-error discriminator & nested group partial infoset for outer discriminator
        {
            let mut b = SchemaBuilder::new();
            let br0 = b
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(1),
                        leading_skip: 4,
                        alignment_units: AlignmentUnits::Bytes,
                        discriminator: Some("{ fn:true() }".into()),
                        discriminator_test_kind: TestKind::Expression,
                        ..Default::default()
                    },
                )
                .unwrap();
            let br1 = b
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch = b
                .add_term(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![br0, br1] }),
                )
                .unwrap();
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(ch),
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
                SliceByteSource::new(b"x"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Fails on leadingSkip, discriminator returns true -> no fallback to br1.
            assert!(ParserEngine::new(&sch, &mut rd).parse_document().is_err());

            // Outer sequence discriminator sees child-sequence partial infoset on error.
            let mut b2 = SchemaBuilder::new();
            let hdr = b2
                .add_term_with_props(
                    QName::local("header"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("header"),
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
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let body = b2
                .add_term_with_props(
                    QName::local("body"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("body"),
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
                        length: Some(10),
                        ..Default::default()
                    },
                )
                .unwrap();
            let inner_s = b2
                .add_term(
                    QName::local("inner"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![hdr, body] }),
                )
                .unwrap();
            let outer_b0 = b2
                .add_term_with_props(
                    QName::local("b0"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![inner_s] }),
                    ResolvedProperties {
                        discriminator: Some("{ fn:exists(header) }".into()),
                        discriminator_test_kind: TestKind::Expression,
                        ..Default::default()
                    },
                )
                .unwrap();
            let outer_b1 = b2
                .add_term_with_props(
                    QName::local("fb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("fb"),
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
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch2 = b2
                .add_term(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![outer_b0, outer_b1] }),
                )
                .unwrap();
            let root2 = b2
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(ch2),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b2.set_root(root2);
            let sch2 = b2.build_semantic().unwrap();
            let mut rd2 = BitReader::new(
                SliceByteSource::new(b"H"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch2, &mut rd2).parse_document().is_err());
        }

        // P1-8: discriminated failing complex element cleans builder checkpoints for enclosing discriminator
        {
            let mut b = SchemaBuilder::new();
            let prev = b
                .add_term_with_props(
                    QName::local("prev"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("prev"),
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
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let c_child = b
                .add_term_with_props(
                    QName::local("need10"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("need10"),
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
                        length: Some(10),
                        ..Default::default()
                    },
                )
                .unwrap();
            let c_seq = b
                .add_term(
                    QName::local("cseq"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![c_child] }),
                )
                .unwrap();
            let bad_cx = b
                .add_term_with_props(
                    QName::local("bad"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("bad"),
                        type_ir: CompiledType::Complex(c_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        initiator_prop: Some("!".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Inner choice with initiatedContent="yes" so bad_cx fails with is_discriminated = true
            let dummy = b
                .add_term_with_props(
                    QName::local("dum"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("dum"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        initiator_prop: Some("?".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let inner_ch = b
                .add_term_with_props(
                    QName::local("ich"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![bad_cx, dummy] }),
                    ResolvedProperties { initiated_content: true, ..Default::default() },
                )
                .unwrap();
            let outer_b0 = b
                .add_term_with_props(
                    QName::local("ob0"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![prev, inner_ch] }),
                    ResolvedProperties {
                        discriminator: Some("{ fn:exists(prev) }".into()),
                        discriminator_test_kind: TestKind::Expression,
                        ..Default::default()
                    },
                )
                .unwrap();
            let outer_fb = b
                .add_term_with_props(
                    QName::local("ofb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ofb"),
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
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let outer_ch = b
                .add_term(
                    QName::local("och"),
                    TermKind::Choice(CompiledChoice { branches: alloc::vec![outer_b0, outer_fb] }),
                )
                .unwrap();
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(outer_ch),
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
                SliceByteSource::new(b"P!"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Outer discriminator sees `prev` on restored parent builder instead of corrupted `bad_cx`.
            assert!(ParserEngine::new(&sch, &mut rd).parse_document().is_err());
        }

        // P2-4: Unordered sequence group member aligns MTA for text separator and reorders descendant QNames
        {
            let mut b = SchemaBuilder::new();
            let b4 = b
                .add_term_with_props(
                    QName::local("b4"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b4"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(4),
                        initiator_prop: Some("#".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let g_x = b
                .add_term_with_props(
                    QName::local("gx"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("gx"),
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
                        initiator_prop: Some("X:".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let g_seq = b
                .add_term(
                    QName::local("gseq"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![g_x] }),
                )
                .unwrap();
            let a_el = b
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
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        initiator_prop: Some("A:".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let unord = b
                .add_term_with_props(
                    QName::local("unord"),
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![a_el, g_seq, b4] }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        sequence_kind: SequenceKind::Unordered,
                        alignment_kind: AlignmentKind::Automatic,
                        separator_prop: Some(",".into()),
                        separator_position: SeparatorPosition::Infix,
                        separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(unord),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b.set_root(root);
            let sch = b.build_semantic().unwrap();
            // Wire order: gseq ("X:hi") then "," then a ("A:ok") -> schema order must reorder to [a, gx].
            let mut rd = BitReader::new(
                SliceByteSource::new(b"X:hi,A:ok"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let ch = &doc.root.unwrap().children;
            assert_eq!(ch.len(), 2);
            let InfosetNode::Element(ref c0) = ch[0];
            let InfosetNode::Element(ref c1) = ch[1];
            assert_eq!(c0.name.local_name, "a");
            assert_eq!(c1.name.local_name, "gx");
        }
}


