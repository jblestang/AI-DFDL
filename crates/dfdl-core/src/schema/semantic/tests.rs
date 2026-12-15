//! Unit tests for the Semantic IR (`TermAnalysis`, `BitLengthBounds`, `EffectFlags`,
//! `PhysicalCodecPlan`, and `SemanticSchema::lower`).

extern crate alloc;
use alloc::vec;

use super::analysis::{BitLengthBounds, EffectFlags, Presence};
use super::choice::{ChoiceParseDispatch, ChoiceUnparseMatch};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{DependencyDirection, PathDependencyKind, StaticExprType};
use super::framing::{ContentBoundary, DelimiterKind, FramingPlan};
use super::lowering::SemanticSchema;
use super::sequence::{separator_obligation, DefaultSynthesisKind, OccurrencePlan, OccurrenceReprState, SeparatorObligation};
use crate::encoding::EncodingKind;
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::ByteOrder;
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep,
    BinaryNumberRep, CompiledChoice, CompiledElement, CompiledSequence, CompiledTerm,
    CompiledType, DfdlProp, LengthKind, LengthUnits, NodeId, OccursCountKind, Representation,
    ResolvedProperties, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TermKind,
    TextNumberRep, TextTrimKind,
};
use crate::types::QName;

fn simple_elem_term(
    id: u32,
    name: &str,
    st: DfdlSimpleType,
    min_occurs: usize,
    max_occurs: Option<usize>,
    is_nillable: bool,
    props: ResolvedProperties,
) -> CompiledTerm {
    CompiledTerm {
        id: NodeId(id),
        name: QName::local(name),
        kind: TermKind::Element(CompiledElement {
            name: QName::local(name),
            type_ir: CompiledType::Simple(st),
            min_occurs,
            max_occurs,
            is_nillable,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(props),
    }
}

#[test]
fn test_physical_codec_plan_classification() {
    let bin_props = ResolvedProperties {
        representation: Representation::Binary,
        byte_order: ByteOrder::LittleEndian,
        length_kind: LengthKind::Explicit,
        length: Some(12),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    let int_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Int, &bin_props);
    assert!(matches!(
        int_plan,
        PhysicalCodecPlan::BinaryStandardInt {
            signed: true,
            implicit_bits: 32,
            explicit_bits: Some(12),
            dynamic_length: false,
            byte_order: DfdlProp::Constant(ByteOrder::LittleEndian),
            ..
        }
    ));
    assert_eq!(int_plan.effective_representation(), Representation::Binary);

    // DFDL §12.3: xs:string always has Text representation even when representation="binary" is inherited.
    let str_props = ResolvedProperties {
        representation: Representation::Binary,
        encoding: EncodingKind::Ascii,
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    let str_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::String, &str_props);
    assert!(matches!(
        str_plan,
        PhysicalCodecPlan::TextString {
            fixed_bit_length: Some(64),
            is_plain_raw_text: true,
            ..
        }
    ));
    assert_eq!(str_plan.effective_representation(), Representation::Text);

    // DFDL §13.7: xs:hexBinary always has Binary representation even when representation="text" is inherited.
    let hex_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    let hex_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::HexBinary, &hex_props);
    assert!(matches!(
        hex_plan,
        PhysicalCodecPlan::BinaryHex {
            explicit_bits: Some(32),
            dynamic_length: false,
        }
    ));
    assert_eq!(hex_plan.effective_representation(), Representation::Binary);

    let mut packed_props = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Packed,
        binary_decimal_virtual_point: 2,
        ..Default::default()
    };
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Decimal, &packed_props),
        PhysicalCodecPlan::BinaryPacked {
            ibm4690: false,
            signed: true,
            virtual_point: 2,
            ..
        }
    ));
    packed_props.binary_number_rep = BinaryNumberRep::Ibm4690Packed;
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::UnsignedInt, &packed_props),
        PhysicalCodecPlan::BinaryPacked {
            ibm4690: true,
            signed: false,
            virtual_point: 0,
            ..
        }
    ));
    packed_props.binary_number_rep = BinaryNumberRep::Bcd;
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Long, &packed_props),
        PhysicalCodecPlan::BinaryBcd { virtual_point: 0, .. }
    ));

    let mut cal_props = ResolvedProperties {
        representation: Representation::Binary,
        ..Default::default()
    };
    cal_props.calendar_mut().binary_calendar_rep = BinaryCalendarRep::BinaryMilliseconds;
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::DateTime, &cal_props),
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::BinaryMilliseconds,
            ..
        }
    ));
}

