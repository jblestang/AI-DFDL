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
use dfdl_core::infoset::{
    DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::*;
use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;

#[test]
fn test_p1_core_nil_padding_bitorder_bigdecimal_and_default_unparse() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_parser::ParserEngine;
    use dfdl_sir::types::{
        AlignmentUnits, LengthKind, LengthUnits, NilKind, TextJustification, TextPadKind,
    };

    // P1-3: nilKind="literalCharacter" with 4-byte UTF-16BE expects/emits 2 chars (4 bytes).
    let mut b_nil = dfdl_hir::builder::SchemaBuilder::new();
    let mut nil_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf16Be,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    nil_props.nil_kind = NilKind::LiteralCharacter;
    nil_props.nil_value_prop = Some(dfdl_sir::types::DfdlProp::Constant(String::from("0")));
    let nil_id = b_nil
        .add_term_with_props(
            dfdl_core::types::QName::local("n"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("n"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::String,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            nil_props,
        )
        .unwrap();
    b_nil.set_root(nil_id);
    let nil_schema = b_nil.build_semantic().unwrap();
    let nil_wire = [0x00u8, b'0', 0x00, b'0'];
    let mut r_nil = dfdl_core::io::bitstream::BitReader::new(
        dfdl_core::io::SliceByteSource::new(&nil_wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_nil = ParserEngine::new(&nil_schema, &mut r_nil)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc_nil.root.as_ref().unwrap().state,
        dfdl_core::infoset::state::ElementState::Nil
    );
    let mut w_nil = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&nil_schema, &mut w_nil)
        .unparse_document(&doc_nil)
        .unwrap();
    w_nil.flush().unwrap();
    assert_eq!(w_nil.into_sink().into_vec(), nil_wire);

    // P1-4: Right-justified truncation pads before value; textPadKind='none' + lengthUnits='characters' errors on short string.
    let mut b_trunc = dfdl_hir::builder::SchemaBuilder::new();
    let trunc_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf8,
        length_kind: LengthKind::Explicit,
        length: Some(3),
        length_units: LengthUnits::Bytes,
        truncate_specified_length_string: true,
        text_pad_kind: TextPadKind::PadChar,
        text_pad_char: String::from("_"),
        text_string_justification: TextJustification::Right,
        ..Default::default()
    };
    let t_id = b_trunc
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("s"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::String,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            trunc_props,
        )
        .unwrap();
    b_trunc.set_root(t_id);
    let trunc_schema = b_trunc.build_semantic().unwrap();
    let trunc_doc = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::simple(
            dfdl_core::types::QName::local("s"),
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from(
                "\u{1F600}a",
            ))),
        ),
    );
    let mut w_t = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&trunc_schema, &mut w_t)
        .unparse_document(&trunc_doc)
        .unwrap();
    w_t.flush().unwrap();
    assert_eq!(w_t.into_sink().into_vec(), b"__a");

    // P1-6: >64-bit non-byte-aligned LE xs:decimal overflow & roundtrip (68 bits)
    let mut b_dec = dfdl_hir::builder::SchemaBuilder::new();
    let dec_props = ResolvedProperties {
        representation: Representation::Binary,
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: dfdl_sir::types::DfdlProp::Constant(ByteOrder::LittleEndian),
        length_kind: LengthKind::Explicit,
        length: Some(68),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    let dec_id = b_dec
        .add_term_with_props(
            dfdl_core::types::QName::local("d"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("d"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::Decimal,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            dec_props,
        )
        .unwrap();
    b_dec.set_root(dec_id);
    let dec_schema = b_dec.build_semantic().unwrap();
    let dec_doc = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::simple(
            dfdl_core::types::QName::local("d"),
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Decimal(String::from("1"))),
        ),
    );
    let mut w_d = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::LittleEndian,
    );
    UnparserEngine::new(&dec_schema, &mut w_d)
        .unparse_document(&dec_doc)
        .unwrap();
    w_d.flush().unwrap();
    let dec_wire = w_d.into_sink().into_vec();
    let mut r_dec = dfdl_core::io::bitstream::BitReader::new(
        dfdl_core::io::SliceByteSource::new(&dec_wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::LittleEndian,
    );
    r_dec.set_bit_limit(Some(68));
    assert_eq!(dec_wire[0], 1);
    let dec_parsed = ParserEngine::new(&dec_schema, &mut r_dec)
        .parse_document()
        .unwrap();
    assert_eq!(
        dec_parsed.root.as_ref().unwrap().state,
        dfdl_core::infoset::state::ElementState::Value(DfdlValue::Decimal(String::from("1")))
    );

    // Overflow (>67 signed positive bits in 68-bit signed field) must error
    let over_doc = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::simple(
            dfdl_core::types::QName::local("d"),
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Decimal(String::from(
                "295147905179352825856",
            ))),
        ),
    );
    let mut w_over = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::LittleEndian,
    );
    assert!(UnparserEngine::new(&dec_schema, &mut w_over)
        .unparse_document(&over_doc)
        .is_err());

    // P1-5 & P1-9: non-root MSBF -> LSBF switch with leadingSkip="4" bits + required absent element with default
    let mut b_bo = dfdl_hir::builder::SchemaBuilder::new();
    let mut lsbf_props = ResolvedProperties {
        representation: Representation::Binary,
        bit_order: BitOrder::LeastSignificantBitFirst,
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: dfdl_sir::types::DfdlProp::Constant(ByteOrder::LittleEndian),
        alignment_units: AlignmentUnits::Bits,
        leading_skip: 4,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    lsbf_props.fill_byte = 0;
    let child_id = b_bo
        .add_term_with_props(
            dfdl_core::types::QName::local("c"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("c"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::UnsignedByte,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: Some(DfdlValue::UnsignedByte(5)),
            }),
            lsbf_props,
        )
        .unwrap();
    let seq_bo = b_bo
        .add_term(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: alloc::vec![child_id],
            }),
        )
        .unwrap();
    let root_bo = b_bo
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("root"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(seq_bo),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b_bo.set_root(root_bo);
    let bo_schema = b_bo.build_semantic().unwrap();
    let bo_doc = dfdl_core::infoset::InfosetDocument::with_root(
        dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root")),
    );
    let mut w_bo = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&bo_schema, &mut w_bo)
        .unparse_document(&bo_doc)
        .unwrap();
    w_bo.flush().unwrap();
    assert_eq!(w_bo.into_sink().into_vec(), alloc::vec![0x50]);
}

