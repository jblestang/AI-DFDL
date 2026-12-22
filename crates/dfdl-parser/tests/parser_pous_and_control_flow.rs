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
    fn test_wave_pu25_domain2_parser() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::{ElementState, InfosetNode};
        use dfdl_core::schema::common::{CompiledAssert};
        use dfdl_core::schema::types::{DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, FailureType, LengthKind, LengthUnits, NilKind, NilValueDelimiterPolicy, OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind};
        use dfdl_hir::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

        // 1. P1-8: testKind="pattern" assert runs BEFORE leadingSkip (fast-path scalar & choice PoU).
        {
            let mut b = SchemaBuilder::new();
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                ..Default::default()
            };
            props.leading_skip = 1;
            props.asserts = alloc::vec![CompiledAssert {
                test_kind: TestKind::Pattern,
                test_expr: "A".into(),
                test_ast: None,
                compiled_regex: Some(dfdl_core::pattern::DfdlRegex::new("A").unwrap()),
                message: None,
                failure_type: FailureType::ProcessingError,
            }];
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
                    props,
                )
                .unwrap();
            b.set_root(e);
            let sch = b.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"AB"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("B".into())));
        }

        // 2. P1-9: TreatAsAbsent allows 0-bit complex root & rejects defaulted empty delimited string.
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
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![opt],
                    }),
                )
                .unwrap();
            let mut r_props = ResolvedProperties::default();
            r_props.empty_element_parse_policy = EmptyElementParsePolicy::TreatAsAbsent;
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
                    r_props,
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

            let mut b2 = SchemaBuilder::new();
            let e_def = b2
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: Some(DfdlValue::String("foo".into())),
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Delimited,
                        initiator_prop: Some(DfdlProp::Constant("[".into())),
                        terminator_prop: Some(DfdlProp::Constant("]".into())),
                        empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Both,
                        empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                        ..Default::default()
                    },
                )
                .unwrap();
            b2.set_root(e_def);
            let sch2 = b2.build_semantic().unwrap();
            let mut rd2 = BitReader::new(
                SliceByteSource::new(b"[]"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(ParserEngine::new(&sch2, &mut rd2).parse_document().is_err());
        }

        // 3. P1-10: non-element group member under trailingEmpty with longer enclosing terminator `;;`.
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
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let opt_b = b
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
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let inner_seq = b
                .add_term(
                    QName::local("inner"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![opt_b],
                    }),
                )
                .unwrap();
            let outer_seq = b
                .add_term_with_props(
                    QName::local("outer"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![a, inner_seq],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        separator_prop: Some(DfdlProp::Constant(";".into())),
                        separator_position: SeparatorPosition::Infix,
                        separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
                        ..Default::default()
                    },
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
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(DfdlProp::Constant(";;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            b.set_root(root);
            let sch = b.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"x;;"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().children.len(), 1);
        }

        // 4. P1-11: FORG0006 in assert inside choice branch raises fatal SDE instead of backtracking.
        {
            let mut b = SchemaBuilder::new();
            let mut bad_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                ..Default::default()
            };
            bad_props.asserts = alloc::vec![CompiledAssert {
                test_kind: TestKind::Expression,
                test_expr: "{ xs:date('2020-01-01') }".into(),
                test_ast: None,
                compiled_regex: None,
                message: None,
                failure_type: FailureType::ProcessingError,
            }];
            let br1 = b
                .add_term_with_props(
                    QName::local("br1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    bad_props,
                )
                .unwrap();
            let br2 = b
                .add_term_with_props(
                    QName::local("br2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br2"),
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
                        length: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch = b
                .add_term(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![br1, br2],
                    }),
                )
                .unwrap();
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![ch],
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
            let mut rd = BitReader::new(
                SliceByteSource::new(b"x"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
            assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);
        }

        // 5. P1-12: Unordered sequence preserves optional 0-bit `%ES;` nil under `Never`.
        {
            let mut b = SchemaBuilder::new();
            let a_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                ..Default::default()
            };
            let a = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    a_props,
                )
                .unwrap();
            let b_el = b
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
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Delimited,
                        initiator_prop: Some(DfdlProp::Constant("b:".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![a, b_el],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        sequence_kind: SequenceKind::Unordered,
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: SeparatorPosition::Infix,
                        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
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
                SliceByteSource::new(b",b:hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let ch = &doc.root.as_ref().unwrap().children;
            assert_eq!(ch.len(), 2);
            let InfosetNode::Element(el0) = &ch[0];
            assert_eq!(el0.name.local_name, "a");
            assert!(el0.state.is_nil());
        }

        // 6. P1-13: Explicit-length choice increments outer_bounded_terminators.
        {
            let mut b = SchemaBuilder::new();
            let br1_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(DfdlProp::Constant(";".into())),
                document_final_terminator_can_be_missing: true,
                ..Default::default()
            };
            let br1 = b
                .add_term_with_props(
                    QName::local("br1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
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
                    QName::local("br2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("br2"),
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
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                terminator_prop: Some(DfdlProp::Constant("END".into())),
                choice_length_kind: LengthKind::Explicit,
                choice_length: Some(3),
                ..Default::default()
            };
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![br1, br2],
                    }),
                    ch_props,
                )
                .unwrap();
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![ch],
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
            let mut rd = BitReader::new(
                SliceByteSource::new(b"abcEND"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let InfosetNode::Element(chosen) = &doc.root.as_ref().unwrap().children[0];
            assert_eq!(chosen.name.local_name, "br2");
        }

        // 7. P1-14: Framed nilled element records content-only bit location.
        {
            let mut b = SchemaBuilder::new();
            let n_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                initiator_prop: Some(DfdlProp::Constant("[".into())),
                terminator_prop: Some(DfdlProp::Constant("]".into())),
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some(DfdlProp::Constant("-".into())),
                nil_value_delimiter_policy: NilValueDelimiterPolicy::Both,
                ..Default::default()
            };
            let n = b
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    n_props,
                )
                .unwrap();
            b.set_root(n);
            let sch = b.build_semantic().unwrap();
            let mut rd = BitReader::new(
                SliceByteSource::new(b"[-]"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().location, Some((8, 8)));
        }

        // 8. P1-15: occursStopValue="%ES;" stops before default substitution.
        {
            let mut b = SchemaBuilder::new();
            let mut item_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::StopValue,
                ..Default::default()
            };
            item_props.ext_mut().occurs_stop_value = Some("%ES;".into());
            let item = b
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: Some(DfdlValue::String("DEFAULT".into())),
                    }),
                    item_props,
                )
                .unwrap();
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![item],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        separator_prop: Some(DfdlProp::Constant(",".into())),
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
                SliceByteSource::new(b"a,b,"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().children.len(), 2);
        }

        // 9. P2-2: emptyValueDelimiterPolicy="none" with explicit length="0" before fixed sibling.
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
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(0),
                        initiator_prop: Some(DfdlProp::Constant("[".into())),
                        terminator_prop: Some(DfdlProp::Constant("]".into())),
                        empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                        ..Default::default()
                    },
                )
                .unwrap();
            let b_el = b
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
                        encoding: EncodingKind::Utf8,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(3),
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![a, b_el],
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
            let mut rd = BitReader::new(
                SliceByteSource::new(b"abc"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let InfosetNode::Element(el1) = &doc.root.as_ref().unwrap().children[1];
            assert_eq!(el1.state, ElementState::Value(DfdlValue::String("abc".into())));
        }

        // 10. P2-3: choiceBranchKeyRanges handles u64 > i64::MAX.
        {
            let mut b = SchemaBuilder::new();
            let k = b
                .add_term_with_props(
                    QName::local("k"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("k"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedLong),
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
            let hi_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Delimited,
                choice_branch_key_ranges: Some("9223372036854775808 18446744073709551615".into()),
                ..Default::default()
            };
            let hi = b
                .add_term_with_props(
                    QName::local("hi"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("hi"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    hi_props,
                )
                .unwrap();
            let ch_props = ResolvedProperties {
                choice_dispatch_key: Some("{ ./k }".into()),
                choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
                    dfdl_core::expr::parse_expr("./k").unwrap(),
                )),
                ..Default::default()
            };
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: alloc::vec![hi],
                    }),
                    ch_props,
                )
                .unwrap();
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![k, ch],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Utf8,
                        separator_prop: Some(DfdlProp::Constant(",".into())),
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
                SliceByteSource::new(b"18446744073709551615,ok"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            let InfosetNode::Element(hi_res) = &doc.root.as_ref().unwrap().children[1];
            assert_eq!(hi_res.state, ElementState::Value(DfdlValue::String("ok".into())));
        }
    }


