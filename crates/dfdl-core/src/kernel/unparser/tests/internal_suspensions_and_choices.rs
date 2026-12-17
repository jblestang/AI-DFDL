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
    fn test_wave_pu5a_suspensions_and_prefixes() {
        use crate::schema::ir::{
            BinaryNumberRep, CompiledElement, CompiledEscapeScheme, CompiledSequence, CompiledType,
            DfdlProp, EscapeKind, LengthKind, LengthUnits, NilKind, PrefixLengthDescriptor,
            Representation, SequenceKind, TextJustification, TextPadKind,
        };

        // 1. P0-28: Dynamic separator error propagation & forward-reference suspension via eval_runtime_dfdl_prop
        let mut bs = SchemaBuilder::new();
        let mut item_props = ResolvedProperties {
            representation: Representation::Text,
            ..Default::default()
        };
        item_props
            .text_number_extras_mut()
            .text_standard_decimal_separator_prop =
            DfdlProp::<String>::parse_str("{ ../bad_node }").unwrap();
        let dyn_sep_el = bs
            .add_term_with_props(
                crate::types::QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("item"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let bad_node_seq = bs
            .add_term(
                crate::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![dyn_sep_el],
                }),
            )
            .unwrap();
        let bs_root = bs
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(bad_node_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bs.set_root(bs_root);
        let bs_schema = bs.build_semantic().unwrap();
        let mut bs_root_elem = InfosetElement::complex(crate::types::QName::local("root"));
        bs_root_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("item"),
                ElementState::Value(DfdlValue::Decimal("12.3".into())),
            )))
            .unwrap();
        let mut w_bad = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let dyn_err = UnparserEngine::new(&bs_schema, &mut w_bad)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(bs_root_elem))
            .unwrap_err();
        assert!(
            dyn_err.message.as_str().contains("bad_node")
                || dyn_err.message.as_str().contains("does not exist"),
            "P0-28: expected missing forward property dependency error, got {:?}",
            dyn_err
        );

        // 2. P0-28 & P1-39: Unterminated runtime expression propagates SDE; ParseOnly setVariable skipped before eval
        let mut bp = SchemaBuilder::new();
        bp.define_variable_with_direction(
            crate::types::QName::local("parseVar"),
            crate::infoset::DfdlSimpleType::Int,
            None,
            crate::expr::variables::VariableDirection::ParseOnly,
        );
        let po_el = bp
            .add_term_with_props(
                crate::types::QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("v"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    set_variables_compiled: alloc::vec![(
                        crate::types::QName::local("parseVar"),
                        Some(crate::expr::parse_expr("1 div 0").unwrap()),
                        alloc::string::String::from("{ 1 div 0 }"),
                    )],
                    ..Default::default()
                },
            )
            .unwrap();
        bp.set_root(po_el);
        let po_schema = bp.build_semantic().unwrap();
        let po_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
            crate::types::QName::local("v"),
            ElementState::Value(DfdlValue::String("ok".into())),
        ));
        let mut w_po = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&po_schema, &mut w_po)
            .unparse_document(&po_doc)
            .unwrap();
        assert_eq!(w_po.into_sink().into_vec(), b"ok");

        // 3. P0-29 & P1-44: write_bit_chunk unpacks trailing partial byte using source BitOrder (LSBF -> MSBF)
        let mut src_w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        src_w.write_bits(0b101, 3).unwrap();
        let src_bo = src_w.bit_order();
        src_w.flush().unwrap();
        let src_bytes = src_w.into_sink().into_vec();
        let mut dst_w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::kernel::unparser::suspensions::write_bit_chunk(
            &mut dst_w,
            &src_bytes,
            3,
            0,
            src_bo,
            src_bo,
        )
        .unwrap();
        dst_w.flush().unwrap();
        // Preserves LSBF bitOrder from source chunk: 0b101 in low 3 bits = 0x05.
        assert_eq!(dst_w.into_sink().into_vec(), alloc::vec![0x05]);

        // 4. P0-29: Unordered sequence OVC suspension with rollback + width replay & nested group cursor
        let mut bu = SchemaBuilder::new();
        let ovc_u = bu
            .add_term_with_props(
                crate::types::QName::local("ovc"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ovc"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    output_value_calc_prop: Some(
                        DfdlProp::<String>::parse_str("{ xs:string(../val) }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let val_u = bu
            .add_term_with_props(
                crate::types::QName::local("val"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("val"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    ..Default::default()
                },
            )
            .unwrap();
        let unord_seq = bu
            .add_term_with_props(
                crate::types::QName::local("us"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_u, val_u],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let bu_root = bu
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(unord_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bu.set_root(bu_root);
        let bu_schema = bu.build_semantic().unwrap();
        let mut u_root = InfosetElement::complex(crate::types::QName::local("root"));
        u_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("val"),
                ElementState::Value(DfdlValue::String("42".into())),
            )))
            .unwrap();
        let mut wu = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&bu_schema, &mut wu)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(u_root))
            .unwrap();
        assert_eq!(wu.into_sink().into_vec(), b"42,42");

        // 5. P0-30 & P1-43: Sub-byte Bytes prefix padding, packed/BCD/left-just PrefixLengthDescriptor,
        // nested text digit carry (8 -> 11), and nilled prefixed logicalValue single prefix
        let mut bpx = SchemaBuilder::new();
        let sub_bytes_el = bpx
            .add_term_with_props(
                crate::types::QName::local("bits5"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("bits5"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bits,
                    length: Some(5),
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let sub_bytes_seq = bpx
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![sub_bytes_el],
                }),
                ResolvedProperties {
                    alignment_units: crate::schema::ir::AlignmentUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        let pfx_bytes_box = bpx
            .add_term_with_props(
                crate::types::QName::local("box"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("box"),
                    type_ir: CompiledType::Complex(sub_bytes_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    fill_byte: 0x00,
                    prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        name: "pfxPacked".into(),
                        representation: Representation::Binary,
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        binary_number_rep: BinaryNumberRep::Packed,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bpx.set_root(pfx_bytes_box);
        let pfx_bytes_schema = bpx.build_semantic().unwrap();
        let mut pb_root = InfosetElement::complex(crate::types::QName::local("box"));
        pb_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("bits5"),
                ElementState::Value(DfdlValue::UnsignedInt(0b10101)),
            )))
            .unwrap();
        let mut w_pb = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&pfx_bytes_schema, &mut w_pb)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(pb_root))
            .unwrap();
        w_pb.flush().unwrap();
        // Packed length 1 -> 0x1F (unsigned), followed by 5 bits (0b10101) + 3 fill bits (0b000) = 0xA8
        assert_eq!(w_pb.into_sink().into_vec(), alloc::vec![0x1F, 0xA8]);

        // 5b. Nested text prefixIncludesPrefixLength="yes" digit carry (payload 8 bytes + 1B inner len + 2B outer "11" = 11)
        let mut bcar = SchemaBuilder::new();
        let nested_carry_inner = PrefixLengthDescriptor {
            name: "xs:unsignedByte".into(),
            representation: Representation::Text,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            text_pad_kind: Some(TextPadKind::PadChar),
            pad_char: Some('0'),
            text_number_justification: Some(TextJustification::Right),
            ..Default::default()
        };
        let nested_carry_outer = PrefixLengthDescriptor {
            name: "xs:int".into(),
            representation: Representation::Text,
            length_units: LengthUnits::Bytes,
            nested: Some(alloc::boxed::Box::new(nested_carry_inner)),
            ..Default::default()
        };
        let carry_id = bcar
            .add_term_with_props(
                crate::types::QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("msg"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_includes_prefix_length: true,
                    prefix_length_type: Some(alloc::boxed::Box::new(nested_carry_outer)),
                    ..Default::default()
                },
            )
            .unwrap();
        bcar.set_root(carry_id);
        let carry_schema = bcar.build_semantic().unwrap();
        let carry_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
            crate::types::QName::local("msg"),
            ElementState::Value(DfdlValue::String("ABCDEFGH".into())),
        ));
        let mut w_car = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&carry_schema, &mut w_car)
            .unparse_document(&carry_doc)
            .unwrap();
        // innerLen='2' ("11"), outerLen="11", payload="ABCDEFGH" -> "211ABCDEFGH" (11 bytes!)
        assert_eq!(w_car.into_sink().into_vec(), b"211ABCDEFGH");

        // 5c. P1-43: Nilled prefixed element with nilKind="logicalValue" writes prefix only once
        let mut bnil = SchemaBuilder::new();
        let nil_el = bnil
            .add_term_with_props(
                crate::types::QName::local("n"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("n"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LogicalValue,
                    nil_value_prop: Some(DfdlProp::Constant("99".into())),
                    prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        name: "xs:unsignedByte".into(),
                        representation: Representation::Binary,
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bnil.set_root(nil_el);
        let nil_schema = bnil.build_semantic().unwrap();
        let nil_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
            crate::types::QName::local("n"),
            ElementState::Nil,
        ));
        let mut w_nil = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&nil_schema, &mut w_nil)
            .unparse_document(&nil_doc)
            .unwrap();
        assert_eq!(w_nil.into_sink().into_vec(), b"\x0299");

        // P0-28: dynamic escapeCharacter error propagation
        let mut bes = SchemaBuilder::new();
        let esc_el = bes
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    terminator_prop: Some(DfdlProp::Constant(",".into())),
                    escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("{ ../missing_esc }".into()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        bes.set_root(esc_el);
        let esc_schema = bes.build_semantic().unwrap();
        let esc_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
            crate::types::QName::local("s"),
            ElementState::Value(DfdlValue::String("a,b".into())),
        ));
        let mut w_esc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&esc_schema, &mut w_esc)
            .unparse_document(&esc_doc)
            .is_err());
    }


    #[test]
    fn test_wave_pu5a_defaulting_arrays_separators_and_choices() {
        use crate::schema::ir::{
            CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            OccursCountKind, Representation, SequenceKind, SeparatorPosition,
            SeparatorSuppressionPolicy,
        };

        // 1. P0-31: Required absent complex element whose children can default synthesizes cleanly
        let mut bc = SchemaBuilder::new();
        let def_leaf = bc
            .add_term(
                crate::types::QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("leaf"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("D".into())),
                }),
            )
            .unwrap();
        let sub_seq = bc
            .add_term(
                crate::types::QName::local("subseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![def_leaf],
                }),
            )
            .unwrap();
        let req_complex = bc
            .add_term(
                crate::types::QName::local("cpx"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("cpx"),
                    type_ir: CompiledType::Complex(sub_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let root_seq = bc
            .add_term(
                crate::types::QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![req_complex],
                }),
            )
            .unwrap();
        let bc_root = bc
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bc.set_root(bc_root);
        let bc_schema = bc.build_semantic().unwrap();
        let bc_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::complex(
            crate::types::QName::local("root"),
        ));
        let mut w_bc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&bc_schema, &mut w_bc)
            .unparse_document(&bc_doc)
            .unwrap();
        assert_eq!(w_bc.into_sink().into_vec(), b"D");

        // 2. P1-40: occursCountKind="expression" with minOccurs=1 & default="X" does NOT synthesize defaults when absent
        let mut be = SchemaBuilder::new();
        let expr_arr = be
            .add_term_with_props(
                crate::types::QName::local("e"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("e"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("X".into())),
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::Constant(0)),
                    ..Default::default()
                },
            )
            .unwrap();
        let be_seq = be
            .add_term(
                crate::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![expr_arr],
                }),
            )
            .unwrap();
        let be_root = be
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(be_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        be.set_root(be_root);
        let be_schema = be.build_semantic().unwrap();
        let be_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::complex(
            crate::types::QName::local("root"),
        ));
        let mut w_be = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&be_schema, &mut w_be)
            .unparse_document(&be_doc)
            .is_err());

        // 3. P1-41: anyEmpty + postfix keeps required simple empty separator; nested empty optional sequence
        // rolls back prefix separator; optional element with default is suppressed when absent
        let mut bsep = SchemaBuilder::new();
        let req_empty = bsep
            .add_term(
                crate::types::QName::local("req"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("req"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let opt_with_def = bsep
            .add_term(
                crate::types::QName::local("opt"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("opt"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
            )
            .unwrap();
        let empty_opt_nested_seq = bsep
            .add_term(
                crate::types::QName::local("nseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_with_def],
                }),
            )
            .unwrap();
        let outer_sep_seq = bsep
            .add_term_with_props(
                crate::types::QName::local("oseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![req_empty, empty_opt_nested_seq],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant("|".into())),
                    separator_position: SeparatorPosition::Postfix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let bsep_root = bsep
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(outer_sep_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bsep.set_root(bsep_root);
        let bsep_schema = bsep.build_semantic().unwrap();
        let mut r_sep = InfosetElement::complex(crate::types::QName::local("root"));
        r_sep
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("req"),
                ElementState::Empty,
            )))
            .unwrap();
        let mut w_sep = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&bsep_schema, &mut w_sep)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(r_sep))
            .unwrap();
        // Required empty `req` keeps postfix `|`; absent `nseq` (with optional `opt` having default) suppresses!
        assert_eq!(w_sep.into_sink().into_vec(), b"|");

        // 4. P1-42: branch_can_be_empty rejects required nillable with useNilForDefault="no"
        let mut bch = SchemaBuilder::new();
        let nil_no_def = bch
            .add_term(
                crate::types::QName::local("nn"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("nn"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
            )
            .unwrap();
        let hidden_arr = bch
            .add_term_with_props(
                crate::types::QName::local("ha"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ha"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: Some(DfdlValue::Int(7)),
                }),
                ResolvedProperties {
                    is_hidden: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let vis_br = bch
            .add_term(
                crate::types::QName::local("vb"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("vb"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let br_seq = bch
            .add_term(
                crate::types::QName::local("brseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hidden_arr, vis_br],
                }),
            )
            .unwrap();
        let ch_id = bch
            .add_term(
                crate::types::QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![nil_no_def, br_seq],
                }),
            )
            .unwrap();
        let bch_root = bch
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bch.set_root(bch_root);
        let bch_schema = bch.build_semantic().unwrap();
        let mut w_dummy = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&bch_schema, &mut w_dummy);
        assert!(
            !eng.branch_can_be_empty(nil_no_def),
            "required nillable with useNilForDefault=no cannot be empty"
        );
        assert!(
            eng.branch_matches_element(br_seq, &crate::types::QName::local("vb")),
            "leading hidden default array must not stop branch_matches_element"
        );

        // 5. P1-45 & P2-18: empty xs:int errors, fixed_value defaults, hidden OVC array keeps separators,
        // and unordered sequence skips hidden same-name element
        let mut bmi = SchemaBuilder::new();
        let empty_int = bmi
            .add_term(
                crate::types::QName::local("ei"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ei"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bmi.set_root(empty_int);
        let bmi_schema = bmi.build_semantic().unwrap();
        let mut w_ei = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(
            UnparserEngine::new(&bmi_schema, &mut w_ei)
                .unparse_document(&crate::infoset::InfosetDocument::with_root(
                    InfosetElement::simple(crate::types::QName::local("ei"), ElementState::Empty),
                ))
                .is_err(),
            "empty non-string xs:int without default must return Unparse Error"
        );

        // Hidden OVC array with minOccurs=2 emits sequence separator between occurrences + fixed_value default
        let mut bhov = SchemaBuilder::new();
        let hid_ovc_arr = bhov
            .add_term_with_props(
                crate::types::QName::local("h"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("h"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    is_hidden: true,
                    representation: Representation::Text,
                    output_value_calc_prop: Some(DfdlProp::<String>::parse_str("{ 7 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut fix_props = ResolvedProperties {
            representation: Representation::Text,
            ..Default::default()
        };
        fix_props.ext_mut().fixed_value = Some(DfdlValue::String("FIX".into()));
        let vis_fixed = bhov
            .add_term_with_props(
                crate::types::QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("dup"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                fix_props,
            )
            .unwrap();
        let hid_same_name = bhov
            .add_term_with_props(
                crate::types::QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("dup"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("H".into())),
                }),
                ResolvedProperties {
                    is_hidden: true,
                    representation: Representation::Text,
                    ..Default::default()
                },
            )
            .unwrap();
        let u_seq_dup = bhov
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hid_same_name, vis_fixed],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_prop: Some(DfdlProp::Constant(":".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let o_seq_hov = bhov
            .add_term_with_props(
                crate::types::QName::local("os"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hid_ovc_arr, u_seq_dup],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let bhov_root = bhov
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(o_seq_hov),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bhov.set_root(bhov_root);
        let bhov_schema = bhov.build_semantic().unwrap();
        let mut bhov_elem = InfosetElement::complex(crate::types::QName::local("root"));
        bhov_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("dup"),
                ElementState::Value(DfdlValue::String("V".into())),
            )))
            .unwrap();
        let mut w_bhov = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&bhov_schema, &mut w_bhov)
            .unparse_document(&crate::infoset::InfosetDocument::with_root(bhov_elem))
            .unwrap();
        // Hidden OVC array (7,7) + outer sep (,) + unordered visible `dup`="V" + hidden `dup`="H" ("V:H")
        assert_eq!(w_bhov.into_sink().into_vec(), b"7,7,V:H");
    }


    /// Verifies Wave PU5B kernel conformance across `P0-32` (`dfdl:property` inside parse/unparse),
    /// `P0-33` (`dfdl:contentLength` vs `dfdl:valueLength` padding, prefix exclusion, empty elements,
    /// OVC suspension propagation, and enclosing collision guard), and `P1-47` (unparse root namespace
    /// mismatch & static vs dynamic delimiter/escape conflict).
    #[test]
    fn test_wave_pu5b_content_value_length_property_and_error_classification() {
        use alloc::string::String;
        use crate::error::DFDLErrorKind;
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetElement, InfosetNode};
        use crate::io::{BitReader, SliceByteSource};
        use crate::kernel::parser::ParserEngine;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            PrefixLengthDescriptor,
        };

        // 1. P0-33: Unparse complex contentLength includes explicit ElementUnused fillByte while valueLength excludes it,
        // and simple prefixed contentLength excludes PrefixLength + propagates OVC suspension when dependent is forward.
        let mut b = SchemaBuilder::new();
        let inner_s_id = b
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("s"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq_id = b
            .add_term(
                crate::types::QName::local("iseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_s_id],
                }),
            )
            .unwrap();
        let box_id = b
            .add_term_with_props(
                crate::types::QName::local("box"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("box"),
                    type_ir: CompiledType::Complex(inner_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_prop: Some(DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bytes,
                    fill_byte: b'.',
                    ..Default::default()
                },
            )
            .unwrap();
        let clen_id = b
            .add_term_with_props(
                crate::types::QName::local("clen"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("clen"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        crate::schema::ir::DfdlPropExpr {
                            raw: String::from("{ dfdl:contentLength(../box, 'bytes') }"),
                            ast: crate::expr::parse_expr("dfdl:contentLength(../box, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let vlen_id = b
            .add_term_with_props(
                crate::types::QName::local("vlen"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("vlen"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        crate::schema::ir::DfdlPropExpr {
                            raw: String::from("{ dfdl:valueLength(../box, 'bytes') }"),
                            ast: crate::expr::parse_expr("dfdl:valueLength(../box, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let pfx_str_id = b
            .add_term_with_props(
                crate::types::QName::local("pstr"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("pstr"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Prefixed,
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        PrefixLengthDescriptor::for_builtin("xs:unsignedByte"),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let pclen_id = b
            .add_term_with_props(
                crate::types::QName::local("pclen"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("pclen"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        crate::schema::ir::DfdlPropExpr {
                            raw: String::from("{ dfdl:contentLength(../pstr, 'bytes') }"),
                            ast: crate::expr::parse_expr("dfdl:contentLength(../pstr, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        // Forward OVC inside complex boxchild so measuring a container with an unresolved OVC child suspends cleanly.
        let emp_id = b
            .add_term_with_props(
                crate::types::QName::local("emp"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("emp"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    fill_byte: b'_',
                    ..Default::default()
                },
            )
            .unwrap();
        let evlen_id = b
            .add_term_with_props(
                crate::types::QName::local("evlen"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("evlen"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        crate::schema::ir::DfdlPropExpr {
                            raw: String::from("{ dfdl:valueLength(../emp, 'bytes') }"),
                            ast: crate::expr::parse_expr("dfdl:valueLength(../emp, 'bytes')")
                                .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let oseq = b
            .add_term_with_props(
                crate::types::QName::local("oseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![clen_id, vlen_id, pclen_id, evlen_id, box_id, pfx_str_id, emp_id],
                }),
                ResolvedProperties {
                    separator_prop: Some(DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let root_id = b
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(oseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let mut box_elem = InfosetElement::complex(crate::types::QName::local("box"));
        box_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("s"),
                ElementState::Value(DfdlValue::String("hi".into())),
            )))
            .unwrap();
        let mut doc_root = InfosetElement::complex(crate::types::QName::local("root"));
        doc_root.try_add_child(InfosetNode::Element(box_elem)).unwrap();
        doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("pstr"),
                ElementState::Value(DfdlValue::String("ABCD".into())),
            )))
            .unwrap();
        doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("emp"),
                ElementState::Empty,
            )))
            .unwrap();
        let doc = crate::infoset::InfosetDocument::with_root(doc_root);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
        let bytes = w.into_sink().into_vec();
        // clen=5 (includes 3 '.' unused bytes), vlen=2 (excludes '.' unused bytes),
        // pclen=4 (excludes 1-byte length prefix \x04), evlen=0 (empty element),
        // box="hi...", pstr="\x04ABCD", emp="___" (3 explicit fillByte '_' chars).
        assert_eq!(bytes, b"5,2,4,0,hi...,\x04ABCD,___");

        // 2. P0-32: dfdl:property inside live ParserEngine & UnparserEngine
        let mut bp = SchemaBuilder::new();
        let prop_read_id = bp
            .add_term_with_props(
                crate::types::QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("p"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    byte_order: ByteOrder::LittleEndian,
                    byte_order_prop: DfdlProp::constant(ByteOrder::LittleEndian),
                    input_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                        crate::schema::ir::DfdlPropExpr {
                            raw: String::from("{ dfdl:property('byteOrder') }"),
                            ast: crate::expr::parse_expr("dfdl:property('byteOrder')").unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        bp.set_root(prop_read_id);
        let p_schema = bp.build_semantic().unwrap();
        let src = SliceByteSource::new(&[]);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let p_doc = ParserEngine::new(&p_schema, &mut r).parse_document().unwrap();
        assert_eq!(
            p_doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String("littleEndian".into()))
        );

        // 3. P1-47: Unparser root namespace mismatch returns DFDLErrorKind::Unparse
        let mut bm = SchemaBuilder::new();
        let ns_root = bm
            .add_term(
                crate::types::QName::with_namespace("http://expected.example", "r", None),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::with_namespace("http://expected.example", "r", None),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bm.set_root(ns_root);
        let ns_schema = bm.build_semantic().unwrap();
        let bad_ns_doc = crate::infoset::InfosetDocument::with_root(InfosetElement::simple(
            crate::types::QName::with_namespace("http://wrong.example", "r", None),
            ElementState::Value(DfdlValue::String("x".into())),
        ));
        let mut w_ns = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let ns_err = UnparserEngine::new(&ns_schema, &mut w_ns)
            .unparse_document(&bad_ns_doc)
            .unwrap_err();
        assert_eq!(ns_err.kind, DFDLErrorKind::Unparse);

        // 4. P1-47: Static delimiter/escape conflict => SchemaDefinition (no "Unparse Error:" prefix);
        // dynamic delimiter/escape conflict => Unparse.
        let make_conflict_schema = |sep_expr: &str| {
            let mut bc = SchemaBuilder::new();
            let s1 = bc
                .add_term_with_props(
                    crate::types::QName::local("s1"),
                    TermKind::Element(CompiledElement {
                        name: crate::types::QName::local("s1"),
                        type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            crate::schema::ir::CompiledEscapeScheme {
                                escape_kind: crate::schema::ir::EscapeKind::EscapeCharacter,
                                escape_character: Some(String::from("#")),
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            let sep_prop = if sep_expr.starts_with('{') {
                DfdlProp::Expression(alloc::boxed::Box::new(crate::schema::ir::DfdlPropExpr {
                    raw: String::from(sep_expr),
                    ast: crate::expr::parse_expr(sep_expr.trim_matches(['{', '}'])).unwrap(),
                }))
            } else {
                DfdlProp::Constant(String::from(sep_expr))
            };
            let seq = bc
                .add_term_with_props(
                    crate::types::QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![s1],
                    }),
                    ResolvedProperties {
                        separator_prop: Some(sep_prop),
                        ..Default::default()
                    },
                )
                .unwrap();
            let cr = bc
                .add_term(
                    crate::types::QName::local("cr"),
                    TermKind::Element(CompiledElement {
                        name: crate::types::QName::local("cr"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            bc.set_root(cr);
            bc.build_semantic().unwrap()
        };
        let mut cr_elem = InfosetElement::complex(crate::types::QName::local("cr"));
        cr_elem
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                crate::types::QName::local("s1"),
                ElementState::Value(DfdlValue::String("v".into())),
            )))
            .unwrap();
        let cr_doc = crate::infoset::InfosetDocument::with_root(cr_elem);

        let mut w_stat = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let static_err = UnparserEngine::new(&make_conflict_schema("#"), &mut w_stat)
            .unparse_document(&cr_doc)
            .unwrap_err();
        assert_eq!(static_err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(!static_err.message.as_str().contains("Unparse Error:"));

        let mut w_dyn = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let dyn_err = UnparserEngine::new(&make_conflict_schema("{ '#' }"), &mut w_dyn)
            .unparse_document(&cr_doc)
            .unwrap_err();
        assert_eq!(dyn_err.kind, DFDLErrorKind::Unparse);

        // Wave PU11 unparser checks:
        // 1. P1-55 & P1-56: occursCountKind="expression" with minOccurs=1 and default is NOT
        // emptyable in a Choice, and an unordered sequence branch matches any member regardless of position.
        let mut bch_pu = SchemaBuilder::new();
        let expr_def_el = bch_pu
            .add_term_with_props(
                crate::types::QName::local("ed"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ed"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::Int(7)),
                }),
                ResolvedProperties {
                    occurs_count_kind: crate::schema::ir::OccursCountKind::Expression,
                    ..Default::default()
                },
            )
            .unwrap();
        let unord_a = bch_pu
            .add_term(
                crate::types::QName::local("ua"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ua"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let unord_b = bch_pu
            .add_term(
                crate::types::QName::local("ub"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("ub"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let br_unord_seq = bch_pu
            .add_term_with_props(
                crate::types::QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![unord_a, unord_b],
                }),
                ResolvedProperties {
                    sequence_kind: crate::schema::ir::SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let pu_ch = bch_pu
            .add_term(
                crate::types::QName::local("ch"),
                TermKind::Choice(crate::schema::ir::CompiledChoice {
                    branches: alloc::vec![expr_def_el, br_unord_seq],
                }),
            )
            .unwrap();
        let pu_root = bch_pu
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(pu_ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bch_pu.set_root(pu_root);
        let pu_sch = bch_pu.build_semantic().unwrap();
        let mut w_pu = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng_pu = UnparserEngine::new(&pu_sch, &mut w_pu);
        assert!(!eng_pu.branch_can_be_empty(expr_def_el));
        assert!(eng_pu.branch_matches_element(br_unord_seq, &crate::types::QName::local("ub")));

        // 2. P2-37: occursStopValue with raw %#r0A; byte unparses exact 0x0A stop token.
        let mut bstop = SchemaBuilder::new();
        let mut item_stop_props = ResolvedProperties {
            occurs_count_kind: crate::schema::ir::OccursCountKind::StopValue,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: crate::schema::ir::LengthUnits::Bytes,
            ..Default::default()
        };
        item_stop_props.ext_mut().occurs_stop_value = Some("%#r0A;".into());
        let item_stop = bstop
            .add_term_with_props(
                crate::types::QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("item"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                item_stop_props,
            )
            .unwrap();
        let seq_stop = bstop
            .add_term(
                crate::types::QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![item_stop],
                }),
            )
            .unwrap();
        let root_stop = bstop
            .add_term(
                crate::types::QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("root"),
                    type_ir: CompiledType::Complex(seq_stop),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        bstop.set_root(root_stop);
        let stop_sch = bstop.build_semantic().unwrap();
        let stop_doc = crate::infoset::InfosetDocument::with_root(
            InfosetElement::complex(crate::types::QName::local("root")),
        );
        let mut w_stop = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&stop_sch, &mut w_stop)
            .unparse_document(&stop_doc)
            .unwrap();
        assert_eq!(w_stop.into_sink().into_vec(), alloc::vec![0x0A]);
    }


#[test]
fn test_wave_pu35_domain6_unparser() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::unparser::UnparserEngine;
    use crate::kernel::ValidationMode;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType,
        DfdlProp, LengthKind, LengthUnits, NilKind, OccursCountKind, Representation,
        ResolvedProperties, TermKind,
    };
    use crate::types::QName;

    // 1. P1-32: OccursCountKind::Parsed with minOccurs > 0 and 0 children records Validation Error.
    {
        let mut b = SchemaBuilder::new();
        let item = b
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Parsed,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![item] }),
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
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&sch, &mut bw);
        eng.validation_mode = ValidationMode::Limited;
        let err = eng.unparse_document(&doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Validation);
        assert!(err.message.as_str().contains("occurs 0 times, less than minOccurs 1"));
    }

    // 2. P1-33: Text truncation in LengthUnits::Bits does not divide by 8, and NilKind::LiteralCharacter uses real length.
    {
        let mut b = SchemaBuilder::new();
        let bits_str = b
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
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_prop: Some(DfdlProp::Constant(8)),
                    length_units: LengthUnits::Bits,
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let nil_char = b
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
                    length_kind: LengthKind::Explicit,
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralCharacter,
                    nil_value_prop: Some("-".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![bits_str, nil_char] }),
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
        let mut r_el = InfosetElement::complex(QName::local("root"));
        r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("A".into())),
        )))
        .unwrap();
        r_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Nil,
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r_el);
        let cur = crate::types::InfosetPath::parse("/root");
        let InfosetNode::Element(s_el) = &doc.root.as_ref().unwrap().children[0];
        let InfosetNode::Element(n_el) = &doc.root.as_ref().unwrap().children[1];
        assert_eq!(
            crate::kernel::unparser::element::measure_element_content_bits_ex(
                &crate::kernel::unparser::measure::MeasurementRequest {
                    schema: &sch,
                    doc: Some(&doc),
                    elem: s_el,
                    path: &crate::types::InfosetPath::parse("/root/s"),
                    vmap: None,
                    cache: None,
                    include_element_unused: false,
                    start_bit_offset: 0,
                    occurs_index: 1,
                    in_array_context: false,
                    ovc_values: None,
                    unparsed_start_bits: None,
                    in_scope_namespaces: &[],
                    function_registry: None,
                    layer_registry: None,
                },
            )
            .unwrap(),
            8
        );
        assert_eq!(
            crate::kernel::unparser::element::measure_element_content_bits_ex(
                &crate::kernel::unparser::measure::MeasurementRequest {
                    schema: &sch,
                    doc: Some(&doc),
                    elem: n_el,
                    path: &crate::types::InfosetPath::parse("/root/n"),
                    vmap: None,
                    cache: None,
                    include_element_unused: false,
                    start_bit_offset: 0,
                    occurs_index: 1,
                    in_array_context: false,
                    ovc_values: None,
                    unparsed_start_bits: None,
                    in_scope_namespaces: &[],
                    function_registry: None,
                    layer_registry: None,
                },
            )
            .unwrap(),
            24
        );
        let _ = cur;
    }

    // 3. P1-36 / P1-34: Choice skips leading hidden IVC when matching element (visible non-hidden IVC
    // emits infoset events and must not skip — TestLayersBomb.tdml root2 UPA parity), hidden
    // nillable without useNilForDefault is NOT empty, and missing choice branch returns Unparse Error.
    {
        let mut b = SchemaBuilder::new();
        let ivc_props = ResolvedProperties {
            is_hidden: true,
            input_value_calc_prop: Some(DfdlProp::Constant("1".into())),
            ..Default::default()
        };
        let ivc_el = b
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
                ivc_props,
            )
            .unwrap();
        let vis_ivc_el = b
            .add_term_with_props(
                QName::local("vis_ivc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("vis_ivc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(DfdlProp::Constant("1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let real_el = b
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
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let b1 = b
            .add_term(
                QName::local("b1"),
                TermKind::Sequence(CompiledSequence { members: alloc::vec![ivc_el, real_el] }),
            )
            .unwrap();
        let b_vis = b
            .add_term(
                QName::local("b_vis"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![vis_ivc_el, real_el],
                }),
            )
            .unwrap();
        let hidden_nillable = b
            .add_term_with_props(
                QName::local("hn"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hn"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    is_hidden: true,
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice { branches: alloc::vec![b1, hidden_nillable] }),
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
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut bw);
        assert!(eng.branch_matches_element(b1, &QName::local("real")));
        assert!(!eng.branch_matches_element(b_vis, &QName::local("real")));
        assert!(!eng.branch_can_be_empty(hidden_nillable));

        // Missing choice content raises Unparse Error instead of defaulting to branch 0.
        let empty_doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let mut bw2 = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = UnparserEngine::new(&sch, &mut bw2).unparse_document(&empty_doc).unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // 4. P2-22 (TDML parity exclusion for test_dfdlschema_pcap):
    // execute_set_variables_after_ovc allows an idempotent write to an already-Read variable
    // with matching coerced value, rejects a mismatched value as SDE, and non-OVC execute_set_variables
    // always rejects writing an already-Read variable.
    {
        let mut b = SchemaBuilder::new();
        let v_qn = QName::local("v");
        b.define_variable(v_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(42)));
        let mut same_props = ResolvedProperties::default();
        same_props.set_variables_compiled.push((v_qn.clone(), None, "42".into()));
        let t_same = b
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
                same_props,
            )
            .unwrap();
        let mut diff_props = ResolvedProperties::default();
        diff_props.set_variables_compiled.push((v_qn.clone(), None, "99".into()));
        let t_diff = b
            .add_term_with_props(
                QName::local("y"),
                TermKind::Element(CompiledElement {
                    name: QName::local("y"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                diff_props,
            )
            .unwrap();
        b.set_root(t_same);
        let sch: crate::schema::semantic::SemanticSchema = b.build_semantic().unwrap();
        let mut bw = crate::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&sch, &mut bw);
        let _ = eng.variable_map_mut().get_variable_validated_qname(&v_qn, false).unwrap();
        let sem = &sch;
        let term_same = sem.semantic_term(t_same).unwrap();
        let term_diff = sem.semantic_term(t_diff).unwrap();
        assert_eq!(
            eng.execute_set_variables(term_same).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        assert!(eng.execute_set_variables_after_ovc(term_same).is_ok());
        assert_eq!(
            eng.execute_set_variables_after_ovc(term_diff).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
}


#[test]
fn test_wave4a_unparser_framing_val_len_defaults_ivc_and_suspend() {
    use crate::infoset::DfdlSimpleType;
    use crate::schema::ir::{
        BinaryFloatRep, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
        EmptyValueDelimiterPolicy, LengthKind, LengthUnits, Representation, ResolvedProperties,
        SequenceKind, TextJustification, TextPadKind,
    };
    use crate::types::QName;

    // 1. P1-5: Escaped %%NL; in delimiter does not trigger invalid outputNewLine SDE and emits "%NL;".
    {
        let mut sb = SchemaBuilder::new();
        let mut el_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            initiator_prop: Some("%%NL;".into()),
            ..Default::default()
        };
        el_props.ext_mut().output_new_line_prop = Some(DfdlProp::Constant("INVALID".into()));
        let el = sb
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
                el_props,
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("e"),
            ElementState::Value(DfdlValue::String("x".into())),
        ));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), b"%NL;x");
    }

    // 2. P1-24: dfdl:valueLength on xs:string under inherited representation="binary" returns unpadded length.
    {
        let mut sb = SchemaBuilder::new();
        let s_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(5),
            length_prop: Some(DfdlProp::Constant(5)),
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: " ".into(),
            text_string_justification: TextJustification::Left,
            ..Default::default()
        };
        let s_el = sb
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
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s_el],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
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
        let mut r = InfosetElement::complex(QName::local("r"));
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String("ab".into())),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(r);
        let rp = crate::types::InfosetPath::parse("/r");
        let mut ctx = crate::expr::eval::ExprContext::new(Some(&doc), &rp, &[]);
        ctx.schema = Some(&sch);
        assert_eq!(
            crate::expr::eval_expr(&crate::expr::parse_expr("dfdl:valueLength(s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
    }

    // 3. P1-27: NoValue simple element with non-empty default keeps initiator/terminator under evdp="none".
    {
        let mut sb = SchemaBuilder::new();
        let el = sb
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: Some(DfdlValue::String("DEF".into())),
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    initiator_prop: Some("[".into()),
                    terminator_prop: Some("]".into()),
                    empty_value_delimiter_policy: EmptyValueDelimiterPolicy::None,
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("e"),
            ElementState::NoValue,
        ));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), b"[DEF]");
    }

    // 4. P1-28: Absent inputValueCalc element in unordered sequence and direct unparse_term succeeds.
    {
        let mut sb = SchemaBuilder::new();
        let ivc = sb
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
                    input_value_calc_prop: Some(DfdlProp::parse_str("{ 1 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("u"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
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
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("r")));
        let mut w = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert!(w.into_sink().into_vec().is_empty());
    }

    // 5. P2-19: term_can_suspend returns true when binaryFloatRep is a dynamic expression.
    {
        let mut sb = SchemaBuilder::new();
        let mut f_props = ResolvedProperties::default();
        f_props.ext_mut().binary_float_rep_prop =
            Some(DfdlProp::parse_with("{ ../rep }", |_| Ok(BinaryFloatRep::Ieee)).unwrap());
        let f_el = sb
            .add_term_with_props(
                QName::local("f"),
                TermKind::Element(CompiledElement {
                    name: QName::local("f"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                f_props,
            )
            .unwrap();
        sb.set_root(f_el);
        let sch = sb.build_semantic().unwrap();
        let _ = BinaryFloatRep::Ieee;
        assert!(sch.term_can_suspend_refined(f_el));
    }
}

#[test]
fn test_gate4_zero_suspension_backward_ovc_and_dependency_guided_chain() {
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    use crate::schema::ir::{
        AlignmentKind, CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind,
        LengthUnits, Representation,
    };
    use crate::types::QName;

    // Case 1: Backward OVC has `can_suspend_refined == false` (zero suspension overhead).
    {
        let mut sb = SchemaBuilder::new();
        let a_el = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let b_el = sb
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
                    length_kind: LengthKind::Explicit,
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    alignment_kind: AlignmentKind::Manual,
                    output_value_calc_prop: Some(DfdlProp::parse_str("{ ../a + 5 }").unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a_el, b_el],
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
        assert!(!sch.term_can_suspend_refined(b_el));

        use crate::infoset::tree::InfosetNode;
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::UnsignedByte(10)),
        )))
        .unwrap();
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::NoValue,
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root_el);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), vec![10, 15]);
    }

    // Case 2: Chained forward dependencies (`ovc_a -> ovc_b -> contentLength(../tail_box)`) and dependency-guided ordering.
    {
        let mut sb = SchemaBuilder::new();
        let bin8 = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(8),
            length_units: LengthUnits::Bits,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        };
        let mut ovc_a_props = bin8.clone();
        ovc_a_props.output_value_calc_prop = Some(DfdlProp::parse_str("{ ../ovc_b + 1 }").unwrap());
        let ovc_a = sb
            .add_term_with_props(
                QName::local("ovc_a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ovc_a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_a_props,
            )
            .unwrap();
        let mut ovc_b_props = bin8;
        ovc_b_props.output_value_calc_prop =
            Some(DfdlProp::parse_str("{ dfdl:contentLength(../tail_box, 'bytes') }").unwrap());
        let ovc_b = sb
            .add_term_with_props(
                QName::local("ovc_b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ovc_b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_b_props,
            )
            .unwrap();
        let tail_text = sb
            .add_term_with_props(
                QName::local("tail_text"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail_text"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_units: LengthUnits::Bytes,
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let tail_box_seq = sb
            .add_term(
                QName::local("tail_box_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![tail_text],
                }),
            )
            .unwrap();
        let tail_box = sb
            .add_term_with_props(
                QName::local("tail_box"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail_box"),
                    type_ir: CompiledType::Complex(tail_box_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    alignment_kind: AlignmentKind::Manual,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_a, ovc_b, tail_box],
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
        assert!(sch.term_can_suspend_refined(ovc_a));
        assert!(sch.term_can_suspend_refined(ovc_b));

        // Verify `order_ready_segments` prioritizes ready producer `ovc_b` (idx 1) ahead of consumer `ovc_a` (idx 0).
        let mk_seg = |term_id| crate::kernel::unparser::suspensions::DeferredSegment {
            suspended: crate::kernel::unparser::suspensions::SuspendedOvc {
                term_id,
                base_path: crate::types::InfosetPath::root(),
                namespaces: alloc::vec![],
                occurs_index: None,
                context_occurs_index: 1,
                in_array_context: false,
                bit_order: BitOrder::MostSignificantBitFirst,
                byte_order: ByteOrder::BigEndian,
                start_bit_pos: 0,
                child_elem: None,
                parent_child_cursor: 0,
            },
            trailing_bytes: alloc::vec![],
            trailing_bits: 0,
            trailing_start_pad: 0,
            trailing_init_bit_order: BitOrder::MostSignificantBitFirst,
            trailing_bit_order: BitOrder::MostSignificantBitFirst,
            assumed_ovc_bits: 8,
            next_m_idx: 0,
            tail_start_cursor: 0,
            tail_start_total_count: 0,
            pre_sep_cp: None,
            pre_sep_total_count: 0,
            write_leading_prefix_infix: false,
            write_leading_postfix: false,
            write_only_postfix: false,
            leading_postfix_has_subsequent: false,
            remaining_member_children: None,
            remaining_synth: None,
            remaining_omitted_slots: None,
            tail_start_vmap: None,
            tail_start_unparsed_start_bits: alloc::collections::BTreeMap::new(),
            tail_start_ovc_values: alloc::collections::BTreeMap::new(),
            unordered_tail_counts: None,
            unordered_missing_m_idx: None,
            pre_tail_val_err_len: 0,
            pre_tail_warn_len: 0,
        };
        let order = crate::kernel::unparser::groups::order_ready_segments(
            &sch,
            &[mk_seg(ovc_a), mk_seg(ovc_b)],
            &[false, false],
        );
        assert_eq!(order, vec![1, 0]);

        use crate::infoset::tree::InfosetNode;
        let mut box_el = InfosetElement::complex(QName::local("tail_box"));
        box_el
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("tail_text"),
                ElementState::Value(DfdlValue::String(alloc::string::String::from("hello"))),
            )))
            .unwrap();
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("ovc_a"),
            ElementState::NoValue,
        )))
        .unwrap();
        root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("ovc_b"),
            ElementState::NoValue,
        )))
        .unwrap();
        root_el.try_add_child(InfosetNode::Element(box_el)).unwrap();
        let doc = InfosetDocument::with_root(root_el);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
        assert_eq!(w.into_sink().into_vec(), b"\x06\x05hello");
    }
}

