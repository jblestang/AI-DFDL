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
    fn test_unparse_document_sequence_delimiters_and_suppression() {
        let mut builder = dfdl_core::schema::builder::SchemaBuilder::new();
        let e1 = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("f1"),
            type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e2 = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("f2"),
            type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let e3 = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("f3"),
            type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let p_txt = ResolvedProperties {
            representation: Representation::Text,
            length_kind: dfdl_core::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let id1 = builder.add_term_with_props(e1.name.clone(), TermKind::Element(e1), p_txt.clone()).unwrap();
        let id2 = builder.add_term_with_props(e2.name.clone(), TermKind::Element(e2), p_txt.clone()).unwrap();
        let id3 = builder.add_term_with_props(e3.name.clone(), TermKind::Element(e3), p_txt.clone()).unwrap();

        let seq = dfdl_core::schema::ir::CompiledSequence {
            members: alloc::vec![id1, id2, id3],
        };
        let p_seq = ResolvedProperties {
            initiator_prop: Some("[".into()),
            separator_prop: Some(",".into()),
            separator_position: dfdl_core::schema::ir::SeparatorPosition::Infix,
            terminator_prop: Some("]".into()),
            separator_suppression_policy: dfdl_core::schema::ir::SeparatorSuppressionPolicy::TrailingEmpty,
            ..Default::default()
        };
        let seq_id = builder.add_term_with_props(dfdl_core::types::QName::local("seq"), TermKind::Sequence(seq), p_seq).unwrap();

        let root_elem = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("root"),
            type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder.add_term_with_props(root_elem.name.clone(), TermKind::Element(root_elem), ResolvedProperties::default()).unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // 1. All elements present
        let mut root_val = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_val.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(dfdl_core::types::QName::local("f1"), dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("hello".into())))
        )).unwrap();
        root_val.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(dfdl_core::types::QName::local("f2"), dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42)))
        )).unwrap();
        root_val.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(dfdl_core::types::QName::local("f3"), dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("world".into())))
        )).unwrap();
        let doc1 = dfdl_core::infoset::InfosetDocument::with_root(root_val);

        let mut writer1 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser1 = UnparserEngine::new(&schema, &mut writer1);
        unparser1.unparse_document(&doc1).unwrap();
        writer1.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer1.into_sink().as_slice()).unwrap(), "[hello,42,world]");

        // 2. Trailing elements omitted -> suppressed by TrailingEmpty
        let mut root_val2 = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_val2.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(dfdl_core::types::QName::local("f1"), dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("hello".into())))
        )).unwrap();
        let doc2 = dfdl_core::infoset::InfosetDocument::with_root(root_val2);

        let mut writer2 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser2 = UnparserEngine::new(&schema, &mut writer2);
        unparser2.unparse_document(&doc2).unwrap();
        writer2.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer2.into_sink().as_slice()).unwrap(), "[hello]");
    }


    #[test]
    fn test_unparse_document_choice_branches() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let b1 = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("optA"),
            type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let b2 = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("optB"),
            type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let p = ResolvedProperties {
            representation: Representation::Text,
            length_kind: dfdl_core::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let id1 = b.add_term_with_props(b1.name.clone(), TermKind::Element(b1), p.clone()).unwrap();
        let id2 = b.add_term_with_props(b2.name.clone(), TermKind::Element(b2), p).unwrap();

        let choice = dfdl_core::schema::ir::CompiledChoice {
            branches: alloc::vec![id1, id2],
        };
        let ch_id = b.add_term_with_props(dfdl_core::types::QName::local("ch"), TermKind::Choice(choice), ResolvedProperties::default()).unwrap();
        let root = dfdl_core::schema::ir::CompiledElement {
            name: dfdl_core::types::QName::local("root"),
            type_ir: dfdl_core::schema::ir::CompiledType::Complex(ch_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = b.add_term_with_props(root.name.clone(), TermKind::Element(root), ResolvedProperties::default()).unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // Select branch optB
        let mut root_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_elem.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(dfdl_core::types::QName::local("optB"), dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(99)))
        )).unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(root_elem);

        let mut writer = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        writer.flush().unwrap();
        assert_eq!(core::str::from_utf8(writer.into_sink().as_slice()).unwrap(), "99");
    }


    #[test]
    fn test_wave3_stop_value_empty_policy_and_unordered_unparse() {
        use dfdl_core::schema::ir::{
            EmptyValueDelimiterPolicy, LengthKind, OccursCountKind, SequenceKind,
            SeparatorPosition,
        };

        // 1. occursCountKind="stopValue" emits stop value after array elements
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
                dfdl_core::types::QName::local("item"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("item"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let seq_id = b
            .add_term(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![item_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let stop_schema = b.build_semantic().unwrap();

        let mut sr = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        sr.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("item"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("x".into())),
            ),
        ))
        .unwrap();
        let doc = dfdl_core::infoset::InfosetDocument::with_root(sr);
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&stop_schema, &mut w).unparse_document(&doc).unwrap();
        w.flush().unwrap();
        assert_eq!(w.into_sink().into_vec(), b"x,STOP,");

        // 2. emptyValueDelimiterPolicy gating across none / initiator / terminator / both
        for (policy, expected) in [
            (EmptyValueDelimiterPolicy::None, b"".as_slice()),
            (EmptyValueDelimiterPolicy::Initiator, b"[".as_slice()),
            (EmptyValueDelimiterPolicy::Terminator, b"]".as_slice()),
            (EmptyValueDelimiterPolicy::Both, b"[]".as_slice()),
        ] {
            let mut bp = dfdl_core::schema::builder::SchemaBuilder::new();
            let eid = bp
                .add_term_with_props(
                    dfdl_core::types::QName::local("e"),
                    TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                        name: dfdl_core::types::QName::local("e"),
                        type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                            dfdl_core::infoset::DfdlSimpleType::String,
                        ),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        initiator_prop: Some("[".into()),
                        terminator_prop: Some("]".into()),
                        empty_value_delimiter_policy: policy,
                        ..Default::default()
                    },
                )
                .unwrap();
            bp.set_root(eid);
            let sch = bp.build_semantic().unwrap();
            let doc_e = dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("e"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::new())),
                ),
            );
            let mut we = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            UnparserEngine::new(&sch, &mut we).unparse_document(&doc_e).unwrap();
            we.flush().unwrap();
            assert_eq!(we.into_sink().into_vec(), expected);
        }

        // 3. Unordered sequence unparses out-of-order infoset children in document order
        let mut bu = dfdl_core::schema::builder::SchemaBuilder::new();
        let a_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("a"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("a"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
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
        let b_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("b"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("b"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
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
        let u_seq = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("seq"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![a_id, b_id],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let u_root = bu
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(u_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bu.set_root(u_root);
        let u_schema = bu.build_semantic().unwrap();

        let mut ur = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        ur.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("b"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("B1".into())),
            ),
        ))
        .unwrap();
        ur.try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("a"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("A1".into())),
            ),
        ))
        .unwrap();
        let doc_u = dfdl_core::infoset::InfosetDocument::with_root(ur);
        let mut wu = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&u_schema, &mut wu).unparse_document(&doc_u).unwrap();
        wu.flush().unwrap();
        assert_eq!(wu.into_sink().into_vec(), b"B1,A1");
    }


    #[test]
    fn test_stop_value_unparse_coerces_to_element_type() {
        // Binary xs:int with occursStopValue="-1" must emit 4-byte 0xFFFFFFFF (not ASCII or hex byte).
        let mut b_bin = SchemaBuilder::new();
        let mut bin_props = ResolvedProperties {
            representation: dfdl_core::schema::ir::Representation::Binary,
            length_kind: dfdl_core::schema::ir::LengthKind::Implicit,
            occurs_count_kind: dfdl_core::schema::ir::OccursCountKind::StopValue,
            ..Default::default()
        };
        bin_props.ext_mut().occurs_stop_value = Some("-1".into());
        let stop_bin_id = b_bin
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("item"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::Int,
                    ),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        let seq_bin = b_bin
            .add_term(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![stop_bin_id],
                }),
            )
            .unwrap();
        let root_bin = b_bin
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_bin),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_bin.set_root(root_bin);
        let schema_bin = b_bin.build_semantic().unwrap();
        let mut root_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("item"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(7)),
                ),
            ))
            .unwrap();
        let mut w_bin = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema_bin, &mut w_bin)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(root_el))
            .unwrap();
        w_bin.flush().unwrap();
        assert_eq!(
            w_bin.into_sink().into_vec(),
            alloc::vec![0, 0, 0, 7, 0xFF, 0xFF, 0xFF, 0xFF]
        );

        // Text xs:int with textNumberPattern="000" and occursStopValue="9" must emit "009".
        let mut b_txt = SchemaBuilder::new();
        let mut txt_props = ResolvedProperties {
            representation: dfdl_core::schema::ir::Representation::Text,
            length_kind: dfdl_core::schema::ir::LengthKind::Delimited,
            occurs_count_kind: dfdl_core::schema::ir::OccursCountKind::StopValue,
            ..Default::default()
        };
        txt_props.ext_mut().occurs_stop_value = Some("9".into());
        txt_props.text_number_extras_mut().text_number_pattern = Some("000".into());
        let stop_txt_id = b_txt
            .add_term_with_props(
                dfdl_core::types::QName::local("item"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("item"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::Int,
                    ),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                txt_props,
            )
            .unwrap();
        let seq_props = ResolvedProperties {
            separator_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(",".into())),
            ..Default::default()
        };
        let seq_txt = b_txt
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![stop_txt_id],
                }),
                seq_props,
            )
            .unwrap();
        let root_txt = b_txt
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_txt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_txt.set_root(root_txt);
        let schema_txt = b_txt.build_semantic().unwrap();
        let mut root_txt_el = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_txt_el
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("item"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(4)),
                ),
            ))
            .unwrap();
        let mut w_txt = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema_txt, &mut w_txt)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(root_txt_el))
            .unwrap();
        w_txt.flush().unwrap();
        assert_eq!(w_txt.into_sink().into_vec(), b"004,009");
    }


    /// Verifies Wave C4A unparser fixes across P0-17, P1-20, P1-21, P1-23, and P1-24:
    /// - P0-17 binary integer bit-width overflow, OVC validation, and `occursCountKind="expression"` > `maxOccurs`.
    /// - P1-20 `xs:string` `lengthKind="implicit"` padding to `maxLength`.
    /// - P1-21 partial/absent array default materialization.
    /// - P1-23 `PrefixLengthDescriptor` byteOrder, UTF-16 variable surrogate count, binary `literalValue` nil raw byte `%#rFF;`.
    /// - P1-24 dynamic escape property character entity decoding (`%#x5C;`).
    #[test]
    fn test_wave_c4a_unparser_overflow_ovc_occurs_defaults_and_prefixed() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::schema::ir::{
            CompiledEscapeScheme, DfdlProp, EscapeKind, LengthUnits, NilKind, OccursCountKind,
            PrefixLengthDescriptor, Utf16Width,
        };
        use alloc::{boxed::Box, vec};

        // 1. P0-17: 5-bit unsigned integer unparse overflow (> 31 fails even with ByteOrder::BigEndian fast-path).
        let mut bu = SchemaBuilder::new();
        let u5_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("u"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("u"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_prop: Some(DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        bu.set_root(u5_id);
        let u5_schema = bu.build_semantic().unwrap();
        let over_u5 = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("u"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(32)),
            ),
        );
        let mut w_u5 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert!(UnparserEngine::new(&u5_schema, &mut w_u5).unparse_document(&over_u5).is_err());

        // 2. P1-20 (xs:string lengthKind="implicit" unparse uses maxLength=3) + P1-21 (partial array completes minOccurs=2 with default "Z").
        let mut bm = SchemaBuilder::new();
        let mut imp_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Implicit,
            text_pad_kind: dfdl_core::schema::ir::TextPadKind::PadChar,
            text_pad_char: "_".into(),
            ..Default::default()
        };
        imp_props.facets.max_length = Some(3);
        let imp_id = bm
            .add_term_with_props(
                dfdl_core::types::QName::local("imp"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("imp"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 2,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("Z".into())),
                }),
                imp_props,
            )
            .unwrap();
        // P0-17 occursCountKind="expression" exceeding maxOccurs emits ValidationError under Limited.
        let mut expr_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(DfdlProp::Constant(1)),
            length_units: LengthUnits::Bytes,
            occurs_count_kind: OccursCountKind::Expression,
            ..Default::default()
        };
        expr_props.occurs_count_prop = Some(DfdlProp::Constant(2));
        let expr_id = bm
            .add_term_with_props(
                dfdl_core::types::QName::local("ex"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("ex"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                expr_props,
            )
            .unwrap();
        let seq_m = bm
            .add_term(
                dfdl_core::types::QName::local("seqm"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![imp_id, expr_id],
                }),
            )
            .unwrap();
        let root_m = bm
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_m),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bm.set_root(root_m);
        let m_schema = bm.build_semantic().unwrap();

        let mut root_m_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        for (name, v) in [("imp", "A"), ("ex", "1"), ("ex", "2")] {
            root_m_elem
                .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                    dfdl_core::infoset::tree::InfosetElement::simple(
                        dfdl_core::types::QName::local(name),
                        dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(v.into())),
                    ),
                ))
                .unwrap();
        }
        let m_doc = dfdl_core::infoset::InfosetDocument::with_root(root_m_elem);
        let mut w_off = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_off = UnparserEngine::new(&m_schema, &mut w_off);
        u_off.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        u_off.unparse_document(&m_doc).unwrap();
        drop(u_off);
        w_off.flush().unwrap();
        // imp[0]="A__" (3 bytes), defaulted imp[1]="Z__" (3 bytes), ex[0..2]="12"
        assert_eq!(w_off.into_sink().into_vec(), b"A__Z__12");

        let mut w_lim = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_lim = UnparserEngine::new(&m_schema, &mut w_lim);
        u_lim.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
        let err_lim = u_lim.unparse_document(&m_doc).unwrap_err();
        assert_eq!(err_lim.kind, DFDLErrorKind::Validation);

        // 3. P1-23 binary literalValue nil emits raw byte 0xFF (not UTF-8 0xC3 0xBF) +
        // UTF-16 variable prefixed length counts surrogate pair as 1 Unicode scalar char.
        let mut bn = SchemaBuilder::new();
        let bin_nil_id = bn
            .add_term_with_props(
                dfdl_core::types::QName::local("bn"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("bn"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%#rFF;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut u16_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf16Be,
            encoding_prop: DfdlProp::Constant(EncodingKind::Utf16Be),
            encoding_unit_bits: 16,
            length_kind: LengthKind::Prefixed,
            length_units: LengthUnits::Characters,
            prefix_length_type: Some(Box::new(PrefixLengthDescriptor {
                name: "unsignedByte".into(),
                representation: Representation::Binary,
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            })),
            ..Default::default()
        };
        u16_props.ext_mut().utf16_width = Utf16Width::Variable;
        let u16_id = bn
            .add_term_with_props(
                dfdl_core::types::QName::local("u16"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("u16"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                u16_props,
            )
            .unwrap();
        let seq_n = bn
            .add_term(
                dfdl_core::types::QName::local("seqn"),
                TermKind::Sequence(dfdl_core::schema::ir::CompiledSequence {
                    members: alloc::vec![bin_nil_id, u16_id],
                }),
            )
            .unwrap();
        let root_n = bn
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Complex(seq_n),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bn.set_root(root_n);
        let n_schema = bn.build_semantic().unwrap();

        let mut root_n_elem = dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        root_n_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("bn"),
                    dfdl_core::infoset::state::ElementState::Nil,
                ),
            ))
            .unwrap();
        root_n_elem
            .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
                dfdl_core::infoset::tree::InfosetElement::simple(
                    dfdl_core::types::QName::local("u16"),
                    dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("\u{1F600}".into())),
                ),
            ))
            .unwrap();
        let n_doc = dfdl_core::infoset::InfosetDocument::with_root(root_n_elem);
        let mut w_n = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&n_schema, &mut w_n).unparse_document(&n_doc).unwrap();
        w_n.flush().unwrap();
        // Raw 0xFF (binary literalValue nil) + prefix len 0x01 (1 Unicode scalar char) + U+1F600 UTF-16BE (D8 3D DE 00)
        assert_eq!(w_n.into_sink().into_vec(), vec![0xFF, 0x01, 0xD8, 0x3D, 0xDE, 0x00]);

        // 4. P1-24: dynamic escape property entity decoding ("%#x5C;" -> '\') on unparse
        let mut be = SchemaBuilder::new();
        let mut esc_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(",".into()),
            ..Default::default()
        };
        esc_props.escape_scheme = Some(Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("{ '%#x5C;' }".into()),
            ..Default::default()
        }));
        let e_id = be
            .add_term_with_props(
                dfdl_core::types::QName::local("e"),
                TermKind::Element(dfdl_core::schema::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("e"),
                    type_ir: dfdl_core::schema::ir::CompiledType::Simple(
                        dfdl_core::infoset::DfdlSimpleType::String,
                    ),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                esc_props,
            )
            .unwrap();
        be.set_root(e_id);
        let esc_schema = be.build_semantic().unwrap();
        let esc_doc = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("e"),
                dfdl_core::infoset::state::ElementState::Value(DfdlValue::String("a,b".into())),
            ),
        );
        let mut w_e = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&esc_schema, &mut w_e).unparse_document(&esc_doc).unwrap();
        w_e.flush().unwrap();
        assert_eq!(w_e.into_sink().into_vec(), b"a\\,b,");
    }


    /// Verifies Wave C4B P2-8, P2-9, and P2-10 unparser conformance:
    /// - P2-8 required simple hidden element with no default/OVC/nillable raises Unparse Error & byte-boundary `bitOrder` restores.
    /// - P2-9 unordered sequence synthesizes missing default / hidden / forward OVC members.
    /// - P2-10 acyclic suspension chain > 16 hops resolves cleanly without spurious deadlock.
    #[test]
    fn test_wave_c4b_unparser_hidden_bitorder_unordered_and_deep_ovc() {
        use dfdl_core::infoset::state::ElementState;
        use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
        use dfdl_core::schema::ir::{
            AlignmentUnits, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            LengthUnits, SequenceKind,
        };
        use alloc::{format, vec};

        // 1. P2-8: Required simple hidden element with no default/OVC/nillable fails on unparse.
        let mut bh = SchemaBuilder::new();
        let req_hid = bh
            .add_term_with_props(
                dfdl_core::types::QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("h"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    is_hidden: true,
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let h_seq = bh
            .add_term(
                dfdl_core::types::QName::local("hs"),
                TermKind::Sequence(CompiledSequence { members: vec![req_hid] }),
            )
            .unwrap();
        let h_root = bh
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: CompiledType::Complex(h_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bh.set_root(h_root);
        let h_schema = bh.build_semantic().unwrap();
        let mut wh = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        assert!(
            UnparserEngine::new(&h_schema, &mut wh)
                .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                    InfosetElement::complex(dfdl_core::types::QName::local("root"))
                ))
                .is_err()
        );

        // 2. P2-8: Byte-boundary bitOrder restoration on child exit allows following separator in caller MSBF.
        let mut bb = SchemaBuilder::new();
        let lsbf_child = bb
            .add_term_with_props(
                dfdl_core::types::QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("a"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    byte_order_prop: DfdlProp::Constant(ByteOrder::LittleEndian),
                    alignment_units: AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_prop: Some(DfdlProp::Constant(8)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_b = ResolvedProperties {
            separator_prop: Some(",".into()),
            ..Default::default()
        };
        let b_seq = bb
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence { members: vec![lsbf_child] }),
                seq_b,
            )
            .unwrap();
        let b_root = bb
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: CompiledType::Complex(b_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bb.set_root(b_root);
        let b_schema = bb.build_semantic().unwrap();
        let mut b_elem = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        b_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("a"),
                ElementState::Value(DfdlValue::UnsignedByte(0xAB)),
            )))
            .unwrap();
        let mut wb = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eb = UnparserEngine::new(&b_schema, &mut wb);
        eb.unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(b_elem))
            .unwrap();
        assert_eq!(wb.bit_order(), BitOrder::MostSignificantBitFirst);

        // 3. P2-9: Unordered sequence synthesizes hidden OVC & missing default + resolves forward OVC suspension.
        let mut bu = SchemaBuilder::new();
        let mut fwd_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(DfdlProp::Constant(1)),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        fwd_props.output_value_calc_prop = Some(DfdlProp::parse_str("{ ../b + 1 }").unwrap());
        let fwd_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("fwd"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("fwd"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                fwd_props,
            )
            .unwrap();
        let b_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("b"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut hid_props = ResolvedProperties {
            is_hidden: true,
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(DfdlProp::Constant(1)),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        hid_props.output_value_calc_prop = Some(DfdlProp::parse_str("{ ../b + 2 }").unwrap());
        let hid_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("hid"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("hid"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                hid_props,
            )
            .unwrap();
        let def_id = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("d"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("d"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::UnsignedByte(9)),
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let u_seq = bu
            .add_term_with_props(
                dfdl_core::types::QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![fwd_id, b_id, hid_id, def_id],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let u_root = bu
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: CompiledType::Complex(u_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bu.set_root(u_root);
        let u_schema = bu.build_semantic().unwrap();
        let mut u_elem = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        u_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("fwd"),
                ElementState::NoValue,
            )))
            .unwrap();
        u_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("b"),
                ElementState::Value(DfdlValue::UnsignedByte(10)),
            )))
            .unwrap();
        let mut wu = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&u_schema, &mut wu)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(u_elem))
            .unwrap();
        wu.flush().unwrap();
        assert_eq!(wu.into_sink().into_vec(), vec![11, 10, 12, 9]);

        // 4. P2-10: Acyclic chain of 18 > MAX_SUSPENSION_PASSES (16) OVC elements resolves cleanly.
        let mut bc = SchemaBuilder::new();
        let mut member_ids = Vec::new();
        let mut doc_root = InfosetElement::complex(dfdl_core::types::QName::local("root"));
        for i in 0..18usize {
            let mut p = ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(1),
                length_prop: Some(DfdlProp::Constant(1)),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            p.output_value_calc_prop =
                Some(DfdlProp::parse_str(&format!("{{ ../e{} + 1 }}", i + 1)).unwrap());
            let nm = format!("e{}", i);
            let eid = bc
                .add_term_with_props(
                    dfdl_core::types::QName::local(&nm),
                    TermKind::Element(CompiledElement {
                        name: dfdl_core::types::QName::local(&nm),
                        type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p,
                )
                .unwrap();
            member_ids.push(eid);
            doc_root
                .try_add_child(InfosetNode::Element(InfosetElement::simple(
                    dfdl_core::types::QName::local(&nm),
                    ElementState::NoValue,
                )))
                .unwrap();
        }
        let e18_id = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("e18"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("e18"),
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_prop: Some(DfdlProp::Constant(1)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        member_ids.push(e18_id);
        doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                dfdl_core::types::QName::local("e18"),
                ElementState::Value(DfdlValue::UnsignedByte(0)),
            )))
            .unwrap();
        let c_seq = bc
            .add_term(
                dfdl_core::types::QName::local("cs"),
                TermKind::Sequence(CompiledSequence { members: member_ids }),
            )
            .unwrap();
        let c_root = bc
            .add_term(
                dfdl_core::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: dfdl_core::types::QName::local("root"),
                    type_ir: CompiledType::Complex(c_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bc.set_root(c_root);
        let c_schema = bc.build_semantic().unwrap();
        let mut wc = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&c_schema, &mut wc)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(doc_root))
            .unwrap();
        wc.flush().unwrap();
        let expected_chain: Vec<u8> = (0..=18).rev().map(|x| x as u8).collect();
        assert_eq!(wc.into_sink().into_vec(), expected_chain);
    }