#[test]
fn test_semantic_lowering_bounds_presence_and_constant_fast_path_guards() {
    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Automatic,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    let explicit_4bit_signed = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bits,
        ..clean_bin.clone()
    };
    // 1-bit signed integer may trigger tunable SDE: must NOT produce constant_content_and_value_bits.
    let explicit_1bit_signed = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: LengthUnits::Bits,
        ..clean_bin.clone()
    };
    // OVC simple element must NOT produce constant_content_and_value_bits and must flag suspension.
    let ovc_props = ResolvedProperties {
        output_value_calc_prop: DfdlProp::parse_str("{ ../a }").ok(),
        ..clean_bin.clone()
    };
    // HexBinary has exact static bit_length when explicit, but NOT constant_content_and_value_bits
    // because valueLength excludes unused padding bits/bytes.
    let hex_props = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..clean_bin.clone()
    };
    let ivc_props = ResolvedProperties {
        input_value_calc_prop: DfdlProp::parse_str("{ 42 }").ok(),
        ..clean_bin.clone()
    };

    let t_a = simple_elem_term(0, "a", DfdlSimpleType::Int, 1, Some(1), false, clean_bin.clone());
    let t_b = simple_elem_term(
        1,
        "b",
        DfdlSimpleType::Byte,
        1,
        Some(1),
        false,
        explicit_4bit_signed,
    );
    let t_1bit = simple_elem_term(
        2,
        "onebit",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        explicit_1bit_signed,
    );
    let t_ovc = simple_elem_term(3, "ovc", DfdlSimpleType::Int, 1, Some(1), false, ovc_props);
    let t_hex = simple_elem_term(
        4,
        "hex",
        DfdlSimpleType::HexBinary,
        1,
        Some(1),
        false,
        hex_props,
    );
    let t_ivc = simple_elem_term(5, "ivc", DfdlSimpleType::Int, 1, Some(1), false, ivc_props);

    let seq_const = CompiledTerm {
        id: NodeId(6),
        name: QName::local("seq_const"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let seq_ovc = CompiledTerm {
        id: NodeId(7),
        name: QName::local("seq_ovc"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(3)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let terms = vec![t_a, t_b, t_1bit, t_ovc, t_hex, t_ivc, seq_const, seq_ovc];
    let sem = SemanticSchema::lower(&terms);

    let a_an = sem.term_analysis(NodeId(0)).unwrap();
    assert_eq!(a_an.presence, Presence::RequiredSingle);
    assert_eq!(a_an.bit_length, BitLengthBounds::Exact(32));
    assert_eq!(a_an.constant_content_and_value_bits(), Some(32));
    assert!(!a_an.can_suspend);
    assert!(a_an.has_representation);

    let b_an = sem.term_analysis(NodeId(1)).unwrap();
    assert_eq!(b_an.bit_length, BitLengthBounds::Exact(4));
    assert_eq!(b_an.constant_content_and_value_bits(), Some(4));

    let onebit_an = sem.term_analysis(NodeId(2)).unwrap();
    assert_eq!(onebit_an.bit_length, BitLengthBounds::Exact(1));
    assert_eq!(onebit_an.constant_content_and_value_bits(), None);

    let ovc_an = sem.term_analysis(NodeId(3)).unwrap();
    assert!(ovc_an.can_suspend);
    assert!(ovc_an.local_effects.contains(EffectFlags::HAS_OUTPUT_VALUE_CALC));
    assert_eq!(ovc_an.constant_content_and_value_bits(), None);

    let hex_an = sem.term_analysis(NodeId(4)).unwrap();
    assert_eq!(hex_an.bit_length, BitLengthBounds::Exact(32));
    assert_eq!(hex_an.constant_content_and_value_bits(), None);

    let ivc_an = sem.term_analysis(NodeId(5)).unwrap();
    assert_eq!(ivc_an.presence, Presence::Calculated);
    assert!(!ivc_an.has_representation);
    assert_eq!(ivc_an.bit_length, BitLengthBounds::Exact(0));
    assert_eq!(ivc_an.constant_content_and_value_bits(), None);

    let seq_const_an = sem.term_analysis(NodeId(6)).unwrap();
    assert_eq!(seq_const_an.bit_length, BitLengthBounds::Exact(36));
    assert_eq!(seq_const_an.constant_content_and_value_bits(), Some(36));
    assert!(!seq_const_an.can_suspend);

    let seq_ovc_an = sem.term_analysis(NodeId(7)).unwrap();
    assert!(seq_ovc_an.can_suspend);
    assert!(seq_ovc_an
        .subtree_effects
        .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC));
    assert_eq!(seq_ovc_an.constant_content_and_value_bits(), None);
    assert!(!sem.needs_unparsed_start_bits());
}

#[test]
fn test_semantic_lowering_handles_cycles_without_overflow() {
    let clean = ResolvedProperties::default();
    let seq = CompiledTerm {
        id: NodeId(0),
        name: QName::local("cseq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    let elem = CompiledTerm {
        id: NodeId(1),
        name: QName::local("node"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("node"),
            type_ir: CompiledType::Complex(NodeId(0)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean),
    };
    let sem = SemanticSchema::lower(&[seq, elem]);
    assert!(sem.term_analysis(NodeId(0)).is_some());
    assert!(sem.term_analysis(NodeId(1)).is_some());
}

#[test]
fn test_boolean_and_float_constant_len_checks() {
    let mut bad_bool = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    bad_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(5);
    bad_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(5);
    let bad_bool_term = simple_elem_term(0, "bb", DfdlSimpleType::Boolean, 1, Some(1), false, bad_bool);

    let mut ibm_float = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    ibm_float.ext_mut().binary_float_rep = BinaryFloatRep::Ibm390Hex;
    let ibm_float_term = simple_elem_term(1, "f", DfdlSimpleType::Float, 1, Some(1), false, ibm_float);

    let sem = SemanticSchema::lower(&[bad_bool_term, ibm_float_term]);
    assert_eq!(
        sem.term_analysis(NodeId(0))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );
    assert_eq!(
        sem.term_analysis(NodeId(1))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );

    // Non-colliding choice of same exact size gives BitLengthBounds::Exact(8)
    let implicit_byte_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    let b1 = simple_elem_term(
        0,
        "b1",
        DfdlSimpleType::Byte,
        1,
        Some(1),
        false,
        implicit_byte_props.clone(),
    );
    let b2 = simple_elem_term(
        1,
        "b2",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        false,
        implicit_byte_props,
    );
    let ch = CompiledTerm {
        id: NodeId(2),
        name: QName::local("ch"),
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            choice_length_kind: LengthKind::Implicit,
            ..Default::default()
        }),
    };
    let sem_ch = SemanticSchema::lower(&[b1, b2, ch]);
    assert_eq!(
        sem_ch.term_analysis(NodeId(2)).unwrap().bit_length,
        BitLengthBounds::Exact(8)
    );
    assert_eq!(
        sem_ch
            .term_analysis(NodeId(2))
            .unwrap()
            .constant_content_and_value_bits(),
        None
    );
}

#[test]
fn test_gate2_framing_plan_skip_alignment_boundaries_and_representation() {
    // 1. Default 1-byte alignment must NOT spuriously trigger implies_representation.
    let default_props = ResolvedProperties {
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        alignment_kind: AlignmentKind::Automatic,
        ..Default::default()
    };
    let def_fp = FramingPlan::from_properties(&default_props, false);
    assert_eq!(def_fp.alignment_bits, 8);
    assert!(!def_fp.has_explicit_multi_unit_alignment);
    assert!(!def_fp.implies_representation());
    assert!(def_fp.has_no_delimiter_or_skip_framing());
    assert_eq!(def_fp.alignment_pad_bits(0), 0);
    assert_eq!(def_fp.alignment_pad_bits(3), 5);
    assert!(!def_fp.is_aligned(3));
    assert!(def_fp.is_aligned(16));

    // 2. Leading/trailing skip in bytes vs bits + alignment > 1 + static/dynamic delimiters.
    let mut framed_props = ResolvedProperties {
        leading_skip: 2,
        trailing_skip: 1,
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        alignment_kind: AlignmentKind::Automatic,
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("HDR:"))),
        terminator_prop: DfdlProp::parse_str("{ ../end }").ok(),
        length_kind: LengthKind::Explicit,
        length: Some(6),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    framed_props.separator_prop = Some(DfdlProp::Constant(alloc::string::String::new()));
    let fp = FramingPlan::from_properties(&framed_props, false);
    assert_eq!(fp.leading_skip_bits, 16);
    assert_eq!(fp.trailing_skip_bits, 8);
    assert_eq!(fp.alignment_bits, 32);
    assert_eq!(fp.alignment_pad_bits(8), 24);
    assert_eq!(fp.initiator, DelimiterKind::Static { byte_len: 4 });
    assert_eq!(fp.terminator, DelimiterKind::Dynamic);
    assert_eq!(fp.separator, DelimiterKind::None);
    assert_eq!(fp.content_boundary, ContentBoundary::FixedBits(48));
    assert_eq!(fp.explicit_bits(), Some(48));
    assert!(fp.implies_representation());
    assert!(!fp.has_no_delimiter_or_skip_framing());

    // 3. Explicit choiceLength in bytes lowers to FixedBits(bytes * 8).
    let choice_props = ResolvedProperties {
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(5),
        ..Default::default()
    };
    let ch_fp = FramingPlan::from_properties(&choice_props, true);
    assert_eq!(ch_fp.content_boundary, ContentBoundary::FixedBits(40));
    assert_eq!(ch_fp.explicit_bits(), Some(40));

    // 4. Characters / expression / manual alignment.
    let char_props = ResolvedProperties {
        alignment: 16,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Characters,
        ..Default::default()
    };
    let char_fp = FramingPlan::from_properties(&char_props, false);
    assert_eq!(char_fp.content_boundary, ContentBoundary::FixedChars(4));
    assert_eq!(char_fp.alignment_pad_bits(3), 0);
    assert!(char_fp.is_offset_invariant_aligned());
    assert!(!char_fp.is_aligned(4));
    assert!(char_fp.is_aligned(32));
}

#[test]
fn test_gate2_choice_plan_parse_dispatch_and_unparse_upa_and_empty_branch() {
    let mut b1_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    b1_props.choice_branch_key = Some(alloc::string::String::from("1 %SP;"));
    let mut b2_props = b1_props.clone();
    b2_props.choice_branch_key = None;
    b2_props.choice_branch_key_ranges = Some(alloc::string::String::from("10 20 30 35"));
    let mut b3_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    b3_props.choice_branch_key = Some(alloc::string::String::from("2"));

    let e_a = simple_elem_term(0, "a", DfdlSimpleType::Int, 1, Some(1), false, b1_props);
    let e_b = simple_elem_term(1, "b", DfdlSimpleType::Int, 1, Some(1), false, b2_props);
    let hidden_def = CompiledTerm {
        id: NodeId(2),
        name: QName::local("h"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("h"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(b3_props),
    };
    // Visible optional/defaulted branch that matches both QName("dup") and can be empty.
    let dup_opt = CompiledTerm {
        id: NodeId(3),
        name: QName::local("dup"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("dup"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 0,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: Some(DfdlValue::Int(7)),
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            choice_branch_key: Some(alloc::string::String::from("dup1")),
            ..Default::default()
        }),
    };
    let dup_seq = CompiledTerm {
        id: NodeId(4),
        name: QName::local("dup_seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(2), NodeId(3)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            sequence_kind: SequenceKind::Ordered,
            choice_branch_key: Some(alloc::string::String::from("dup2")),
            ..Default::default()
        }),
    };

    let choice_props = ResolvedProperties {
        choice_dispatch_key: Some(alloc::string::String::from("{ ../tag }")),
        ..Default::default()
    };
    let ch = CompiledTerm {
        id: NodeId(5),
        name: QName::local("ch"),
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0), NodeId(1), NodeId(3), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(choice_props),
    };

    let sem = SemanticSchema::lower(&[e_a, e_b, hidden_def, dup_opt, dup_seq, ch]);
    let cp = sem.choice_plan(NodeId(5)).expect("choice plan");

    assert!(matches!(cp.parse_dispatch, ChoiceParseDispatch::Direct { .. }));
    assert_eq!(cp.lookup_dispatch_key("1"), Some(NodeId(0)));
    assert_eq!(cp.lookup_dispatch_key(" "), Some(NodeId(0)));
    assert_eq!(cp.lookup_dispatch_key("15"), Some(NodeId(1)));
    assert_eq!(cp.lookup_dispatch_key("35"), Some(NodeId(1)));
    assert_eq!(cp.lookup_dispatch_key("25"), None);

    assert_eq!(
        cp.select_unparse_branch(&QName::local("a")),
        Some(ChoiceUnparseMatch::Unique(NodeId(0)))
    );
    assert_eq!(
        cp.select_unparse_branch(&QName::local("b")),
        Some(ChoiceUnparseMatch::Unique(NodeId(1)))
    );
    // Both branch NodeId(3) and NodeId(4) (after skipping hidden NodeId(2)) start with "dup" -> UPA Ambiguous!
    assert_eq!(
        cp.select_unparse_branch(&QName::local("dup")),
        Some(ChoiceUnparseMatch::Ambiguous {
            first_branch: NodeId(3),
        })
    );
    assert_eq!(cp.default_empty_branch, Some(NodeId(3)));
    assert!(sem.term_analysis(NodeId(3)).unwrap().can_be_empty_on_unparse);
    assert!(sem.term_analysis(NodeId(4)).unwrap().can_be_empty_on_unparse);
}

#[test]
fn test_gate2_group_ref_normalization_and_extended_codecs() {
    // Transparent 2-hop GroupRef -> GroupRef -> Element
    let clean = ResolvedProperties {
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        length_kind: LengthKind::Implicit,
        representation: Representation::Binary,
        ..Default::default()
    };
    let leaf = simple_elem_term(0, "leaf", DfdlSimpleType::Int, 1, Some(1), false, clean.clone());
    let gref1 = CompiledTerm {
        id: NodeId(1),
        name: QName::local("g1"),
        kind: TermKind::GroupRef(NodeId(0)),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    let gref2 = CompiledTerm {
        id: NodeId(2),
        name: QName::local("g2"),
        kind: TermKind::GroupRef(NodeId(1)),
        properties: alloc::sync::Arc::new(clean.clone()),
    };
    // Hidden + leading_skip GroupRef -> NOT transparent
    let non_trans = CompiledTerm {
        id: NodeId(3),
        name: QName::local("g3"),
        kind: TermKind::GroupRef(NodeId(2)),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            is_hidden: true,
            leading_skip: 1,
            alignment_units: AlignmentUnits::Bytes,
            ..clean.clone()
        }),
    };

    let sem = SemanticSchema::lower(&[leaf, gref1, gref2, non_trans]);
    let g2 = sem.group_ref_plan(NodeId(2)).unwrap();
    assert_eq!(g2.immediate_target, NodeId(1));
    assert_eq!(g2.ultimate_target, NodeId(0));
    assert!(g2.is_transparent);
    assert!(!g2.chain_is_hidden);
    assert_eq!(g2.chain_depth, 2);

    let g3 = sem.group_ref_plan(NodeId(3)).unwrap();
    assert!(!g3.is_transparent);
    assert!(g3.chain_is_hidden);
    assert_eq!(g3.chain_depth, 3);
    assert_eq!(g3.ultimate_target, NodeId(0));

    // Extended PhysicalCodecPlan text + repType variants
    let zoned_props = ResolvedProperties {
        representation: Representation::Text,
        text_number_rep: TextNumberRep::Zoned,
        text_trim_kind: TextTrimKind::Head,
        ..Default::default()
    };
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Int, &zoned_props),
        PhysicalCodecPlan::TextNumber {
            simple_type: DfdlSimpleType::Int,
            rep: TextNumberRep::Zoned,
            base: 10,
            signed: true,
            trim_kind: TextTrimKind::Head,
            ..
        }
    ));

    let bool_props = ResolvedProperties {
        representation: Representation::Text,
        ..Default::default()
    };
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Boolean, &bool_props),
        PhysicalCodecPlan::TextBoolean { .. }
    ));

    let cal_props = ResolvedProperties {
        representation: Representation::Text,
        ..Default::default()
    };
    assert!(matches!(
        PhysicalCodecPlan::from_simple_type(DfdlSimpleType::Date, &cal_props),
        PhysicalCodecPlan::TextCalendar {
            simple_type: DfdlSimpleType::Date,
            ..
        }
    ));

    let mut rep_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    rep_props.ext_mut().rep_type = Some(alloc::string::String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props
        .facets
        .rep_values
        .push((alloc::string::String::from("ON"), alloc::string::String::from("1")));
    let rep_plan = PhysicalCodecPlan::from_simple_type(DfdlSimpleType::String, &rep_props);
    assert_eq!(rep_plan.effective_representation(), Representation::Binary);
    assert!(matches!(
        rep_plan,
        PhysicalCodecPlan::RepType {
            logical_type: DfdlSimpleType::String,
            rep_simple_type: Some(DfdlSimpleType::UnsignedByte),
            ..
        }
    ));
}