#[allow(clippy::too_many_lines)]
#[test]
fn test_wave_pu37_domain2_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::ElementState;
    use dfdl_core::schema::common::{CompiledAssert};
    use dfdl_core::schema::types::{DfdlProp, EmptyElementParsePolicy, FailureType, LengthKind, LengthUnits, NilKind, NilValueDelimiterPolicy, OccursCountKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, TestKind};
    use dfdl_hir::ir::{CompiledChoice};

    // 1. P0-2: occursCountKind="stopValue" ignored on scalar elements (min=1, max=1).
    {
        let mut sb = SchemaBuilder::new();
        let el = sb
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
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::StopValue,
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hdr"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String("hdr".into()))
        );
    }

    // 2. P0-3: Repeating complex element `./v` and qualified element `.` in statements.
    {
        let mut sb = SchemaBuilder::new();
        let v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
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
        let r_seq = sb
            .add_term(
                QName::local("r_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![v],
                }),
            )
            .unwrap();
        let rec_assert = "{ ./v gt 0 }";
        let rec = sb
            .add_term_with_props(
                QName::local("rec"),
                TermKind::Element(CompiledElement {
                    name: QName::local("rec"),
                    type_ir: CompiledType::Complex(r_seq),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Fixed,
                    asserts: alloc::vec![CompiledAssert {
                        test_kind: TestKind::Expression,
                        test_expr: rec_assert.into(),
                        test_ast: dfdl_core::expr::parse_expr(rec_assert).ok(),
                        compiled_regex: None,
                        failure_type: FailureType::ProcessingError,
                        message: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        let top_seq = sb
            .add_term_with_props(
                QName::local("top_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![rec],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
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
                    type_ir: CompiledType::Complex(top_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut rd_ok = BitReader::new(
            SliceByteSource::new(b"1,2"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd_ok).parse_document().is_ok());

        let mut rd_fail = BitReader::new(
            SliceByteSource::new(b"1,0"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch, &mut rd_fail).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );
    }
    {
        let mut sb = SchemaBuilder::new();
        let qn = QName::with_namespace("urn:test", "rec", Some("tns"));
        let el = sb
            .add_term_with_props(
                qn.clone(),
                TermKind::Element(CompiledElement {
                    name: qn,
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
                    asserts: alloc::vec![CompiledAssert {
                        test_kind: TestKind::Expression,
                        test_expr: "{ . eq 'ok' }".into(),
                        test_ast: dfdl_core::expr::parse_expr("{ . eq 'ok' }").ok(),
                        compiled_regex: None,
                        failure_type: FailureType::ProcessingError,
                        message: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd).parse_document().is_ok());
    }

    // 3. P1-6 parity (§7.3.1 / test_wave_pu13_pou_statements_and_backtracking):
    // failureType="recoverableError" records Validation on false test, while expression eval errors propagate as PE.
    for (test_expr, ft, expect_ok) in [
        ("{ fn:false() }", FailureType::RecoverableError, true),
        ("{ (1 div .) gt 0 }", FailureType::RecoverableError, false),
        ("{ (1 div .) gt 0 }", FailureType::ProcessingError, false),
    ] {
        let mut sb = SchemaBuilder::new();
        let el = sb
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    asserts: alloc::vec![CompiledAssert {
                        test_kind: TestKind::Expression,
                        test_expr: test_expr.into(),
                        test_ast: dfdl_core::expr::parse_expr(test_expr).ok(),
                        compiled_regex: None,
                        failure_type: ft,
                        message: None,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"0"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = ParserEngine::new(&sch, &mut rd);
        let res = eng.parse_document_with_diagnostics();
        if expect_ok {
            let (_, val_errs) = res.unwrap();
            assert_eq!(val_errs.len(), 1);
            assert_eq!(val_errs[0].kind, DFDLErrorKind::Validation);
        } else {
            assert!(res.is_err());
        }
    }

    // 4. P1-7 & P1-8: stopValue="%ES;" at EOF and maxOccursBounds == 3 exact boundary.
    {
        let mut sb = SchemaBuilder::new();
        let mut arr_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(",".into()),
            document_final_terminator_can_be_missing: true,
            occurs_count_kind: OccursCountKind::StopValue,
            ..Default::default()
        };
        arr_props.ext_mut().occurs_stop_value = Some("%ES;".into());
        let arr = sb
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
                arr_props,
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr],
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
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(doc.root.unwrap().children.len(), 1);
    }
    {
        let mut sb = SchemaBuilder::new();
        let mut arr_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::StopValue,
            ..Default::default()
        };
        arr_props.ext_mut().occurs_stop_value = Some("STOP".into());
        let arr = sb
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
                arr_props,
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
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
        sb.set_max_occurs_bounds(Some(3));
        let sch = sb.build_semantic().unwrap();
        let mut rd3 = BitReader::new(
            SliceByteSource::new(b"1,2,3,STOP"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc3 = ParserEngine::new(&sch, &mut rd3).parse_document().unwrap();
        assert_eq!(doc3.root.unwrap().children.len(), 3);
        let mut rd4 = BitReader::new(
            SliceByteSource::new(b"1,2,3,4,STOP"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err4 = ParserEngine::new(&sch, &mut rd4).parse_document().unwrap_err();
        assert!(err4.message.as_str().contains("maxOccursBounds"));
    }

    // 5. P1-9: self.current_props updated for sequence element members (dfdl:property('byteOrder')).
    {
        let mut sb = SchemaBuilder::new();
        let init_raw = "{ if (dfdl:property('byteOrder') eq 'littleEndian') then 'L:' else 'B:' }";
        let el = sb
            .add_term_with_props(
                QName::local("el"),
                TermKind::Element(CompiledElement {
                    name: QName::local("el"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    byte_order: ByteOrder::LittleEndian,
                    byte_order_prop: DfdlProp::Constant(ByteOrder::LittleEndian),
                    length_kind: LengthKind::Delimited,
                    initiator_prop: Some(DfdlProp::expression(
                        init_raw,
                        dfdl_core::expr::parse_expr(init_raw).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el],
                }),
                ResolvedProperties {
                    byte_order: ByteOrder::BigEndian,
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
        let mut rd = BitReader::new(
            SliceByteSource::new(b"L:ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        match &doc.root.unwrap().children[0] {
            dfdl_core::infoset::tree::InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::String("ok".into())));
            }
        }
    }

    // 6. P1-10: trailingEmpty does not over-consume extra separator (`"hello,,"` leaves `,`).
    {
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
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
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
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, b],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmpty,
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
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hello,,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    // 7. P1-11: emptyElementParsePolicy="treatAsAbsent" suppresses useNilForDefault="yes".
    {
        let mut sb = SchemaBuilder::new();
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            nil_kind: NilKind::LiteralValue,
            nil_value_prop: Some("NIL".into()),
            empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
            ..Default::default()
        };
        item_props.ext_mut().use_nil_for_default = true;
        let item = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item],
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
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert!(doc.root.unwrap().children.is_empty());
    }

    // 8. P1-12: choiceLengthKind="explicit" evaluates branch pattern discriminator before rejecting length > choiceLength.
    {
        let mut sb = SchemaBuilder::new();
        let b1 = sb
            .add_term_with_props(
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b1"),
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
                    length: Some(10),
                    length_units: LengthUnits::Bytes,
                    discriminator: Some("A".into()),
                    discriminator_test_kind: TestKind::Pattern,
                    ..Default::default()
                },
            )
            .unwrap();
        let b2 = sb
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length: Some(4),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![b1, b2],
                }),
                ResolvedProperties {
                    choice_length_kind: LengthKind::Explicit,
                    choice_length: Some(4),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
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
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"ABCD"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // b1 matches pattern "A" -> choice is discriminated -> b1 fails 10 > 4 -> choice must fail (not pick b2!).
        assert_eq!(
            ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err().kind,
            DFDLErrorKind::Parse
        );
    }

    // 9. P1-13: nillable with nilValueDelimiterPolicy="none" inside initiatedContent="yes" -> SDE.
    {
        let mut sb = SchemaBuilder::new();
        let el = sb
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    initiator_prop: Some("I:".into()),
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("NIL".into()),
                    nil_value_delimiter_policy: NilValueDelimiterPolicy::None,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el],
                }),
                ResolvedProperties {
                    initiated_content: true,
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
        let build_err = sb.build_semantic().unwrap_err();
        assert_eq!(build_err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 10. P1-14: mandatory element failure in separated sequence preserves variable_map for enclosing §9.5.2 discriminator.
    {
        let mut sb = SchemaBuilder::new();
        sb.variable_map.define_variable(
            QName::local("seen"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(0)),
        );
        let mut p1 = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        p1.set_variables_compiled.push((
            QName::local("seen"),
            dfdl_core::expr::parse_expr("1").ok(),
            alloc::string::String::from("1"),
        ));
        let c1 = sb
            .add_term_with_props(
                QName::local("c1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p1,
            )
            .unwrap();
        let c2 = sb
            .add_term_with_props(
                QName::local("c2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c2"),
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
        let rec_seq = sb
            .add_term_with_props(
                QName::local("rec_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![c1, c2],
                }),
                ResolvedProperties {
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let rec = sb
            .add_term(
                QName::local("rec"),
                TermKind::Element(CompiledElement {
                    name: QName::local("rec"),
                    type_ir: CompiledType::Complex(rec_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let br1_disc = "{ $seen eq 1 }";
        let br1 = sb
            .add_term_with_props(
                QName::local("br1"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![rec],
                }),
                ResolvedProperties {
                    separator_prop: Some("|".into()),
                    separator_position: SeparatorPosition::Infix,
                    discriminator: Some(br1_disc.into()),
                    discriminator_ast: dfdl_core::expr::parse_expr(br1_disc).ok().map(alloc::boxed::Box::new),
                    discriminator_test_kind: TestKind::Expression,
                    ..Default::default()
                },
            )
            .unwrap();
        let br2 = sb
            .add_term_with_props(
                QName::local("fallback"),
                TermKind::Element(CompiledElement {
                    name: QName::local("fallback"),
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
        let ch = sb
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1, br2],
                }),
            )
            .unwrap();
        let root = sb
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
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"ok,bad"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // br1 discriminator sees $seen == 1 on failure and locks choice to br1, so parse fails instead of picking br2.
        let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
        assert!(!err.message.as_str().contains("fallback"));
    }

    // 11. P2-4: unordered sequence requires non-element group members when they require representation.
    {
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
                    initiator_prop: Some("A:".into()),
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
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
                    initiator_prop: Some("B:".into()),
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq = sb
            .add_term(
                QName::local("inner"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![b],
                }),
            )
            .unwrap();
        let useq = sb
            .add_term_with_props(
                QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a, inner_seq],
                }),
                ResolvedProperties {
                    sequence_kind: dfdl_core::schema::types::SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(useq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        let mut rd_missing = BitReader::new(
            SliceByteSource::new(b"A:1"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::new(&sch, &mut rd_missing)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
        let mut rd_both = BitReader::new(
            SliceByteSource::new(b"B:2A:1"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&sch, &mut rd_both).parse_document().is_ok());
    }
}


#[test]
fn test_wave_pu43_domain2_parser_engine() {
    use dfdl_core::schema::common::{CompiledAssert};
    use dfdl_core::schema::types::{AlignmentUnits, DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, FailureType, SeparatorPosition, SeparatorSuppressionPolicy, TestKind};
    use dfdl_hir::ir::{CompiledChoice};

    // 1. P1-7: Pattern discriminator & assert preserve leading/trailing whitespace in testPattern=" "
    let mut sb_pat = SchemaBuilder::new();
    let a_pat = sb_pat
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
                    test_expr: " ".into(),
                    test_kind: TestKind::Pattern,
                    test_ast: None,
                    compiled_regex: None,
                    message: None,
                    failure_type: FailureType::ProcessingError,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    sb_pat.set_root(a_pat);
    let sch_pat = sb_pat.build_semantic().unwrap();
    let mut rd_sp = BitReader::new(SliceByteSource::new(b" x"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    assert!(ParserEngine::new(&sch_pat, &mut rd_sp).parse_document().is_ok());
    let mut rd_nonsp = BitReader::new(SliceByteSource::new(b"ax"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    assert!(ParserEngine::new(&sch_pat, &mut rd_nonsp).parse_document().is_err());

    // 2. P1-8: emptyValueDelimiterPolicy="none" must NOT skip missing initiator under initiatedContent="yes"
    let mut sb_ic = SchemaBuilder::new();
    let b1 = sb_ic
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
                initiator_prop: Some(DfdlProp::Constant("A:".into())),
                empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                ..Default::default()
            },
        )
        .unwrap();
    let b2 = sb_ic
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
                initiator_prop: Some(DfdlProp::Constant("B:".into())),
                ..Default::default()
            },
        )
        .unwrap();
    let ch_ic = sb_ic
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice { branches: vec![b1, b2] }),
            ResolvedProperties { initiated_content: true, ..Default::default() },
        )
        .unwrap();
    let r_ic = sb_ic
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ch_ic),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_ic.set_root(r_ic);
    let sch_ic = sb_ic.build_semantic().unwrap();
    let mut rd_ic = BitReader::new(SliceByteSource::new(b"B:1"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let doc_ic = ParserEngine::new(&sch_ic, &mut rd_ic).parse_document().unwrap();
    let dfdl_core::infoset::InfosetNode::Element(first_child) = &doc_ic.root.as_ref().unwrap().children[0];
    assert_eq!(first_child.name.local_name, "b");

    // 3. P1-9: Zero-rep uninitiated empty sequence inside initiatedContent="yes" Choice -> SDE
    let mut sb_sde = SchemaBuilder::new();
    let empty_seq = sb_sde
        .add_term(QName::local("es"), TermKind::Sequence(CompiledSequence { members: vec![] }))
        .unwrap();
    let ch_sde = sb_sde
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice { branches: vec![empty_seq] }),
            ResolvedProperties { initiated_content: true, ..Default::default() },
        )
        .unwrap();
    let r_sde = sb_sde
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ch_sde),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_sde.set_root(r_sde);
    assert_eq!(sb_sde.build_semantic().unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

    // 4. P1-10: separatorSuppressionPolicy="never" skips optional occursCountKind="parsed"
    let mut sb_p10 = SchemaBuilder::new();
    let m_opt = sb_p10
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Parsed,
                ..Default::default()
            },
        )
        .unwrap();
    let m_b = sb_p10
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
    let seq_p10 = sb_p10
        .add_term_with_props(
            QName::local("s"),
            TermKind::Sequence(CompiledSequence { members: vec![m_opt, m_b] }),
            ResolvedProperties {
                separator_prop: Some(DfdlProp::Constant(",".into())),
                separator_position: SeparatorPosition::Infix,
                separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                ..Default::default()
            },
        )
        .unwrap();
    let r_p10 = sb_p10
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_p10),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_p10.set_root(r_p10);
    let sch_p10 = sb_p10.build_semantic().unwrap();
    let mut rd_p10 = BitReader::new(SliceByteSource::new(b"hello"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let doc_p10 = ParserEngine::new(&sch_p10, &mut rd_p10).parse_document().unwrap();
    assert_eq!(doc_p10.root.as_ref().unwrap().children.len(), 1);

    // 5. P1-13: TreatAsAbsent must fail/skip BEFORE setVariable executes
    let mut sb_p13 = SchemaBuilder::new();
    let var_flag = QName::local("flag");
    sb_p13.define_variable(var_flag.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    let sv_ast = dfdl_core::expr::parse_expr("1").ok();
    let e_taa = sb_p13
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
                empty_element_parse_policy: EmptyElementParsePolicy::TreatAsAbsent,
                set_variables_compiled: vec![(var_flag.clone(), sv_ast, "1".into())],
                discriminator: Some("{ $flag eq 1 }".into()),
                discriminator_test_kind: TestKind::Expression,
                ..Default::default()
            },
        )
        .unwrap();
    let e_fb = sb_p13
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
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    let ch_taa = sb_p13
        .add_term(QName::local("ch"), TermKind::Choice(CompiledChoice { branches: vec![e_taa, e_fb] }))
        .unwrap();
    let r_taa = sb_p13
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ch_taa),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_p13.set_root(r_taa);
    let sch_p13 = sb_p13.build_semantic().unwrap();
    let mut rd_taa = BitReader::new(SliceByteSource::new(b""), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let doc_taa = ParserEngine::new(&sch_p13, &mut rd_taa).parse_document().unwrap();
    let dfdl_core::infoset::InfosetNode::Element(taa_child) = &doc_taa.root.as_ref().unwrap().children[0];
    assert_eq!(taa_child.name.local_name, "fb");

    // 6. P2-2 & P2-3: trailingSkip before post-parse assert & optional empty complex rolled back
    let mut sb_p22 = SchemaBuilder::new();
    let ch_ts = sb_p22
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
                length_kind: LengthKind::Explicit,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                trailing_skip: 1,
                alignment_units: AlignmentUnits::Bytes,
                asserts: vec![CompiledAssert {
                    test_expr: "{ dfdlx:lookAhead(0, 8) eq 66 }".into(),
                    test_kind: TestKind::Expression,
                    test_ast: None,
                    compiled_regex: None,
                    message: None,
                    failure_type: FailureType::ProcessingError,
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let opt_empty_seq = sb_p22
        .add_term(QName::local("es"), TermKind::Sequence(CompiledSequence { members: vec![] }))
        .unwrap();
    let opt_empty_complex = sb_p22
        .add_term_with_props(
            QName::local("opt"),
            TermKind::Element(CompiledElement {
                name: QName::local("opt"),
                type_ir: CompiledType::Complex(opt_empty_seq),
                min_occurs: 0,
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
    let ch_b = sb_p22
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
                length_kind: LengthKind::Explicit,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_p22 = sb_p22
        .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: vec![ch_ts, opt_empty_complex, ch_b] }))
        .unwrap();
    let r_p22 = sb_p22
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_p22),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_p22.set_root(r_p22);
    let sch_p22 = sb_p22.build_semantic().unwrap();
    let mut rd_p22 = BitReader::new(SliceByteSource::new(b"A_B"), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let doc_p22 = ParserEngine::new(&sch_p22, &mut rd_p22).parse_document().unwrap();
    // opt is rolled back, leaving only [a, b]
    assert_eq!(doc_p22.root.as_ref().unwrap().children.len(), 2);

    // 7. P2-4: validate_query_style_paths catches choiceDispatchKey array path
    let mut sb_p24 = SchemaBuilder::new();
    let arr_e = sb_p24
        .add_term(
            QName::local("arr"),
            TermKind::Element(CompiledElement {
                name: QName::local("arr"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(5),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    let ch_p24 = sb_p24
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice { branches: vec![arr_e] }),
            ResolvedProperties {
                choice_dispatch_key: Some("{ /root/ch/arr }".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let r_p24 = sb_p24
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ch_p24),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb_p24.set_root(r_p24);
    assert!(sb_p24.build_semantic().is_err());
}


