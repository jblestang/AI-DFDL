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
use dfdl_sir::semantic::SemanticSchema;
use dfdl_unparser::UnparserEngine;

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu23b_domain6_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::expr::parse_expr;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_sir::types::{
        AlignmentUnits, DfdlProp, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    };

    fn make_elem(
        b: &mut SchemaBuilder,
        name: &str,
        type_ir: CompiledType,
        min_occurs: usize,
        max_occurs: Option<usize>,
        props: ResolvedProperties,
    ) -> NodeId {
        b.add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                name: QName::local(name),
                type_ir,
                min_occurs,
                max_occurs,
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

    // P0-10: Alignment-shifting downstream body converges fixed-point OVC header length
    // in both ordered and unordered sequences instead of committing stale length.
    for seq_kind in [SequenceKind::Ordered, SequenceKind::Unordered] {
        let mut b = SchemaBuilder::new();
        let hdr_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(DfdlProp::Constant(String::from(":"))),
            output_value_calc_prop: Some(
                DfdlProp::parse_str("{ dfdl:valueLength(../body, 'bytes') }").unwrap(),
            ),
            ..Default::default()
        };
        let hdr = make_elem(
            &mut b,
            "hdrLen",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            hdr_props,
        );
        let tag = make_elem(
            &mut b,
            "tag",
            CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                ..Default::default()
            },
        );
        let val = make_elem(
            &mut b,
            "val",
            CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(4),
                alignment: 4,
                alignment_units: AlignmentUnits::Bytes,
                ..Default::default()
            },
        );
        let body_seq = b
            .add_term(
                QName::local("bodySeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![tag, val],
                }),
            )
            .unwrap();
        let body = make_elem(
            &mut b,
            "body",
            CompiledType::Complex(body_seq),
            1,
            Some(1),
            ResolvedProperties {
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        );
        let root_seq = b
            .add_term_with_props(
                QName::local("rootSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hdr, body],
                }),
                ResolvedProperties {
                    sequence_kind: seq_kind,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(root_seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("hdrLen"),
            ElementState::NoValue,
        )));
        let mut body_el = InfosetElement::complex(QName::local("body"));
        body_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("tag"),
                ElementState::Value(DfdlValue::UnsignedInt(0xAA)),
            )));
        body_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("val"),
                ElementState::Value(DfdlValue::UnsignedInt(0x0102_0304)),
            )));
        r.children.push(InfosetNode::Element(body_el));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // "6:" (bytes 0..2), tag=0xAA (byte 2), 1 align byte (byte 3), val=0x01020304 (bytes 4..8) => body = 6 bytes.
        assert_eq!(out, b"6:\xAA\x00\x01\x02\x03\x04");
    }

    // P0-12: Downstream setVariable neither leaks into suspended seg0 nor loses seg0's Read state on replay (raises SDE).
    {
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("v"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ $v + ../c }").unwrap()),
                ..Default::default()
            },
        );
        let b_el = make_elem(
            &mut b,
            "b",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                set_variables_compiled: alloc::vec![(
                    QName::local("v"),
                    Some(parse_expr("20").unwrap()),
                    String::from("{ 20 }"),
                )],
                ..Default::default()
            },
        );
        let c = make_elem(
            &mut b,
            "c",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ 1 }").unwrap()),
                ..Default::default()
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b_el, c],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::NoValue,
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::Int(2)),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("c"),
            ElementState::NoValue,
        )));
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P1-40: Sequence setVariable executes BEFORE dynamic encoding evaluation (§9.5).
    {
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("enc"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("UTF-8"))),
        );
        let item = make_elem(
            &mut b,
            "item",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding_prop: DfdlProp::expression("{ $enc }", parse_expr("$enc").unwrap()),
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding_prop: DfdlProp::expression("{ $enc }", parse_expr("$enc").unwrap()),
                    set_variables_compiled: alloc::vec![(
                        QName::local("enc"),
                        Some(parse_expr("'ASCII'").unwrap()),
                        String::from("ASCII"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("item"),
            ElementState::Value(DfdlValue::String(String::from("ok"))),
        )));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, b"ok");
    }

    // P1-41: Suspended optional element resolving to 0 bits suppresses infix separator under anyEmpty and trailingEmpty.
    for policy in [
        SeparatorSuppressionPolicy::AnyEmpty,
        SeparatorSuppressionPolicy::TrailingEmpty,
    ] {
        let mut b = SchemaBuilder::new();
        let a = make_elem(
            &mut b,
            "a",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let b_opt = make_elem(
            &mut b,
            "b",
            CompiledType::Simple(DfdlSimpleType::String),
            0,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(
                    DfdlProp::parse_str("{ if (../c eq 0) then '' else 'Y' }").unwrap(),
                ),
                ..Default::default()
            },
        );
        let c = make_elem(
            &mut b,
            "c",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ 0 }").unwrap()),
                ..Default::default()
            },
        );
        let (members, expected): (Vec<NodeId>, &[u8]) =
            if policy == SeparatorSuppressionPolicy::AnyEmpty {
                (alloc::vec![a, b_opt, c], b"X,0")
            } else {
                (alloc::vec![a, c, b_opt], b"X,0")
            };
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: policy,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String(String::from("X"))),
        )));
        if policy == SeparatorSuppressionPolicy::AnyEmpty {
            r.children.push(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::NoValue,
            )));
            r.children.push(InfosetNode::Element(InfosetElement::simple(
                QName::local("c"),
                ElementState::NoValue,
            )));
        } else {
            r.children.push(InfosetNode::Element(InfosetElement::simple(
                QName::local("c"),
                ElementState::NoValue,
            )));
            r.children.push(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::NoValue,
            )));
        }
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, expected);
    }

    // P1-42 TDML parity (empty_07/exists_07): separatorSuppressionPolicy="anyEmpty" preserves infix separator
    // for required empty complex elements, suppresses infix for optional empty complex elements,
    // and suppresses postfix for required empty complex elements.
    for (seq_kind, min_occ, sep_pos, expected) in [
        (
            SequenceKind::Ordered,
            1usize,
            SeparatorPosition::Infix,
            b",hello".as_slice(),
        ),
        (
            SequenceKind::Unordered,
            1usize,
            SeparatorPosition::Infix,
            b",hello".as_slice(),
        ),
        (
            SequenceKind::Ordered,
            0usize,
            SeparatorPosition::Infix,
            b"hello".as_slice(),
        ),
        (
            SequenceKind::Unordered,
            0usize,
            SeparatorPosition::Infix,
            b"hello".as_slice(),
        ),
        (
            SequenceKind::Ordered,
            1usize,
            SeparatorPosition::Postfix,
            b"hello,".as_slice(),
        ),
    ] {
        let mut b = SchemaBuilder::new();
        let opt_inner = make_elem(
            &mut b,
            "inner",
            CompiledType::Simple(DfdlSimpleType::String),
            0,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let c_seq = b
            .add_term(
                QName::local("cSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_inner],
                }),
            )
            .unwrap();
        let c_el = make_elem(
            &mut b,
            "c",
            CompiledType::Complex(c_seq),
            min_occ,
            Some(1),
            ResolvedProperties::default(),
        );
        let d_el = make_elem(
            &mut b,
            "d",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![c_el, d_el],
                }),
                ResolvedProperties {
                    sequence_kind: seq_kind,
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: sep_pos,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children
            .push(InfosetNode::Element(InfosetElement::complex(QName::local(
                "c",
            ))));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("d"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, expected);
    }

    // P1-43: Dynamic separator expression preserves enclosing row's occursIndex across suspended child array replay.
    {
        let mut b = SchemaBuilder::new();
        let item = make_elem(
            &mut b,
            "item",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(2),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../tail }").unwrap()),
                ..Default::default()
            },
        );
        let tail = make_elem(
            &mut b,
            "tail",
            CompiledType::Simple(DfdlSimpleType::Int),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ 7 }").unwrap()),
                ..Default::default()
            },
        );
        let row_seq = b
            .add_term_with_props(
                QName::local("rowSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item, tail],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::expression(
                        "{ if (dfdl:occursIndex() eq 1) then ',' else ';' }",
                        parse_expr("if (dfdl:occursIndex() eq 1) then ',' else ';'").unwrap(),
                    )),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let row = make_elem(
            &mut b,
            "row",
            CompiledType::Complex(row_seq),
            1,
            Some(2),
            ResolvedProperties::default(),
        );
        let root_seq = b
            .add_term_with_props(
                QName::local("rootSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![row],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(String::from("|"))),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(root_seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        for _ in 0..2 {
            let mut row_el = InfosetElement::complex(QName::local("row"));
            row_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("item"),
                    ElementState::NoValue,
                )));
            row_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("item"),
                    ElementState::NoValue,
                )));
            row_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("tail"),
                    ElementState::NoValue,
                )));
            r.children.push(InfosetNode::Element(row_el));
        }
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, b"7,7,7|7;7;7");
    }

    // P1-43 Part 2: Dynamic separator referencing a forward OVC sibling defers cleanly instead of aborting.
    {
        let mut b = SchemaBuilder::new();
        let x = make_elem(
            &mut b,
            "x",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let y = make_elem(
            &mut b,
            "y",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let inner_seq = b
            .add_term_with_props(
                QName::local("innerSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![x, y],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::expression(
                        "{ ./sepVal }",
                        parse_expr("./sepVal").unwrap(),
                    )),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let sep_val = make_elem(
            &mut b,
            "sepVal",
            CompiledType::Simple(DfdlSimpleType::String),
            1,
            Some(1),
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ',' }").unwrap()),
                ..Default::default()
            },
        );
        let root_seq = b
            .add_term(
                QName::local("rootSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_seq, sep_val],
                }),
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(root_seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("x"),
            ElementState::Value(DfdlValue::String(String::from("A"))),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("y"),
            ElementState::Value(DfdlValue::String(String::from("B"))),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("sepVal"),
            ElementState::NoValue,
        )));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, b"A,B,");
    }

    // P2-16: Unordered missing element with outputValueCalc + nillable/useNilForDefault emits value framing, not nil framing.
    {
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            initiator_prop: Some(DfdlProp::Constant(String::from("["))),
            terminator_prop: Some(DfdlProp::Constant(String::from("]"))),
            nil_value_prop: Some(DfdlProp::Constant(String::from("NIL"))),
            nil_value_delimiter_policy: dfdl_sir::types::NilValueDelimiterPolicy::None,
            output_value_calc_prop: Some(DfdlProp::parse_str("{ 42 }").unwrap()),
            empty_value_delimiter_policy: dfdl_sir::types::EmptyValueDelimiterPolicy::Both,
            ..Default::default()
        };
        props.ext_mut().use_nil_for_default = true;
        let ovc_nil = b
            .add_term_with_props(
                QName::local("ovcNil"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ovcNil"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_nil],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = make_elem(
            &mut b,
            "root",
            CompiledType::Complex(seq),
            1,
            Some(1),
            ResolvedProperties::default(),
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        let r = InfosetElement::complex(QName::local("root"));
        let out = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        assert_eq!(out, b"[42]");
    }
}