#[test]
fn test_separator_obligation_matrix() {
    use OccurrenceReprState::{Absent, EmptyOptional, EmptyRequired, NonEmpty};
    use SeparatorObligation::{Emit, Suppress};
    use SeparatorPosition::{Infix, Postfix, Prefix};
    use SeparatorSuppressionPolicy::{AnyEmpty, Never, TrailingEmpty, TrailingEmptyStrict};

    for &state in &[Absent, EmptyRequired, EmptyOptional, NonEmpty] {
        for &pos in &[Prefix, Infix, Postfix] {
            for &is_complex_empty in &[false, true] {
                assert_eq!(
                    separator_obligation(state, Never, pos, is_complex_empty),
                    Emit
                );
                assert_eq!(
                    separator_obligation(NonEmpty, AnyEmpty, pos, is_complex_empty),
                    Emit
                );
                assert_eq!(
                    separator_obligation(NonEmpty, TrailingEmpty, pos, is_complex_empty),
                    Emit
                );
                assert_eq!(
                    separator_obligation(NonEmpty, TrailingEmptyStrict, pos, is_complex_empty),
                    Emit
                );
            }
        }
    }

    for &policy in &[AnyEmpty, TrailingEmpty, TrailingEmptyStrict] {
        for &pos in &[Prefix, Infix, Postfix] {
            assert_eq!(separator_obligation(Absent, policy, pos, false), Suppress);
            assert_eq!(separator_obligation(Absent, policy, pos, true), Suppress);
        }
    }

    for &pos in &[Prefix, Infix, Postfix] {
        assert_eq!(separator_obligation(EmptyOptional, AnyEmpty, pos, false), Suppress);
        assert_eq!(separator_obligation(EmptyOptional, AnyEmpty, pos, true), Suppress);
        assert_eq!(separator_obligation(EmptyOptional, TrailingEmpty, pos, false), Emit);
        assert_eq!(
            separator_obligation(EmptyOptional, TrailingEmptyStrict, pos, false),
            Emit
        );
    }

    assert_eq!(separator_obligation(EmptyRequired, AnyEmpty, Prefix, false), Emit);
    assert_eq!(separator_obligation(EmptyRequired, AnyEmpty, Prefix, true), Emit);
    assert_eq!(separator_obligation(EmptyRequired, AnyEmpty, Infix, false), Emit);
    assert_eq!(separator_obligation(EmptyRequired, AnyEmpty, Infix, true), Emit);
    assert_eq!(separator_obligation(EmptyRequired, AnyEmpty, Postfix, false), Emit);
    assert_eq!(
        separator_obligation(EmptyRequired, AnyEmpty, Postfix, true),
        Suppress
    );
}