/// Wave PU14 unparser conformance tests: P0-9, P1-14, P1-15, P1-19, P1-20, P1-22, P2-8, P2-13.
#[test]
fn test_wave_pu14_delimiters_escapes_nils_unparser() {
    use alloc::vec;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{
        EmptyValueDelimiterPolicy, EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits,
        NilKind, Representation, TextPadKind,
    };

    // P0-9 & P1-15: EscapeBlock WhenNeeded without escapeEscapeCharacter does not error on literal blockEnd;
    // bounded explicit string does not escape outer sequence separator (P1-14).
    let mut b1 = SchemaBuilder::new();
    let blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    let s1 = b1
        .add_term_with_props(
            QName::local("s1"),
            TermKind::Element(CompiledElement {
                name: QName::local("s1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(3)),
                length: Some(3),
                length_units: LengthUnits::Bytes,
                escape_scheme: Some(alloc::boxed::Box::new(blk)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq1 = b1
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members: vec![s1] }),
            ResolvedProperties {
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant("a]b".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let r1 = b1
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq1),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b1.set_root(r1);
    let sch1 = b1.build_semantic().unwrap();
    let mut d1 = InfosetElement::complex(QName::local("root"));
    d1.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("s1"),
        ElementState::Value(DfdlValue::String("a]b".into())),
    )))
    .unwrap();
    let mut w1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch1, &mut w1)
        .unparse_document(&InfosetDocument::with_root(d1))
        .unwrap();
    assert_eq!(w1.into_sink().into_vec(), b"a]b");

    // P1-22: EscapeBlock Always on empty string emits initiator/terminator even under evdp="none",
    // and ElementState::Empty non-string with default emits initiator/terminator under evdp="none".
    let mut b2 = SchemaBuilder::new();
    let blk_always = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("<".into()),
        escape_block_end: Some(">".into()),
        generate_escape_block: GenerateEscapeBlock::Always,
        ..Default::default()
    };
    let eb_el = b2
        .add_term_with_props(
            QName::local("eb"),
            TermKind::Element(CompiledElement {
                name: QName::local("eb"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(dfdl_sir::types::DfdlProp::Constant("I:".into())),
                terminator_prop: Some(dfdl_sir::types::DfdlProp::Constant(";".into())),
                empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                escape_scheme: Some(alloc::boxed::Box::new(blk_always)),
                ..Default::default()
            },
        )
        .unwrap();
    let def_el = b2
        .add_term_with_props(
            QName::local("d"),
            TermKind::Element(CompiledElement {
                name: QName::local("d"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: Some(DfdlValue::Int(7)),
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(dfdl_sir::types::DfdlProp::Constant("D:".into())),
                empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                ..Default::default()
            },
        )
        .unwrap();
    let seq2 = b2
        .add_term_with_props(
            QName::local("s"),
            TermKind::Sequence(CompiledSequence {
                members: vec![eb_el, def_el],
            }),
            ResolvedProperties {
                separator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let r2 = b2
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq2),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b2.set_root(r2);
    let sch2 = b2.build_semantic().unwrap();
    let mut d2 = InfosetElement::complex(QName::local("root"));
    d2.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("eb"),
        ElementState::Value(DfdlValue::String(String::new())),
    )))
    .unwrap();
    d2.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("d"),
        ElementState::Empty,
    )))
    .unwrap();
    let mut w2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch2, &mut w2)
        .unparse_document(&InfosetDocument::with_root(d2))
        .unwrap();
    assert_eq!(w2.into_sink().into_vec(), b"I:<>;,D:7");

    // P1-19, P1-20 & P2-13: nil truncation disabled, short fixed binary nil rejected, logicalValue bad token SDE.
    let mut b3 = SchemaBuilder::new();
    let short_bin_nil = b3
        .add_term_with_props(
            QName::local("bn"),
            TermKind::Element(CompiledElement {
                name: QName::local("bn"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(4)),
                length: Some(4),
                length_units: LengthUnits::Bytes,
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some("%#rFF;".into()),
                ..Default::default()
            },
        )
        .unwrap();
    b3.set_root(short_bin_nil);
    let sch3 = b3.build_semantic().unwrap();
    let nil3 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("bn"),
        ElementState::Nil,
    ));
    let mut w3 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        UnparserEngine::new(&sch3, &mut w3)
            .unparse_document(&nil3)
            .unwrap_err()
            .kind,
        DFDLErrorKind::Unparse
    );

    let mut b4 = SchemaBuilder::new();
    let bad_log_nil = b4
        .add_term_with_props(
            QName::local("ln"),
            TermKind::Element(CompiledElement {
                name: QName::local("ln"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                nil_kind: NilKind::LogicalValue,
                nil_value_prop: Some("not_an_int".into()),
                text_pad_kind: TextPadKind::None,
                ..Default::default()
            },
        )
        .unwrap();
    b4.set_root(bad_log_nil);
    let sch4 = b4.build_semantic().unwrap();
    let nil4 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("ln"),
        ElementState::Nil,
    ));
    let mut w4 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        UnparserEngine::new(&sch4, &mut w4)
            .unparse_document(&nil4)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-8: Implicit string without facet fails unparse with SDE.
    let mut b5 = SchemaBuilder::new();
    let imp5 = b5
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
                ..Default::default()
            },
        )
        .unwrap();
    b5.set_root(imp5);
    let sch5 = b5.build_semantic().unwrap();
    let d5 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("s"),
        ElementState::Value(DfdlValue::String("a".into())),
    ));
    let mut w5 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert_eq!(
        UnparserEngine::new(&sch5, &mut w5)
            .unparse_document(&d5)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
}