#[test]
fn test_wave_pu29_domain6_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLResult;
    use dfdl_core::expr::parse_expr;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
    use dfdl_core::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};
    use dfdl_hir::SchemaBuilder;
    use dfdl_sir::types::{DfdlProp, LengthKind, LengthUnits, Representation, TextPadKind};
    use dfdl_unparser::UnparserEngine;

    let run_u = |sch: &SemanticSchema, doc: &InfosetDocument| -> DFDLResult<Vec<u8>> {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(sch, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok(w.into_sink().into_vec())
    };

    // 1. P1-32: Fixed-width suspension loop converges only when variable map AND seg0 deltas stabilize.
    {
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("v1"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(0)),
        );
        b.define_variable(QName::local("v2"), DfdlSimpleType::Int, None);
        let a_el = b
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
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ $v2 }").unwrap()),
                    set_variables_compiled: alloc::vec![(
                        QName::local("v1"),
                        Some(parse_expr("1").unwrap()),
                        alloc::string::String::from("{ 1 }"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        let b_el = b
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
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    set_variables_compiled: alloc::vec![(
                        QName::local("v2"),
                        Some(parse_expr("if ($v1 eq 0) then 10 else 20").unwrap()),
                        alloc::string::String::from("{ if ($v1 eq 0) then 10 else 20 }"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a_el, b_el],
                }),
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::Int(99)),
        )));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r)).unwrap(),
            b"2099"
        );
    }

    // 2. P1-33: Suspended non-repr IVC nested sequence advances tail cursor and restores start cursor on seg0 replay.
    {
        let mut b = SchemaBuilder::new();
        b.define_variable(
            QName::local("vs"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("init"))),
        );
        let ivc1 = b
            .add_term_with_props(
                QName::local("ivc1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(DfdlProp::parse_str("{ 'x' }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let ivc2 = b
            .add_term_with_props(
                QName::local("ivc2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(DfdlProp::parse_str("{ 'y' }").unwrap()),
                    set_variables_compiled: alloc::vec![(
                        QName::local("vs"),
                        Some(parse_expr("../ovcElem").unwrap()),
                        alloc::string::String::from("{ ../ovcElem }"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        let nested_seq = b
            .add_term(
                QName::local("nestedSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc1, ivc2],
                }),
            )
            .unwrap();
        let ovc_elem = b
            .add_term_with_props(
                QName::local("ovcElem"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ovcElem"),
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
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ 'hi' }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let echo_var = b
            .add_term_with_props(
                QName::local("echo"),
                TermKind::Element(CompiledElement {
                    name: QName::local("echo"),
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
                    length_units: LengthUnits::Bytes,
                    length: Some(2),
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ $vs }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![nested_seq, ovc_elem, echo_var],
                }),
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("ivc1"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("x"))),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("ivc2"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("y"))),
        )));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r)).unwrap(),
            b"hihi"
        );
    }

    // 3. P1-34: contentLength/valueLength on infoset-absent OVC elements honor padding & truncation.
    {
        let mut b = SchemaBuilder::new();
        let len_c = b
            .add_term_with_props(
                QName::local("lenC"),
                TermKind::Element(CompiledElement {
                    name: QName::local("lenC"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(":"))),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:contentLength(../field, 'bytes') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let len_v = b
            .add_term_with_props(
                QName::local("lenV"),
                TermKind::Element(CompiledElement {
                    name: QName::local("lenV"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(":"))),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:valueLength(../tfield, 'bytes') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let field = b
            .add_term_with_props(
                QName::local("field"),
                TermKind::Element(CompiledElement {
                    name: QName::local("field"),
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
                    length_units: LengthUnits::Bytes,
                    length: Some(10),
                    text_pad_kind: TextPadKind::PadChar,
                    text_pad_char: alloc::string::String::from(" "),
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ 'hi' }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let tfield = b
            .add_term_with_props(
                QName::local("tfield"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tfield"),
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
                    length_units: LengthUnits::Bytes,
                    length: Some(3),
                    truncate_specified_length_string: true,
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ 'hello' }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_c, len_v, field, tfield],
                }),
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
        let r = InfosetElement::complex(QName::local("root"));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r)).unwrap(),
            b"10:3:hi        hel"
        );
    }

    // 4. P1-35: measure_element_content_core uses OVC over stale infoset value and defaults for Empty non-strings.
    {
        let mut b = SchemaBuilder::new();
        let len_g = b
            .add_term_with_props(
                QName::local("lenG"),
                TermKind::Element(CompiledElement {
                    name: QName::local("lenG"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(":"))),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:valueLength(../grp, 'bytes') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let len_n = b
            .add_term_with_props(
                QName::local("lenN"),
                TermKind::Element(CompiledElement {
                    name: QName::local("lenN"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(":"))),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:contentLength(../n, 'bytes') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let a_ovc = b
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
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ '12345' }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let grp_seq = b
            .add_term(
                QName::local("grpSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a_ovc],
                }),
            )
            .unwrap();
        let grp = b
            .add_term_with_props(
                QName::local("grp"),
                TermKind::Element(CompiledElement {
                    name: QName::local("grp"),
                    type_ir: CompiledType::Complex(grp_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(":"))),
                    ..Default::default()
                },
            )
            .unwrap();
        let n_def = b
            .add_term_with_props(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: QName::local("n"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String(alloc::string::String::from("12345"))),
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
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_g, len_n, grp, n_def],
                }),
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
        let mut r = InfosetElement::complex(QName::local("root"));
        let mut g_el = InfosetElement::complex(QName::local("grp"));
        g_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String(alloc::string::String::from("0"))),
            )));
        r.children.push(InfosetNode::Element(g_el));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Empty,
        )));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r)).unwrap(),
            b"5:5:12345:12345"
        );
    }

    // 5. Delimited dfdl:valueLength on OVC element with runtime escapeCharacter includes escaped delimiter bytes.
    {
        let mut b = SchemaBuilder::new();
        let make_esc = |expr: &str| {
            Some(alloc::boxed::Box::new(
                dfdl_sir::common::CompiledEscapeScheme {
                    escape_kind: dfdl_sir::types::EscapeKind::EscapeCharacter,
                    escape_character: Some(alloc::string::String::from(expr)),
                    escape_escape_character: Some(alloc::string::String::from("^")),
                    generate_escape_block: dfdl_sir::types::GenerateEscapeBlock::WhenNeeded,
                    ..Default::default()
                },
            ))
        };
        let yi = b
            .add_term_with_props(
                QName::local("yi"),
                TermKind::Element(CompiledElement {
                    name: QName::local("yi"),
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
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let zi = b
            .add_term_with_props(
                QName::local("zi"),
                TermKind::Element(CompiledElement {
                    name: QName::local("zi"),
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
                    length: Some(1),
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
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(";"))),
                    escape_scheme: make_esc("x"),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str(
                            "{ fn:concat('test;', dfdl:valueLength(../y, 'bytes')) }",
                        )
                        .unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let y = b
            .add_term_with_props(
                QName::local("y"),
                TermKind::Element(CompiledElement {
                    name: QName::local("y"),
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
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(";"))),
                    escape_scheme: make_esc("{ ../yi }"),
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str(
                            "{ fn:concat('blah;', dfdl:valueLength(../z, 'bytes')) }",
                        )
                        .unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let z = b
            .add_term_with_props(
                QName::local("z"),
                TermKind::Element(CompiledElement {
                    name: QName::local("z"),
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
                    terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(";"))),
                    escape_scheme: make_esc("{ ../zi }"),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![yi, zi, x, y, z],
                }),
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("yi"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("y"))),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("zi"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("z"))),
        )));
        r.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("z"),
            ElementState::Value(DfdlValue::String(alloc::string::String::from("test;ing"))),
        )));
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r)).unwrap(),
            b"yztestx;7;blahy;9;testz;ing;"
        );
    }
}