#[test]
fn test_occurrence_plan_and_sequence_plan_lowering() {
    let scalar_def_props = ResolvedProperties {
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("%ES; %NIL;"))),
        discriminator: Some(alloc::string::String::from("{fn:true()}")),
        ..Default::default()
    };

    let mut parsed_elem = simple_elem_term(
        0,
        "dup",
        DfdlSimpleType::String,
        0,
        Some(3),
        true,
        scalar_def_props,
    );
    if let TermKind::Element(ref mut el) = parsed_elem.kind {
        el.default_value = Some(DfdlValue::String(alloc::string::String::from("dflt")));
    }
    let parsed_props = alloc::sync::Arc::make_mut(&mut parsed_elem.properties);
    parsed_props.occurs_count_kind = OccursCountKind::Parsed;
    parsed_props.ext_mut().use_nil_for_default = true;

    let TermKind::Element(ref parsed_elem_ir) = parsed_elem.kind else {
        panic!("expected element term");
    };
    let occ_val = OccurrencePlan::lower(&parsed_elem, parsed_elem_ir, false);
    assert!(occ_val.is_array);
    assert!(!occ_val.is_scalar);
    assert!(occ_val.is_parsed);
    assert!(!occ_val.is_stop_value);
    assert!(occ_val.is_simple_repr);
    assert!(occ_val.has_eof_statements);
    assert!(occ_val.nillable_allows_empty_at_eof);
    // Default/fixed takes precedence over useNilForDefault when present.
    assert_eq!(occ_val.default_synthesis, DefaultSynthesisKind::Value);

    let mut nil_props = ResolvedProperties::default();
    nil_props.ext_mut().use_nil_for_default = true;
    let nil_elem = simple_elem_term(1, "opt", DfdlSimpleType::Int, 0, Some(1), true, nil_props);

    let trailing_scalar_props = ResolvedProperties {
        occurs_count_kind: OccursCountKind::Implicit,
        ..Default::default()
    };
    let trailing_elem = simple_elem_term(
        2,
        "dup",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        trailing_scalar_props,
    );

    let empty_stmt_seq = CompiledTerm {
        id: NodeId(3),
        name: QName::local("emptyStmt"),
        kind: TermKind::Sequence(CompiledSequence { members: vec![] }),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
    };

    let seq_props = ResolvedProperties {
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        separator_position: SeparatorPosition::Infix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        ..Default::default()
    };
    let root_seq = CompiledTerm {
        id: NodeId(4),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(3), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(seq_props),
    };

    let sem = SemanticSchema::lower(&[parsed_elem, nil_elem, trailing_elem, empty_stmt_seq, root_seq]);
    assert_eq!(
        sem.occurrence_plan(NodeId(1)).unwrap().default_synthesis,
        DefaultSynthesisKind::Nil
    );
    let sp = sem.sequence_plan(NodeId(4)).unwrap();
    assert_eq!(sp.members.len(), 3);
    assert!(!sp.is_empty_statement_sequence);
    // First member shares QName "dup" with member 2 (`maxOccurs = 3`).
    assert_eq!(sp.members[0].sibling_name_cap, Some(3));
    assert!(sp.members[0].has_following_rep_in_seq);
    assert!(sp.members[0].group_has_sep_slot);
    // Empty non-hidden sequence under `never` reserves a separator slot and is classified empty statement seq.
    assert!(sp.members[1].is_empty_non_hidden_seq);
    assert!(sp.members[1].is_empty_statement_sequence);
    assert!(sp.members[1].group_has_sep_slot);
    assert!(!sp.members[1].is_non_repr_ivc);
    // Trailing required scalar element drops trailing infix separator.
    assert!(sp.members[2].drop_trailing_infix_sep);
    assert!(!sp.members[2].has_following_rep_in_seq);
    assert!(sem.sequence_plan(NodeId(3)).unwrap().is_empty_statement_sequence);
}

