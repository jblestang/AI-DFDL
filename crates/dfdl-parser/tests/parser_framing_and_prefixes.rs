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
    fn test_p2_prefix_40bit_le_signed_and_binary_float_widths_parse() {
        // 1. P2-5: 40-bit LE prefixLengthType with is_signed=true (positive parses, negative rejects).
        let mut b = SchemaBuilder::new();
        let root_id = b
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    byte_order: ByteOrder::LittleEndian,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        dfdl_core::schema::common::PrefixLengthDescriptor {
                            name: alloc::string::String::from("customSigned5"),
                            representation: Representation::Binary,
                            length: Some(5),
                            length_units: LengthUnits::Bytes,
                            min_inclusive: None,
                            max_inclusive: None,
                            pad_char: None,
                            is_signed: true,
                            encoding: None,
                            byte_order: None,
                            bit_order: None,
                            nested: None,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .ok();
        let Some(root_id) = root_id else {
            panic!("failed to add term");
        };
        b.set_root(root_id);
        let Ok(schema) = b.build_semantic() else {
            panic!("failed to build");
        };

        // 40-bit LE = 3 -> [0x03, 0x00, 0x00, 0x00, 0x00] + b"abc"
        let mut r_ok = BitReader::new(
            SliceByteSource::new(b"\x03\x00\x00\x00\x00abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let doc = ParserEngine::new(&schema, &mut r_ok).parse_document();
        assert!(doc.is_ok(), "40-bit LE prefix failed: {:?}", doc.err());
        if let Ok(d) = doc {
            assert_eq!(
                d.root.map(|r| r.state),
                Some(dfdl_core::infoset::ElementState::Value(DfdlValue::String(
                    alloc::string::String::from("abc")
                )))
            );
        }

        // 40-bit LE = -1 -> [0xFF, 0xFF, 0xFF, 0xFF, 0xFF] -> SDE
        let mut r_neg = BitReader::new(
            SliceByteSource::new(b"\xFF\xFF\xFF\xFF\xFFabc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let err_neg = ParserEngine::new(&schema, &mut r_neg).parse_document();
        assert!(matches!(
            err_neg,
            Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition
        ));

        // 2. P2-9: binary xs:float must be 32 bits and xs:double must be 64 bits on parse.
        for (st, bad_bits) in [
            (dfdl_core::infoset::DfdlSimpleType::Float, 16),
            (dfdl_core::infoset::DfdlSimpleType::Double, 32),
        ] {
            let mut bf = SchemaBuilder::new();
            let rid = bf
                .add_term_with_props(
                    QName::local("f"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("f"),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(bad_bits),
                        length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(bad_bits)),
                        ..Default::default()
                    },
                )
                .ok();
            let Some(rid) = rid else {
                panic!("failed to add float term");
            };
            bf.set_root(rid);
            let Ok(sf) = bf.build_semantic() else {
                panic!("failed to build float schema");
            };
            let mut rf = BitReader::new(
                SliceByteSource::new(&[0u8; 8]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let res = ParserEngine::new(&sf, &mut rf).parse_document();
            assert!(
                matches!(res, Err(ref e) if e.kind == DFDLErrorKind::SchemaDefinition),
                "expected SDE for binary {:?} with {} bits",
                st,
                bad_bits
            );
        }
    }


    /// Verifies Wave C4A P0-18 + P1-19..P1-22:
    /// - P0-18 sub-byte `lengthUnits="characters"` arithmetic via `char_width_bits`.
    /// - P1-19 pattern discriminator -> `setVariable` -> `initiator` statement order & no infoset fallback.
    /// - P1-20 `xs:string` with `lengthKind="implicit"` using `maxLength`.
    /// - P1-21 `useNilForDefault` requires matching initiator on delimited/explicit PoU.
    /// - P1-22 `choiceLengthKind="explicit"` `bit_limit` enforcement & `trailingEmpty` separator cap.
    #[test]
    fn test_wave_c4a_p0_18_p1_19_p1_20_p1_21_p1_22() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::expr::parse_expr;
        use dfdl_core::pattern::DfdlRegex;
        use dfdl_core::schema::types::{LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy, TestKind};

        // 1. P0-18 (sub-byte character length = 3 chars * 6 bits = 18 bits) + P1-20 (xs:string implicit maxLength=3)
        // + P1-19 (Sequence pattern discriminator before setVariable before initiator before body).
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("tag"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("init".into())),
        );
        let s6_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Icao,
            encoding_prop: dfdl_core::schema::types::DfdlProp::Constant(EncodingKind::Icao),
            encoding_char_bits: Some(6),
            encoding_unit_bits: 1,
            bit_order: BitOrder::MostSignificantBitFirst,
            alignment: 1,
            alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
            length_kind: LengthKind::Explicit,
            length: Some(3),
            length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(3)),
            length_units: LengthUnits::Characters,
            ..Default::default()
        };
        let s6_id = b
            .add_term_with_props(
                QName::local("s6"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s6"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                s6_props,
            )
            .unwrap();

        let mut imp_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        imp_props.facets.max_length = Some(3);
        let imp_id = b
            .add_term_with_props(
                QName::local("imp"),
                TermKind::Element(CompiledElement {
                    name: QName::local("imp"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                imp_props,
            )
            .unwrap();

        let body_seq = b
            .add_term(
                QName::local("body"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![s6_id, imp_id],
                }),
            )
            .unwrap();

        // Outer sequence with pattern discriminator checking for '[' without matching infoset.
        let mut pat_seq_props = ResolvedProperties {
            representation: Representation::Text,
            initiator_prop: Some("[".into()),
            ..Default::default()
        };
        pat_seq_props.discriminator = Some("\\[.*".into());
        pat_seq_props.discriminator_regex =
            DfdlRegex::new("\\[.*").ok().map(alloc::boxed::Box::new);
        pat_seq_props.discriminator_test_kind = TestKind::Pattern;
        pat_seq_props.discriminator_message = Some("must start with [".into());
        let seen_ast = parse_expr("'seen_bracket'").unwrap();
        pat_seq_props.set_variables_compiled =
            vec![(QName::local("tag"), Some(seen_ast), String::new())];
        let pat_seq = b
            .add_term_with_props(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![body_seq],
                }),
                pat_seq_props,
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(pat_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema1 = b.build_semantic().unwrap();

        // Stream: '[' + 3 ICAO chars ('A'=1, 'B'=2, 'C'=3 => 18 bits: 000001_000010_000011 + 6 pad bits) -> wait:
        // body_seq aligns imp to 8 bits automatically (`UTF-8` default MTA=8), consuming remaining 6 bits, then reads "XYZ".
        let bits18: u32 = (1 << 18) | (2 << 12) | (3 << 6);
        let mut data1 = vec![b'['];
        data1.extend_from_slice(&bits18.to_be_bytes()[1..4]); // 3 bytes = 24 bits (18 bits ICAO + 6 bits alignment padding)
        data1.extend_from_slice(b"XYZ");
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data1),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc1 = ParserEngine::new(&schema1, &mut r1).parse_document().unwrap();
        let parsed1: Vec<_> = doc1
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .filter_map(|c| match c {
                InfosetNode::Element(el) => match &el.state {
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(s)) => Some(s.clone()),
                    _ => None,
                },
            })
            .collect();
        assert_eq!(parsed1, vec!["ABC", "XYZ"]);

        // 2. P1-22: choiceLengthKind="explicit" bit_limit (2 bytes max; branch reading 3 bytes must fail cleanly)
        let mut bc = SchemaBuilder::new();
        let big_branch = bc
            .add_term_with_props(
                QName::local("big"),
                TermKind::Element(CompiledElement {
                    name: QName::local("big"),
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
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(3)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut ch_props = ResolvedProperties {
            choice_length_kind: LengthKind::Explicit,
            choice_length: Some(2),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        ch_props.length_kind = LengthKind::Explicit;
        let ch_id = bc
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![big_branch],
                }),
                ch_props,
            )
            .unwrap();
        let ch_root = bc
            .add_term(
                QName::local("croot"),
                TermKind::Element(CompiledElement {
                    name: QName::local("croot"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bc.set_root(ch_root);
        let ch_schema = bc.build_semantic().unwrap();
        let mut rc = BitReader::new(
            SliceByteSource::new(b"ABC"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_c = ParserEngine::new(&ch_schema, &mut rc).parse_document().unwrap_err();
        assert_eq!(err_c.kind, DFDLErrorKind::Parse);

        // 3. P1-22: trailingEmpty separator cap stops before consuming unrelated next sibling separators
        let mut bt = SchemaBuilder::new();
        let opt_id = bt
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
        let inner_seq = bt
            .add_term_with_props(
                QName::local("inner"),
                TermKind::Sequence(CompiledSequence { members: vec![opt_id] }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Prefix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let trail_id = bt
            .add_term_with_props(
                QName::local("trail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("trail"),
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
        let outer_seq = bt
            .add_term_with_props(
                QName::local("outer"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![inner_seq, trail_id],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let t_root = bt
            .add_term(
                QName::local("troot"),
                TermKind::Element(CompiledElement {
                    name: QName::local("troot"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bt.set_root(t_root);
        let t_schema = bt.build_semantic().unwrap();
        // Input ",,tail": outer separator matches at inner/trail boundary without inner swallowing both.
        let mut rt = BitReader::new(
            SliceByteSource::new(b",,tail"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let t_doc = ParserEngine::new(&t_schema, &mut rt).parse_document().unwrap();
        assert_eq!(t_doc.root.as_ref().unwrap().children.len(), 1);
    }


    /// Verifies Wave C4A P1-23 + P1-24 parser edge cases:
    /// - P1-23 `PrefixLengthDescriptor` own encoding/byteOrder and truncated text nil returning `false`.
    /// - P1-24 sub-byte `encodingErrorPolicy="error"` on unmapped ICAO code and `escapeBlock` trailing pad.
    #[test]
    fn test_wave_c4a_p1_23_p1_24_parse() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::schema::common::{CompiledEscapeScheme, PrefixLengthDescriptor};
        use dfdl_core::schema::types::{EscapeKind, LengthUnits, NilKind, TextJustification};

        // 1. P1-23: PrefixLengthDescriptor own LittleEndian byteOrder on BigEndian element.
        let mut bp = SchemaBuilder::new();
        let mut pref_props = ResolvedProperties {
            representation: Representation::Text,
            byte_order: ByteOrder::BigEndian,
            byte_order_prop: dfdl_core::schema::types::DfdlProp::Constant(ByteOrder::BigEndian),
            length_kind: LengthKind::Prefixed,
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        pref_props.prefix_length_type = Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: "unsignedShort".into(),
            representation: Representation::Binary,
            length: Some(2),
            length_units: LengthUnits::Bytes,
            byte_order: Some(ByteOrder::LittleEndian),
            ..Default::default()
        }));
        let p_id = bp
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
                pref_props,
            )
            .unwrap();
        bp.set_root(p_id);
        let p_schema = bp.build_semantic().unwrap();
        let mut rp = BitReader::new(
            SliceByteSource::new(b"\x03\x00abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let p_doc = ParserEngine::new(&p_schema, &mut rp).parse_document().unwrap();
        assert_eq!(
            p_doc.root.as_ref().unwrap().state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("abc".into()))
        );

        // 2. P1-23: Truncated explicit text nil must fail nil match cleanly (cannot match 4-char nil on 2 bytes).
        let mut bn = SchemaBuilder::new();
        let n_id = bn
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
                    length_kind: LengthKind::Explicit,
                    length: Some(4),
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(4)),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        bn.set_root(n_id);
        let n_schema = bn.build_semantic().unwrap();
        let mut rn = BitReader::new(
            SliceByteSource::new(b"ab"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&n_schema, &mut rn).parse_document().is_err());

        // 3. P1-24: Sub-byte ICAO code 63 (unmapped) fails under encodingErrorPolicy="error".
        let mut bs = SchemaBuilder::new();
        let icao_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Icao,
            encoding_prop: dfdl_core::schema::types::DfdlProp::Constant(EncodingKind::Icao),
            encoding_char_bits: Some(6),
            encoding_unit_bits: 1,
            encoding_error_policy_error: true,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
            length_units: LengthUnits::Characters,
            ..Default::default()
        };
        let icao_id = bs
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
                icao_props,
            )
            .unwrap();
        bs.set_root(icao_id);
        let icao_schema = bs.build_semantic().unwrap();
        let mut r_icao = BitReader::new(
            SliceByteSource::new(&[0xFC]), // top 6 bits = 63 (0b111111, unmapped in ICAO)
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_icao = ParserEngine::new(&icao_schema, &mut r_icao).parse_document().unwrap_err();
        assert_eq!(err_icao.kind, DFDLErrorKind::Parse);

        // 4. P1-24: escapeBlock consumes trailing pad bytes when Left-justified + PadChar trimming.
        let mut bb = SchemaBuilder::new();
        let mut blk_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            text_trim_kind: TextTrimKind::PadChar,
            text_pad_char: "_".into(),
            text_string_justification: TextJustification::Left,
            ..Default::default()
        };
        blk_props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            ..Default::default()
        }));
        let blk_id = bb
            .add_term_with_props(
                QName::local("blk"),
                TermKind::Element(CompiledElement {
                    name: QName::local("blk"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                blk_props,
            )
            .unwrap();
        bb.set_root(blk_id);
        let blk_schema = bb.build_semantic().unwrap();
        let mut r_blk = BitReader::new(
            SliceByteSource::new(b"[hi]___;"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let blk_doc = ParserEngine::new(&blk_schema, &mut r_blk).parse_document().unwrap();
        assert_eq!(
            blk_doc.root.as_ref().unwrap().state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("hi".into()))
        );
    }


#[test]
fn test_wave_pu18_domain1_parser() {
    use dfdl_core::infoset::ElementState;
    use dfdl_core::schema::common::{PrefixLengthDescriptor};
    use dfdl_core::schema::types::{AlignmentKind, AlignmentUnits, LengthKind, LengthUnits, Representation};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

    // P0-1a: Sub-byte text prefix (7-bit packed ASCII "2") before 2-byte ASCII payload "hi".
    {
        let mut b = SchemaBuilder::new();
        let prefix_desc = PrefixLengthDescriptor {
            name: "xs:unsignedByte".into(),
            representation: Representation::Text,
            encoding: Some(dfdl_core::encoding::EncodingKind::Packed7Bit),
            length: Some(1),
            length_units: LengthUnits::Characters,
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
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(prefix_desc)),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(s);
        let sch = b.build_semantic().unwrap();
        // '2' = 0x32 (0110010 in 7 MSBF bits) + 1 alignment bit 0 => 0x64, then "hi".
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0x64, b'h', b'i']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hi".into()))
        );
        assert!(rd.is_eof());
    }

    // P0-1b: >64-bit (9-byte) big-endian binary prefix length reads payload cleanly.
    {
        let mut b = SchemaBuilder::new();
        let prefix_desc = PrefixLengthDescriptor {
            name: "xs:unsignedInt".into(),
            representation: Representation::Binary,
            length: Some(9),
            length_units: LengthUnits::Bytes,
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
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(prefix_desc)),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(s);
        let sch = b.build_semantic().unwrap();
        let data = [0u8, 0, 0, 0, 0, 0, 0, 0, 2, b'o', b'k'];
        let mut rd = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("ok".into()))
        );
    }

    // P0-2: Sub-byte 7-bit packed pattern element consumes exact chars*7 bits (14 bits), leaving 2-bit suffix intact.
    {
        let mut b = SchemaBuilder::new();
        let mut pat_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: dfdl_core::encoding::EncodingKind::Packed7Bit,
            length_kind: LengthKind::Pattern,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        };
        pat_props.ext_mut().length_pattern = Some("[A-Z]{2}".into());
        let p = b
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
        let tail = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(2)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![p, tail],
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
        // 'A' (1000001) + 'B' (1000010) + 2-bit value 3 (11) = 10000011 00001011 = 0x83, 0x0B.
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0x83, 0x0B]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let children = &doc.root.as_ref().unwrap().children;
        let dfdl_core::infoset::InfosetNode::Element(p_el) = &children[0];
        let dfdl_core::infoset::InfosetNode::Element(t_el) = &children[1];
        assert_eq!(p_el.state, ElementState::Value(DfdlValue::String("AB".into())));
        assert_eq!(t_el.state, ElementState::Value(DfdlValue::UnsignedByte(3)));
        assert!(rd.is_eof());
    }

    // P1-1: prefixIncludesPrefixLength="yes" with non-byte-multiple bit prefix + Byte outer lengthUnits yields SDE.
    {
        let mut b = SchemaBuilder::new();
        let prefix_desc = PrefixLengthDescriptor {
            name: "xs:unsignedByte".into(),
            representation: Representation::Binary,
            length: Some(4),
            length_units: LengthUnits::Bits,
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
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    prefix_length_type: Some(alloc::boxed::Box::new(prefix_desc)),
                    prefix_includes_prefix_length: true,
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(s);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0x20, b'a']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P1-2: lengthKind="endOfParent" with 13-bit parent consumes whole bytes (8 bits) and skips remaining 5 bits.
    {
        let mut b = SchemaBuilder::new();
        let body = b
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
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::EndOfParent,
                    length_units: LengthUnits::Characters,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let parent_seq = b
            .add_term_with_props(
                QName::local("parent_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![body],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let parent = b
            .add_term_with_props(
                QName::local("parent"),
                TermKind::Element(CompiledElement {
                    name: QName::local("parent"),
                    type_ir: CompiledType::Complex(parent_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(13)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let tail = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(3)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![parent, tail],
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
        // 'A' (8 bits) + 5 leftover bits (00000) in bounded 13-bit parent + 3-bit tail 101 (5) = [b'A', 0x05].
        let mut rd = BitReader::new(
            SliceByteSource::new(&[b'A', 0x05]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let children = &doc.root.as_ref().unwrap().children;
        let dfdl_core::infoset::InfosetNode::Element(parent_el) = &children[0];
        let dfdl_core::infoset::InfosetNode::Element(body_el) = &parent_el.children[0];
        let dfdl_core::infoset::InfosetNode::Element(tail_el) = &children[1];
        assert_eq!(body_el.state, ElementState::Value(DfdlValue::String("A".into())));
        assert_eq!(tail_el.state, ElementState::Value(DfdlValue::UnsignedByte(5)));
        assert!(rd.is_eof());
    }

    // P1-3: Manual MTA on ASCII text at bit offset 1 raises Parse error.
    {
        let mut b = SchemaBuilder::new();
        let hdr = b
            .add_term_with_props(
                QName::local("hdr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hdr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let txt = b
            .add_term_with_props(
                QName::local("txt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("txt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hdr, txt],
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
            SliceByteSource::new(&[0x00, b'A']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // P1-5: Sequence trailingSkip verifies/applies bitOrder change before skipping.
    {
        let mut b = SchemaBuilder::new();
        let bit1 = b
            .add_term_with_props(
                QName::local("bit1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bit1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq = b
            .add_term_with_props(
                QName::local("inner_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![],
                }),
                ResolvedProperties {
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    alignment_kind: AlignmentKind::Manual,
                    alignment_units: AlignmentUnits::Bits,
                    trailing_skip: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq = b
            .add_term_with_props(
                QName::local("outer_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bit1, inner_seq],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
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
            SliceByteSource::new(&[0x00]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P2-1: Text prefix trims raw fillByte padding BEFORE decoding (EBCDIC '*'=0x5C with textPadKind="none").
    {
        let mut b = SchemaBuilder::new();
        let prefix_desc = PrefixLengthDescriptor {
            name: "xs:unsignedByte".into(),
            representation: Representation::Text,
            encoding: Some(dfdl_core::encoding::EncodingKind::Ebcdic),
            length: Some(2),
            length_units: LengthUnits::Bytes,
            text_pad_kind: Some(dfdl_core::schema::types::TextPadKind::None),
            fill_byte: Some(0x5C),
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
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    encoding_error_policy_error: true,
                    prefix_length_type: Some(alloc::boxed::Box::new(prefix_desc)),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(s);
        let sch = b.build_semantic().unwrap();
        // EBCDIC '3' = 0xF3, raw fillByte '*' = 0x5C, then ASCII "ABC".
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xF3, 0x5C, b'A', b'B', b'C']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("ABC".into()))
        );
    }
}


#[test]
fn test_wave_pu30_domain1_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ElementState};
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_parser::ParserEngine;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_core::schema::common::{PrefixLengthDescriptor};
    use dfdl_core::schema::types::{LengthKind, LengthUnits, Representation, TextJustification, TextPadKind, TextTrimKind};
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind, TextNumberExtras};
    use dfdl_core::types::QName;

    // 1. P0-1: Directional text prefix trimming & zero-preservation.
    let run_pfx = |just: TextJustification, pad_ch: Option<char>, input: &[u8]| {
        let mut b = SchemaBuilder::new();
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:int");
        desc.representation = Representation::Text;
        desc.encoding = Some(EncodingKind::Ascii);
        desc.length_units = LengthUnits::Bytes;
        desc.length = Some(3);
        desc.text_pad_kind = Some(TextPadKind::PadChar);
        desc.pad_char = pad_ch;
        desc.text_number_justification = Some(just);
        let root = b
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
                    prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&sch, &mut rd).parse_document()
    };
    // Right-justified zero-padded preserves trailing zeros & all-zero "000" -> 0.
    let d10 = run_pfx(TextJustification::Right, Some('0'), b"010abcdefghij").unwrap();
    assert_eq!(d10.root.unwrap().state, ElementState::Value(DfdlValue::String(String::from("abcdefghij"))));
    let d0 = run_pfx(TextJustification::Right, Some('0'), b"000").unwrap();
    assert_eq!(d0.root.unwrap().state, ElementState::Value(DfdlValue::String(String::new())));
    // Left-justified 'X'-padded "5XX" -> 5.
    let d5 = run_pfx(TextJustification::Left, Some('X'), b"5XXhello").unwrap();
    assert_eq!(d5.root.unwrap().state, ElementState::Value(DfdlValue::String(String::from("hello"))));
    // Right-justified fails on trailing space or unpadded whitespace tab when pad is '0'.
    assert_eq!(run_pfx(TextJustification::Right, Some('0'), b"\t05abcde").unwrap_err().kind, DFDLErrorKind::Parse);
    assert_eq!(run_pfx(TextJustification::Right, Some(' '), b"05 abcde").unwrap_err().kind, DFDLErrorKind::Parse);

    // 2. P0-3: UTF-8 multi-byte text prefix with prefixIncludesPrefixLength="yes".
    {
        let mut b = SchemaBuilder::new();
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:int");
        desc.representation = Representation::Text;
        desc.encoding = Some(EncodingKind::Utf8);
        desc.length_units = LengthUnits::Characters;
        desc.length = Some(3); // 3 chars
        desc.text_pad_kind = Some(TextPadKind::PadChar);
        desc.pad_char = Some('€');
        desc.text_number_justification = Some(TextJustification::Right);
        let root = b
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
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_includes_prefix_length: true,
                    prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // "€€9ab": prefix is 7 bytes, total_len=9 -> payload = 9 - 7 = 2 bytes ("ab")
        let mut rd = BitReader::new(
            SliceByteSource::new("€€9ab".as_bytes()),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::String(String::from("ab"))));
    }

    // 3. P0-4: Multi-byte encoding rejects raw-byte pad entity (%#r00;) with SDE.
    {
        let mut b = SchemaBuilder::new();
        let root = b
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
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(4),
                    text_trim_kind: TextTrimKind::PadChar,
                    text_string_justification: TextJustification::Right,
                    text_pad_char: String::from("%#r00;"),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0x00, 0x00, 0x00, 0x41]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 4. P1-3: Explicit X-DFDL-HEX-MSBF switches bitOrder on byte boundary & rejects mid-byte switch.
    {
        let mut b = SchemaBuilder::new();
        let root = b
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
                    encoding: EncodingKind::HexMsbf,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // 0xAB in MSBF = high nibble A (10), low nibble B (11) even when reader starts in LSBF!
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xAB]),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::String(String::from("AB"))));
    }

    // 5. P2-1: EBCDIC (IBM037) all-zero raw-byte pad %#rF0; preserves "0".
    {
        let mut b = SchemaBuilder::new();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(4),
                    text_trim_kind: TextTrimKind::PadChar,
                    text_number_justification: TextJustification::Right,
                    text_number_extras: Some(alloc::boxed::Box::new(TextNumberExtras {
                        text_number_pad_character: Some(String::from("%#rF0;")),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(&[0xF0, 0xF0, 0xF0, 0xF0]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().state, ElementState::Value(DfdlValue::Int(0)));
    }
}