#[test]
#[allow(clippy::unwrap_used, clippy::panic)]
fn test_wave_pu41_domain6_unparser() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::bitstream::BitWriter;
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
        TermKind,
    };
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{
        AlignmentKind, DfdlProp, LengthKind, LengthUnits, Representation, SeparatorPosition,
        SeparatorSuppressionPolicy, SequenceKind,
    };
    use dfdl_unparser::UnparserEngine;

    let ascii_text = |lk: LengthKind| ResolvedProperties {
        representation: Representation::Text,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        encoding_prop: DfdlProp::Constant(dfdl_core::encoding::EncodingKind::Ascii),
        length_kind: lk,
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };

    // 1. P0-4: OVC referencing forward sibling AND dfdl:property() suspends cleanly then resolves.
    {
        let mut sb = SchemaBuilder::new();
        let hdr = sb
            .add_term_with_props(
                QName::local("hdr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hdr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str(
                            "{ if (../body eq 'hi') then dfdl:property('encoding') else 'NO' }",
                        )
                        .unwrap(),
                    ),
                    ..ascii_text(LengthKind::Delimited)
                },
            )
            .unwrap();
        let body = sb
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
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hdr, body],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(":".into())),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    alignment_kind: AlignmentKind::Manual,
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("body"),
            ElementState::Value(DfdlValue::String("hi".into())),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), b"US-ASCII:hi");
    }

    // 2. P1-31: Dynamic separator expression suspending in ordered and unordered sequences.
    for order in [SequenceKind::Ordered, SequenceKind::Unordered] {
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
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let b_el = sb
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
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let c = sb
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
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b_el, c],
                }),
                ResolvedProperties {
                    sequence_kind: order,
                    separator_prop: Some(
                        DfdlProp::parse_str("{ if (c eq 'X') then ':' else '-' }").unwrap(),
                    ),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    alignment_kind: AlignmentKind::Manual,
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::String("1".into())),
        )))
        .unwrap();
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::String("2".into())),
        )))
        .unwrap();
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("c"),
            ElementState::Value(DfdlValue::String("X".into())),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), b"1:2:X");
    }

    // 3. P1-32 & P1-33: valueLength on hexBinary excludes skips; measurement executes NVI; prefixed sets start bit after prefix.
    {
        let mut sb = SchemaBuilder::new();
        let v_nvi = QName::local("v_nvi");
        sb.define_variable(v_nvi.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
        let hx_len = sb
            .add_term_with_props(
                QName::local("hx_len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx_len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:valueLength(../hx, 'bytes') }").unwrap(),
                    ),
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let p_len = sb
            .add_term_with_props(
                QName::local("p_len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p_len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:valueLength(../p, 'bytes') }").unwrap(),
                    ),
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let hx = sb
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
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
                    leading_skip: 1,
                    trailing_skip: 1,
                    fill_byte: 0x00,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let p_el = sb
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
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: dfdl_core::encoding::EncodingKind::Ascii,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        name: String::from("unsignedByte"),
                        representation: Representation::Binary,
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    })),
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let nvi_el = sb
            .add_term_with_props(
                QName::local("nvi_el"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nvi_el"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ $v_nvi }").unwrap()),
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let sub_seq = sb
            .add_term(
                QName::local("sub_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![nvi_el],
                }),
            )
            .unwrap();
        let mut sub_props = ResolvedProperties {
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        };
        sub_props.new_variable_instances_compiled.push((
            v_nvi.clone(),
            dfdl_core::expr::parse_expr("9").ok(),
            Some("9".into()),
        ));
        let sub = sb
            .add_term_with_props(
                QName::local("sub"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sub"),
                    type_ir: CompiledType::Complex(sub_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                sub_props,
            )
            .unwrap();
        let sub_len = sb
            .add_term_with_props(
                QName::local("sub_len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sub_len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(
                        DfdlProp::parse_str("{ dfdl:contentLength(../sub, 'bytes') }").unwrap(),
                    ),
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let root_seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hx_len, p_len, sub_len, hx, p_el, sub],
                }),
            )
            .unwrap();
        let root = sb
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
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("hx"),
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])),
        )))
        .unwrap();
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("p"),
            ElementState::Value(DfdlValue::String("XYZ".into())),
        )))
        .unwrap();
        r.try_add_child(InfosetNode::Element(InfosetElement::complex(QName::local(
            "sub",
        ))))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        // hx_len=2, p_len=3 (prefix excluded!), sub_len=1 (NVI executed during measure),
        // hx=(0x00,0xAB,0xCD,0x00), p=(0x03,b'X',b'Y',b'Z'), sub=(0x09).
        assert_eq!(
            bw.into_sink().into_vec(),
            alloc::vec![2, 3, 1, 0x00, 0xAB, 0xCD, 0x00, 3, b'X', b'Y', b'Z', 9]
        );
    }

    // 4. P1-34 & P2-20: Choice skips leading hidden IVC sequence in branch & supports direct OVC branch.
    {
        let mut sb = SchemaBuilder::new();
        let ivc_el = sb
            .add_term_with_props(
                QName::local("hid_ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hid_ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    is_hidden: true,
                    input_value_calc_prop: Some(DfdlProp::Constant("5".into())),
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let hid_seq = sb
            .add_term_with_props(
                QName::local("hid_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc_el],
                }),
                ResolvedProperties {
                    is_hidden: true,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let real_el = sb
            .add_term_with_props(
                QName::local("real"),
                TermKind::Element(CompiledElement {
                    name: QName::local("real"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let branch1 = sb
            .add_term(
                QName::local("b1"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hid_seq, real_el],
                }),
            )
            .unwrap();
        let branch_other = sb
            .add_term_with_props(
                QName::local("other"),
                TermKind::Element(CompiledElement {
                    name: QName::local("other"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ascii_text(LengthKind::Delimited),
            )
            .unwrap();
        let ch_seq = sb
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch_other, branch1],
                }),
            )
            .unwrap();
        let root_seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ch_seq],
                }),
            )
            .unwrap();
        let root = sb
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
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut r = InfosetElement::complex(QName::local("root"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("real"),
            ElementState::Value(DfdlValue::String("OK".into())),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), b"OK");

        // P2-20: direct choice branch OVC via explicit branch key
        let mut sb2 = SchemaBuilder::new();
        let tag = sb2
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
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..ascii_text(LengthKind::Explicit)
                },
            )
            .unwrap();
        let mut ovc_props = ascii_text(LengthKind::Delimited);
        ovc_props.output_value_calc_prop =
            Some(DfdlProp::parse_str("{ fn:concat('B:', ../tag) }").unwrap());
        ovc_props.choice_branch_key = Some("1".into());
        let ovc_branch = sb2
            .add_term_with_props(
                QName::local("ovc_b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ovc_b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        let ch_props = ResolvedProperties {
            choice_dispatch_key: Some("{ ../tag }".into()),
            choice_dispatch_key_ast: dfdl_core::expr::parse_expr("../tag")
                .ok()
                .map(alloc::boxed::Box::new),
            ..Default::default()
        };
        let ch2 = sb2
            .add_term_with_props(
                QName::local("ch2"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![ovc_branch],
                }),
                ch_props,
            )
            .unwrap();
        let rseq2 = sb2
            .add_term(
                QName::local("rseq2"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![tag, ch2],
                }),
            )
            .unwrap();
        let root2 = sb2
            .add_term(
                QName::local("root2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root2"),
                    type_ir: CompiledType::Complex(rseq2),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb2.set_root(root2);
        let sch2 = sb2.build_semantic().unwrap();
        let mut r2 = InfosetElement::complex(QName::local("root2"));
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("tag"),
            ElementState::Value(DfdlValue::String("1".into())),
        )))
        .unwrap();
        let mut bw2 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch2, &mut bw2)
            .unparse_document(&InfosetDocument::with_root(r2))
            .unwrap();
        bw2.flush().unwrap();
        assert_eq!(bw2.into_sink().into_vec(), b"1B:1");
    }

    // 5. P1-35 & P2-18 & P2-19: Required hidden simple array; suppressed setVariable & Empty validation; IVC facets.
    {
        // P1-35: required hidden array without default/OVC -> Unparse error; with default -> emitted.
        for has_def in [false, true] {
            let mut sb = SchemaBuilder::new();
            let h_arr = sb
                .add_term_with_props(
                    QName::local("h_arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("h_arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 2,
                        max_occurs: Some(2),
                        is_nillable: false,
                        default_value: has_def.then(|| DfdlValue::String(String::from("7"))),
                    }),
                    ResolvedProperties {
                        is_hidden: true,
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..ascii_text(LengthKind::Explicit)
                    },
                )
                .unwrap();
            let seq = sb
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![h_arr],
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
            let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
            let mut bw = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let res = UnparserEngine::new(&sch, &mut bw).unparse_document(&doc);
            if has_def {
                res.unwrap();
                bw.flush().unwrap();
                assert_eq!(bw.into_sink().into_vec(), b"77");
            } else {
                assert_eq!(res.unwrap_err().kind, DFDLErrorKind::Unparse);
            }
        }

        // P2-18: suppressed element still executes setVariable with active current_props.
        let mut sb = SchemaBuilder::new();
        let var_qn = QName::local("v_sup");
        sb.define_variable(
            var_qn.clone(),
            DfdlSimpleType::String,
            Some(DfdlValue::String("INIT".into())),
        );
        let mut opt_props = ascii_text(LengthKind::Delimited);
        opt_props.set_variables_compiled.push((
            var_qn.clone(),
            None,
            "{ dfdl:property('encoding') }".into(),
        ));
        let opt_s = sb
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
                opt_props,
            )
            .unwrap();
        let tail_ovc = sb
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
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ $v_sup }").unwrap()),
                    ..ascii_text(LengthKind::Delimited)
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_s, tail_ovc],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    alignment_kind: AlignmentKind::Manual,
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
        let mut r = InfosetElement::complex(QName::local("root"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("opt"),
            ElementState::Empty,
        )))
        .unwrap();
        let mut bw = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&InfosetDocument::with_root(r))
            .unwrap();
        bw.flush().unwrap();
        assert_eq!(bw.into_sink().into_vec(), b"US-ASCII");

        // P2-19 (TDML parity): IVC element with facet mismatch is not facet-validated on unparse,
        // while lexical/type mismatch still returns Unparse error.
        let mut sb3 = SchemaBuilder::new();
        let mut ivc_p = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::Constant("2".into())),
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        };
        ivc_p.facets.min_inclusive = Some("10".into());
        let ivc_el = sb3
            .add_term_with_props(
                QName::local("ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ivc_p,
            )
            .unwrap();
        let seq3 = sb3
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc_el],
                }),
            )
            .unwrap();
        let root3 = sb3
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq3),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb3.set_root(root3);
        let sch3 = sb3.build_semantic().unwrap();
        let mut r3 = InfosetElement::complex(QName::local("root"));
        r3.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("ivc"),
            ElementState::Value(DfdlValue::Int(2)),
        )))
        .unwrap();
        let mut bw3 = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc3 = InfosetDocument::with_root(r3);
        let mut eng3 = UnparserEngine::new(&sch3, &mut bw3);
        eng3.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
        eng3.unparse_document(&doc3).unwrap();
        assert!(eng3.validation_errors().is_empty());

        let mut r3_bad = InfosetElement::complex(QName::local("root"));
        r3_bad
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("ivc"),
                ElementState::Value(DfdlValue::String("not-an-int".into())),
            )))
            .unwrap();
        let doc3_bad = InfosetDocument::with_root(r3_bad);
        let mut bw3_bad = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng3_bad = UnparserEngine::new(&sch3, &mut bw3_bad);
        eng3_bad.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
        assert_eq!(
            eng3_bad.unparse_document(&doc3_bad).unwrap_err().kind,
            DFDLErrorKind::Unparse
        );
    }
}