#[test]
fn test_gate4_expr_plan_var_slots_and_suspension_plan() {
    use crate::expr::variables::VariableMap;
    use crate::infoset::DfdlValue;

    let mut vmap = VariableMap::new();
    let v_len = QName::local("dynLen");
    let v_acc = QName::local("acc");
    let v_tmp = QName::local("tmp");
    vmap.define_variable(v_len.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(4)));
    vmap.define_variable(v_acc.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    vmap.define_variable(v_tmp.clone(), DfdlSimpleType::Int, None);

    let len_slot = vmap.resolve_slot(&v_len).unwrap();
    let acc_slot = vmap.resolve_slot(&v_acc).unwrap();
    let tmp_slot = vmap.resolve_slot(&v_tmp).unwrap();

    // Node 0: `plain` (binary bit-packed int with explicit length {$dynLen}, setVariable, newVariableInstance)
    let mut plain_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(
            DfdlProp::parse_with("{ $dynLen }", |s| {
                s.parse::<usize>().map_err(|_| {
                    crate::error::DFDLError::new_static(
                        crate::error::DFDLErrorKind::SchemaDefinition,
                        "invalid usize",
                    )
                })
            })
            .unwrap(),
        ),
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    plain_props.set_variables_compiled.push((
        v_acc.clone(),
        Some(crate::expr::parse_expr("10").unwrap()),
        alloc::string::String::from("10"),
    ));
    plain_props.new_variable_instances_compiled.push((
        v_tmp.clone(),
        Some(crate::expr::parse_expr("2").unwrap()),
        Some(alloc::string::String::from("2")),
    ));
    let plain = simple_elem_term(0, "plain", DfdlSimpleType::Int, 1, Some(1), false, plain_props);

    // Node 1: Constant OVC `{ 42 }` -> coarse analysis marks can_suspend, refined is false.
    let const_ovc_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        output_value_calc_prop: Some(DfdlProp::parse_str("{ 42 }").unwrap()),
        ..Default::default()
    };
    let const_ovc =
        simple_elem_term(1, "constOvc", DfdlSimpleType::Int, 1, Some(1), false, const_ovc_props);

    // Node 2: Backward OVC `{ ../plain + 1 }` referencing preceding non-OVC `plain` -> refined is false.
    let back_ovc_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        output_value_calc_prop: Some(DfdlProp::parse_str("{ ../plain + 1 }").unwrap()),
        ..Default::default()
    };
    let back_ovc =
        simple_elem_term(2, "backOvc", DfdlSimpleType::Int, 1, Some(1), false, back_ovc_props);

    // Node 3: Forward OVC `{ dfdl:contentLength(../textBox, 'bytes') }` referencing offset-sensitive downstream `textBox` -> refined is true.
    let fwd_ovc_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        output_value_calc_prop: Some(
            DfdlProp::parse_str("{ dfdl:contentLength(../textBox, 'bytes') }").unwrap(),
        ),
        ..Default::default()
    };
    let fwd_ovc =
        simple_elem_term(3, "fwdOvc", DfdlSimpleType::Int, 1, Some(1), false, fwd_ovc_props);

    // Node 4: Transitive OVC `{ ../fwdOvc + 2 }` reading backward suspendable OVC -> refined is true.
    let chain_ovc_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        output_value_calc_prop: Some(DfdlProp::parse_str("{ ../fwdOvc + 2 }").unwrap()),
        ..Default::default()
    };
    let chain_ovc =
        simple_elem_term(4, "chainOvc", DfdlSimpleType::Int, 1, Some(1), false, chain_ovc_props);

    // Node 5: `tail` with Text representation (>=8-bit encoding) wrapped inside complex Node 6/7.
    let tail_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(3),
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    let tail = simple_elem_term(5, "tail", DfdlSimpleType::Int, 1, Some(1), false, tail_props);

    // Node 6: Bit-packed binary complex container (only Node 0 inside) -> content_depends_on_bit_offset = false.
    let bin_seq = CompiledTerm {
        id: NodeId(6),
        name: QName::local("binSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            representation: Representation::Binary,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    let bin_box = CompiledTerm {
        id: NodeId(7),
        name: QName::local("binBox"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("binBox"),
            type_ir: CompiledType::Complex(NodeId(6)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            representation: Representation::Binary,
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    // Node 10/11: Text container wrapping `tail` -> content_depends_on_bit_offset = true.
    let text_seq = CompiledTerm {
        id: NodeId(10),
        name: QName::local("textSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(5)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    let text_box = CompiledTerm {
        id: NodeId(11),
        name: QName::local("textBox"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("textBox"),
            type_ir: CompiledType::Complex(NodeId(10)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    // Node 8/9: Root sequence & element holding all siblings + `textBox`.
    let root_seq = CompiledTerm {
        id: NodeId(8),
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1), NodeId(2), NodeId(3), NodeId(4), NodeId(11)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };
    let root = CompiledTerm {
        id: NodeId(9),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(8)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties {
            alignment_kind: AlignmentKind::Manual,
            ..Default::default()
        }),
    };

    let sem = SemanticSchema::lower_with_context(
        NodeId(9),
        &[
            plain, const_ovc, back_ovc, fwd_ovc, chain_ovc, tail, bin_seq, bin_box, root_seq,
            root, text_seq, text_box,
        ],
        &vmap,
    );

    // 1. Pre-resolved VarSlots on TermExprPlan
    let plain_ep = sem.expr_plan(NodeId(0)).unwrap();
    assert_eq!(plain_ep.direct_length_var, Some(len_slot));
    assert_eq!(plain_ep.set_var_slots, vec![Some(acc_slot)]);
    assert_eq!(plain_ep.nvi_var_slots, vec![Some(tmp_slot)]);

    // 2. OVC dependency direction, path kind & static type
    let back_deps = sem.expr_plan(NodeId(2)).unwrap().ovc_deps.as_ref().unwrap();
    assert_eq!(back_deps.static_type, StaticExprType::Integer);
    assert!(!back_deps.has_forward_path_dep);
    assert_eq!(back_deps.path_refs.len(), 1);
    assert_eq!(back_deps.path_refs[0].target_nodes, vec![NodeId(0)]);
    assert_eq!(back_deps.path_refs[0].kind, PathDependencyKind::ValueRead);
    assert_eq!(back_deps.path_refs[0].direction, DependencyDirection::Backward);

    let fwd_deps = sem.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap();
    assert!(fwd_deps.has_forward_path_dep);
    assert!(fwd_deps.uses_length_fn);
    assert!(fwd_deps.has_forward_length_dep);
    assert_eq!(fwd_deps.path_refs[0].target_nodes, vec![NodeId(11)]);
    assert_eq!(fwd_deps.path_refs[0].kind, PathDependencyKind::ContentLength);
    assert_eq!(fwd_deps.path_refs[0].direction, DependencyDirection::Forward);

    // 3. Refined suspension reachability
    assert!(!sem.term_can_suspend_refined(NodeId(1)), "constant OVC never suspends");
    assert!(!sem.term_can_suspend_refined(NodeId(2)), "strictly backward non-OVC never suspends");
    assert!(sem.term_can_suspend_refined(NodeId(3)), "forward OVC must suspend");
    assert!(
        sem.term_can_suspend_refined(NodeId(4)),
        "backward reader of suspendable OVC must suspend transitively"
    );
    let sp_chain = sem.suspension_plan(NodeId(4)).unwrap();
    assert_eq!(sp_chain.reads_vars, vec![]);

    // 4. Bit-offset dependency flag
    assert!(
        !sem.term_content_depends_on_bit_offset(NodeId(7)),
        "bit-packed manual-aligned binary box is offset-invariant"
    );
    assert!(
        sem.term_content_depends_on_bit_offset(NodeId(9)),
        "root containing 8-bit text descendant is offset-sensitive"
    );
    // Gate 4 test schema uses `dfdl:contentLength(../box, 'bytes')` on NodeId(3), so start bits are required.
    assert!(sem.needs_unparsed_start_bits());
}

#[test]
fn test_needs_unparsed_start_bits_narrowed_to_length_fns() {
    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: crate::schema::ir::AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Automatic,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // 1. Schema with OVC `{ fn:count(../item) }` (like fakeTDL) does NOT need unparsed_start_bits.
    let item = simple_elem_term(0, "item", DfdlSimpleType::Int, 0, None, false, clean_bin.clone());
    let count_ovc = simple_elem_term(
        1,
        "count",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: DfdlProp::parse_str("{ fn:count(../item) }").ok(),
            ..clean_bin.clone()
        },
    );
    let root_no_len = CompiledTerm {
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let seq_no_len = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let vmap = crate::expr::variables::VariableMap::new();
    let sem_no_len = SemanticSchema::lower_with_context(
        NodeId(2),
        &[item.clone(), count_ovc, root_no_len, seq_no_len],
        &vmap,
    );
    assert!(
        !sem_no_len.needs_unparsed_start_bits(),
        "OVC without contentLength/valueLength must not enable start-bit tracking"
    );

    // 2. Schema using `dfdl:valueLength(../item, 'bits')` MUST enable start-bit tracking.
    let vlen_ovc = simple_elem_term(
        1,
        "vlen",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: DfdlProp::parse_str("{ dfdl:valueLength(../item, 'bits') }")
                .ok(),
            ..clean_bin.clone()
        },
    );
    let root_vlen = CompiledTerm {
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let seq_vlen = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let sem_vlen = SemanticSchema::lower_with_context(
        NodeId(2),
        &[item.clone(), vlen_ovc, root_vlen, seq_vlen],
        &vmap,
    );
    assert!(
        sem_vlen.needs_unparsed_start_bits(),
        "dfdl:valueLength must enable start-bit tracking"
    );

    // 3. Unparseable dynamic OVC expression conservatively enables start-bit tracking.
    let bad_ovc = simple_elem_term(
        1,
        "bad",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: Some(DfdlProp::Constant(String::from("{ 1 + }"))),
            ..clean_bin.clone()
        },
    );
    let root_bad = CompiledTerm {
        id: NodeId(2),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let seq_bad = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    let sem_bad = SemanticSchema::lower_with_context(
        NodeId(2),
        &[item, bad_ovc, root_bad, seq_bad],
        &vmap,
    );
    assert!(
        sem_bad.needs_unparsed_start_bits(),
        "unparsed dynamic expression must conservatively enable start-bit tracking"
    );
}