/// Regression tests for Wave PU21 (Domain 4 unparser: boolean equal length, literal textStandardZeroRep, runtime distinctness).
#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu21_domain4_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::expr::parse_expr;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledType};
    use dfdl_sir::semantic::SemanticSchema;
    use dfdl_sir::types::{DfdlProp, TextPadKind, TextTrimKind};

    fn make_elem(
        b: &mut SchemaBuilder,
        name: &str,
        type_ir: CompiledType,
        props: ResolvedProperties,
    ) -> NodeId {
        b.add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir,
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap()
    }

    fn run_unparse(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(schema, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok(w.into_sink().into_vec())
    }

    // P1-24: Unparser enforces equal length on boolean reps under Implicit + PadChar + TrimNone.
    {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Implicit,
            text_pad_kind: TextPadKind::PadChar,
            text_trim_kind: TextTrimKind::None,
            boolean: Some(alloc::boxed::Box::new(dfdl_hir::ir::BooleanProperties {
                text_boolean_true_rep_prop: Some(DfdlProp::Constant(String::from("true"))),
                text_boolean_false_rep_prop: Some(DfdlProp::Constant(String::from("no"))),
                ..Default::default()
            })),
            ..Default::default()
        };
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::Boolean),
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::Boolean(true)),
        );
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P1-25: textStandardZeroRep="{0}" is emitted literally and never evaluated as a DFDL expression.
    {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        props.text_number_extras_mut().text_standard_zero_rep = Some(String::from("{0}"));
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::Int),
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r =
            InfosetElement::simple(QName::local("root"), ElementState::Value(DfdlValue::Int(0)));
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(bytes, b"{0}");
    }

    // P2-8: Unparser validates runtime distinctness when dynamic decimal separator collides with grouping separator.
    {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        props
            .text_number_extras_mut()
            .text_standard_decimal_separator_prop =
            DfdlProp::expression("{ ',' }", parse_expr("','").unwrap());
        props
            .text_number_extras_mut()
            .text_standard_decimal_separator_explicit = true;
        props
            .text_number_extras_mut()
            .text_standard_grouping_separator_prop = DfdlProp::Constant(String::from(","));
        props
            .text_number_extras_mut()
            .text_standard_grouping_separator_explicit = true;
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Simple(DfdlSimpleType::Int),
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::Int(12)),
        );
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }
}