#[test]
fn test_wave_pu30_domain1_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement};
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::kernel::unparser::UnparserEngine;
    use dfdl_core::schema::builder::SchemaBuilder;
    use dfdl_core::schema::ir::{
        CompiledElement, CompiledEscapeScheme, CompiledType, EscapeKind, GenerateEscapeBlock,
        LengthKind, LengthUnits, PrefixLengthDescriptor, Representation, ResolvedProperties,
        TermKind, TextJustification, TextPadKind,
    };
    use dfdl_core::types::QName;

    let run_u = |sch: &dfdl_core::schema::semantic::SemanticSchema, doc: &InfosetDocument, bo: BitOrder| {
        let sink = VecByteSink::new();
        let mut w = dfdl_core::io::bitstream::BitWriter::new(sink, bo, ByteOrder::BigEndian);
        UnparserEngine::new(sch, &mut w).unparse_document(doc)?;
        w.flush()?;
        Ok::<Vec<u8>, dfdl_core::error::DFDLError>(w.into_sink().into_vec())
    };
    let single_schema = |st: DfdlSimpleType, props: ResolvedProperties| {
        let mut b = SchemaBuilder::new();
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(st),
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

    // 1. P0-2: escapeBlock + truncateSpecifiedLengthString preserves closing block end.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(5),
                truncate_specified_length_string: true,
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: String::from(" "),
                text_string_justification: TextJustification::Left,
                escape_scheme: Some(Box::new(CompiledEscapeScheme {
                    escape_kind: EscapeKind::EscapeBlock,
                    escape_block_start: Some(String::from("[")),
                    escape_block_end: Some(String::from("]")),
                    generate_escape_block: GenerateEscapeBlock::Always,
                    ..Default::default()
                })),
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("abcdefgh"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst).unwrap(),
            b"[abc]"
        );
    }

    // 2. P0-2: escapeCharacter + extraEscapedCharacters + truncate removes trailing escaped char instead of leaving dangling '\'.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(3),
                truncate_specified_length_string: true,
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: String::from(" "),
                text_string_justification: TextJustification::Left,
                escape_scheme: Some(Box::new(CompiledEscapeScheme {
                    escape_kind: EscapeKind::EscapeCharacter,
                    escape_character: Some(String::from("\\")),
                    extra_escaped_characters: alloc::vec![','],
                    ..Default::default()
                })),
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("ab,cd"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst).unwrap(),
            b"ab "
        );
    }

    // 3. P0-2: Unmappable tail beyond truncateSpecifiedLengthString target is truncated before check_unmappable_text.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                encoding_error_policy_error: true,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(3),
                truncate_specified_length_string: true,
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("abc€"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst).unwrap(),
            b"abc"
        );
    }

    // 4. P0-3: UTF-8 multi-byte prefix unparse computes fixed-point length with prefixIncludesPrefixLength="yes".
    {
        let mut desc = PrefixLengthDescriptor::for_builtin("xs:int");
        desc.representation = Representation::Text;
        desc.encoding = Some(EncodingKind::Utf8);
        desc.length_units = LengthUnits::Characters;
        desc.length = Some(3);
        desc.text_pad_kind = Some(TextPadKind::PadChar);
        desc.pad_char = Some('€');
        desc.text_number_justification = Some(TextJustification::Right);
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                prefix_includes_prefix_length: true,
                prefix_length_type: Some(Box::new(desc)),
                ..Default::default()
            },
        );
        let r_abcde = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("abcde"))),
        );
        // "abcde" (5 bytes): self prefix 10 -> "€10" = 5 bytes => 5 + 5 = 10.
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r_abcde), BitOrder::MostSignificantBitFirst).unwrap(),
            "€10abcde".as_bytes()
        );
        // "abcd" (4 bytes): oscillates (9 => 7+4=11 => "€11" is 5 => 5+4=9 => ...), returns Unparse error.
        let r_abcd = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("abcd"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r_abcd), BitOrder::MostSignificantBitFirst)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // 5. P0-4: Raw-byte pad entity %#r20; with UTF-16BE raises SDE on unparse.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf16Be,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(4),
                text_pad_kind: TextPadKind::PadChar,
                text_pad_char: String::from("%#r20;"),
                text_string_justification: TextJustification::Left,
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("AB"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // 6. P1-1: textPadKind="none" + lengthUnits="characters" fills unused region on fixed-width, errors on variable-width.
    {
        let sch_fixed = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(5),
                text_pad_kind: TextPadKind::None,
                fill_byte: 0x20,
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("AB"))),
        );
        assert_eq!(
            run_u(&sch_fixed, &InfosetDocument::with_root(r.clone()), BitOrder::MostSignificantBitFirst).unwrap(),
            b"AB   "
        );
        let sch_var = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(5),
                text_pad_kind: TextPadKind::None,
                ..Default::default()
            },
        );
        assert_eq!(
            run_u(&sch_var, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // 7. P1-3: X-DFDL-HEX-LSBF unparses LSB-first even under MSBF writer.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::HexLsbf,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(2),
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("AB"))),
        );
        // 'A' (0xA) in low bits, 'B' (0xB) in high bits => 0xBA.
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst).unwrap(),
            alloc::vec![0xBA]
        );
    }

    // 8. P2-2: Direct-IR DfdlSimpleType::String with Representation::Binary unparses as text.
    {
        let sch = single_schema(
            DfdlSimpleType::String,
            ResolvedProperties {
                representation: Representation::Binary,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        );
        let r = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("42"))),
        );
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(r), BitOrder::MostSignificantBitFirst).unwrap(),
            b"42"
        );
    }
}