#[test]
fn test_wave2_stopvalue_implicit_min1_and_omitted_dyn_sep_suspensions() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::types::QName;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties};
    use dfdl_sir::types::{
        DfdlProp, LengthKind, OccursCountKind, Representation, SeparatorPosition,
        SeparatorSuppressionPolicy,
    };

    // 1. P1-25a: stopValue (min=0, 0 items) after absent optional sibling under trailingEmptyStrict emits ",END".
    let mut sb_sv1 = SchemaBuilder::new();
    let opt = sb_sv1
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
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let mut items1_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::StopValue,
        ..Default::default()
    };
    items1_props.ext_mut().occurs_stop_value = Some("END".into());
    let items1 = sb_sv1
        .add_term_with_props(
            QName::local("items"),
            TermKind::Element(CompiledElement {
                name: QName::local("items"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            items1_props,
        )
        .unwrap();
    let seq_sv1 = sb_sv1
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![opt, items1],
            }),
            ResolvedProperties {
                representation: Representation::Text,
                separator_prop: Some(",".into()),
                separator_position: SeparatorPosition::Infix,
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    let root_sv1 = sb_sv1
        .add_term(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(seq_sv1),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_sv1.set_root(root_sv1);
    let sch_sv1 = sb_sv1.build_semantic().unwrap();
    let mut w_sv1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_sv1, &mut w_sv1)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::complex(
            QName::local("r"),
        )))
        .unwrap();
    assert_eq!(w_sv1.into_sink().into_vec(), b",END");

    // 1b. P1-25b: stopValue items ["foo", ""] under trailingEmptyStrict emits "foo,,END".
    let mut sb_sv2 = SchemaBuilder::new();
    let mut items2_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::StopValue,
        ..Default::default()
    };
    items2_props.ext_mut().occurs_stop_value = Some("END".into());
    let items2 = sb_sv2
        .add_term_with_props(
            QName::local("items"),
            TermKind::Element(CompiledElement {
                name: QName::local("items"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            items2_props,
        )
        .unwrap();
    let seq_sv2 = sb_sv2
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![items2],
            }),
            ResolvedProperties {
                representation: Representation::Text,
                separator_prop: Some(",".into()),
                separator_position: SeparatorPosition::Infix,
                separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                ..Default::default()
            },
        )
        .unwrap();
    let root_sv2 = sb_sv2
        .add_term(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(seq_sv2),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_sv2.set_root(root_sv2);
    let sch_sv2 = sb_sv2.build_semantic().unwrap();
    let mut r_sv2 = InfosetElement::complex(QName::local("r"));
    r_sv2
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("items"),
            ElementState::Value(DfdlValue::String("foo".into())),
        )))
        .unwrap();
    r_sv2
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("items"),
            ElementState::Value(DfdlValue::String("".into())),
        )))
        .unwrap();
    let mut w_sv2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_sv2, &mut w_sv2)
        .unparse_document(&InfosetDocument::with_root(r_sv2))
        .unwrap();
    assert_eq!(w_sv2.into_sink().into_vec(), b"foo,,END");

    // 2. P1-26: Absent minOccurs=1, maxOccurs=3 implicit array with default="X" + b="B" emits "X,,,B".
    let mut sb_min1 = SchemaBuilder::new();
    let a_min1 = sb_min1
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(3),
                is_nillable: false,
                default_value: Some(DfdlValue::String("X".into())),
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let b_min1 = sb_min1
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
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let seq_min1 = sb_min1
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![a_min1, b_min1],
            }),
            ResolvedProperties {
                representation: Representation::Text,
                separator_prop: Some(",".into()),
                separator_position: SeparatorPosition::Infix,
                separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                ..Default::default()
            },
        )
        .unwrap();
    let root_min1 = sb_min1
        .add_term(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(seq_min1),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_min1.set_root(root_min1);
    let sch_min1 = sb_min1.build_semantic().unwrap();
    let mut r_min1 = InfosetElement::complex(QName::local("r"));
    r_min1
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::String("B".into())),
        )))
        .unwrap();
    let mut w_min1 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_min1, &mut w_min1)
        .unparse_document(&InfosetDocument::with_root(r_min1))
        .unwrap();
    assert_eq!(w_min1.into_sink().into_vec(), b"X,,,B");

    // 3. P1-30: Omitted implicit slots suspending on dynamic separator must not drop next sibling's leading sep.
    let mut sb_om = SchemaBuilder::new();
    let sep_var = QName::local("sep");
    sb_om.define_variable(sep_var.clone(), DfdlSimpleType::String, None);
    let a_om = sb_om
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
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let b_om = sb_om
        .add_term_with_props(
            QName::local("b"),
            TermKind::Element(CompiledElement {
                name: QName::local("b"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(2),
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
    let mut c_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::Implicit,
        ..Default::default()
    };
    c_props.set_variables_compiled = alloc::vec![(
        sep_var.clone(),
        dfdl_core::expr::parse_expr("':'").ok(),
        String::from("{ ':' }"),
    )];
    let c_om = sb_om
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
            c_props,
        )
        .unwrap();
    let seq_om = sb_om
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![a_om, b_om, c_om],
            }),
            ResolvedProperties {
                representation: Representation::Text,
                separator_prop: Some(DfdlProp::parse_str("{ $sep }").unwrap()),
                separator_position: SeparatorPosition::Infix,
                separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                ..Default::default()
            },
        )
        .unwrap();
    let root_om = sb_om
        .add_term(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(seq_om),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_om.set_root(root_om);
    let sch_om = sb_om.build_semantic().unwrap();
    let mut r_om = InfosetElement::complex(QName::local("r"));
    r_om.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("a"),
        ElementState::Value(DfdlValue::String("A".into())),
    )))
    .unwrap();
    r_om.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("c"),
        ElementState::Value(DfdlValue::String("C".into())),
    )))
    .unwrap();
    let mut w_om = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_om, &mut w_om)
        .unparse_document(&InfosetDocument::with_root(r_om))
        .unwrap();
    assert_eq!(w_om.into_sink().into_vec(), b"A:::C");
}