#[test]
fn test_wave_pu26_p1_19_bounded_nil_unparse() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledType};
    use dfdl_sir::types::DfdlProp;

    let mut b1 = SchemaBuilder::new();
    let mut p1 = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf8,
        length_kind: LengthKind::Delimited,
        nil_kind: dfdl_sir::types::NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Constant(String::from("%#rAA;%#rBB;%#rCC;"))),
        text_pad_kind: dfdl_sir::types::TextPadKind::None,
        ..Default::default()
    };
    p1.facets.min_length = Some(2);
    let el1 = b1
        .add_term_with_props(
            QName::local("n1"),
            TermKind::Element(CompiledElement {
                name: QName::local("n1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            p1,
        )
        .unwrap();
    b1.set_root(el1);
    let sch1 = b1.build_semantic().unwrap();
    let doc1 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("n1"),
        ElementState::Nil,
    ));
    let mut w1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch1, &mut w1)
        .unparse_document(&doc1)
        .unwrap();
    w1.flush().unwrap();
    assert_eq!(w1.into_sink().into_vec(), [0xAA, 0xBB, 0xCC]);

    let mut b2 = SchemaBuilder::new();
    let mut p2 = ResolvedProperties {
        representation: Representation::Text,
        encoding: EncodingKind::Utf8,
        length_kind: LengthKind::Delimited,
        nil_kind: dfdl_sir::types::NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Constant(String::from("%#r00;"))),
        text_pad_kind: dfdl_sir::types::TextPadKind::None,
        ..Default::default()
    };
    p2.facets.min_length = Some(4);
    let el2 = b2
        .add_term_with_props(
            QName::local("n2"),
            TermKind::Element(CompiledElement {
                name: QName::local("n2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            p2,
        )
        .unwrap();
    b2.set_root(el2);
    let sch2 = b2.build_semantic().unwrap();
    let doc2 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("n2"),
        ElementState::Nil,
    ));
    let mut w2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch2, &mut w2)
        .unparse_document(&doc2)
        .unwrap();
    w2.flush().unwrap();
    assert_eq!(w2.into_sink().into_vec(), [0x00]);
}

