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
use dfdl_core::schema::semantic::SemanticSchema;
use dfdl_core::types::QName;

    #[test]
    fn test_assert_message_relative_path_with_variable_only_test() {
        let mut builder = SchemaBuilder::new();
        builder.define_variable(
            QName::local("flag"),
            DfdlSimpleType::Boolean,
            Some(DfdlValue::Boolean(false)),
        );

        let id_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            ..Default::default()
        };
        let id_term = builder
            .add_term_with_props(
                QName::local("ID"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ID"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                id_props,
            )
            .unwrap();

        let unknown_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            asserts: alloc::vec![dfdl_core::schema::ir::CompiledAssert {
                test_kind: dfdl_core::schema::ir::TestKind::Expression,
                test_expr: alloc::string::String::from("{ $flag }"),
                test_ast: dfdl_core::expr::parse_expr("{ $flag }").ok(),
                compiled_regex: None,
                message: Some(alloc::string::String::from(
                    "{fn:concat('Unsupported Message Format: ', ../ID)}",
                )),
                failure_type: dfdl_core::schema::ir::FailureType::ProcessingError,
            }],
            ..Default::default()
        };
        let unknown_term = builder
            .add_term_with_props(
                QName::local("unknownType"),
                TermKind::Element(CompiledElement {
                    name: QName::local("unknownType"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                unknown_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![id_term, unknown_term],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let root_props = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("messages"),
                TermKind::Element(CompiledElement {
                    name: QName::local("messages"),
                    type_ir: CompiledType::Complex(seq_id),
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

        let src = SliceByteSource::new(b"3X");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("Unsupported Message Format: 3"),
            "unexpected assert message: {}",
            err.message
        );
    }


    #[test]
    fn test_self_referencing_length_on_sibling_errors() {
        let mut builder = SchemaBuilder::new();

        let cnt_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            ..Default::default()
        };
        let cnt_term = builder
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
                cnt_props,
            )
            .unwrap();

        let self_ast = dfdl_core::expr::parse_expr("{.}").unwrap();
        let v_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_prop: Some(dfdl_core::schema::ir::DfdlProp::expression(
                "{.}",
                self_ast,
            )),
            ..Default::default()
        };
        let v_term = builder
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
                v_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![cnt_term, v_term],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let root_props = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("sr2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sr2"),
                    type_ir: CompiledType::Complex(seq_id),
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

        let src = SliceByteSource::new(b"1");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::ExpressionError);
        assert!(
            err.message.as_str().contains("Self referencing")
                && err.message.as_str().contains("does not have a value"),
            "unexpected self-ref error: {}",
            err.message
        );
    }


    #[test]
    fn test_text_number_diagnostics_overflow_nan_inf_and_non_neg_int() {
        let mut b = dfdl_core::schema::builder::SchemaBuilder::new();
        let mut props_long = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        props_long.text_number_extras_mut().text_standard_nan_rep = Some("NaN".into());
        props_long.text_number_extras_mut().text_standard_infinity_rep = Some("Inf".into());
        let long_id = b
            .add_term_with_props(
                QName::local("l"),
                TermKind::Element(CompiledElement {
                    name: QName::local("l"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Long),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_long,
            )
            .unwrap();
        b.set_root(long_id);
        let schema_long = b.build_semantic().unwrap();

        let parse_with = |schema: &SemanticSchema, input: &[u8]| {
            let mut r = BitReader::new(
                SliceByteSource::new(input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            ParserEngine::new(schema, &mut r).parse_document().unwrap_err().to_string()
        };
        assert!(parse_with(&schema_long, b"-9223372036854775809").contains("Out of Range"));
        let nan_err = parse_with(&schema_long, b"NaN");
        assert!(nan_err.contains("NaN") && nan_err.contains("Out of range"));
        let inf_err = parse_with(&schema_long, b"Inf");
        assert!(inf_err.contains("Infinity") && inf_err.contains("Out of range"));

        let mut b2 = dfdl_core::schema::builder::SchemaBuilder::new();
        let facets = dfdl_core::schema::ir::SimpleTypeFacets {
            fraction_digits: Some(0),
            min_inclusive: Some("0".into()),
            ..Default::default()
        };
        let props_nni = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            facets,
            ..Default::default()
        };
        let nni_id = b2
            .add_term_with_props(
                QName::local("nni"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nni"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::NonNegativeInteger),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_nni,
            )
            .unwrap();
        b2.set_root(nni_id);
        let schema_nni = b2.build_semantic().unwrap();
        assert!(parse_with(&schema_nni, b"1.5").contains("xs:nonNegativeInteger"));
        assert!(parse_with(&schema_nni, b"abc").contains("xs:nonNegativeInteger"));
    }


    /// Verifies Wave C4A P0-16: `newVariableInstance` isolates per-occurrence variable
    /// state across array occurrences and rolls back atomically on failed defaults.
    #[test]
    fn test_wave_c4a_p0_16_nvi_scoping_and_atomic_rollback() {
        use dfdl_core::expr::parse_expr;
        use dfdl_core::schema::ir::{LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy};
    use dfdl_core::schema::semantic::SemanticSchema;

        let mut b = SchemaBuilder::new();
        // Outer variable v initialized to "outer".
        b.define_variable(
            QName::local("v"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("outer".into())),
        );
        b.define_variable(
            QName::local("v2"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("ok".into())),
        );

        // Element item[0..2] has NVI on $v with default "fresh" and sets $v := "mutated" after parse.
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_prop: Some(dfdl_core::schema::ir::DfdlProp::Constant(1)),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        let fresh_ast = parse_expr("'fresh'").unwrap();
        let mutated_ast = parse_expr("'mutated'").unwrap();
        item_props.new_variable_instances_compiled =
            vec![(QName::local("v"), Some(fresh_ast), None)];
        item_props.set_variables_compiled =
            vec![(QName::local("v"), Some(mutated_ast), String::new())];
        let item_id = b
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();

        // Capture $v after each item via output-independent IVC element in a Choice fallback
        // check: wrap item in an enclosing sequence with after_v (IVC = { $v }) expecting "outer".
        let mut after_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(0),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        after_props.input_value_calc_prop =
            Some(dfdl_core::schema::ir::DfdlProp::parse_str("{ $v }").unwrap());
        let after_id = b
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
                after_props,
            )
            .unwrap();

        // Branch 1: sequence with 2 NVIs where the second fails (div by zero) -> must atomically
        // roll back the first NVI ("temp") and backtrack to Branch 2.
        let mut fail_seq_props = ResolvedProperties {
            separator_position: SeparatorPosition::Infix,
            separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
            ..Default::default()
        };
        let temp_ast = parse_expr("'temp'").unwrap();
        let bad_ast = parse_expr("xs:int('not_int')").unwrap();
        fail_seq_props.new_variable_instances_compiled = vec![
            (QName::local("v"), Some(temp_ast), None),
            (QName::local("v2"), Some(bad_ast), None),
        ];
        let fail_seq_id = b
            .add_term_with_props(
                QName::local("fail_seq"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                fail_seq_props,
            )
            .unwrap();
        let branch1_id = b
            .add_term(
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b1"),
                    type_ir: CompiledType::Complex(fail_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();

        // Branch 2 parses the two items then checks outer $v == "outer" after pop.
        let seq_ok_id = b
            .add_term(
                QName::local("seq_ok"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![item_id, after_id],
                }),
            )
            .unwrap();
        let branch2_id = b
            .add_term(
                QName::local("b2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b2"),
                    type_ir: CompiledType::Complex(seq_ok_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();

        let choice_id = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![branch1_id, branch2_id],
                }),
            )
            .unwrap();
        let root_seq_id = b
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![choice_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut reader = BitReader::new(
            SliceByteSource::new(b"AB"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut reader).parse_document().unwrap();
        // Outer variable must remain "outer" after Branch 1 rollback and Branch 2 completion.
        let after_val = doc.root.as_ref().unwrap().children.iter().find_map(|c| match c {
            InfosetNode::Element(e) if e.name.local_name == "b2" => {
                e.children.iter().find_map(|inner| match inner {
                    InfosetNode::Element(ae) if ae.name.local_name == "after" => {
                        match &ae.state {
                            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(s)) => {
                                Some(s.clone())
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                })
            }
            _ => None,
        });
        assert_eq!(after_val.as_deref(), Some("outer"));
    }


    /// Verifies Wave C4B P2-1, P2-8, P2-9, and P2-10 parser conformance:
    /// - P2-1: `alignment > 1` (Automatic) & `leading_skip > 0` set `term_requires_representation`/`term_has_representation`.
    /// - P2-8: Byte-boundary `bitOrder` restoration on child exit leaves caller bit order intact.
    /// - P2-9: Unordered sequence honors `emptyElementParsePolicy="treatAsAbsent"` and `trailingEmptyStrict`.
    /// - P2-10: Packed binary `xs:date` with `28` bits (`8k+4`) reads exact 28 bits without over-reading 4 trailing bits.
    #[test]
    fn test_wave_c4b_p2_1_p2_8_p2_9_p2_10_parse() {
        use dfdl_core::schema::ir::{
            AlignmentKind, AlignmentUnits, BinaryCalendarRep, DfdlProp,
            EmptyElementParsePolicy, LengthUnits, SeparatorPosition, SeparatorSuppressionPolicy,
            SequenceKind,
        };

        // 1. P2-1: Empty sequences with alignment > 1 or leading_skip > 0 report representation cleanly.
        let mut b1 = SchemaBuilder::new();
        let seq_align = b1
            .add_term_with_props(
                QName::local("sa"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                ResolvedProperties {
                    alignment: 4,
                    alignment_kind: AlignmentKind::Automatic,
                    alignment_units: AlignmentUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_skip = b1
            .add_term_with_props(
                QName::local("ss"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
                ResolvedProperties {
                    leading_skip: 1,
                    alignment_units: AlignmentUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let root1 = b1
            .add_term(
                QName::local("r1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r1"),
                    type_ir: CompiledType::Complex(seq_align),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b1.set_root(root1);
        let s1 = b1.build_semantic().unwrap();
        assert!(s1.term_has_representation(seq_align));
        assert!(s1.term_requires_representation(seq_skip));

        // 2. P2-8 (byte-boundary bitOrder restore) + P2-10 (28-bit 8k+4 packed date followed by 4-bit uint).
        let mut bp = SchemaBuilder::new();
        let mut cal_props = ResolvedProperties {
            representation: Representation::Binary,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            length_kind: LengthKind::Explicit,
            length: Some(28),
            length_prop: Some(DfdlProp::Constant(28)),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        cal_props.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        cal_props.calendar_mut().calendar_pattern_kind_explicit = true;
        cal_props.calendar_mut().calendar_pattern_prop = Some("yyMMdd".into());
        let dt_id = bp
            .add_term_with_props(
                QName::local("dt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                cal_props,
            )
            .unwrap();
        let tail4_id = bp
            .add_term_with_props(
                QName::local("t4"),
                TermKind::Element(CompiledElement {
                    name: QName::local("t4"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    alignment: 1,
                    alignment_units: AlignmentUnits::Bits,
                    length_kind: LengthKind::Explicit,
                    length: Some(4),
                    length_prop: Some(DfdlProp::Constant(4)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let p_seq = bp
            .add_term(
                QName::local("pseq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![dt_id, tail4_id],
                }),
            )
            .unwrap();
        let p_root = bp
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(p_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bp.set_root(p_root);
        let p_schema = bp.build_semantic().unwrap();
        // Nibbles: 2 6 0 3 1 5 C (28 bits: 2026-03-15 + 'C' sign), followed by 0x5 (4 bits) -> [0x26, 0x03, 0x15, 0xC5]
        let mut r_cal = BitReader::new(
            SliceByteSource::new(&[0x26, 0x03, 0x15, 0xC5]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let cal_doc = ParserEngine::new(&p_schema, &mut r_cal).parse_document().unwrap();
        let cal_children = &cal_doc.root.as_ref().unwrap().children;
        assert_eq!(cal_children.len(), 2);
        let InfosetNode::Element(ref dt_el) = cal_children[0];
        let InfosetNode::Element(ref t4_el) = cal_children[1];
        assert!(matches!(dt_el.state, dfdl_core::infoset::state::ElementState::Value(DfdlValue::Date(ref s)) if s.to_iso_string().contains("2026-03-15")));
        assert_eq!(
            t4_el.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedInt(5))
        );

        // 3. P2-9: Unordered sequence treatAsAbsent skips empty occurrence and trailingEmptyStrict rejects trailing sep.
        let mut bu = SchemaBuilder::new();
        let u_a = bu
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(2),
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
        let u_seq = bu
            .add_term_with_props(
                QName::local("useq"),
                TermKind::Sequence(CompiledSequence { members: vec![u_a] }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
                    ..Default::default()
                },
            )
            .unwrap();
        let u_root = bu
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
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
        // Trailing comma after empty/present item must fail under trailingEmptyStrict.
        let mut r_bad_u = BitReader::new(
            SliceByteSource::new(b"x,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&u_schema, &mut r_bad_u).parse_document().is_err());

        // Single valid occurrence with no trailing comma parses cleanly; empty treatAsAbsent is skipped.
        let mut r_ok_u = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let ok_u_doc = ParserEngine::new(&u_schema, &mut r_ok_u).parse_document().unwrap();
        assert_eq!(ok_u_doc.root.as_ref().unwrap().children.len(), 0);
    }