#[test]
fn test_exclusions_reassessment_fixes() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::kernel::ValidationMode;
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_parser::ParserEngine;
    use dfdl_sir::types::{
        BinaryCalendarRep, BinaryNumberRep, CalendarCheckPolicy, DfdlProp, LengthKind, LengthUnits,
        OccursCountKind, Representation, SequenceKind,
    };
    use dfdl_unparser::UnparserEngine;

    // 1. P1-30 closed: Static 0-bit packed/BCD/IBM4690Packed parse -> SchemaDefinition;
    //    runtime expression { 0 } -> Parse.
    for rep in [
        BinaryNumberRep::Packed,
        BinaryNumberRep::Bcd,
        BinaryNumberRep::Ibm4690Packed,
    ] {
        let mut b_static = SchemaBuilder::new();
        let props_static = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: rep,
            length_kind: LengthKind::Explicit,
            length: Some(0),
            length_prop: Some(DfdlProp::Constant(0)),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        let r_static = b_static
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_static,
            )
            .unwrap();
        b_static.set_root(r_static);
        let sch_static = b_static.build_semantic().unwrap();
        let mut br_static = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(&[0x00]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_static = ParserEngine::new(&sch_static, &mut br_static)
            .parse_document()
            .unwrap_err();
        assert_eq!(err_static.kind, DFDLErrorKind::SchemaDefinition);

        let mut b_dyn = SchemaBuilder::new();
        let props_dyn = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: rep,
            length_kind: LengthKind::Explicit,
            length_prop: Some(DfdlProp::expression(
                "{ 0 }",
                dfdl_core::expr::parser::parse_expr("0").unwrap(),
            )),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        let r_dyn = b_dyn
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_dyn,
            )
            .unwrap();
        b_dyn.set_root(r_dyn);
        let sch_dyn = b_dyn.build_semantic().unwrap();
        let mut br_dyn = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(&[0x00]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_dyn = ParserEngine::new(&sch_dyn, &mut br_dyn)
            .parse_document()
            .unwrap_err();
        assert_eq!(err_dyn.kind, DFDLErrorKind::Parse);
    }

    // 2. P1-26 dynamic/validation half:
    //    - Dynamic calendarTimeZone="{ $tz }" on Packed propagates "+02:00".
    //    - Invalid dynamic TZ raises SchemaDefinition for both Packed and Bcd.
    //    - Strict-invalid TZ ("-00:00") raises SchemaDefinition for Bcd / Ibm4690Packed,
    //      while valid "UTC" on Bcd stays zoneless.
    let run_cal_parse_len = |rep: BinaryCalendarRep,
                             len_bytes: usize,
                             pat: &str,
                             tz_prop: DfdlProp<String>,
                             check_policy: CalendarCheckPolicy,
                             wire: &[u8],
                             tz_var_val: Option<&str>| {
        let mut b = SchemaBuilder::new();
        if let Some(v) = tz_var_val {
            b.define_variable(
                QName::local("tz"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(v.into())),
            );
        }
        let mut props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(len_bytes),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        props.calendar_mut().binary_calendar_rep = rep;
        props.calendar_mut().calendar_pattern_kind_explicit = true;
        props.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant(pat.into()));
        props.calendar_mut().calendar_time_zone_prop = Some(tz_prop);
        props.calendar_mut().calendar_check_policy = check_policy;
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
        let mut br = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&sch, &mut br).parse_document()
    };

    let dyn_tz_prop = DfdlProp::expression(
        "{ $tz }",
        dfdl_core::expr::parser::parse_expr("$tz").unwrap(),
    );

    let packed_wire = &[0x02, 0x02, 0x40, 0x50, 0x1C];
    // `dfdl:calendarTimeZone` is static-only per GFD.240 §13.11; expressions must fail with SDE.
    let dyn_err = run_cal_parse_len(
        BinaryCalendarRep::Packed,
        5,
        "yyyyMMdd",
        dyn_tz_prop,
        CalendarCheckPolicy::Lax,
        packed_wire,
        Some("+02:00"),
    )
    .unwrap_err();
    assert_eq!(
        dyn_err.class(),
        dfdl_core::ErrorClass::SchemaDefinition(dfdl_core::SdeKind::InvalidCalendarConfig)
    );

    let ok_packed = run_cal_parse_len(
        BinaryCalendarRep::Packed,
        5,
        "yyyyMMdd",
        DfdlProp::constant("+02:00".into()),
        CalendarCheckPolicy::Lax,
        packed_wire,
        None,
    )
    .unwrap();
    assert_eq!(
        ok_packed.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Date("2024-05-01+02:00".into()))
    );

    assert_eq!(
        run_cal_parse_len(
            BinaryCalendarRep::Packed,
            5,
            "yyyyMMdd",
            DfdlProp::constant("Not/A_Zone".into()),
            CalendarCheckPolicy::Lax,
            packed_wire,
            None,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    assert_eq!(
        run_cal_parse_len(
            BinaryCalendarRep::Bcd,
            4,
            "yyyyMMdd",
            DfdlProp::constant("Not/A_Zone".into()),
            CalendarCheckPolicy::Lax,
            &[0x20, 0x24, 0x05, 0x01],
            None,
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );
    for rep in [BinaryCalendarRep::Bcd, BinaryCalendarRep::Ibm4690Packed] {
        assert_eq!(
            run_cal_parse_len(
                rep,
                4,
                "yyyyMMdd",
                DfdlProp::Constant("-00:00".into()),
                CalendarCheckPolicy::Strict,
                &[0x20, 0x24, 0x05, 0x01],
                None,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
    let ok_bcd_utc = run_cal_parse_len(
        BinaryCalendarRep::Bcd,
        4,
        "yyyyMMdd",
        DfdlProp::Constant("UTC".into()),
        CalendarCheckPolicy::Strict,
        &[0x20, 0x24, 0x05, 0x01],
        None,
    )
    .unwrap();
    assert_eq!(
        ok_bcd_utc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Date("2024-05-01".into()))
    );

    // 3. P1-32 safe half: OccursCountKind::Expression with 0 < count < minOccurs
    //    succeeds under ValidationMode::Off, records Validation Error under Limited,
    //    while count == 0 still fails with Unparse Error (TDML parity).
    for seq_kind in [SequenceKind::Ordered, SequenceKind::Unordered] {
        let mut b = SchemaBuilder::new();
        let item = b
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    name: QName::local("x"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 2,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::Constant(1)),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item],
                }),
                ResolvedProperties {
                    sequence_kind: seq_kind,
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

        let mut root_one = InfosetElement::complex(QName::local("root"));
        root_one
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("x"),
                ElementState::Value(DfdlValue::String("A".into())),
            )));
        let doc_one = InfosetDocument::with_root(root_one);

        let mut bw_off = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_off = UnparserEngine::new(&sch, &mut bw_off);
        eng_off.set_validation_mode(ValidationMode::Off);
        eng_off.unparse_document(&doc_one).unwrap();
        bw_off.flush().unwrap();
        assert_eq!(bw_off.into_sink().into_vec(), b"A");

        let mut bw_lim = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_lim = UnparserEngine::new(&sch, &mut bw_lim);
        eng_lim.set_validation_mode(ValidationMode::Limited);
        let err_lim = eng_lim.unparse_document(&doc_one).unwrap_err();
        assert_eq!(err_lim.kind, DFDLErrorKind::Validation);
        assert!(err_lim
            .message
            .as_str()
            .contains("occurs 1 times, less than minOccurs 2"));

        let doc_zero = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let mut bw_zero = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_zero = UnparserEngine::new(&sch, &mut bw_zero)
            .unparse_document(&doc_zero)
            .unwrap_err();
        assert_eq!(err_zero.kind, DFDLErrorKind::Unparse);
    }
}

#[allow(clippy::too_many_lines)]
#[test]
fn test_wave_pu38_domain3_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
        TermKind,
    };
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{
        DfdlProp, EscapeCharacterPolicy, EscapeKind, LengthKind, LengthUnits, NilKind,
        OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy,
        TextPadKind,
    };
    use dfdl_unparser::UnparserEngine;

    // 1. P1-15: Dynamic separator expression returning '{', '{1}', '{{', and suspended invalid '%WSP*;'.
    for (expr_raw, expected) in [
        ("{ '{' }", b"1{2".as_slice()),
        ("{ '{1}' }", b"1{1}2".as_slice()),
        ("{ '{{' }", b"1{{2".as_slice()),
    ] {
        let mut sb = SchemaBuilder::new();
        let a = sb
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
        let b = sb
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
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::expression(
                        expr_raw,
                        dfdl_core::expr::parse_expr(expr_raw).unwrap(),
                    )),
                    separator_position: SeparatorPosition::Infix,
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
        let sch = sb.build_semantic().unwrap();
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String("1".into())),
            )));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::Value(DfdlValue::String("2".into())),
            )));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec().as_slice(), expected);
    }

    // 2. P1-16: Absent optional occursCountKind="parsed" element does not emit phantom separator.
    for ssp in [
        SeparatorSuppressionPolicy::TrailingEmpty,
        SeparatorSuppressionPolicy::TrailingEmptyStrict,
        SeparatorSuppressionPolicy::Never,
    ] {
        let mut sb = SchemaBuilder::new();
        let mk_str = |sb: &mut SchemaBuilder, name: &str, min_o: usize, ock: OccursCountKind| {
            sb.add_term_with_props(
                QName::local(name),
                TermKind::Element(CompiledElement {
                    name: QName::local(name),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: min_o,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: ock,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let a = mk_str(&mut sb, "a", 1, OccursCountKind::Implicit);
        let b = mk_str(&mut sb, "b", 0, OccursCountKind::Parsed);
        let c = mk_str(&mut sb, "c", 1, OccursCountKind::Implicit);
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b, c],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: ssp,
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
        let sch = sb.build_semantic().unwrap();
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String("1".into())),
            )));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("c"),
                ElementState::Value(DfdlValue::String("3".into())),
            )));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), b"1,3");
    }

    // 3. P1-17: GroupRef pushes its own terminator onto active_delimiters during unparse.
    {
        let mut sb = SchemaBuilder::new();
        let mut s_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        s_props.escape_scheme = Some(Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some("/".into()),
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        }));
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
                s_props,
            )
            .unwrap();
        let gseq = sb
            .add_term(
                QName::local("g"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s],
                }),
            )
            .unwrap();
        let gref = sb
            .add_term_with_props(
                QName::local("gref"),
                TermKind::GroupRef(gseq),
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    terminator_prop: Some(";".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(gref),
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
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String("a;b".into())),
            )));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        let wire = bw.into_sink().into_vec();
        assert_eq!(wire, b"a/;b;");
        let mut rd = dfdl_core::io::BitReader::new(
            dfdl_core::io::SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        match &parsed.root.unwrap().children[0] {
            InfosetNode::Element(el) => {
                assert_eq!(
                    el.state,
                    ElementState::Value(DfdlValue::String("a;b".into()))
                );
            }
        }
    }

    // 4. P1-18: unparse_bounded_nil_bytes honors UTF-16BE lengthUnits=bytes for Implicit & Delimited minLength chars.
    {
        let mut sb = SchemaBuilder::new();
        let mut p_impl = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf16Be,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            nil_kind: NilKind::LiteralValue,
            nil_value_prop: Some("%#r00;%#r4E;".into()),
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: " ".into(),
            ..Default::default()
        };
        p_impl.facets.max_length = Some(4);
        let r = sb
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
                p_impl,
            )
            .unwrap();
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Nil,
        ));
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(
            bw.into_sink().into_vec(),
            alloc::vec![0x00, 0x4E, 0x00, 0x20]
        );
    }
    {
        let mut sb = SchemaBuilder::new();
        let mut p_del = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            length_units: LengthUnits::Bytes,
            nil_kind: NilKind::LiteralValue,
            nil_value_prop: Some("%#r00;%#r4E;".into()),
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: " ".into(),
            ..Default::default()
        };
        p_del.facets.min_length = Some(4);
        let r = sb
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
                p_del,
            )
            .unwrap();
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Nil,
        ));
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(
            bw.into_sink().into_vec(),
            alloc::vec![0x00, 0x4E, 0x00, 0x20, 0x00, 0x20, 0x00, 0x20]
        );
    }

    // 5. P1-19: valueLength inside explicit-length choice doesn't over-escape outer `;`,
    //           and valueLength inside EndOfParent complex DOES escape outer `;`.
    {
        let mut sb = SchemaBuilder::new();
        let mut s_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        s_props.escape_scheme = Some(Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some("/".into()),
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        }));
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
                s_props.clone(),
            )
            .unwrap();
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![s],
                }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: Some(5),
                    ..Default::default()
                },
            )
            .unwrap();
        let boxed = sb
            .add_term_with_props(
                QName::local("boxed"),
                TermKind::Element(CompiledElement {
                    name: QName::local("boxed"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    terminator_prop: Some(";".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let s_eop = sb
            .add_term_with_props(
                QName::local("se"),
                TermKind::Element(CompiledElement {
                    name: QName::local("se"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                s_props,
            )
            .unwrap();
        let eop_seq = sb
            .add_term(
                QName::local("eseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s_eop],
                }),
            )
            .unwrap();
        let eop = sb
            .add_term_with_props(
                QName::local("eop"),
                TermKind::Element(CompiledElement {
                    name: QName::local("eop"),
                    type_ir: CompiledType::Complex(eop_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::EndOfParent,
                    ..Default::default()
                },
            )
            .unwrap();
        let v1_expr = "{ dfdl:valueLength(../boxed/s, 'bytes') }";
        let v1 = sb
            .add_term_with_props(
                QName::local("v1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v1"),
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
                        v1_expr,
                        dfdl_core::expr::parse_expr(v1_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let v2_expr = "{ dfdl:valueLength(../eop/se, 'bytes') }";
        let v2 = sb
            .add_term_with_props(
                QName::local("v2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v2"),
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
                        v2_expr,
                        dfdl_core::expr::parse_expr(v2_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![v1, v2, boxed, eop],
                }),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    terminator_prop: Some(";".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut boxed_el = InfosetElement::complex(QName::local("boxed"));
        boxed_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String("a;b".into())),
            )));
        let mut eop_el = InfosetElement::complex(QName::local("eop"));
        eop_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("se"),
                ElementState::Value(DfdlValue::String("a;b".into())),
            )));
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.children.push(InfosetNode::Element(boxed_el));
        r_el.children.push(InfosetNode::Element(eop_el));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        let wire = bw.into_sink().into_vec();
        assert_eq!(wire[0], 3); // explicit choice shielded outer `;`: unescaped "a;b"
        assert_eq!(wire[1], 4); // EndOfParent inherited outer `;`: escaped "a/;b"
    }

    // 6. P1-42 TDML parity (empty_07/exists_07): anyEmpty preserves prefix/infix for required
    //    zero-length complex elements and suppresses postfix.
    for (sep_pos, expected) in [
        (SeparatorPosition::Infix, b"1,,2".as_slice()),
        (SeparatorPosition::Prefix, b",1,,2".as_slice()),
        (SeparatorPosition::Postfix, b"1,2,".as_slice()),
    ] {
        let mut sb = SchemaBuilder::new();
        let a = sb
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
        let opt_x = sb
            .add_term_with_props(
                QName::local("x"),
                TermKind::Element(CompiledElement {
                    name: QName::local("x"),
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
                    ..Default::default()
                },
            )
            .unwrap();
        let c_seq = sb
            .add_term(
                QName::local("c_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_x],
                }),
            )
            .unwrap();
        let c = sb
            .add_term(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let b = sb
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
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, c, b],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: sep_pos,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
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
        let sch = sb.build_semantic().unwrap();
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String("1".into())),
            )));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::complex(QName::local(
                "c",
            ))));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::Value(DfdlValue::String("2".into())),
            )));
        let doc = InfosetDocument::with_root(r_el);
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec().as_slice(), expected);
    }
}

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu40_binary_calendar_unparse_validation() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use dfdl_core::io::bitstream::BitWriter;
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits, Representation};
    use dfdl_unparser::UnparserEngine;

    // P1-27: Binary BCD calendar "HHmmss" fast-path rejects out-of-range hour/minute/second & trailing text.
    let mut sb = SchemaBuilder::new();
    let mut props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length: Some(3),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    props.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    props.calendar_mut().calendar_pattern_prop = Some("HHmmss".into());
    props.calendar_mut().calendar_pattern_kind_explicit = true;
    let root = sb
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
    sb.set_root(root);
    let sch = sb.build_semantic().unwrap();

    for bad in ["25:00:00", "12:60:00", "12:00:61", "12:00:00extra"] {
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("t"),
            ElementState::Value(DfdlValue::Time(bad.into())),
        ));
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            UnparserEngine::new(&sch, &mut bw)
                .unparse_document(&doc)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse,
            "expected Unparse error for '{}'",
            bad
        );
    }

    // Valid 24:00:00 falls through and unparses cleanly as 00:00:00 (0x00, 0x00, 0x00).
    let doc_ok = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time("24:00:00".into())),
    ));
    let mut bw_ok = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch, &mut bw_ok)
        .unparse_document(&doc_ok)
        .unwrap();
    bw_ok.flush().unwrap();
    assert_eq!(bw_ok.into_sink().into_vec(), alloc::vec![0x00, 0x00, 0x00]);
}
