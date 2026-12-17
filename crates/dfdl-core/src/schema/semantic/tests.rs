//! Unit tests for the Semantic IR (`TermAnalysis`, `BitLengthBounds`, `EffectFlags`,
//! `PhysicalCodecPlan`, and `SemanticSchema::lower`).

extern crate alloc;
use alloc::vec;

use super::analysis::{BitLengthBounds, EffectFlags, Presence, Requirement};
use super::choice::{ChoiceParseDispatch, ChoiceUnparseMatch};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{DependencyDirection, ExprOrigin, PathDependencyKind, StaticExprType};
use super::framing::{ContentBoundary, DelimiterKind, FramingPlan};
use super::lowering::SemanticSchema;
use super::sequence::{
    separator_obligation, DefaultSynthesisKind, OccurrencePlan, OccurrenceReprState,
    SeparatorContext, SeparatorObligation,
};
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
            byte_order: super::expr_plan::RuntimeValue::Static(ByteOrder::LittleEndian),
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
            ..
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
    assert_eq!(fp.initiator, DelimiterKind::Static(super::framing::StaticDelimId(0)));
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
    use OccurrenceReprState::{Absent, NonRepresented, RepresentedEmpty, RepresentedNonEmpty};
    use SeparatorObligation::{Emit, Suppress};
    use SeparatorPosition::{Infix, Postfix, Prefix};
    use SeparatorSuppressionPolicy::{AnyEmpty, Never, TrailingEmpty, TrailingEmptyStrict};

    for &state in &[Absent, NonRepresented, RepresentedEmpty, RepresentedNonEmpty] {
        for &pos in &[Prefix, Infix, Postfix] {
            for &is_required in &[false, true] {
                for &is_trailing in &[false, true] {
                    for &is_non_nil_complex_empty in &[false, true] {
                        let ctx = SeparatorContext {
                            is_required,
                            is_trailing,
                            is_non_nil_complex_empty,
                        };
                        let expected_never = if state == NonRepresented { Suppress } else { Emit };
                        assert_eq!(separator_obligation(state, ctx, Never, pos), expected_never);
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, AnyEmpty, pos),
                            Emit
                        );
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, TrailingEmpty, pos),
                            Emit
                        );
                        assert_eq!(
                            separator_obligation(RepresentedNonEmpty, ctx, TrailingEmptyStrict, pos),
                            Emit
                        );
                        assert_eq!(separator_obligation(NonRepresented, ctx, AnyEmpty, pos), Suppress);
                        assert_eq!(
                            separator_obligation(NonRepresented, ctx, TrailingEmpty, pos),
                            Suppress
                        );
                        assert_eq!(
                            separator_obligation(NonRepresented, ctx, TrailingEmptyStrict, pos),
                            Suppress
                        );
                    }
                }
            }
        }
    }

    for &policy in &[AnyEmpty, TrailingEmpty, TrailingEmptyStrict] {
        for &pos in &[Prefix, Infix, Postfix] {
            assert_eq!(
                separator_obligation(Absent, SeparatorContext::default(), policy, pos),
                Suppress
            );
            assert_eq!(
                separator_obligation(
                    Absent,
                    SeparatorContext {
                        is_required: true,
                        is_trailing: false,
                        is_non_nil_complex_empty: true,
                    },
                    policy,
                    pos
                ),
                Suppress
            );
        }
    }

    let opt_non_trailing = SeparatorContext {
        is_required: false,
        is_trailing: false,
        is_non_nil_complex_empty: false,
    };
    let opt_trailing = SeparatorContext {
        is_required: false,
        is_trailing: true,
        is_non_nil_complex_empty: false,
    };
    for &pos in &[Prefix, Infix, Postfix] {
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_non_trailing, AnyEmpty, pos),
            Suppress
        );
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_trailing, AnyEmpty, pos),
            Suppress
        );
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_non_trailing, TrailingEmpty, pos),
            Emit
        );
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_non_trailing, TrailingEmptyStrict, pos),
            Emit
        );
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_trailing, TrailingEmpty, pos),
            Suppress
        );
        assert_eq!(
            separator_obligation(RepresentedEmpty, opt_trailing, TrailingEmptyStrict, pos),
            Suppress
        );
    }

    let req_plain = SeparatorContext {
        is_required: true,
        is_trailing: true,
        is_non_nil_complex_empty: false,
    };
    let req_complex_empty = SeparatorContext {
        is_required: true,
        is_trailing: true,
        is_non_nil_complex_empty: true,
    };
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Prefix), Emit);
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Prefix),
        Emit
    );
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Infix), Emit);
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Infix),
        Emit
    );
    assert_eq!(separator_obligation(RepresentedEmpty, req_plain, AnyEmpty, Postfix), Emit);
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_complex_empty, AnyEmpty, Postfix),
        Suppress
    );
    assert_eq!(
        separator_obligation(RepresentedEmpty, req_plain, TrailingEmpty, Postfix),
        Emit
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
    assert_eq!(
        sem_bad.unparsed_start_bits_requirement(),
        Requirement::Unknown
    );
    assert_eq!(
        sem_no_len.unparsed_start_bits_requirement(),
        Requirement::NotRequired
    );
    assert_eq!(
        sem_vlen.unparsed_start_bits_requirement(),
        Requirement::Required
    );
}

#[test]
fn test_gate5a_compilation_order_bounds_and_invariant_verification() {
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;

    // 1. Cyclic/dangling HIR graph fails cleanly in SchemaBuilder::build() before SIR lowering.
    let mut cyc_builder = SchemaBuilder::new();
    let seq_id = cyc_builder
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![NodeId(0)],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root_id = cyc_builder
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    cyc_builder.set_root(root_id);
    let err = cyc_builder.build_semantic().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // 2. Chain exceeding MAX_COMPILE_GRAPH_DEPTH returns ImplementationLimit cleanly (never silently false).
    let mut deep_builder = SchemaBuilder::new();
    let leaf = deep_builder
        .add_term_with_props(
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                name: QName::local("leaf"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let mut prev = leaf;
    for i in 0..=crate::limits::MAX_COMPILE_GRAPH_DEPTH {
        let _ = i;
        prev = deep_builder
            .add_term_with_props(
                QName::local("g"),
                TermKind::GroupRef(prev),
                ResolvedProperties::default(),
            )
            .unwrap();
    }
    let deep_root = deep_builder
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(prev),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    deep_builder.set_root(deep_root);
    let deep_err = deep_builder.build_semantic().unwrap_err();
    assert_eq!(deep_err.kind, DFDLErrorKind::ImplementationLimit);

    // 3. SemanticSchema::verify_invariants catches missing SIR plan slots.
    let mut ok_builder = SchemaBuilder::new();
    let ok_root = ok_builder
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
            ResolvedProperties::default(),
        )
        .unwrap();
    ok_builder.set_root(ok_root);
    let compiled = ok_builder.build().unwrap();
    let sem = super::lowering::SemanticLowerer::lower_ref(&compiled).unwrap();
    assert!(sem.verify_invariants(compiled.terms()).is_ok());
    let mut broken_sem = sem.clone();
    broken_sem.clear_codec_plan_for_test(ok_root);
    let inv_err = broken_sem.verify_invariants(compiled.terms()).unwrap_err();
    assert_eq!(inv_err.kind, DFDLErrorKind::InternalInvariant);
}

#[test]
fn test_gate5b_multi_context_group_ref_and_namespace_resolution() {
    use crate::types::UnqualifiedPathStepPolicy;

    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    // Reused group referenced under both parent `first` (where `anchor` precedes `probe`)
    // and parent `second` (where `probe` precedes `anchor`), creating conflicting order!
    let ns_bindings = vec![
        (alloc::string::String::from("a"), alloc::string::String::from("urn:ns-a")),
        (alloc::string::String::from("b"), alloc::string::String::from("urn:ns-b")),
    ];
    let probe = simple_elem_term(
        0,
        "probe",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            in_scope_namespaces: ns_bindings.clone(),
            output_value_calc_prop: Some(DfdlProp::parse_str("{ ../b:dup }").unwrap()),
            ..clean_bin.clone()
        },
    );
    let dup_a = CompiledTerm {
        id: NodeId(1),
        name: QName::with_namespace("urn:ns-a", "dup", Some("a")),
        kind: TermKind::Element(CompiledElement {
            name: QName::with_namespace("urn:ns-a", "dup", Some("a")),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let dup_b = CompiledTerm {
        id: NodeId(2),
        name: QName::with_namespace("urn:ns-b", "dup", Some("b")),
        kind: TermKind::Element(CompiledElement {
            name: QName::with_namespace("urn:ns-b", "dup", Some("b")),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let shared_seq = CompiledTerm {
        id: NodeId(3),
        name: QName::local("sharedSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let gref_1 = CompiledTerm {
        id: NodeId(4),
        name: QName::local("gref1"),
        kind: TermKind::GroupRef(NodeId(3)),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let gref_2 = CompiledTerm {
        id: NodeId(5),
        name: QName::local("gref2"),
        kind: TermKind::GroupRef(NodeId(3)),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 1: `dup_a` and `dup_b` BEFORE `gref_1`
    let p1_seq = CompiledTerm {
        id: NodeId(6),
        name: QName::local("p1Seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(2), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let p1 = CompiledTerm {
        id: NodeId(7),
        name: QName::local("p1"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("p1"),
            type_ir: CompiledType::Complex(NodeId(6)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    // Parent 2: `gref_2` BEFORE `dup_b` (so `../b:dup` is Forward in p2, Backward in p1!)
    let p2_seq = CompiledTerm {
        id: NodeId(8),
        name: QName::local("p2Seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(5), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let p2 = CompiledTerm {
        id: NodeId(9),
        name: QName::local("p2"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("p2"),
            type_ir: CompiledType::Complex(NodeId(8)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let root_seq = CompiledTerm {
        id: NodeId(10),
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(7), NodeId(9)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let root = CompiledTerm {
        id: NodeId(11),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(10)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };

    let terms = vec![
        probe, dup_a, dup_b, shared_seq, gref_1, gref_2, p1_seq, p1, p2_seq, p2, root_seq, root,
    ];
    let sem = SemanticSchema::try_lower_with_context(
        NodeId(11),
        &terms,
        &crate::expr::variables::VariableMap::new(),
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    let probe_ep = sem.expr_plan(NodeId(0)).unwrap();
    assert!(probe_ep.is_multi_context, "reused group member must be marked multi-context");
    let ovc_deps = probe_ep.ovc_deps.as_ref().unwrap();
    assert_eq!(ovc_deps.path_refs.len(), 1);
    assert_eq!(
        ovc_deps.path_refs[0].target_nodes,
        vec![NodeId(2)],
        "b:dup must resolve strictly to urn:ns-b node (not urn:ns-a)"
    );
    assert_eq!(
        ovc_deps.path_refs[0].direction,
        DependencyDirection::Unknown,
        "conflicting backward/forward contexts must degrade to Unknown"
    );
    assert_eq!(sem.term_suspension_requirement(NodeId(0)), Requirement::Unknown);
    assert!(sem.term_can_suspend_refined(NodeId(0)));
}

#[test]
fn test_gate5b_predicate_length_fn_and_complete_expr_inventory() {
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};
    use crate::types::UnqualifiedPathStepPolicy;

    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    let item = simple_elem_term(0, "item", DfdlSimpleType::Int, 0, None, false, clean_bin.clone());
    // Expression calls `dfdl:valueLength(., 'bytes')` INSIDE a path predicate!
    let pred_holder = simple_elem_term(
        1,
        "predHolder",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: Some(
                DfdlProp::parse_str("{ ../item[dfdl:valueLength(., 'bytes') gt 1] }").unwrap(),
            ),
            asserts: vec![CompiledAssert {
                test_kind: TestKind::Expression,
                test_expr: alloc::string::String::from("{ . ge 0 }"),
                test_ast: crate::expr::parse_expr(". ge 0").ok(),
                compiled_regex: None,
                message: Some(alloc::string::String::from("{ fn:concat('bad:', .) }")),
                failure_type: FailureType::ProcessingError,
            }],
            discriminator_test_kind: TestKind::Expression,
            discriminator: Some(alloc::string::String::from("{ fn:true() }")),
            discriminator_ast: crate::expr::parse_expr("fn:true()").ok().map(alloc::boxed::Box::new),
            ..clean_bin.clone()
        },
    );
    let ivc_only = simple_elem_term(
        2,
        "ivcOnly",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::parse_str("{ ../item[1] }").unwrap()),
            ..clean_bin.clone()
        },
    );
    let seq = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1), NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let root = CompiledTerm {
        id: NodeId(4),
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

    let sem = SemanticSchema::try_lower_with_context(
        NodeId(4),
        &[item.clone(), pred_holder, ivc_only, seq, root],
        &crate::expr::variables::VariableMap::new(),
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    // Predicate length function must be discovered -> Requirement::Required!
    let ep1 = sem.expr_plan(NodeId(1)).unwrap();
    assert!(ep1.ovc_deps.as_ref().unwrap().uses_length_fn);
    assert_eq!(sem.unparsed_start_bits_requirement(), Requirement::Required);
    assert!(sem.needs_unparsed_start_bits());

    // Complete ExprId inventory captures OVC, Assert, AssertMessage, Discriminator, and IVC.
    let origins: alloc::vec::Vec<ExprOrigin> = sem
        .expr_inventory()
        .iter()
        .map(|e| e.origin)
        .collect();
    assert!(origins.contains(&ExprOrigin::OutputValueCalc));
    assert!(origins.contains(&ExprOrigin::Assert(0)));
    assert!(origins.contains(&ExprOrigin::AssertMessage(0)));
    assert!(origins.contains(&ExprOrigin::Discriminator));
    assert!(origins.contains(&ExprOrigin::InputValueCalc));

    // Parse-only IVC must NOT trigger unparse suspension.
    assert_eq!(sem.term_suspension_requirement(NodeId(2)), Requirement::NotRequired);
    assert!(!sem.term_can_suspend_refined(NodeId(2)));

    // `dfdl:property('byteOrder')` forces Requirement::Unknown on start-bit tracking.
    let dyn_prop_elem = simple_elem_term(
        1,
        "dynProp",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: Some(
                DfdlProp::parse_str("{ dfdl:property('byteOrder') }").unwrap(),
            ),
            ..clean_bin.clone()
        },
    );
    let seq2 = CompiledTerm {
        id: NodeId(2),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let root2 = CompiledTerm {
        id: NodeId(3),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(2)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    let sem_prop = SemanticSchema::try_lower_with_context(
        NodeId(3),
        &[item, dyn_prop_elem, seq2, root2],
        &crate::expr::variables::VariableMap::new(),
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();
    assert_eq!(sem_prop.unparsed_start_bits_requirement(), Requirement::Unknown);
    assert!(sem_prop.needs_unparsed_start_bits());
}

#[test]
fn test_gate5c_validation_plan_statement_plan_and_unified_suspension_api() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};

    let mut builder = SchemaBuilder::new();
    let mut rep_props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment_kind: AlignmentKind::Manual,
        ..Default::default()
    };
    rep_props.ext_mut().rep_type = Some(alloc::string::String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props
        .facets
        .rep_values
        .push((alloc::string::String::from("ON"), alloc::string::String::from("1")));
    rep_props
        .facets
        .enumeration
        .push(alloc::string::String::from("ON"));
    rep_props.asserts.push(CompiledAssert {
        test_kind: TestKind::Pattern,
        test_expr: alloc::string::String::from("[0-9]+"),
        test_ast: None,
        compiled_regex: None,
        message: None,
        failure_type: FailureType::ProcessingError,
    });
    rep_props.discriminator_test_kind = TestKind::Expression;
    rep_props.discriminator = Some(alloc::string::String::from("{ fn:true() }"));

    let child_id = builder
        .add_term_with_props(
            QName::local("flag"),
            TermKind::Element(CompiledElement {
                name: QName::local("flag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            rep_props,
        )
        .unwrap();

    let dyn_float_id = builder
        .add_term_with_props(
            QName::local("flt"),
            TermKind::Element(CompiledElement {
                name: QName::local("flt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                output_value_calc_prop: Some(DfdlProp::parse_str("{ 1.0 }").unwrap()),
                ext: Some(alloc::boxed::Box::new(crate::schema::ir::ColdExtProperties {
                    binary_float_rep_prop: Some(
                        DfdlProp::parse_with("{ 'ieee' }", |_| Ok(BinaryFloatRep::Ieee)).unwrap(),
                    ),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let seq_id = builder
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![child_id, dyn_float_id],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root_id = builder
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    let vp = schema.validation_plan(child_id).unwrap();
    assert!(vp.has_rep_type_mapping);
    assert!(vp.has_enumeration);
    assert!(vp.has_facet_constraints);
    assert!(!vp.has_fixed_constraint);
    assert!(vp.has_any_logical_check());

    let sp = schema.statement_plan(child_id).unwrap();
    assert!(sp.has_pattern_asserts);
    assert!(sp.has_pattern_statements());
    assert!(sp.has_expr_discriminator);
    assert!(sp.affects_pou_commitment());

    assert!(!schema.term_can_suspend_refined(child_id));
    // Constant expression `{ 'ieee' }` on binaryFloatRep does not reference forward nodes.
    assert!(!schema.term_can_suspend_refined(dyn_float_id));
}

#[test]
fn test_gate5b_unqualified_path_step_policies_and_clark_notation() {
    use crate::types::UnqualifiedPathStepPolicy;

    let mut clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };
    clean_bin.in_scope_namespaces.push((
        alloc::string::String::from(""),
        alloc::string::String::from("urn:default"),
    ));
    clean_bin.in_scope_namespaces.push((
        alloc::string::String::from("alt"),
        alloc::string::String::from("urn:alt"),
    ));

    let mk_ns_elem = |id: u32, ns: Option<&str>, local: &str, ovc: Option<&str>| {
        let qn = match ns {
            Some(uri) => QName::with_namespace(uri, local, None),
            None => QName::local(local),
        };
        let mut props = clean_bin.clone();
        if let Some(expr) = ovc {
            props.output_value_calc_prop = Some(DfdlProp::parse_str(expr).unwrap());
        }
        CompiledTerm {
            id: NodeId(id),
            name: qn.clone(),
            kind: TermKind::Element(CompiledElement {
                name: qn,
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(props),
        }
    };

    // Siblings under root:
    // 0: local `tag` (no namespace)
    // 1: `{urn:default}tag` (default namespace)
    // 2: `{urn:alt}tag` (alt namespace)
    // 3: unq_probe `{ ../tag }`
    // 4: prefixed_probe `{ ../alt:tag }`
    let local_tag = mk_ns_elem(0, None, "tag", None);
    let default_tag = mk_ns_elem(1, Some("urn:default"), "tag", None);
    let alt_tag = mk_ns_elem(2, Some("urn:alt"), "tag", None);
    let unq_probe = mk_ns_elem(3, None, "unqProbe", Some("{ ../tag }"));
    let prefixed_probe = mk_ns_elem(4, None, "prefixedProbe", Some("{ ../alt:tag }"));

    let clark_step = crate::types::PathStep::new(
        crate::types::PathAxis::Child,
        crate::types::StepTarget::parse("{urn:alt}tag"),
        None,
        None,
    );
    assert!(!crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &local_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::DefaultNamespace,
    ));
    assert!(!crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &default_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::DefaultNamespace,
    ));
    assert!(crate::schema::ir::path_match::step_matches_element_term(
        &clark_step,
        &alt_tag,
        &clean_bin.in_scope_namespaces,
        UnqualifiedPathStepPolicy::NoNamespace,
    ));

    let seq = CompiledTerm {
        id: NodeId(5),
        name: QName::local("seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1), NodeId(2), NodeId(3), NodeId(4)],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    };
    let root = CompiledTerm {
        id: NodeId(6),
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(5)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    };
    let terms = vec![local_tag, default_tag, alt_tag, unq_probe, prefixed_probe, seq, root];
    let vmap = crate::expr::variables::VariableMap::new();

    // 1. NoNamespace: unqualified `tag` resolves only to NodeId(0); prefixed `alt:tag` -> NodeId(2).
    let sem_no_ns = SemanticSchema::try_lower_with_context(
        NodeId(6),
        &terms,
        &vmap,
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();
    assert_eq!(
        sem_no_ns.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(0)]
    );
    assert_eq!(
        sem_no_ns.expr_plan(NodeId(4)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(2)]
    );

    // 2. DefaultNamespace: unqualified `tag` resolves only to `{urn:default}tag` NodeId(1).
    let sem_def_ns = SemanticSchema::try_lower_with_context(
        NodeId(6),
        &terms,
        &vmap,
        UnqualifiedPathStepPolicy::DefaultNamespace,
    )
    .unwrap();
    assert_eq!(
        sem_def_ns.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(1)]
    );

    // 3. PreferDefaultNamespace: accepts both local `tag` NodeId(0) and `{urn:default}tag` NodeId(1)
    // (sound conservative static over-approximation; excludes `{urn:alt}tag` NodeId(2)).
    let sem_pref = SemanticSchema::try_lower_with_context(
        NodeId(6),
        &terms,
        &vmap,
        UnqualifiedPathStepPolicy::PreferDefaultNamespace,
    )
    .unwrap();
    assert_eq!(
        sem_pref.expr_plan(NodeId(3)).unwrap().ovc_deps.as_ref().unwrap().path_refs[0].target_nodes,
        vec![NodeId(0), NodeId(1)]
    );
}

#[test]
fn test_gate5c_differential_unparse_backward_forward_and_predicate_value_length() {
    use crate::infoset::state::ElementState;
    use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use crate::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;

    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        byte_order: ByteOrder::BigEndian,
        ..Default::default()
    };

    // Case A: Pure backward OVC without any length function -> NotRequired for unparsed_start_bits.
    let mut b_back = SchemaBuilder::new();
    let payload_id = b_back
        .add_term_with_props(
            QName::local("payload"),
            TermKind::Element(CompiledElement {
                name: QName::local("payload"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    let mirror_id = b_back
        .add_term_with_props(
            QName::local("mirror"),
            TermKind::Element(CompiledElement {
                name: QName::local("mirror"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../payload + 1 }").unwrap()),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    let seq_back = b_back
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![payload_id, mirror_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    let root_back = b_back
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_back),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    b_back.set_root(root_back);
    let schema_back = b_back.build_semantic().unwrap();
    assert!(!schema_back.needs_unparsed_start_bits());

    let mut root_el = InfosetElement::complex(QName::local("root"));
    root_el.children.push(InfosetNode::Element(InfosetElement::simple(
        QName::local("payload"),
        ElementState::Value(DfdlValue::Int(41)),
    )));
    let doc_back = InfosetDocument::with_root(root_el);

    let mut writer_a = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&schema_back, &mut writer_a).unparse_document(&doc_back).unwrap();
    writer_a.flush().unwrap();
    let bytes_a = writer_a.into_sink().into_vec();
    assert_eq!(bytes_a, vec![0, 0, 0, 41, 0, 0, 0, 42]);

    let mut reader_a = BitReader::new(
        SliceByteSource::new(&bytes_a),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser_a = ParserEngine::new(&schema_back, &mut reader_a);
    let parsed_a = parser_a.parse_document().unwrap();
    assert_eq!(parsed_a.root.unwrap().children.len(), 2);

    // Case B: Forward OVC using predicate `dfdl:valueLength` -> Required for unparsed_start_bits.
    let mut b_fwd = SchemaBuilder::new();
    let hdr_id = b_fwd
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                name: QName::local("hdr"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                output_value_calc_prop: Some(
                    DfdlProp::parse_str("{ ../body[dfdl:valueLength(../body[1], 'bytes') idiv 4] }")
                        .unwrap(),
                ),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    let body_id = b_fwd
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                name: QName::local("body"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                occurs_count_kind: OccursCountKind::Parsed,
                ..clean_bin.clone()
            },
        )
        .unwrap();
    let seq_fwd = b_fwd
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![hdr_id, body_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    let root_fwd = b_fwd
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_fwd),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin,
        )
        .unwrap();
    b_fwd.set_root(root_fwd);
    let schema_fwd = b_fwd.build_semantic().unwrap();
    assert!(
        schema_fwd.needs_unparsed_start_bits(),
        "dfdl:valueLength inside forward OVC predicate must require unparsed_start_bits"
    );

    let mut root_fwd_el = InfosetElement::complex(QName::local("root"));
    root_fwd_el.children.push(InfosetNode::Element(InfosetElement::simple(
        QName::local("body"),
        ElementState::Value(DfdlValue::Int(99)),
    )));
    let doc_fwd = InfosetDocument::with_root(root_fwd_el);
    let mut writer_b = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    UnparserEngine::new(&schema_fwd, &mut writer_b).unparse_document(&doc_fwd).unwrap();
    writer_b.flush().unwrap();
    let bytes_b = writer_b.into_sink().into_vec();
    assert_eq!(bytes_b, vec![0, 0, 0, 99, 0, 0, 0, 99]);
}

#[test]
fn test_gate5b_ancestor_context_overflow_propagates_to_descendants() {
    use crate::limits::MAX_COMPILE_NODE_CONTEXTS;
    use crate::types::UnqualifiedPathStepPolicy;

    let clean_bin = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    let mut terms = Vec::new();
    let mut next_id = 0u32;

    // Nested element inside the shared group: `probe` references `../../sib` (under each parent)
    // wait: if `sib` is sibling of `innerSeq` inside `parent`, path is `../sib`.
    let probe_id = NodeId(next_id);
    next_id += 1;
    terms.push(simple_elem_term(
        probe_id.0,
        "probe",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            output_value_calc_prop: Some(DfdlProp::parse_str("{ ../sib }").unwrap()),
            ..clean_bin.clone()
        },
    ));

    let shared_seq_id = NodeId(next_id);
    next_id += 1;
    terms.push(CompiledTerm {
        id: shared_seq_id,
        name: QName::local("sharedSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![probe_id],
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    });

    let sib_id = NodeId(next_id);
    next_id += 1;
    terms.push(simple_elem_term(
        sib_id.0,
        "sib",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        clean_bin.clone(),
    ));

    let total_parents = MAX_COMPILE_NODE_CONTEXTS + 2;
    let mut parent_ids = Vec::with_capacity(total_parents);
    for idx in 0..total_parents {
        let gref_id = NodeId(next_id);
        next_id += 1;
        terms.push(CompiledTerm {
            id: gref_id,
            name: QName::local("gref"),
            kind: TermKind::GroupRef(shared_seq_id),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        let p_seq_id = NodeId(next_id);
        next_id += 1;
        // First 17 parents put `sib` BEFORE `gref` (Backward), 18th puts `sib` AFTER `gref` (Forward)
        // when `shared_seq_id` overflows MAX_COMPILE_NODE_CONTEXTS!
        let members = if idx + 1 < total_parents {
            vec![sib_id, gref_id]
        } else {
            vec![gref_id, sib_id]
        };
        terms.push(CompiledTerm {
            id: p_seq_id,
            name: QName::local("pSeq"),
            kind: TermKind::Sequence(CompiledSequence { members }),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        let p_id = NodeId(next_id);
        next_id += 1;
        terms.push(CompiledTerm {
            id: p_id,
            name: QName::local("parent"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("parent"),
                type_ir: CompiledType::Complex(p_seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean_bin.clone()),
        });
        parent_ids.push(p_id);
    }

    let root_seq_id = NodeId(next_id);
    next_id += 1;
    terms.push(CompiledTerm {
        id: root_seq_id,
        name: QName::local("rootSeq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: parent_ids,
        }),
        properties: alloc::sync::Arc::new(clean_bin.clone()),
    });
    let root_id = NodeId(next_id);
    terms.push(CompiledTerm {
        id: root_id,
        name: QName::local("root"),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(root_seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        properties: alloc::sync::Arc::new(clean_bin),
    });

    let sem = SemanticSchema::try_lower_with_context(
        root_id,
        &terms,
        &crate::expr::variables::VariableMap::new(),
        UnqualifiedPathStepPolicy::NoNamespace,
    )
    .unwrap();

    let ep = sem.expr_plan(probe_id).unwrap();
    assert!(
        ep.is_multi_context,
        "descendant of overflowed GroupRef must inherit context_overflow / is_multi_context"
    );
    let ovc_deps = ep.ovc_deps.as_ref().unwrap();
    assert!(ovc_deps.has_unknown_path_dep);
    assert!(ovc_deps.has_forward_path_dep);
    assert_eq!(ovc_deps.path_refs[0].direction, DependencyDirection::Unknown);
    assert_eq!(sem.term_suspension_requirement(probe_id), Requirement::Unknown);
    assert!(sem.term_can_suspend_refined(probe_id));
}

#[test]
fn test_sparse_node_ids_return_none_and_repr_work_precomputed() {
    use crate::schema::ir::{DfdlProp, LengthKind, LengthUnits};

    let clean = ResolvedProperties::default();
    let ivc_props = ResolvedProperties {
        input_value_calc_prop: Some(DfdlProp::Constant("1".to_string())),
        ..Default::default()
    };
    let explicit_complex_props = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    let delim_props = ResolvedProperties {
        initiator_prop: Some(DfdlProp::Constant("[".to_string())),
        ..Default::default()
    };

    // NodeIds intentionally leave gaps (NodeId(1), NodeId(3), NodeId(6)) to test sparse slot safety.
    let terms = vec![
        CompiledTerm {
            id: NodeId(0),
            name: QName::local("simple"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("simple"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        CompiledTerm {
            id: NodeId(2),
            name: QName::local("optSimple"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("optSimple"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        CompiledTerm {
            id: NodeId(4),
            name: QName::local("ivcElem"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("ivcElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(ivc_props),
        },
        CompiledTerm {
            id: NodeId(5),
            name: QName::local("seqAllOptAndIvc"),
            kind: TermKind::Sequence(CompiledSequence {
                members: vec![NodeId(2), NodeId(4)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        CompiledTerm {
            id: NodeId(7),
            name: QName::local("delimSeq"),
            kind: TermKind::Sequence(CompiledSequence {
                members: vec![],
            }),
            properties: alloc::sync::Arc::new(delim_props),
        },
        CompiledTerm {
            id: NodeId(8),
            name: QName::local("choiceMixed"),
            kind: TermKind::Choice(CompiledChoice {
                branches: vec![NodeId(0), NodeId(2)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        CompiledTerm {
            id: NodeId(9),
            name: QName::local("choiceAllReq"),
            kind: TermKind::Choice(CompiledChoice {
                branches: vec![NodeId(0), NodeId(7)],
            }),
            properties: alloc::sync::Arc::new(clean.clone()),
        },
        CompiledTerm {
            id: NodeId(10),
            name: QName::local("explicitComplex"),
            kind: TermKind::Element(CompiledElement {
                name: QName::local("explicitComplex"),
                type_ir: CompiledType::Complex(NodeId(5)),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: alloc::sync::Arc::new(explicit_complex_props),
        },
    ];

    let sem = SemanticSchema::lower_with_context(
        NodeId(0),
        &terms,
        &crate::expr::variables::VariableMap::new(),
    );
    assert!(sem.verify_invariants(&terms).is_ok());

    // Sparse NodeId gaps must return None across all accessors instead of Default values.
    for gap in [NodeId(1), NodeId(3), NodeId(6), NodeId(99)] {
        assert!(sem.semantic_term(gap).is_none());
        assert!(sem.term_analysis(gap).is_none());
        assert!(sem.expr_plan(gap).is_none());
        assert!(sem.suspension_plan(gap).is_none());
        assert!(sem.framing_plan(gap).is_none());
        assert!(sem.statement_plan(gap).is_none());
    }

    // Simple element requires representation and has no zero-repr work.
    let a0 = sem.term_analysis(NodeId(0)).unwrap();
    assert!(a0.requires_representation);
    assert!(!a0.has_required_zero_repr_work);

    // IVC element has no physical representation, but has required zero-repr work.
    let a4 = sem.term_analysis(NodeId(4)).unwrap();
    assert!(!a4.has_representation);
    assert!(!a4.requires_representation);
    assert!(a4.has_required_zero_repr_work);

    // Sequence containing optional simple (skipped) + mandatory IVC:
    // does not strictly require representation, but has required zero-repr work.
    let a5 = sem.term_analysis(NodeId(5)).unwrap();
    assert!(!a5.requires_representation);
    assert!(a5.has_required_zero_repr_work);

    // Delimited empty sequence strictly requires representation.
    let a7 = sem.term_analysis(NodeId(7)).unwrap();
    assert!(a7.requires_representation);
    assert!(!a7.has_required_zero_repr_work);

    // Choice with an optional branch does not strictly require representation; all-req choice does.
    assert!(!sem.term_analysis(NodeId(8)).unwrap().requires_representation);
    assert!(sem.term_analysis(NodeId(9)).unwrap().requires_representation);

    // Complex element with lengthKind=explicit requires representation AND preserves zero-repr work.
    let a10 = sem.term_analysis(NodeId(10)).unwrap();
    assert!(a10.requires_representation);
    assert!(a10.has_required_zero_repr_work);
}

#[test]
fn test_gate_b_direct_expr_id_handles_and_context_overflow_warning() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledAssert, FailureType, TestKind};

    let mut b = SchemaBuilder::new();
    let props = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::expression(
            "{ 4 }",
            crate::expr::parse_expr("4").unwrap(),
        )),
        occurs_count_kind: OccursCountKind::Expression,
        occurs_count_prop: Some(DfdlProp::expression(
            "{ 1 }",
            crate::expr::parse_expr("1").unwrap(),
        )),
        initiator_prop: Some(DfdlProp::parse_str("{ '[' }").unwrap()),
        terminator_prop: Some(DfdlProp::parse_str("{ ']' }").unwrap()),
        discriminator_test_kind: TestKind::Expression,
        discriminator: Some(String::from("{ fn:true() }")),
        discriminator_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("fn:true()").unwrap(),
        )),
        asserts: alloc::vec![CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ . gt 0 }"),
            test_ast: Some(crate::expr::parse_expr(". gt 0").unwrap()),
            compiled_regex: None,
            message: Some(String::from("{ 'bad val' }")),
            failure_type: FailureType::ProcessingError,
        }],
        set_variables_compiled: alloc::vec![(
            QName::local("v"),
            Some(crate::expr::parse_expr("1 + 2").unwrap()),
            String::from("{ 1 + 2 }"),
        )],
        new_variable_instances_compiled: alloc::vec![(
            QName::local("nv"),
            Some(crate::expr::parse_expr("9").unwrap()),
            Some(String::from("{ 9 }")),
        )],
        ..Default::default()
    };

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
            props,
        )
        .unwrap();
    b.set_root(root);
    let schema = b.build_semantic().unwrap();
    let ep = schema.expr_plan(root).unwrap();
    assert!(ep.length_expr.is_some());
    assert!(ep.occurs_count_expr.is_some());
    assert!(ep.initiator_expr.is_some());
    assert!(ep.terminator_expr.is_some());
    assert!(ep.discriminator_expr.is_some());
    assert_eq!(ep.assert_exprs.len(), 1);
    assert!(ep.assert_exprs[0].0.is_some());
    assert!(ep.assert_exprs[0].1.is_some());
    assert_eq!(ep.set_var_exprs.len(), 1);
    assert!(ep.set_var_exprs[0].is_some());
    assert_eq!(ep.nvi_exprs.len(), 1);
    assert!(ep.nvi_exprs[0].is_some());

    for origin in [
        ExprOrigin::Length,
        ExprOrigin::OccursCount,
        ExprOrigin::DynamicProperty("initiator"),
        ExprOrigin::DynamicProperty("terminator"),
        ExprOrigin::Discriminator,
        ExprOrigin::Assert(0),
        ExprOrigin::AssertMessage(0),
        ExprOrigin::SetVariable(0),
        ExprOrigin::NewVariableInstance(0),
    ] {
        let direct_id = ep.direct_expr_id(origin).flatten().unwrap();
        let entry = schema.term_expr_entry(root, origin).unwrap();
        assert_eq!(entry.id, direct_id);
        assert_eq!(entry.owner, root);
    }

    // Synthetic context_overflow: create > MAX_COMPILE_NODE_CONTEXTS distinct paths to `leaf`.
    let fanout = crate::limits::MAX_COMPILE_NODE_CONTEXTS + 4;
    let mut ob = SchemaBuilder::new();
    let leaf = ob
        .add_term_with_props(
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                name: QName::local("leaf"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let mut seq_members = Vec::with_capacity(fanout);
    for i in 0..fanout {
        let holder = ob
            .add_term_with_props(
                QName::local(&alloc::format!("h{i}")),
                TermKind::Element(CompiledElement {
                    name: QName::local(&alloc::format!("h{i}")),
                    type_ir: CompiledType::Complex(leaf),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        seq_members.push(holder);
    }
    let root_seq = ob
        .add_term_with_props(
            QName::local("rootSeq"),
            TermKind::Sequence(CompiledSequence {
                members: seq_members,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let over_root = ob
        .add_term_with_props(
            QName::local("overRoot"),
            TermKind::Element(CompiledElement {
                name: QName::local("overRoot"),
                type_ir: CompiledType::Complex(root_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    ob.set_root(over_root);
    let over_hir = ob.build().unwrap();
    let mut over_schema = super::lowering::SemanticLowerer::lower_ref(&over_hir).unwrap();
    assert!(over_schema.expr_plan(leaf).unwrap().context_overflow);
    over_hir.validate_query_style_paths(&mut over_schema).unwrap();
    assert!(
        over_schema
            .warnings()
            .iter()
            .any(|w| w.contains("context limit reached") && w.contains("leaf")),
        "expected conservative overflow warning, got {:?}",
        over_schema.warnings()
    );
}

#[test]
fn test_sir06_verify_invariants_rejects_graph_expr_codec_and_opt_mismatches() {
    use crate::error::DFDLErrorKind;
    use crate::io::BitOrder;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::semantic::{ExprId, SemanticTermKind};

    let bin_props = ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        ..Default::default()
    };

    let mut b = SchemaBuilder::new();
    let f_id = b
        .add_term_with_props(
            QName::local("f"),
            TermKind::Element(CompiledElement {
                name: QName::local("f"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props.clone(),
        )
        .unwrap();
    let alt_id = b
        .add_term_with_props(
            QName::local("alt"),
            TermKind::Element(CompiledElement {
                name: QName::local("alt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("1")),
                ..bin_props.clone()
            },
        )
        .unwrap();
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![alt_id],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ '1' }")),
                ..bin_props.clone()
            },
        )
        .unwrap();
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![f_id, ch_id],
            }),
            bin_props.clone(),
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props,
        )
        .unwrap();
    b.set_root(root_id);
    let hir = b.build().unwrap();
    let schema = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();
    assert!(schema.verify_invariants(hir.terms()).is_ok());

    // 1. SequencePlan member mismatch
    let mut bad_seq = schema.clone();
    bad_seq.mutate_semantic_term_for_test(seq_id, |s| {
        if let SemanticTermKind::Sequence(ref mut sp) = s.kind {
            sp.members[0].member_id = NodeId(999);
        }
    });
    assert_eq!(
        bad_seq.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. ChoicePlan branch mismatch
    let mut bad_ch = schema.clone();
    bad_ch.mutate_semantic_term_for_test(ch_id, |s| {
        if let SemanticTermKind::Choice(ref mut cp) = s.kind {
            cp.branches[0].branch_id = NodeId(999);
        }
    });
    assert_eq!(
        bad_ch.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Out-of-bounds direct ExprId handle & out-of-bounds TermExprPlanId
    let mut bad_expr = schema.clone();
    bad_expr.mutate_expr_plan_for_test(f_id, |ep| {
        ep.length_expr = Some(ExprId(99_999));
    });
    assert_eq!(
        bad_expr.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
    let mut bad_ep_pool = schema.clone();
    bad_ep_pool.mutate_semantic_term_for_test(f_id, |s| {
        s.expr_plan_id = Some(super::expr_plan::TermExprPlanId(99_999));
    });
    assert_eq!(
        bad_ep_pool.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 4. Incompatible PhysicalCodecPlan vs DfdlSimpleType
    let mut bad_codec = schema.clone();
    bad_codec.mutate_semantic_term_for_test(f_id, |s| {
        if let SemanticTermKind::SimpleElement { ref mut codec, .. } = s.kind {
            *codec = PhysicalCodecPlan::BinaryFloat {
                is_double: false,
                float_rep: super::expr_plan::RuntimeValue::Static(BinaryFloatRep::Ieee),
                explicit_bits: None,
                dynamic_length: false,
                byte_order: super::expr_plan::RuntimeValue::Static(ByteOrder::BigEndian),
                bit_order: BitOrder::MostSignificantBitFirst,
            };
        }
    });
    assert_eq!(
        bad_codec.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 5. Violated constant_content_and_value_bits effect flag guard
    let mut bad_opt = schema.clone();
    bad_opt.mutate_semantic_term_for_test(f_id, |s| {
        s.analysis.local_effects = EffectFlags::HAS_DYNAMIC_EXPRESSION;
    });
    assert_eq!(
        bad_opt.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

#[test]
fn test_gate_e_fused_fixed_binary_differential_and_invariants() {
    use crate::error::DFDLErrorKind;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::BitOrder;
    use crate::kernel::{ParserEngine, UnparserEngine, ValidationMode};
    use crate::schema::builder::SchemaBuilder;

    let bin_props = |bits: usize, signed: bool, bo: ByteOrder| -> ResolvedProperties {
        let p = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            byte_order: bo,
            byte_order_prop: DfdlProp::Constant(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Explicit,
            length: Some(bits),
            length_prop: Some(DfdlProp::Constant(bits)),
            length_units: LengthUnits::Bits,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        let _ = signed;
        p
    };

    // Synthetic mixed-endian + sub-byte + float + double + bool + ASCII sequence (total = 32 + 16 + 32 + 64 + 8 + 32 = 184 bits = 23 bytes).
    let mut b = SchemaBuilder::new();
    let f1 = b.add_term_with_props(
        QName::local("sub3"),
        TermKind::Element(CompiledElement {
            name: QName::local("sub3"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(3, false, ByteOrder::BigEndian),
    ).unwrap();
    let f2 = b.add_term_with_props(
        QName::local("sub5"),
        TermKind::Element(CompiledElement {
            name: QName::local("sub5"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Byte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(5, true, ByteOrder::BigEndian),
    ).unwrap();
    let f3 = b.add_term_with_props(
        QName::local("sub12a"),
        TermKind::Element(CompiledElement {
            name: QName::local("sub12a"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(12, false, ByteOrder::BigEndian),
    ).unwrap();
    let f4 = b.add_term_with_props(
        QName::local("sub12b"),
        TermKind::Element(CompiledElement {
            name: QName::local("sub12b"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Short),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(12, true, ByteOrder::BigEndian),
    ).unwrap();
    let f5 = b.add_term_with_props(
        QName::local("leU16"),
        TermKind::Element(CompiledElement {
            name: QName::local("leU16"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        bin_props(16, false, ByteOrder::LittleEndian),
    ).unwrap();
    let mut f6_props = bin_props(32, false, ByteOrder::LittleEndian);
    let _ = &mut f6_props;
    let f6 = b.add_term_with_props(
        QName::local("leF32"),
        TermKind::Element(CompiledElement {
            name: QName::local("leF32"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Float),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f6_props,
    ).unwrap();
    let f7_props = bin_props(64, false, ByteOrder::BigEndian);
    let f7 = b.add_term_with_props(
        QName::local("beF64"),
        TermKind::Element(CompiledElement {
            name: QName::local("beF64"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Double),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f7_props,
    ).unwrap();
    let mut f8_props = bin_props(8, false, ByteOrder::BigEndian);
    f8_props.boolean = Some(alloc::boxed::Box::new(crate::schema::ir::BooleanProperties {
        binary_boolean_true_rep: BinaryBooleanRep::Value(1),
        binary_boolean_false_rep: BinaryBooleanRep::Value(0),
        ..Default::default()
    }));
    let f8 = b.add_term_with_props(
        QName::local("flag"),
        TermKind::Element(CompiledElement {
            name: QName::local("flag"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f8_props,
    ).unwrap();
    let mut f9_props = ResolvedProperties {
        representation: Representation::Binary,
        encoding: EncodingKind::Ascii,
        encoding_prop: DfdlProp::Constant(EncodingKind::Ascii),
        bit_order: BitOrder::MostSignificantBitFirst,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        length_units: LengthUnits::Bytes,
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        encoding_error_policy_error: true,
        ..Default::default()
    };
    f9_props.facets.max_length = Some(4);
    let f9 = b.add_term_with_props(
        QName::local("tag"),
        TermKind::Element(CompiledElement {
            name: QName::local("tag"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        f9_props,
    ).unwrap();

    let seq_props = ResolvedProperties {
        representation: Representation::Binary,
        bit_order: BitOrder::MostSignificantBitFirst,
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };
    let seq_id = b.add_term_with_props(
        QName::local("Seq"),
        TermKind::Sequence(CompiledSequence {
            members: vec![f1, f2, f3, f4, f5, f6, f7, f8, f9],
        }),
        seq_props,
    ).unwrap();
    let root_id = b.add_term_with_props(
        QName::local("Rec"),
        TermKind::Element(CompiledElement {
            name: QName::local("Rec"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        ResolvedProperties {
            representation: Representation::Binary,
            bit_order: BitOrder::MostSignificantBitFirst,
            alignment: 1,
            alignment_units: AlignmentUnits::Bytes,
            ..Default::default()
        },
    ).unwrap();
    b.set_root(root_id);
    let hir = b.build().unwrap();
    let schema = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();

    // 1. SequencePlan must qualify for FixedBinarySequencePlan with exact total_bits = 184.
    let seq_plan = schema.sequence_plan(seq_id).unwrap();
    let fb = seq_plan.fixed_binary.as_ref().expect("synthetic sequence must qualify");
    assert_eq!(fb.total_bits, 184);
    assert_eq!(fb.steps.len(), 9);
    assert_eq!(fb.required_alignment_bits, 8);
    assert!(fb.any_step_has_facets);

    // 2. Negative invariant check: corrupt total_bits -> verify_invariants fails.
    let mut bad_sem = schema.clone();
    bad_sem.mutate_semantic_term_for_test(seq_id, |s| {
        if let crate::schema::semantic::SemanticTermKind::Sequence(ref mut sp) = s.kind {
            if let Some(ref mut fbp) = sp.fixed_binary {
                fbp.total_bits = fbp.total_bits.saturating_add(8);
            }
        }
    });
    assert_eq!(
        bad_sem.verify_invariants(hir.terms()).unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Build canonical 23-byte payload.
    let mut payload = vec![
        0b101_11110, // sub3=5, sub5=-2 (0b11110)
        0xAB,
        0xC7,
        0xFE, // sub12a=0xABC (2748), sub12b=0x7FE (2046)
    ];
    payload.extend_from_slice(&0x1234u16.to_le_bytes()); // leU16
    payload.extend_from_slice(&(-3.5f32).to_bits().to_le_bytes()); // leF32
    payload.extend_from_slice(&12.25f64.to_bits().to_be_bytes()); // beF64
    payload.push(1); // flag = true
    payload.extend_from_slice(b"ABCD"); // tag
    assert_eq!(payload.len(), 23);

    // 4. Differential parse & unparse check across ValidationModes.
    for mode in [ValidationMode::Off, ValidationMode::Limited, ValidationMode::Full] {
        let mut r_fast = BitReader::new(SliceByteSource::new(&payload), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        e_fast.set_validation_mode(mode);
        let doc_fast = e_fast.parse_document_with_diagnostics().unwrap();

        let mut r_gen = BitReader::new(SliceByteSource::new(&payload), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        e_gen.set_validation_mode(mode);
        let doc_gen = e_gen.parse_document_with_diagnostics().unwrap();
        assert_eq!(doc_fast.0, doc_gen.0);
        assert_eq!(doc_fast.1.len(), doc_gen.1.len());

        let mut w_fast = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_fast = UnparserEngine::new(&schema, &mut w_fast);
        u_fast.set_validation_mode(mode);
        u_fast.unparse_document(&doc_fast.0).unwrap();

        let mut w_gen = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut u_gen = UnparserEngine::new(&schema, &mut w_gen).with_force_general_exec(true);
        u_gen.set_validation_mode(mode);
        u_gen.unparse_document(&doc_gen.0).unwrap();

        let b_fast = w_fast.into_sink().into_vec();
        let b_gen = w_gen.into_sink().into_vec();
        assert_eq!(b_fast, payload);
        assert_eq!(b_gen, payload);
    }

    // 5. Differential parity across every truncation offset `0..payload.len()`.
    for trunc in 0..payload.len() {
        let slice = payload.get(..trunc).unwrap_or(&[]);
        let mut r_fast = BitReader::new(SliceByteSource::new(slice), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        let err_fast = e_fast.parse_document().unwrap_err();

        let mut r_gen = BitReader::new(SliceByteSource::new(slice), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        let err_gen = e_gen.parse_document().unwrap_err();
        assert_eq!(err_fast.kind, err_gen.kind, "truncation mismatch at {trunc}");
    }

    // 6. Malformed ASCII byte parity (`encodingErrorPolicy="error"`) cleanly matches general parser.
    let mut bad_ascii = payload;
    if let Some(b) = bad_ascii.get_mut(22) {
        *b = 0xFF;
    }
    let err_f = ParserEngine::new(&schema, &mut BitReader::new(SliceByteSource::new(&bad_ascii), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian)).parse_document().unwrap_err();
    let err_g = ParserEngine::new(&schema, &mut BitReader::new(SliceByteSource::new(&bad_ascii), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian)).with_force_general_exec(true).parse_document().unwrap_err();
    assert_eq!(err_f.kind, DFDLErrorKind::Parse);
    assert_eq!(err_f.kind, err_g.kind);
}

#[test]
fn test_w01_w02_wrapper_alignment_and_negative_eligibility_reasons() {
    use super::sequence::FixedBinaryIneligibilityReason;
    use crate::io::traits::BitOrder;
    use crate::schema::builder::SchemaBuilder;

    let base_bin = |bits: usize| ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Binary,
        byte_order: ByteOrder::BigEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::BigEndian),
        bit_order: BitOrder::MostSignificantBitFirst,
        length_kind: LengthKind::Explicit,
        length: Some(bits),
        length_prop: Some(DfdlProp::Constant(bits)),
        length_units: LengthUnits::Bits,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };

    let elem = |name: &str, st: DfdlSimpleType| {
        TermKind::Element(CompiledElement {
            name: QName::local(name),
            type_ir: CompiledType::Simple(st),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        })
    };

    // 1. W01: wrapper sequence with 4-byte alignment at cum_bits=8 -> WrapperAlignmentRequired.
    let mut b = SchemaBuilder::new();
    let b0 = b.add_term_with_props(QName::local("b0"), elem("b0", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    let b1 = b.add_term_with_props(QName::local("b1"), elem("b1", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    let mut wrap4_props = base_bin(8);
    wrap4_props.alignment = 4;
    wrap4_props.alignment_units = AlignmentUnits::Bytes;
    let wrap4 = b.add_term_with_props(
        QName::local("wrap4"),
        TermKind::Sequence(CompiledSequence { members: vec![b1] }),
        wrap4_props,
    ).unwrap();
    let seq_bad = b.add_term_with_props(
        QName::local("outer"),
        TermKind::Sequence(CompiledSequence { members: vec![b0, wrap4] }),
        base_bin(8),
    ).unwrap();
    let root_bad = b.add_term_with_props(
        QName::local("root"),
        TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_bad),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        base_bin(8),
    ).unwrap();
    b.set_root(root_bad);
    let s_bad = b.build_semantic().unwrap();
    let sp_bad = s_bad.sequence_plan(seq_bad).unwrap();
    assert!(sp_bad.fixed_binary.is_none());
    assert_eq!(
        sp_bad.fixed_binary_ineligibility,
        Some(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
    );

    // 2. W01: wrapper sequence with 2-byte alignment at cum_bits=16 -> eligible & folded (16 bits).
    let mut b2 = SchemaBuilder::new();
    let c0 = b2.add_term_with_props(QName::local("c0"), elem("c0", DfdlSimpleType::UnsignedShort), base_bin(16)).unwrap();
    let c1 = b2.add_term_with_props(QName::local("c1"), elem("c1", DfdlSimpleType::UnsignedByte), base_bin(8)).unwrap();
    let mut wrap2_props = base_bin(8);
    wrap2_props.alignment = 2;
    wrap2_props.alignment_units = AlignmentUnits::Bytes;
    let wrap2 = b2.add_term_with_props(
        QName::local("wrap2"),
        TermKind::Sequence(CompiledSequence { members: vec![c1] }),
        wrap2_props,
    ).unwrap();
    let seq_ok = b2.add_term_with_props(
        QName::local("outer2"),
        TermKind::Sequence(CompiledSequence { members: vec![c0, wrap2] }),
        base_bin(8),
    ).unwrap();
    let root_ok = b2.add_term_with_props(
        QName::local("root2"),
        TermKind::Element(CompiledElement {
            name: QName::local("root2"),
            type_ir: CompiledType::Complex(seq_ok),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        base_bin(8),
    ).unwrap();
    b2.set_root(root_ok);
    let s_ok = b2.build_semantic().unwrap();
    let fb_ok = s_ok.sequence_plan(seq_ok).unwrap().fixed_binary.as_ref().unwrap();
    assert_eq!(fb_ok.required_alignment_bits, 16);
    assert_eq!(fb_ok.total_bits, 24);

    // 3. W02: Empty, Unordered, HiddenGroupRef, ParseOnly, UnsupportedScalarCodec.
    let make_single_seq_reason = |mut child_props: ResolvedProperties,
                                  child_st: DfdlSimpleType,
                                  seq_kind: SequenceKind,
                                  empty: bool,
                                  hidden: bool| -> Option<FixedBinaryIneligibilityReason> {
        let mut bx = SchemaBuilder::new();
        let seq_children = if empty {
            vec![]
        } else if hidden {
            let h_leaf = bx
                .add_term_with_props(QName::local("hl"), elem("hl", child_st), base_bin(8))
                .unwrap();
            let h_seq = bx
                .add_term_with_props(
                    QName::local("hseq"),
                    TermKind::Sequence(CompiledSequence { members: vec![h_leaf] }),
                    base_bin(8),
                )
                .unwrap();
            child_props.ext_mut().hidden_group_ref = Some(alloc::string::String::from("hg"));
            let h_elem = bx
                .add_term_with_props(
                    QName::local("he"),
                    TermKind::Sequence(CompiledSequence { members: vec![h_seq] }),
                    child_props,
                )
                .unwrap();
            vec![h_elem]
        } else {
            vec![bx
                .add_term_with_props(QName::local("ch"), elem("ch", child_st), child_props)
                .unwrap()]
        };
        let mut outer_seq_props = base_bin(8);
        outer_seq_props.sequence_kind = seq_kind;
        let s_id = bx
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: seq_children }),
                outer_seq_props,
            )
            .unwrap();
        let r_id = bx
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(s_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                base_bin(8),
            )
            .unwrap();
        bx.set_root(r_id);
        let sch = bx.build_semantic().unwrap();
        sch.sequence_plan(s_id).unwrap().fixed_binary_ineligibility
    };

    assert_eq!(
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, true, false),
        Some(FixedBinaryIneligibilityReason::EmptySequence)
    );
    assert_eq!(
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Unordered, false, false),
        Some(FixedBinaryIneligibilityReason::UnorderedSequence)
    );
    assert_eq!(
        make_single_seq_reason(base_bin(8), DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, true),
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    let mut parse_only = base_bin(8);
    parse_only.parse_unparse_policy = crate::schema::ir::ParseUnparsePolicy::ParseOnly;
    assert_eq!(
        make_single_seq_reason(parse_only, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    let mut str_xml = base_bin(16);
    str_xml.length_units = LengthUnits::Bytes;
    str_xml.length = Some(2);
    str_xml.length_prop = Some(DfdlProp::Constant(2));
    str_xml.string_as_xml = true;
    str_xml.alignment = 8;
    assert_eq!(
        make_single_seq_reason(str_xml, DfdlSimpleType::String, SequenceKind::Ordered, false, false),
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    let mut rep_t = base_bin(8);
    rep_t.ext_mut().rep_type = Some(alloc::string::String::from("MyRep"));
    assert_eq!(
        make_single_seq_reason(rep_t, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
    );
    let mut bcd_p = base_bin(16);
    bcd_p.binary_number_rep = BinaryNumberRep::Bcd;
    assert_eq!(
        make_single_seq_reason(bcd_p, DfdlSimpleType::UnsignedShort, SequenceKind::Ordered, false, false),
        Some(FixedBinaryIneligibilityReason::UnsupportedScalarCodec)
    );
    let mut lsbf_p = base_bin(8);
    lsbf_p.bit_order = BitOrder::LeastSignificantBitFirst;
    assert_eq!(
        make_single_seq_reason(lsbf_p, DfdlSimpleType::UnsignedByte, SequenceKind::Ordered, false, false),
        Some(FixedBinaryIneligibilityReason::BitOrderOrAlignmentMismatch)
    );
}

#[test]
fn test_w05_diamond_dag_step_budget_cap() {
    use super::sequence::FixedBinaryIneligibilityReason;
    use crate::io::traits::BitOrder;
    use crate::schema::builder::SchemaBuilder;

    let props = ResolvedProperties {
        representation: Representation::Binary,
        binary_number_rep: BinaryNumberRep::Binary,
        byte_order: ByteOrder::BigEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::BigEndian),
        bit_order: BitOrder::MostSignificantBitFirst,
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_prop: Some(DfdlProp::Constant(8)),
        length_units: LengthUnits::Bits,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };

    let mut b = SchemaBuilder::new();
    let leaf = b
        .add_term_with_props(
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                name: QName::local("leaf"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props.clone(),
        )
        .unwrap();
    let mut prev_seq = b
        .add_term_with_props(
            QName::local("lvl0"),
            TermKind::Sequence(CompiledSequence { members: vec![leaf] }),
            props.clone(),
        )
        .unwrap();

    // 11 doubling levels -> 2^11 = 2048 steps (> MAX_FIXED_BINARY_STEPS_PER_PLAN = 512).
    for lvl in 1..=11 {
        let g1 = b
            .add_term_with_props(
                QName::local(&alloc::format!("g{lvl}a")),
                TermKind::GroupRef(prev_seq),
                props.clone(),
            )
            .unwrap();
        let g2 = b
            .add_term_with_props(
                QName::local(&alloc::format!("g{lvl}b")),
                TermKind::GroupRef(prev_seq),
                props.clone(),
            )
            .unwrap();
        prev_seq = b
            .add_term_with_props(
                QName::local(&alloc::format!("lvl{lvl}")),
                TermKind::Sequence(CompiledSequence { members: vec![g1, g2] }),
                props.clone(),
            )
            .unwrap();
    }
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(prev_seq),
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
    let top_sp = sch.sequence_plan(prev_seq).unwrap();
    assert!(top_sp.fixed_binary.is_none());
    assert_eq!(
        top_sp.fixed_binary_ineligibility,
        Some(FixedBinaryIneligibilityReason::StepBudgetExceeded)
    );
}

#[test]
fn test_w06_bound_expr_op_and_invariant_checks() {
    use super::expr_plan::BoundExprOp;
    use crate::expr::{eval_compiled_expr, eval_expr, parse_expr, ExprContext};
    use crate::infoset::InfosetBuilder;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::{CompiledChoice, TestKind};
    use crate::types::InfosetPath;

    let mut b = SchemaBuilder::new();
    b.define_variable(
        QName::local("hdrLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(12)),
    );

    let ns = vec![
        (alloc::string::String::from("xs"), alloc::string::String::from(crate::expr::eval::functions::XSD_NS)),
        (alloc::string::String::from("dfdlx"), alloc::string::String::from(crate::expr::eval::functions::DFDLX_NS)),
    ];

    let mut e_lit_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_lit_props.length_kind = LengthKind::Explicit;
    e_lit_props.length_prop = Some(DfdlProp::expression(
        alloc::string::String::from("{ 4 }"),
        parse_expr("4").unwrap(),
    ));
    let mut e_var_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_var_props.length_kind = LengthKind::Explicit;
    e_var_props.length_prop = Some(DfdlProp::expression(
        alloc::string::String::from("{ $hdrLen }"),
        parse_expr("$hdrLen").unwrap(),
    ));
    let mut e_la_str_props = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    e_la_str_props.choice_dispatch_key = Some(alloc::string::String::from("{ xs:string(dfdlx:lookAhead(0, 8)) }"));
    e_la_str_props.choice_dispatch_key_ast = Some(alloc::boxed::Box::new(parse_expr("xs:string(dfdlx:lookAhead(0, 8))").unwrap()));

    let mut e_self_eq_props = ResolvedProperties {
        in_scope_namespaces: ns,
        ..Default::default()
    };
    e_self_eq_props.discriminator_test_kind = TestKind::Expression;
    e_self_eq_props.discriminator = Some(alloc::string::String::from("{ . eq 42 }"));
    e_self_eq_props.discriminator_ast = Some(alloc::boxed::Box::new(parse_expr(". eq 42").unwrap()));
    e_self_eq_props.choice_branch_key = Some(alloc::string::String::from("42"));

    let l_id = b.add_term_with_props(
        QName::local("eLit"),
        TermKind::Element(CompiledElement {
            name: QName::local("eLit"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_lit_props,
    ).unwrap();
    let v_id = b.add_term_with_props(
        QName::local("eVar"),
        TermKind::Element(CompiledElement {
            name: QName::local("eVar"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_var_props,
    ).unwrap();
    let s_id = b.add_term_with_props(
        QName::local("eSelf"),
        TermKind::Element(CompiledElement {
            name: QName::local("eSelf"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        e_self_eq_props,
    ).unwrap();
    let c_id = b.add_term_with_props(
        QName::local("ch"),
        TermKind::Choice(CompiledChoice { branches: vec![s_id] }),
        e_la_str_props,
    ).unwrap();
    let seq_id = b.add_term_with_props(
        QName::local("seq"),
        TermKind::Sequence(CompiledSequence { members: vec![l_id, v_id, c_id] }),
        ResolvedProperties::default(),
    ).unwrap();
    let root = b.add_term_with_props(
        QName::local("root"),
        TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
        ResolvedProperties::default(),
    ).unwrap();
    b.set_root(root);
    let hir = b.build().unwrap();
    let sch = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();

    let e_lit = sch.term_expr_entry(l_id, ExprOrigin::Length).unwrap();
    assert!(matches!(e_lit.bound_op, Some(BoundExprOp::Literal(_))));

    let e_var = sch.term_expr_entry(v_id, ExprOrigin::Length).unwrap();
    assert!(matches!(e_var.bound_op, Some(BoundExprOp::VarSlotLoad(_))));

    let e_la = sch.term_expr_entry(c_id, ExprOrigin::ChoiceDispatchKey).unwrap();
    assert_eq!(
        e_la.bound_op,
        Some(BoundExprOp::LookAheadU64 {
            offset: 0,
            bits: 8,
            cast_to_string: true
        })
    );

    let e_disc = sch.term_expr_entry(s_id, ExprOrigin::Discriminator).unwrap();
    assert_eq!(e_disc.bound_op, Some(BoundExprOp::SelfEqLiteral(DfdlValue::Long(42))));

    // Differential eval parity for LookAheadU64 + VarSlotLoad + SelfEqLiteral.
    fn mock_la(off: usize, bits: usize) -> crate::error::DFDLResult<u128> {
        Ok(((off as u128) + (bits as u128)) ^ 0xAB)
    }
    let root_p = InfosetPath::root();
    let mut ctx_fast = ExprContext::new(None, &root_p, &[]);
    ctx_fast.variable_map = Some(sch.variable_map());
    ctx_fast.lookahead_fn = Some(&mock_la);

    assert_eq!(
        eval_compiled_expr(e_var, &mut ctx_fast, false).unwrap(),
        eval_compiled_expr(e_var, &mut ctx_fast, true).unwrap()
    );
    assert_eq!(
        eval_compiled_expr(e_la, &mut ctx_fast, false).unwrap(),
        eval_compiled_expr(e_la, &mut ctx_fast, true).unwrap()
    );

    let mut ib = InfosetBuilder::new();
    ib.push_simple_value_with_location(QName::local("eSelf"), DfdlValue::Int(42), false, None)
        .unwrap();
    let self_p = InfosetPath::parse("/eSelf");
    let mut ctx_self = ExprContext::new(None, &self_p, &[]);
    ctx_self.builder = Some(&ib);
    assert_eq!(
        eval_compiled_expr(e_disc, &mut ctx_self, false).unwrap(),
        eval_expr(e_disc.ast.as_ref().unwrap(), &mut ctx_self).unwrap()
    );

    // Negative invariant check: corrupt BoundExprOp bounds -> verify_invariants fails.
    let mut bad_sem = sch.clone();
    bad_sem.mutate_expr_inventory_for_test(|inv| {
        if let Some(first_la) = inv
            .iter_mut()
            .find(|e| matches!(e.bound_op, Some(BoundExprOp::LookAheadU64 { .. })))
        {
            first_la.bound_op = Some(BoundExprOp::LookAheadU64 {
                offset: 500,
                bits: 32,
                cast_to_string: false,
            });
        }
    });
    assert!(bad_sem.verify_invariants(hir.terms()).is_err());
}

#[test]
fn test_w07_pre_intern_implicit_alignment_arc_sharing() {
    use alloc::sync::Arc;
    use crate::schema::builder::SchemaBuilder;

    let mut b = SchemaBuilder::new();
    let mut imp_props = ResolvedProperties::default();
    imp_props.ext_mut().alignment_is_implicit = true;
    imp_props.representation = Representation::Binary;
    imp_props.alignment_units = AlignmentUnits::Bytes;

    let s1 = b
        .add_term_with_props(
            QName::local("s1"),
            TermKind::Element(CompiledElement {
                name: QName::local("s1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    let s2 = b
        .add_term_with_props(
            QName::local("s2"),
            TermKind::Element(CompiledElement {
                name: QName::local("s2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    let seq1 = b
        .add_term_with_props(
            QName::local("seq1"),
            TermKind::Sequence(CompiledSequence { members: vec![s1] }),
            imp_props.clone(),
        )
        .unwrap();
    let seq2 = b
        .add_term_with_props(
            QName::local("seq2"),
            TermKind::Sequence(CompiledSequence { members: vec![s2] }),
            imp_props.clone(),
        )
        .unwrap();
    let c1 = b
        .add_term_with_props(
            QName::local("c1"),
            TermKind::Element(CompiledElement {
                name: QName::local("c1"),
                type_ir: CompiledType::Complex(seq1),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props.clone(),
        )
        .unwrap();
    let c2 = b
        .add_term_with_props(
            QName::local("c2"),
            TermKind::Element(CompiledElement {
                name: QName::local("c2"),
                type_ir: CompiledType::Complex(seq2),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            imp_props,
        )
        .unwrap();
    let root_seq = b
        .add_term_with_props(
            QName::local("rseq"),
            TermKind::Sequence(CompiledSequence { members: vec![c1, c2] }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(root_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b.set_root(root);
    let sch = b.build().unwrap();

    let t_s1 = sch.get_term(s1).unwrap();
    let t_s2 = sch.get_term(s2).unwrap();
    assert!(Arc::ptr_eq(&t_s1.properties, &t_s2.properties));
    assert_eq!(t_s1.properties.alignment, 4);

    let t_c1 = sch.get_term(c1).unwrap();
    let t_c2 = sch.get_term(c2).unwrap();
    assert!(Arc::ptr_eq(&t_c1.properties, &t_c2.properties));
    assert_eq!(t_c1.properties.alignment, 1);
}

#[test]
fn test_term_origin_namespaces_early_return_and_override() {
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::semantic::ExprOrigin;

    let mut b = SchemaBuilder::new();
    let term_ns = alloc::vec![(String::from("t"), String::from("urn:term"))];
    let override_ns = alloc::vec![(String::from("o"), String::from("urn:override"))];

    let len_expr = crate::schema::ir::DfdlProp::parse_with("{ 4 }", |s| {
        s.parse::<usize>().map_err(|_| {
            crate::error::DFDLError::new_static(
                crate::error::DFDLErrorKind::SchemaDefinition,
                "invalid usize",
            )
        })
    })
    .ok();
    let props_plain = ResolvedProperties {
        in_scope_namespaces: term_ns.clone(),
        length_kind: LengthKind::Explicit,
        length_prop: len_expr,
        ..Default::default()
    };

    let mut props_override = props_plain.clone();
    props_override
        .ext_mut()
        .binding_ns_envs
        .push((crate::expr::PropertyKeyName::from("length"), override_ns.clone()));

    let e_plain = b
        .add_term_with_props(
            QName::local("plain"),
            TermKind::Element(CompiledElement {
                name: QName::local("plain"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_plain,
        )
        .unwrap();
    let e_over = b
        .add_term_with_props(
            QName::local("overridden"),
            TermKind::Element(CompiledElement {
                name: QName::local("overridden"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_override,
        )
        .unwrap();
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![e_plain, e_over],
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
    let sem = b.build_semantic().unwrap();

    assert_eq!(
        sem.term_origin_namespaces(e_plain, ExprOrigin::Length),
        term_ns.as_slice()
    );
    assert_eq!(
        sem.term_origin_namespaces(e_over, ExprOrigin::Length),
        override_ns.as_slice()
    );
}

#[test]
fn test_sir_encoding_pool_and_framing_migrated_fields() {
    use crate::encoding::EncodingKind;
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::Utf16Width;
    use crate::schema::semantic::{EncodingId, NamespaceEnvId};

    let mut b = SchemaBuilder::new();
    let mut sub_props = ResolvedProperties {
        encoding: EncodingKind::Packed7Bit,
        encoding_char_bits: Some(7),
        encoding_unit_bits: 1,
        ignore_case: true,
        length_kind: LengthKind::Explicit,
        length: Some(5),
        length_units: LengthUnits::Characters,
        truncate_specified_length_string: true,
        ..Default::default()
    };
    sub_props.ext_mut().utf16_width = Utf16Width::Variable;
    sub_props.ext_mut().unsignaled_utf_bits = 16;

    let e1 = b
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
            sub_props.clone(),
        )
        .unwrap();
    let e2 = b
        .add_term_with_props(
            QName::local("s2"),
            TermKind::Element(CompiledElement {
                name: QName::local("s2"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            sub_props,
        )
        .unwrap();
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![e1, e2],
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

    let sem = b.build_semantic().unwrap();
    assert!(sem.verify_self_invariants().is_ok());

    let fp1 = sem.framing_plan(e1).unwrap();
    let fp2 = sem.framing_plan(e2).unwrap();
    assert_eq!(fp1.encoding_id, fp2.encoding_id);
    assert_eq!(sem.encoding(fp1.encoding_id), &EncodingKind::Packed7Bit);
    assert_eq!(sem.term_encoding(e1), &EncodingKind::Packed7Bit);
    assert_eq!(fp1.encoding_char_bits, Some(7));
    assert_eq!(fp1.encoding_unit_bits, 1);
    assert_eq!(fp1.unsignaled_utf_bits, 16);
    assert!(fp1.ignore_case);
    assert_eq!(fp1.utf16_width, Utf16Width::Variable);
    assert_eq!(fp1.length_units, LengthUnits::Characters);
    assert_eq!(fp1.explicit_length, Some(5));
    assert!(fp1.truncate_specified_length_string);

    let mut bad_enc = sem.clone();
    bad_enc.mutate_semantic_term_for_test(e1, |s| {
        s.framing.encoding_id = EncodingId(999);
    });
    assert_eq!(
        bad_enc.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    let mut bad_ns = sem.clone();
    bad_ns.mutate_semantic_term_for_test(e1, |s| {
        s.ns_env_id = NamespaceEnvId(999);
    });
    assert_eq!(
        bad_ns.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

#[test]
fn test_sir_namespace_pool_format_term_qname_and_overrides() {
    use crate::schema::builder::SchemaBuilder;

    let ns = vec![
        (String::from(""), String::from("urn:default")),
        (String::from("ex"), String::from("urn:example")),
    ];
    let props_a = ResolvedProperties {
        in_scope_namespaces: ns.clone(),
        ..Default::default()
    };
    let props_b = props_a.clone();

    let mut b = SchemaBuilder::new();
    let elem_uri_only = b
        .add_term_with_props(
            QName::with_namespace("urn:example", "alpha", None),
            TermKind::Element(CompiledElement {
                name: QName::with_namespace("urn:example", "alpha", None),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_a,
        )
        .unwrap();
    let elem_prefixed = b
        .add_term_with_props(
            QName::with_namespace("urn:other", "beta", Some("custom")),
            TermKind::Element(CompiledElement {
                name: QName::with_namespace("urn:other", "beta", Some("custom")),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props_b,
        )
        .unwrap();
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![elem_uri_only, elem_prefixed],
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

    let sem = b.build_semantic().unwrap();
    assert_eq!(sem.term_namespaces(elem_uri_only), ns.as_slice());
    assert_eq!(
        sem.semantic_term(elem_uri_only).unwrap().ns_env_id,
        sem.semantic_term(elem_prefixed).unwrap().ns_env_id
    );
    assert_eq!(sem.format_term_qname(elem_uri_only).as_deref(), Some("ex:alpha"));
    assert_eq!(sem.format_term_qname(elem_prefixed).as_deref(), Some("custom:beta"));
}

#[test]
fn test_sir_nvi_vars_use_nil_for_default_validation_facets_and_effective_default() {
    use crate::schema::builder::SchemaBuilder;

    let var_qn = QName::local("counter");
    let mut elem_props = ResolvedProperties::default();
    elem_props.facets.min_inclusive = Some(String::from("10"));
    elem_props.facets.max_inclusive = Some(String::from("20"));
    elem_props.ext_mut().fixed_value = Some(DfdlValue::Int(15));
    elem_props.ext_mut().use_nil_for_default = true;
    elem_props
        .new_variable_instances_compiled
        .push((var_qn.clone(), None, Some(String::from("7"))));

    let mut b = SchemaBuilder::new();
    b.define_variable(var_qn.clone(), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
    let expected_slot = b.variable_map.resolve_slot(&var_qn);
    assert!(expected_slot.is_some());

    let e_id = b
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                name: QName::local("item"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            elem_props,
        )
        .unwrap();
    b.set_root(e_id);

    let sem = b.build_semantic().unwrap();
    let term = sem.semantic_term(e_id).unwrap();

    assert!(term.occurrence().unwrap().use_nil_for_default);
    assert_eq!(term.fixed_value(), Some(&DfdlValue::Int(15)));
    assert_eq!(term.effective_default_value(), Some(&DfdlValue::Int(15)));

    let val_plan = term.validation().unwrap();
    assert!(val_plan.validate_facets(&DfdlValue::Int(15)));
    assert!(!val_plan.validate_facets(&DfdlValue::Int(5)));

    let nvi_vars = sem.statement_plan(e_id).unwrap().nvi_vars.as_deref().unwrap();
    assert_eq!(nvi_vars.len(), 1);
    assert_eq!(nvi_vars[0].var_name, var_qn);
    assert_eq!(nvi_vars[0].slot, expected_slot);
}

#[test]
fn test_sir_bcd_numeric_layout_lowering_and_roundtrip() {
    use crate::infoset::state::ElementState;
    use crate::infoset::tree::InfosetNode;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::{SliceByteSource, VecByteSink};
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::ir::CalendarProperties;
    use crate::schema::semantic::{BcdFieldKind, FixedBinaryScalarCodec};

    let make_bcd_props = |byte_len: usize, pat: &str, tz: Option<&str>, cs: u8| {
        let mut p = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(byte_len),
            length_units: LengthUnits::Bytes,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        let mut cal = CalendarProperties {
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            calendar_pattern_kind_explicit: true,
            calendar_pattern_prop: Some(DfdlProp::Constant(String::from(pat))),
            calendar_century_start: cs,
            ..Default::default()
        };
        if let Some(t) = tz {
            cal.calendar_time_zone_prop = Some(DfdlProp::Constant(String::from(t)));
        }
        p.calendar = Some(alloc::boxed::Box::new(cal));
        p
    };

    let add_cal_elem =
        |b: &mut SchemaBuilder, name: &str, st: DfdlSimpleType, byte_len: usize, pat: &str, tz: Option<&str>, cs: u8| {
            b.add_term_with_props(
                QName::local(name),
                TermKind::Element(CompiledElement {
                    name: QName::local(name),
                    type_ir: CompiledType::Simple(st),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                make_bcd_props(byte_len, pat, tz, cs),
            )
            .unwrap()
        };

    let mut b = SchemaBuilder::new();
    let t24 = add_cal_elem(&mut b, "t24", DfdlSimpleType::Time, 3, "HHmmss", Some("UTC"), 53);
    let t12 = add_cal_elem(&mut b, "t12", DfdlSimpleType::Time, 3, "hhmmss", None, 53);
    let d4 = add_cal_elem(&mut b, "d4", DfdlSimpleType::Date, 4, "yyyyMMdd", None, 53);
    let d2 = add_cal_elem(&mut b, "d2", DfdlSimpleType::Date, 3, "yyMMdd", None, 53);
    let dt = add_cal_elem(
        &mut b,
        "dt",
        DfdlSimpleType::DateTime,
        7,
        "yyyyMMddHHmmss",
        Some("UTC"),
        53,
    );
    let t_nonutc = add_cal_elem(
        &mut b,
        "tnonutc",
        DfdlSimpleType::Time,
        3,
        "HHmmss",
        Some("+02:00"),
        53,
    );

    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![t24, t12, d4, d2, dt, t_nonutc],
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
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
            ResolvedProperties {
                representation: Representation::Binary,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        )
        .unwrap();
    b.set_root(root);

    let sem = b.build_semantic().unwrap();
    let fb = sem.sequence_plan(seq).unwrap().fixed_binary.as_ref().unwrap();
    assert_eq!(fb.steps.len(), 6);

    let cal_layout = |idx: usize| {
        let FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } = fb.steps[idx].codec else {
            panic!("expected BinaryBcdCalendar at step {}", idx);
        };
        sem.calendar(calendar_id).unwrap().bcd_layout
    };

    let l_t24 = cal_layout(0).expect("HHmmss layout");
    assert_eq!(
        l_t24.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Hour24, BcdFieldKind::Minute, BcdFieldKind::Second]
    );
    let l_t12 = cal_layout(1).expect("hhmmss layout");
    assert_eq!(
        l_t12.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Hour12, BcdFieldKind::Minute, BcdFieldKind::Second]
    );
    let l_d4 = cal_layout(2).expect("yyyyMMdd layout");
    assert_eq!(
        l_d4.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Year4, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    let l_d2 = cal_layout(3).expect("yyMMdd layout");
    assert_eq!(
        l_d2.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![BcdFieldKind::Year2, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    let l_dt = cal_layout(4).expect("yyyyMMddHHmmss layout");
    assert_eq!(
        l_dt.active_slots().iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            BcdFieldKind::Year4,
            BcdFieldKind::Month,
            BcdFieldKind::Day,
            BcdFieldKind::Hour24,
            BcdFieldKind::Minute,
            BcdFieldKind::Second,
        ]
    );
    assert!(cal_layout(5).is_none(), "non-UTC timezone must disable fast BCD layout");

    // Verify generic BCD layout parse + unparse roundtrip and differential parity with general engine.
    let wire = [
        0x14u8, 0x35u8, 0x59u8, // t24 = 14:35:59
        0x09u8, 0x15u8, 0x05u8, // t12 = 09:15:05
        0x20u8, 0x26u8, 0x02u8, 0x28u8, // d4 = 2026-02-28
        0x99u8, 0x12u8, 0x31u8, // d2 = 1999-12-31 (centuryStart=53)
        0x20u8, 0x24u8, 0x02u8, 0x29u8, 0x23u8, 0x59u8, 0x59u8, // dt = 2024-02-29T23:59:59
        0x18u8, 0x30u8, 0x00u8, // tnonutc = 18:30:00
    ];
    let mut r_fast = BitReader::new(
        SliceByteSource::new(&wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser_fast = ParserEngine::new(&sem, &mut r_fast);
    let doc_fast = parser_fast.parse_document().unwrap();

    let mut r_gen = BitReader::new(
        SliceByteSource::new(&wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser_gen = ParserEngine::new(&sem, &mut r_gen).with_force_general_exec(true);
    let doc_gen = parser_gen.parse_document().unwrap();
    assert_eq!(doc_fast, doc_gen);

    let children = &doc_fast.root.as_ref().unwrap().children;
    assert_eq!(children.len(), 6);
    let child_vals: Vec<Option<&DfdlValue>> = children
        .iter()
        .map(|InfosetNode::Element(e)| match &e.state {
            ElementState::Value(v) => Some(v),
            _ => None,
        })
        .collect();
    assert_eq!(
        child_vals,
        vec![
            Some(&DfdlValue::Time(String::from("14:35:59"))),
            Some(&DfdlValue::Time(String::from("09:15:05"))),
            Some(&DfdlValue::Date(String::from("2026-02-28"))),
            Some(&DfdlValue::Date(String::from("1999-12-31"))),
            Some(&DfdlValue::DateTime(String::from("2024-02-29T23:59:59"))),
            Some(&DfdlValue::Time(String::from("18:30:00"))),
        ]
    );

    let mut w_fast = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_fast = UnparserEngine::new(&sem, &mut w_fast);
    unparser_fast.unparse_document(&doc_fast).unwrap();
    assert_eq!(w_fast.into_sink().into_vec(), wire);

    let mut w_gen = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser_gen = UnparserEngine::new(&sem, &mut w_gen).with_force_general_exec(true);
    unparser_gen.unparse_document(&doc_gen).unwrap();
    assert_eq!(w_gen.into_sink().into_vec(), wire);
}

#[test]
fn test_sir_statement_plan_var_init_specs_and_lines() {
    use crate::expr::parse_expr;
    use crate::expr::variables::VariableMap;

    let mut vmap = VariableMap::new();
    vmap.define_variable(QName::local("vExpr"), DfdlSimpleType::Int, None);
    vmap.define_variable(QName::local("vLit"), DfdlSimpleType::String, None);
    vmap.define_variable(QName::local("vNvi"), DfdlSimpleType::Int, None);

    let mut props = ResolvedProperties {
        asserts: vec![
            crate::schema::ir::CompiledAssert {
                test_kind: crate::schema::ir::TestKind::Pattern,
                test_expr: alloc::string::String::from("[0-9]+"),
                test_ast: None,
                compiled_regex: Some(crate::pattern::DfdlRegex::new("[0-9]+").unwrap()),
                message: Some(alloc::string::String::from("digits only")),
                failure_type: crate::schema::ir::FailureType::RecoverableError,
            },
            crate::schema::ir::CompiledAssert {
                test_kind: crate::schema::ir::TestKind::Expression,
                test_expr: alloc::string::String::from("{ . gt 0 }"),
                test_ast: Some(parse_expr(". gt 0").unwrap()),
                compiled_regex: None,
                message: None,
                failure_type: crate::schema::ir::FailureType::ProcessingError,
            },
        ],
        discriminator: Some(alloc::string::String::from("abc")),
        discriminator_test_kind: crate::schema::ir::TestKind::Pattern,
        discriminator_regex: Some(alloc::boxed::Box::new(
            crate::pattern::DfdlRegex::new("abc").unwrap(),
        )),
        discriminator_message: Some(alloc::string::String::from("expected abc")),
        set_variables_compiled: vec![
            (
                QName::local("vExpr"),
                Some(parse_expr("1 + 2").unwrap()),
                alloc::string::String::from("{ 1 + 2 }"),
            ),
            (
                QName::local("vLit"),
                None,
                alloc::string::String::from("const_val"),
            ),
        ],
        new_variable_instances_compiled: vec![
            (
                QName::local("vNvi"),
                Some(parse_expr("10 * 2").unwrap()),
                Some(alloc::string::String::from("{ 10 * 2 }")),
            ),
            (QName::local("vLit"), None, None),
        ],
        ..Default::default()
    };
    props.ext_mut().set_variable_lines = vec![Some(11), Some(12)];
    props.ext_mut().new_variable_instance_lines = vec![Some(21), None];

    let term = simple_elem_term(0, "root", DfdlSimpleType::Int, 1, Some(1), false, props);
    let sem = SemanticSchema::lower_with_context(NodeId(0), core::slice::from_ref(&term), &vmap);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(core::slice::from_ref(&term)).unwrap();

    let sp = sem.statement_plan(NodeId(0)).unwrap();
    assert!(sp.has_pattern_discriminator);
    assert!(sp.has_pattern_asserts);
    assert!(sp.has_expr_asserts);
    assert!(sp.has_set_variables);
    assert!(sp.has_new_variable_instances);

    let disc = sp.discriminator.as_deref().unwrap();
    assert_eq!(disc.test_kind, crate::schema::ir::TestKind::Pattern);
    assert_eq!(disc.raw, "abc");
    assert!(disc.regex.is_some());
    assert_eq!(disc.message.as_deref(), Some("expected abc"));

    let asserts = sp.asserts.as_deref().unwrap();
    assert_eq!(asserts.len(), 2);
    assert_eq!(asserts[0].test_kind, crate::schema::ir::TestKind::Pattern);
    assert!(asserts[0].compiled_regex.is_some());
    assert_eq!(
        asserts[0].failure_type,
        crate::schema::ir::FailureType::RecoverableError
    );
    assert_eq!(asserts[0].message.as_deref(), Some("digits only"));
    assert_eq!(asserts[1].test_kind, crate::schema::ir::TestKind::Expression);
    assert_eq!(asserts[1].test_expr, "{ . gt 0 }");

    let set_vars = sp.set_vars.as_deref().unwrap();
    assert_eq!(set_vars.len(), 2);
    assert_eq!(set_vars[0].var_name, QName::local("vExpr"));
    assert!(set_vars[0].slot.is_some());
    assert!(set_vars[0].expr_id.is_some());
    assert_eq!(set_vars[0].literal_value, None);
    assert_eq!(set_vars[0].source_line, Some(11));

    assert_eq!(set_vars[1].var_name, QName::local("vLit"));
    assert!(set_vars[1].slot.is_some());
    assert_eq!(set_vars[1].expr_id, None);
    assert_eq!(set_vars[1].literal_value.as_deref(), Some("const_val"));
    assert_eq!(set_vars[1].source_line, Some(12));

    let nvi_vars = sp.nvi_vars.as_deref().unwrap();
    assert_eq!(nvi_vars.len(), 2);
    assert_eq!(nvi_vars[0].var_name, QName::local("vNvi"));
    assert!(nvi_vars[0].slot.is_some());
    assert!(nvi_vars[0].expr_id.is_some());
    assert_eq!(nvi_vars[0].literal_value, None);
    assert_eq!(nvi_vars[0].source_line, Some(21));

    assert_eq!(nvi_vars[1].var_name, QName::local("vLit"));
    assert!(nvi_vars[1].slot.is_some());
    assert_eq!(nvi_vars[1].expr_id, None);
    assert_eq!(nvi_vars[1].literal_value, None);
    assert_eq!(nvi_vars[1].source_line, None);
}

#[test]
fn test_sir_escape_scheme_nil_plan_pools_and_framing_padding() {
    use crate::schema::ir::{
        CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind,
        NilValueDelimiterPolicy, TextPadKind,
    };

    let scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character_policy: EscapeCharacterPolicy::Delimiters,
        escape_character: Some(alloc::string::String::from("\\")),
        escape_character_ast: None,
        escape_escape_character: Some(alloc::string::String::from("\\")),
        escape_escape_character_ast: None,
        escape_block_start: None,
        escape_block_end: None,
        extra_escaped_characters: vec![],
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
    };

    let p_a = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        text_pad_kind: TextPadKind::PadChar,
        text_output_min_length: 4,
        escape_scheme: Some(alloc::boxed::Box::new(scheme.clone())),
        nil_kind: NilKind::LiteralValue,
        nil_value_delimiter_policy: NilValueDelimiterPolicy::Both,
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("%ES; NIL"))),
        ..Default::default()
    };

    let p_b = p_a.clone();

    let p_seq = ResolvedProperties {
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        ..Default::default()
    };

    let elem_a = simple_elem_term(1, "a", DfdlSimpleType::String, 1, Some(1), true, p_a);
    let elem_b = simple_elem_term(2, "b", DfdlSimpleType::String, 1, Some(1), true, p_b);
    let seq = CompiledTerm {
        id: NodeId(3),
        name: QName::local("seq"),
        properties: alloc::sync::Arc::new(p_seq),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(2)],
        }),
    };
    let root = CompiledTerm {
        id: NodeId(0),
        name: QName::local("root"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(3)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
    };

    let terms = vec![root, elem_a, elem_b, seq];
    let sem = SemanticSchema::lower(&terms);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    let fa = sem.framing_plan(NodeId(1)).unwrap();
    let fb = sem.framing_plan(NodeId(2)).unwrap();
    assert!(fa.has_escape_scheme);
    assert_eq!(fa.escape_scheme_id, fb.escape_scheme_id);
    assert!(fa.escape_scheme_id.is_some());
    assert_eq!(fa.nil_plan_id, fb.nil_plan_id);
    assert!(fa.nil_plan_id.is_some());
    assert_eq!(fa.text_pad_kind, TextPadKind::PadChar);
    assert_eq!(fa.text_output_min_length, 4);

    assert_eq!(sem.term_escape_scheme(NodeId(1)), Some(&scheme));
    let np = sem.term_nil_plan(NodeId(1)).unwrap();
    assert_eq!(np.nil_kind, NilKind::LiteralValue);
    assert_eq!(np.nil_value_delimiter_policy, NilValueDelimiterPolicy::Both);
    assert!(np.first_nil_alt_matches_empty);
    assert_eq!(np.nil_value.as_deref(), Some("%ES; NIL"));

    let seq_term = sem.semantic_term(NodeId(3)).unwrap();
    assert_eq!(
        sem.static_delim_raw(seq_term.framing.separator),
        Some(",")
    );
}

#[test]
fn test_sir_format_binary_calendar_extras_pools_dedup_and_invariants() {
    use crate::schema::ir::{
        BinaryNumberCheckPolicy, CalendarProperties, PrefixLengthDescriptor, TextBidiProperties,
        TextNumberExtras, TextNumberRoundingMode, TextZonedSignStyle,
    };

    let mut custom = ResolvedProperties {
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        text_pad_char: alloc::string::String::from("0"),
        binary_number_rep: BinaryNumberRep::Packed,
        binary_decimal_virtual_point: 2,
        text_number_extras: Some(alloc::boxed::Box::new(TextNumberExtras {
            text_number_pattern: Some(alloc::string::String::from("000.00")),
            text_number_rounding_explicit: true,
            text_number_rounding_mode: TextNumberRoundingMode::RoundUp,
            text_number_rounding_increment: Some(alloc::string::String::from("0.05")),
            text_zoned_sign_style: TextZonedSignStyle::AsciiTranslatedEbcdic,
            ..Default::default()
        })),
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            calendar_pattern_kind_explicit: true,
            calendar_pattern_prop: Some(DfdlProp::Constant(alloc::string::String::from("yyyyMMdd"))),
            calendar_time_zone_prop: Some(DfdlProp::Constant(alloc::string::String::from("UTC"))),
            ..Default::default()
        })),
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: alloc::string::String::from("xs:unsignedShort"),
            ..Default::default()
        })),
        prefix_includes_prefix_length: true,
        ..Default::default()
    };
    let ext = custom.ext_mut();
    ext.binary_number_check_policy = BinaryNumberCheckPolicy::Strict;
    ext.binary_packed_sign_codes = Some(alloc::string::String::from("C D F C"));
    ext.text_bidi = Some(alloc::boxed::Box::new(TextBidiProperties {
        text_ordering: Some(alloc::string::String::from("visual")),
        ..Default::default()
    }));

    let elem_a = simple_elem_term(1, "a", DfdlSimpleType::Date, 1, Some(1), false, custom.clone());
    let elem_b = simple_elem_term(2, "b", DfdlSimpleType::Date, 1, Some(1), false, custom.clone());
    // Non-calendar simple element that still declares calendar properties in scope.
    let elem_c = simple_elem_term(3, "c", DfdlSimpleType::Int, 1, Some(1), false, custom);

    let seq = CompiledTerm {
        id: NodeId(4),
        name: QName::local("seq"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(1), NodeId(2), NodeId(3)],
        }),
    };
    let root = CompiledTerm {
        id: NodeId(0),
        name: QName::local("root"),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        kind: TermKind::Element(CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(NodeId(4)),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        }),
    };

    let terms = vec![root, elem_a, elem_b, elem_c, seq];
    let sem = SemanticSchema::lower(&terms);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    // Pure-default terms omit optional pools.
    let f_root = sem.framing_plan(NodeId(0)).unwrap();
    assert_eq!(f_root.text_format_id, None);
    assert_eq!(f_root.binary_format_id, None);
    assert_eq!(f_root.extended_framing_id, None);
    assert_eq!(f_root.calendar_plan_id, None);

    // Identical non-default configs deduplicate to shared pool IDs.
    let fa = sem.framing_plan(NodeId(1)).unwrap();
    let fb = sem.framing_plan(NodeId(2)).unwrap();
    let fc = sem.framing_plan(NodeId(3)).unwrap();
    assert_eq!(fa.text_format_id, fb.text_format_id);
    assert_eq!(fa.binary_format_id, fb.binary_format_id);
    assert_eq!(fa.extended_framing_id, fb.extended_framing_id);
    assert_eq!(fa.calendar_plan_id, fb.calendar_plan_id);
    assert!(fa.text_format_id.is_some());
    assert!(fa.binary_format_id.is_some());
    assert!(fa.extended_framing_id.is_some());
    assert!(fa.calendar_plan_id.is_some());
    // elem_c has no simple Date type so its bcd_layout is None, distinct from Date elements,
    // while still preserving its calendar properties in the pool.
    assert!(fc.calendar_plan_id.is_some());

    let tf = sem.term_text_format(NodeId(1)).unwrap();
    assert_eq!(tf.text_pad_char, "0");
    assert!(tf.text_number_rounding_explicit);
    assert_eq!(tf.text_number_rounding_mode, TextNumberRoundingMode::RoundUp);
    assert_eq!(tf.text_number_rounding_increment.as_deref(), Some("0.05"));

    let bf = sem.term_binary_format(NodeId(1)).unwrap();
    assert_eq!(bf.binary_number_rep, BinaryNumberRep::Packed);
    assert_eq!(bf.binary_decimal_virtual_point, 2);
    assert_eq!(bf.binary_packed_sign_codes.as_deref(), Some("C D F C"));

    let ex = sem.term_extended_framing(NodeId(1)).unwrap();
    assert!(ex.prefix_includes_prefix_length);
    assert_eq!(
        ex.prefix_length_type.as_ref().map(|d| d.name.as_ref()),
        Some("xs:unsignedShort")
    );
    let pi = sem.term_property_introspection(NodeId(1)).unwrap();
    assert_eq!(pi.alignment, 4);
}

#[test]
fn test_sir_lookup_dfdl_property_parity_with_hir() {
    use crate::schema::ir::{
        BooleanProperties, CalendarCheckPolicy, CalendarFirstDayOfWeek, CalendarProperties,
        CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind,
        NilValueDelimiterPolicy, PrefixLengthDescriptor, TextBidiProperties, TextJustification,
        TextNumberCheckPolicy, TextNumberExtras, TextNumberRoundingMode, TextPadKind,
        TextZonedSignStyle, Utf16Width,
    };

    fn parse_prop_ast<T>(raw: &str) -> DfdlProp<T> {
        let inner = raw.trim().strip_prefix('{').unwrap().strip_suffix('}').unwrap();
        let ast = crate::expr::parse_expr(inner).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(crate::schema::ir::DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    let mut rich = ResolvedProperties {
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: parse_prop_ast("{ 'littleEndian' }"),
        encoding: EncodingKind::Utf16Le,
        encoding_prop: parse_prop_ast("{ 'UTF-16LE' }"),
        encoding_error_policy_error: true,
        encoding_error_policy_defined: false,
        ignore_case: true,
        alignment: 2,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        leading_skip: 1,
        trailing_skip: 3,
        fill_byte: 0x1F,
        fill_byte_defined: false,
        initiator_prop: Some(parse_prop_ast("{ '[' }")),
        terminator_prop: Some(parse_prop_ast("{ ']' }")),
        separator_prop: Some(parse_prop_ast("{ ',' }")),
        document_final_terminator_can_be_missing: true,
        length_kind: LengthKind::Explicit,
        length: Some(12),
        length_prop: Some(parse_prop_ast("{ 12 }")),
        length_units: LengthUnits::Characters,
        prefix_includes_prefix_length: true,
        representation: Representation::Text,
        text_pad_kind: TextPadKind::PadChar,
        text_trim_kind: TextTrimKind::PadChar,
        text_output_min_length: 7,
        text_string_justification: TextJustification::Center,
        text_pad_char: alloc::string::String::from("_"),
        truncate_specified_length_string: true,
        decimal_signed: false,
        text_number_rep: TextNumberRep::Zoned,
        text_number_check_policy: TextNumberCheckPolicy::Strict,
        text_number_justification: TextJustification::Center,
        text_standard_base: 16,
        binary_number_rep: BinaryNumberRep::Bcd,
        binary_decimal_virtual_point: -2,
        nil_kind: NilKind::LiteralCharacter,
        nil_value_prop: Some(parse_prop_ast("{ 'NIL' }")),
        nil_value_delimiter_policy: NilValueDelimiterPolicy::Initiator,
        sequence_kind: SequenceKind::Unordered,
        separator_position: SeparatorPosition::Prefix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        initiated_content: true,
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(16),
        choice_dispatch_key: Some(alloc::string::String::from("{ ./tag }")),
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("./tag").unwrap(),
        )),
        choice_branch_key: Some(alloc::string::String::from("k1 k2")),
        occurs_count_kind: OccursCountKind::Expression,
        occurs_count_prop: Some(parse_prop_ast("{ ./cnt }")),
        input_value_calc_prop: Some(parse_prop_ast("{ 1 + 2 }")),
        output_value_calc_prop: Some(parse_prop_ast("{ ./x }")),
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some(alloc::string::String::from("{ '\\' }")),
            escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'\\\\'").unwrap(),
            )),
            escape_escape_character: Some(alloc::string::String::from("{ '!' }")),
            escape_escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'!'").unwrap(),
            )),
            escape_block_start: Some(alloc::string::String::from("<<")),
            escape_block_end: Some(alloc::string::String::from(">>")),
            extra_escaped_characters: vec!['a', 'b'],
            generate_escape_block: GenerateEscapeBlock::Always,
        })),
        text_number_extras: Some(alloc::boxed::Box::new(TextNumberExtras {
            text_number_pattern: Some(alloc::string::String::from("#,##0.00")),
            text_standard_decimal_separator_prop: parse_prop_ast("{ ',' }"),
            text_standard_grouping_separator_prop: parse_prop_ast("{ '.' }"),
            text_standard_exponent_rep_prop: Some(parse_prop_ast("{ 'E' }")),
            text_number_pad_character: Some(alloc::string::String::from("0")),
            text_standard_nan_rep: Some(alloc::string::String::from("NaN")),
            text_standard_infinity_rep: Some(alloc::string::String::from("Inf")),
            text_standard_zero_rep: Some(alloc::string::String::from("ZERO")),
            text_number_rounding_mode: TextNumberRoundingMode::RoundFloor,
            text_number_rounding_explicit: true,
            text_number_rounding_increment: Some(alloc::string::String::from("0.1")),
            text_zoned_sign_style: TextZonedSignStyle::AsciiTranslatedEbcdic,
            ..Default::default()
        })),
        boolean: Some(alloc::boxed::Box::new(BooleanProperties {
            text_boolean_true_rep_prop: Some(parse_prop_ast("{ 'Y' }")),
            text_boolean_false_rep_prop: Some(parse_prop_ast("{ 'N' }")),
            text_boolean_justification: TextJustification::Center,
            text_boolean_pad_character: Some(alloc::string::String::from(".")),
            binary_boolean_true_rep: BinaryBooleanRep::Value(1),
            binary_boolean_false_rep: BinaryBooleanRep::Empty,
        })),
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            calendar_pattern_prop: Some(parse_prop_ast("{ 'yyyy-MM-dd' }")),
            calendar_language_prop: Some(parse_prop_ast("{ 'en' }")),
            calendar_time_zone_prop: Some(parse_prop_ast("{ 'UTC' }")),
            calendar_check_policy: CalendarCheckPolicy::Strict,
            calendar_first_day_of_week: CalendarFirstDayOfWeek::Monday,
            text_calendar_justification: TextJustification::Right,
            text_calendar_pad_character: Some(alloc::string::String::from("0")),
            binary_calendar_rep: BinaryCalendarRep::BinarySeconds,
            binary_calendar_epoch: Some(alloc::string::String::from("1970-01-01T00:00:00")),
            calendar_days_in_first_week: 4,
            calendar_century_start: 60,
            calendar_observe_dst: false,
            calendar_pattern_kind_explicit: true,
            ..Default::default()
        })),
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            name: alloc::string::String::from("xs:int"),
            ..Default::default()
        })),
        ..Default::default()
    };
    let ext = rich.ext_mut();
    ext.alignment_is_implicit = true;
    ext.binary_packed_sign_codes = Some(alloc::string::String::from("A B C D"));
    ext.hidden_group_ref = Some(alloc::string::String::from("hg:grp"));
    ext.escape_scheme_ref = Some(alloc::string::String::from("esc:scheme"));
    ext.length_pattern = Some(alloc::string::String::from("[0-9]+"));
    ext.output_new_line_prop = Some(parse_prop_ast("{ '%LF;' }"));
    ext.occurs_stop_value = Some(alloc::string::String::from("STOP"));
    ext.utf16_width = Utf16Width::Variable;
    ext.binary_float_rep = BinaryFloatRep::Ibm390Hex;
    ext.binary_float_rep_prop = Some(parse_prop_ast("{ 'ieee' }"));
    ext.use_nil_for_default = true;
    ext.text_bidi = Some(alloc::boxed::Box::new(TextBidiProperties {
        text_ordering: Some(alloc::string::String::from("logical")),
        orientation: Some(alloc::string::String::from("LTR")),
        symmetric: Some(alloc::string::String::from("yes")),
        text_shaped: Some(alloc::string::String::from("yes")),
        numeral_shapes: Some(alloc::string::String::from("nominal")),
    }));

    let mut const_props = ResolvedProperties {
        fill_byte: 0x09,
        fill_byte_defined: true,
        alignment: 8,
        encoding_error_policy_defined: true,
        encoding_error_policy_error: false,
        length: Some(9),
        length_prop: Some(DfdlProp::Constant(9)),
        occurs_count_prop: Some(DfdlProp::Constant(3)),
        input_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("{{lit"))),
        calendar: Some(alloc::boxed::Box::new(CalendarProperties {
            calendar_time_zone_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
            ..Default::default()
        })),
        ..Default::default()
    };
    const_props.ext_mut().fill_byte_raw = Some(alloc::string::String::from("%HT;"));

    let t_def = simple_elem_term(0, "def", DfdlSimpleType::String, 1, Some(1), false, ResolvedProperties::default());
    let t_rich = simple_elem_term(1, "rich", DfdlSimpleType::Date, 1, Some(1), true, rich);
    let t_const = simple_elem_term(2, "con", DfdlSimpleType::Int, 0, Some(3), false, const_props);
    let terms = vec![t_def, t_rich, t_const];

    let sem = SemanticSchema::lower(&terms);
    sem.verify_self_invariants().unwrap();
    sem.verify_invariants(&terms).unwrap();

    let keys = [
        "byteOrder",
        "bitOrder",
        "encoding",
        "encodingErrorPolicy",
        "utf16Width",
        "ignoreCase",
        "alignment",
        "alignmentUnits",
        "alignmentKind",
        "leadingSkip",
        "trailingSkip",
        "fillByte",
        "initiator",
        "terminator",
        "documentFinalTerminatorCanBeMissing",
        "emptyValueDelimiterPolicy",
        "emptyElementParsePolicy",
        "outputNewLine",
        "lengthKind",
        "length",
        "lengthUnits",
        "lengthPattern",
        "prefixLengthType",
        "prefixIncludesPrefixLength",
        "hiddenGroupRef",
        "representation",
        "textBidi",
        "textBidiTextOrdering",
        "textBidiOrientation",
        "textBidiSymmetric",
        "textBidiTextShaped",
        "textBidiNumeralShapes",
        "textPadKind",
        "textTrimKind",
        "textOutputMinLength",
        "textStringJustification",
        "textStringPadCharacter",
        "truncateSpecifiedLengthString",
        "escapeSchemeRef",
        "escapeKind",
        "escapeCharacter",
        "escapeEscapeCharacter",
        "escapeBlockStart",
        "escapeBlockEnd",
        "extraEscapedCharacters",
        "escapeCharacterPolicy",
        "generateEscapeBlock",
        "decimalSigned",
        "textNumberRep",
        "textNumberCheckPolicy",
        "textNumberJustification",
        "textStandardBase",
        "textNumberPattern",
        "textStandardDecimalSeparator",
        "textStandardGroupingSeparator",
        "textStandardExponentRep",
        "textNumberPadCharacter",
        "textStandardNaNRep",
        "textStandardInfinityRep",
        "textStandardZeroRep",
        "textNumberRounding",
        "textNumberRoundingMode",
        "textNumberRoundingIncrement",
        "textZonedSignStyle",
        "binaryNumberRep",
        "binaryDecimalVirtualPoint",
        "binaryFloatRep",
        "binaryNumberCheckPolicy",
        "binaryPackedSignCodes",
        "textBooleanTrueRep",
        "textBooleanFalseRep",
        "textBooleanJustification",
        "textBooleanPadCharacter",
        "binaryBooleanTrueRep",
        "binaryBooleanFalseRep",
        "calendarPattern",
        "calendarPatternKind",
        "calendarCheckPolicy",
        "calendarTimeZone",
        "calendarObserveDST",
        "calendarFirstDayOfWeek",
        "calendarDaysInFirstWeek",
        "calendarCenturyStart",
        "calendarLanguage",
        "binaryCalendarRep",
        "binaryCalendarEpoch",
        "textCalendarJustification",
        "textCalendarPadCharacter",
        "nilKind",
        "nilValue",
        "nilValueDelimiterPolicy",
        "useNilForDefault",
        "sequenceKind",
        "separator",
        "separatorPosition",
        "separatorSuppressionPolicy",
        "initiatedContent",
        "floating",
        "choiceLengthKind",
        "choiceLength",
        "choiceDispatchKey",
        "choiceBranchKey",
        "occursCountKind",
        "occursCount",
        "occursStopValue",
        "inputValueCalc",
        "outputValueCalc",
        "parseUnparsePolicy",
        "unknownProperty",
        "dfdl:encoding",
    ];

    for term in &terms {
        for key in keys {
            let hir_val = term
                .properties
                .lookup_dfdl_property(key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            let sir_val = sem
                .lookup_dfdl_property(term.id, key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            assert_eq!(
                sir_val, hir_val,
                "lookup_dfdl_property mismatch for term={} key={}",
                term.id.0, key
            );
            assert_eq!(
                sem.lookup_dfdl_property_ast(term.id, key),
                term.properties.lookup_dfdl_property_ast(key),
                "lookup_dfdl_property_ast mismatch for term={} key={}",
                term.id.0,
                key
            );
        }
    }
}

#[test]
fn test_sir_lookup_dfdl_property_inherited_and_static_parity() {
    use crate::schema::ir::{
        CompiledChoice, CompiledSequence, CompiledTerm, LengthKind, OccursCountKind,
        SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TermKind,
    };

    fn parse_prop_expr(raw: &str) -> DfdlProp<alloc::string::String> {
        let inner = raw.trim().strip_prefix('{').unwrap().strip_suffix('}').unwrap();
        let ast = crate::expr::parse_expr(inner).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(crate::schema::ir::DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // Element inheriting non-element sequence/choice properties and declaring static delimiters/calcs.
    let mut elem_props = ResolvedProperties {
        byte_order: ByteOrder::LittleEndian,
        byte_order_prop: DfdlProp::Constant(ByteOrder::LittleEndian),
        encoding: EncodingKind::Iso8859_1,
        encoding_prop: DfdlProp::Constant(EncodingKind::Iso8859_1),
        fill_byte: b'*',
        fill_byte_defined: true,
        alignment: 4,
        alignment_units: AlignmentUnits::Bytes,
        leading_skip: 2,
        trailing_skip: 1,
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("<"))),
        terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from(">"))),
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from("|"))),
        length_kind: LengthKind::Explicit,
        length: Some(8),
        length_prop: Some(DfdlProp::Constant(8)),
        occurs_count_kind: OccursCountKind::Fixed,
        occurs_count_prop: Some(DfdlProp::Constant(5)),
        input_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("hello"))),
        output_value_calc_prop: Some(DfdlProp::Constant(alloc::string::String::from("world"))),
        sequence_kind: SequenceKind::Unordered,
        separator_position: SeparatorPosition::Postfix,
        separator_suppression_policy: SeparatorSuppressionPolicy::TrailingEmptyStrict,
        initiated_content: true,
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(32),
        choice_dispatch_key: Some(alloc::string::String::from("k0")),
        choice_branch_key: Some(alloc::string::String::from("b1 b2")),
        ..Default::default()
    };
    {
        let ext = elem_props.ext_mut();
        ext.use_nil_for_default = true;
        ext.hidden_group_ref = Some(alloc::string::String::from("tns:hiddenGrp"));
        ext.escape_scheme_ref = Some(alloc::string::String::from("tns:escScheme"));
        ext.fill_byte_raw = Some(alloc::string::String::from("*"));
        ext.output_new_line_prop = Some(DfdlProp::Constant(alloc::string::String::from("%CR;%LF;")));
    }

    // Element with explicit empty delimiter strings vs absent delimiter strings.
    let empty_delim_elem_props = ResolvedProperties {
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        terminator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::new())),
        input_value_calc_prop: Some(parse_prop_expr("{ 42 }")),
        output_value_calc_prop: Some(parse_prop_expr("{ 99 }")),
        ..Default::default()
    };

    // Sequence term owning sequence properties.
    let seq_props = ResolvedProperties {
        sequence_kind: SequenceKind::Unordered,
        separator_prop: Some(DfdlProp::Constant(alloc::string::String::from(","))),
        separator_position: SeparatorPosition::Prefix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        initiated_content: true,
        ..Default::default()
    };

    // Choice term owning choice properties.
    let choice_props = ResolvedProperties {
        choice_length_kind: LengthKind::Explicit,
        choice_length: Some(24),
        initiated_content: true,
        choice_dispatch_key: Some(alloc::string::String::from("{ ./kind }")),
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("./kind").unwrap(),
        )),
        ..Default::default()
    };

    let t_elem = simple_elem_term(0, "elem_inherited", DfdlSimpleType::String, 1, Some(5), false, elem_props);
    let t_empty = simple_elem_term(1, "elem_empty_delim", DfdlSimpleType::Int, 1, Some(1), false, empty_delim_elem_props);
    let t_seq = CompiledTerm {
        id: NodeId(2),
        name: QName::local("seq_owner"),
        kind: TermKind::Sequence(CompiledSequence {
            members: vec![NodeId(0), NodeId(1)],
        }),
        properties: alloc::sync::Arc::new(seq_props),
    };
    let t_choice = CompiledTerm {
        id: NodeId(3),
        name: QName::local("choice_owner"),
        kind: TermKind::Choice(CompiledChoice {
            branches: vec![NodeId(0)],
        }),
        properties: alloc::sync::Arc::new(choice_props),
    };

    let terms = vec![t_elem, t_empty, t_seq, t_choice];
    let sem = SemanticSchema::lower(&terms);

    let keys = [
        "byteOrder",
        "encoding",
        "fillByte",
        "alignment",
        "alignmentUnits",
        "leadingSkip",
        "trailingSkip",
        "initiator",
        "terminator",
        "separator",
        "outputNewLine",
        "length",
        "occursCountKind",
        "occursCount",
        "inputValueCalc",
        "outputValueCalc",
        "hiddenGroupRef",
        "escapeSchemeRef",
        "sequenceKind",
        "separatorPosition",
        "separatorSuppressionPolicy",
        "initiatedContent",
        "choiceLengthKind",
        "choiceLength",
        "choiceDispatchKey",
        "choiceBranchKey",
        "useNilForDefault",
    ];

    for term in &terms {
        for key in keys {
            let hir_val = term
                .properties
                .lookup_dfdl_property(key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            let sir_val = sem
                .lookup_dfdl_property(term.id, key)
                .map(alloc::borrow::Cow::into_owned)
                .map_err(|e| alloc::format!("{:?}: {}", e.kind, e.message));
            assert_eq!(
                sir_val, hir_val,
                "inherited/static lookup_dfdl_property mismatch for term={} key={}",
                term.id.0, key
            );
            assert_eq!(
                sem.lookup_dfdl_property_ast(term.id, key),
                term.properties.lookup_dfdl_property_ast(key),
                "inherited/static lookup_dfdl_property_ast mismatch for term={} key={}",
                term.id.0,
                key
            );
        }
    }
}

#[test]
fn sir_unique_format_pool_entries_and_has_term_slot() {
    let base_props = ResolvedProperties::default();
    let t0 = simple_elem_term(
        0,
        "a",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        base_props.clone(),
    );
    let t1 = simple_elem_term(
        1,
        "b",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        base_props,
    );
    let mut sem_shared = SemanticSchema::lower(&[t0.clone(), t1]);
    let shared_count = sem_shared.unique_format_pool_entries();
    assert_eq!(shared_count, 1, "identical default terms should share encoding pool entry only");
    assert!(sem_shared.has_term_slot(NodeId(0)));
    assert!(sem_shared.has_term_slot(NodeId(1)));
    assert!(!sem_shared.has_term_slot(NodeId(2)));

    sem_shared.clear_term_for_test(NodeId(1));
    assert!(
        sem_shared.has_term_slot(NodeId(1)),
        "has_term_slot checks slot bounds even after term eviction"
    );

    let distinct_props = ResolvedProperties {
        nil_kind: crate::schema::types::NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Constant(alloc::string::String::from("NIL"))),
        text_pad_char: alloc::string::String::from("_"),
        binary_decimal_virtual_point: 2,
        initiator_prop: Some(DfdlProp::Constant(alloc::string::String::from("["))),
        ..Default::default()
    };
    let t2 = simple_elem_term(1, "c", DfdlSimpleType::Date, 1, Some(1), true, distinct_props);
    let sem_distinct = SemanticSchema::lower(&[t0, t2]);
    assert!(
        sem_distinct.unique_format_pool_entries() > shared_count,
        "distinct text, binary, calendar, nil, and framing extras plans must populate SIR pools"
    );
}

/// PR 1 baseline measurement of `size_of` across core HIR and SIR data structures before
/// physical HIR/SIR decoupling and struct consolidation.
#[test]
fn test_pr1_hir_sir_memory_footprint_baseline() {
    extern crate std;
    use core::mem::size_of;

    use super::analysis::TermAnalysis;
    use super::calendar::CalendarPlan;
    use super::choice::ChoicePlan;
    use super::expr_plan::{SuspensionPlan, TermExprPlan};
    use super::format::{
        BinaryFormatPlan, ExtendedFramingPlan, PropertyIntrospectionPlan, TextFormatPlan,
    };
    use super::framing::{CompiledStaticDelimiter, NilPlan};
    use super::lowering::{SchemaCapabilities, SemanticTerm, SemanticTermKind};
    use super::sequence::{FixedBinarySequencePlan, SequencePlan};
    use super::validation::{
        CompiledValidationPlan, LoweredValidationConstraints, StatementPlan,
    };
    use crate::schema::ir::{CompiledSchema, SimpleTypeFacets};

    let hir_sizes: [(&str, usize); 5] = [
        ("CompiledSchema", size_of::<CompiledSchema>()),
        ("CompiledTerm", size_of::<CompiledTerm>()),
        ("ResolvedProperties", size_of::<ResolvedProperties>()),
        ("TermKind", size_of::<TermKind>()),
        ("SimpleTypeFacets", size_of::<SimpleTypeFacets>()),
    ];

    let sir_sizes: [(&str, usize); 23] = [
        ("SemanticSchema", size_of::<SemanticSchema>()),
        ("SemanticTerm", size_of::<SemanticTerm>()),
        ("SemanticTermKind", size_of::<SemanticTermKind>()),
        ("FramingPlan", size_of::<FramingPlan>()),
        ("ExtendedFramingPlan", size_of::<ExtendedFramingPlan>()),
        (
            "PropertyIntrospectionPlan",
            size_of::<PropertyIntrospectionPlan>(),
        ),
        (
            "CompiledStaticDelimiter",
            size_of::<CompiledStaticDelimiter>(),
        ),
        ("SchemaCapabilities", size_of::<SchemaCapabilities>()),
        ("PhysicalCodecPlan", size_of::<PhysicalCodecPlan>()),
        ("TermExprPlan", size_of::<TermExprPlan>()),
        ("SuspensionPlan", size_of::<SuspensionPlan>()),
        ("StatementPlan", size_of::<StatementPlan>()),
        ("TermAnalysis", size_of::<TermAnalysis>()),
        ("CompiledValidationPlan", size_of::<CompiledValidationPlan>()),
        (
            "LoweredValidationConstraints",
            size_of::<LoweredValidationConstraints>(),
        ),
        ("SequencePlan", size_of::<SequencePlan>()),
        (
            "FixedBinarySequencePlan",
            size_of::<FixedBinarySequencePlan>(),
        ),
        ("ChoicePlan", size_of::<ChoicePlan>()),
        ("OccurrencePlan", size_of::<OccurrencePlan>()),
        ("TextFormatPlan", size_of::<TextFormatPlan>()),
        ("BinaryFormatPlan", size_of::<BinaryFormatPlan>()),
        ("CalendarPlan", size_of::<CalendarPlan>()),
        ("NilPlan", size_of::<NilPlan>()),
    ];

    std::eprintln!("=== PR 1-PR 6 HIR/SIR size_of baseline (bytes) ===");
    for (name, sz) in hir_sizes {
        assert!(sz > 0, "HIR type {} must have non-zero size", name);
        std::eprintln!("  HIR {:<30} {:>5} B", name, sz);
    }
    for (name, sz) in sir_sizes {
        assert!(sz > 0, "SIR type {} must have non-zero size", name);
        std::eprintln!("  SIR {:<30} {:>5} B", name, sz);
    }

    let t0 = simple_elem_term(
        0,
        "a",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let sem_min = SemanticSchema::lower(&[t0]);
    assert_eq!(sem_min.unique_format_pool_entries(), 1);
    assert!(
        size_of::<CompiledSchema>() < size_of::<SemanticSchema>(),
        "CompiledSchema HIR ({} B) must remain smaller than SemanticSchema SIR ({} B) after decoupling",
        size_of::<CompiledSchema>(),
        size_of::<SemanticSchema>()
    );
    assert!(
        size_of::<FramingPlan>() <= 144,
        "FramingPlan ({} B) must stay <= 144 B after PR 3",
        size_of::<FramingPlan>()
    );
    assert!(
        size_of::<SemanticTerm>() <= 448,
        "SemanticTerm ({} B) must stay <= 448 B (down from 976 B) after PR 4",
        size_of::<SemanticTerm>()
    );
    assert!(
        size_of::<PhysicalCodecPlan>() <= 64,
        "PhysicalCodecPlan ({} B) must stay <= 64 B after PR 4 RuntimeValue unification",
        size_of::<PhysicalCodecPlan>()
    );
    assert!(
        size_of::<LoweredValidationConstraints>() <= 64,
        "LoweredValidationConstraints ({} B) must stay <= 64 B (down from 528 B) after PR 5 deduplication",
        size_of::<LoweredValidationConstraints>()
    );
    assert!(
        size_of::<TextFormatPlan>() <= 320,
        "TextFormatPlan ({} B) must stay <= 320 B (down from 1048 B) after PR 5 compaction",
        size_of::<TextFormatPlan>()
    );
    assert!(
        size_of::<ExtendedFramingPlan>() <= 160,
        "ExtendedFramingPlan ({} B) must stay <= 160 B after PR 3",
        size_of::<ExtendedFramingPlan>()
    );
}

#[test]
fn test_pr5_validation_and_text_format_compaction() {
    let mut props = ResolvedProperties::default();
    props.facets.enumeration.push(alloc::string::String::from("A"));
    props.facets.min_inclusive = Some(alloc::string::String::from("1"));
    props.facets.max_inclusive = Some(alloc::string::String::from("9"));
    props.facets.min_exclusive = Some(alloc::string::String::from("0"));
    props.facets.max_exclusive = Some(alloc::string::String::from("10"));
    props
        .facets
        .rep_values
        .push((alloc::string::String::from("A"), alloc::string::String::from("65")));
    props.facets.rep_values_numeric.push((65, alloc::string::String::from("A")));
    props.text_number_extras_mut().text_number_pattern = Some(alloc::string::String::from("#,##0"));
    props.text_number_extras_mut().compiled_number_pattern =
        Some(crate::schema::ir::CompiledNumberPattern::parse_lenient("#,##0"));
    props.text_number_extras_mut().text_standard_zero_rep = Some(alloc::string::String::from("ZERO"));

    let elem = simple_elem_term(0, "c", DfdlSimpleType::String, 1, Some(1), false, props);
    let sem = SemanticSchema::lower(&[elem]);
    let term = sem.semantic_term(NodeId(0)).unwrap();

    let v = term.validation().unwrap();
    let c = v.constraints.as_deref().unwrap();
    assert_eq!(c.enumeration(), &["A"]);
    assert_eq!(c.min_inclusive(), Some("1"));
    assert_eq!(c.max_inclusive(), Some("9"));
    assert_eq!(c.min_exclusive(), Some("0"));
    assert_eq!(c.max_exclusive(), Some("10"));
    assert_eq!(c.rep_values(), &[(alloc::string::String::from("A"), alloc::string::String::from("65"))]);
    assert_eq!(c.rep_values_numeric(), &[(65, alloc::string::String::from("A"))]);

    let tf = sem.term_text_format(NodeId(0)).unwrap();
    assert_eq!(tf.text_number_pattern.as_deref(), Some("#,##0"));
    assert!(tf.compiled_number_pattern.as_deref().is_some());
    assert_eq!(tf.text_standard_zero_rep.as_deref(), Some("ZERO"));
}

#[test]
fn test_pr6_hir_sir_architectural_boundaries() {
    extern crate std;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name != "tests" {
                    collect_rs_files(&path, out);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" {
                out.push(path);
            }
        }
    }

    fn find_non_test_pattern(src: &str, needle: &str) -> Vec<(usize, String)> {
        let mut violations = Vec::new();
        let mut pending_cfg_test = false;
        let mut cfg_test_brace_depth: Option<i32> = None;
        let mut brace_depth: i32 = 0;

        for (idx, raw_line) in src.lines().enumerate() {
            let trimmed = raw_line.trim();
            let code_part = trimmed.split("//").next().unwrap_or("").trim();
            if code_part.contains("#[cfg(test)]") && cfg_test_brace_depth.is_none() {
                pending_cfg_test = true;
            }

            let open_braces = code_part.matches('{').count() as i32;
            let close_braces = code_part.matches('}').count() as i32;

            if pending_cfg_test && !code_part.contains("#[cfg(") {
                if open_braces > 0 {
                    cfg_test_brace_depth = Some(brace_depth);
                    pending_cfg_test = false;
                } else if code_part.ends_with(';') {
                    // Single non-braced item (e.g. `#[cfg(test)] use ...;`) ends on this line.
                    pending_cfg_test = false;
                    brace_depth += open_braces - close_braces;
                    continue;
                }
            }

            let in_cfg_test = pending_cfg_test || cfg_test_brace_depth.is_some();
            if !in_cfg_test && code_part.contains(needle) {
                violations.push((idx + 1, String::from(trimmed)));
            }

            brace_depth += open_braces - close_braces;
            if let Some(entry_depth) = cfg_test_brace_depth {
                if brace_depth <= entry_depth {
                    cfg_test_brace_depth = None;
                }
            }
        }
        violations
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    // 1. Zero non-test `schema::ir::` in `src/kernel/` and `src/expr/eval/`.
    let mut runtime_files = Vec::new();
    collect_rs_files(&manifest_dir.join("src/kernel"), &mut runtime_files);
    collect_rs_files(&manifest_dir.join("src/expr/eval"), &mut runtime_files);
    assert!(
        !runtime_files.is_empty(),
        "must discover runtime files under src/kernel and src/expr/eval"
    );
    let mut ir_violations = Vec::new();
    for path in &runtime_files {
        let content = fs::read_to_string(path).unwrap();
        for (line_no, snippet) in find_non_test_pattern(&content, "schema::ir::") {
            ir_violations.push(alloc::format!("{}:{}: {}", path.display(), line_no, snippet));
        }
    }
    assert!(
        ir_violations.is_empty(),
        "Found forbidden non-test `schema::ir::` references in runtime engines:\n{}",
        ir_violations.join("\n")
    );

    // 2. Zero `schema::semantic` coupling inside HIR `src/schema/ir/schema.rs`.
    let hir_schema_src = fs::read_to_string(manifest_dir.join("src/schema/ir/schema.rs")).unwrap();
    let hir_sem_violations = find_non_test_pattern(&hir_schema_src, "schema::semantic");
    assert!(
        hir_sem_violations.is_empty(),
        "HIR src/schema/ir/schema.rs must not reference schema::semantic: {:?}",
        hir_sem_violations
    );

    // 3. Zero `DfdlProp<` fields in `PhysicalCodecPlan` in `src/schema/semantic/codec.rs`.
    let codec_src = fs::read_to_string(manifest_dir.join("src/schema/semantic/codec.rs")).unwrap();
    let enum_start = codec_src
        .find("pub enum PhysicalCodecPlan {")
        .expect("PhysicalCodecPlan enum must exist");
    let enum_tail = &codec_src[enum_start..];
    let enum_end = enum_tail
        .find("\n}\n")
        .expect("PhysicalCodecPlan enum closing brace must exist");
    let codec_enum_block = &enum_tail[..enum_end];
    assert!(
        !codec_enum_block.contains("DfdlProp<"),
        "PhysicalCodecPlan must use RuntimeValue<T>, not DfdlProp<T>"
    );
}

#[test]
fn test_pr4_runtime_value_and_statement_flags() {
    use super::expr_plan::{ExprId, ExprOrigin, RuntimeValue};
    use super::lowering::SemanticTermKind;
    use super::validation::StatementFlags;
    use crate::io::traits::ByteOrder;
    use crate::schema::ir::DfdlPropExpr;

    // 1. RuntimeValue::<T>::Static / Dynamic / static_copied / expr_id / bind_expr_id
    let rv_const = RuntimeValue::Static(ByteOrder::BigEndian);
    assert!(rv_const.is_static());
    assert_eq!(rv_const.static_copied(), Some(ByteOrder::BigEndian));
    assert_eq!(rv_const.expr_id(), None);

    let dyn_ast = crate::expr::parse_expr("'littleEndian'").unwrap();
    let mut rv_dyn: RuntimeValue<ByteOrder> = RuntimeValue::Dynamic(None);
    assert!(!rv_dyn.is_static());
    assert!(rv_dyn.is_dynamic());
    assert_eq!(rv_dyn.static_copied(), None);
    rv_dyn.bind_expr_id(Some(ExprId(7)));
    assert_eq!(rv_dyn.expr_id(), Some(ExprId(7)));

    // 2. Dynamic byteOrder on SimpleElement populates both TermExprPlan.byte_order_expr
    //    and PhysicalCodecPlan::BinaryStandardInt::byte_order RuntimeValue::Dynamic(Some(eid)).
    let props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::Constant(2)),
        byte_order_prop: DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ 'littleEndian' }"),
            ast: dyn_ast,
        })),
        ..Default::default()
    };
    let elem = simple_elem_term(0, "x", DfdlSimpleType::UnsignedShort, 1, Some(1), false, props);
    let sem = SemanticSchema::lower(&[elem]);
    let ep = sem.expr_plan(NodeId(0)).unwrap();
    assert!(ep.byte_order_expr.is_some());
    assert_eq!(
        ep.direct_expr_id(ExprOrigin::DynamicProperty("byteOrder")),
        Some(ep.byte_order_expr)
    );
    match &sem.semantic_term(NodeId(0)).unwrap().kind {
        SemanticTermKind::SimpleElement { codec, .. } => {
            assert_eq!(
                codec.static_byte_order(),
                None,
                "dynamic byteOrder must not report a static ByteOrder"
            );
            if let PhysicalCodecPlan::BinaryStandardInt { byte_order, .. } = codec {
                assert_eq!(*byte_order, RuntimeValue::Dynamic(ep.byte_order_expr));
            } else {
                panic!("expected BinaryStandardInt codec");
            }
        }
        other => panic!("unexpected term kind: {:?}", other),
    }

    // 3. StatementFlags stays 1 byte and empty terms keep StatementPlan pool unallocated.
    assert_eq!(core::mem::size_of::<StatementFlags>(), 1);
    let plain = simple_elem_term(
        0,
        "p",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let plain_sem = SemanticSchema::lower(&[plain]);
    let plain_term = plain_sem.semantic_term(NodeId(0)).unwrap();
    assert!(!plain_term.stmt_flags.has_any());
    assert_eq!(plain_term.statement_plan_id, None);
    assert!(plain_sem.statement_plan(NodeId(0)).is_some());
}

#[test]
fn test_pr3_compiled_static_delimiter_flags() {
    use super::framing::CompiledStaticDelimiter;

    let es = CompiledStaticDelimiter::compile("%ES; %ES;");
    assert!(es.is_empty);
    assert!(es.can_match_empty);
    assert!(!es.is_whitespace_only);
    assert_eq!(es.unparse_decoded_text.as_deref(), Some(""));

    let wsp = CompiledStaticDelimiter::compile("   ");
    assert!(wsp.is_empty);
    assert!(wsp.is_whitespace_only);
    assert!(!wsp.can_match_empty);
    assert_eq!(wsp.unparse_decoded_text.as_deref(), Some(""));

    let mixed_wsp = CompiledStaticDelimiter::compile("a %WSP*;");
    assert!(!mixed_wsp.is_empty);
    assert!(mixed_wsp.can_match_empty);
    assert_eq!(mixed_wsp.unparse_first_alt.as_ref(), "a");
    assert_eq!(mixed_wsp.unparse_decoded_text.as_deref(), Some("a"));

    let nl = CompiledStaticDelimiter::compile("%NL; ,");
    assert!(nl.unparse_has_nl);
    assert!(!nl.unparse_has_raw_byte);
    assert!(nl.unparse_decoded_text.is_none());

    let raw_byte = CompiledStaticDelimiter::compile("%#r0A;");
    assert!(!raw_byte.unparse_has_nl);
    assert!(raw_byte.unparse_has_raw_byte);
    assert!(raw_byte.unparse_decoded_text.is_none());

    let tab = CompiledStaticDelimiter::compile("%HT;");
    assert!(!tab.unparse_has_nl);
    assert!(!tab.unparse_has_raw_byte);
    assert_eq!(tab.unparse_decoded_text.as_deref(), Some("\t"));
}

#[test]
fn test_pr3_schema_capabilities_and_fill_byte_validation() {
    // 1. Minimal static schema sets all 3 capability flags false.
    let plain_elem = simple_elem_term(
        0,
        "plain",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let plain_sem = SemanticSchema::lower(&[plain_elem]);
    assert!(!plain_sem.capabilities().has_hidden_groups());
    assert!(!plain_sem.capabilities().has_length_fn_exprs());
    assert!(!plain_sem.capabilities().has_dynamic_bo_enc_or_unsignaled_utf());

    // 2. Hidden element sets HAS_HIDDEN_GROUPS.
    let hidden_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    let hidden_elem =
        simple_elem_term(0, "hid", DfdlSimpleType::String, 1, Some(1), false, hidden_props);
    assert!(SemanticSchema::lower(&[hidden_elem]).capabilities().has_hidden_groups());

    // 3. valueLength expression sets HAS_LENGTH_FN_EXPRS.
    let len_ast = crate::expr::parse_expr("dfdl:valueLength(../body, 'bytes')").unwrap();
    let len_props = ResolvedProperties {
        input_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::ir::DfdlPropExpr {
                raw: alloc::string::String::from("{ dfdl:valueLength(../body, 'bytes') }"),
                ast: len_ast,
            },
        ))),
        ..Default::default()
    };
    let len_elem =
        simple_elem_term(0, "len", DfdlSimpleType::Int, 1, Some(1), false, len_props);
    assert!(SemanticSchema::lower(&[len_elem]).capabilities().has_length_fn_exprs());

    // 4. Dynamic encoding sets HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF.
    let dyn_enc_ast = crate::expr::parse_expr("'UTF-8'").unwrap();
    let dyn_props = ResolvedProperties {
        encoding_prop: DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::ir::DfdlPropExpr {
                raw: alloc::string::String::from("{ 'UTF-8' }"),
                ast: dyn_enc_ast,
            },
        )),
        ..Default::default()
    };
    let dyn_elem =
        simple_elem_term(0, "dyn", DfdlSimpleType::String, 1, Some(1), false, dyn_props);
    assert!(
        SemanticSchema::lower(&[dyn_elem])
            .capabilities()
            .has_dynamic_bo_enc_or_unsignaled_utf()
    );

    // 5. Unmappable static fillByte precomputes fill_byte_unmappable without runtime allocation.
    let mut bad_fb = ResolvedProperties {
        encoding: EncodingKind::Ascii,
        fill_byte: b'?',
        fill_byte_defined: true,
        ..Default::default()
    };
    bad_fb.ext_mut().fill_byte_raw = Some(alloc::string::String::from("é"));
    let fp = FramingPlan::from_properties(&bad_fb, false);
    assert_eq!(fp.fill_byte_unmappable, Some('é'));
}

#[test]
fn test_pr2_hir_and_sir_independent_lifecycle() {
    use crate::io::bitstream::BitReader;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::schema::builder::SchemaBuilder;

    let mut builder = SchemaBuilder::new();
    let leaf_id = builder
        .add_term_with_props(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    builder.set_root(leaf_id);

    // 1. Construct pure HIR independently.
    let hir = builder.build().unwrap();
    assert_eq!(hir.root_element_id(), leaf_id);
    assert_eq!(hir.terms().len(), 1);

    // 2. Lower via both borrow and consume; drop HIR completely.
    let sir_from_ref = super::lowering::SemanticLowerer::lower_ref(&hir).unwrap();
    let sir_from_owned = super::lowering::SemanticLowerer::lower(hir).unwrap();
    assert_eq!(sir_from_ref, sir_from_owned);

    // 3. Execute ParserEngine purely on standalone SIR after HIR is dropped.
    let mut reader = BitReader::new(
        SliceByteSource::new(&[0x2A]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sir_from_owned, &mut reader);
    let doc = parser.parse_document().unwrap();
    let root = doc.root.unwrap();
    assert_eq!(root.name.local_name, "x");
    assert_eq!(
        root.state,
        crate::infoset::ElementState::Value(DfdlValue::UnsignedByte(42))
    );
}

#[test]
fn test_aud_17_01_constant_length_single_authority() {
    use crate::error::DFDLErrorKind;
    use crate::schema::builder::SchemaBuilder;

    // 1. Standalone HIR term setting only `length_prop: Constant(7)` lowers cleanly to `explicit_length: Some(7)`.
    let props_only_prop = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: None,
        length_prop: Some(DfdlProp::Constant(7)),
        ..Default::default()
    };
    let term_only_prop = simple_elem_term(
        0,
        "len_prop_only",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        props_only_prop,
    );
    let sem = SemanticSchema::lower(&[term_only_prop]);
    let sterm = sem.semantic_term(NodeId(0)).unwrap();
    assert_eq!(sterm.framing.explicit_length, Some(7));
    assert_eq!(sem.lookup_dfdl_property(NodeId(0), "length").unwrap(), "7");

    // 2. Contradictory constant `length` and `length_prop` is rejected by SchemaBuilder and SemanticSchema.
    let bad_props = ResolvedProperties {
        length_kind: LengthKind::Explicit,
        length: Some(10),
        length_prop: Some(DfdlProp::Constant(9)),
        ..Default::default()
    };
    let mut builder = SchemaBuilder::new();
    let add_err = builder
        .add_term_with_props(
            QName::local("bad"),
            TermKind::Element(CompiledElement {
                name: QName::local("bad"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bad_props.clone(),
        )
        .unwrap_err();
    assert_eq!(add_err.kind, DFDLErrorKind::InternalInvariant);

    let bad_term = simple_elem_term(
        0,
        "bad",
        DfdlSimpleType::String,
        1,
        Some(1),
        false,
        bad_props,
    );
    let err = SemanticSchema::try_lower_with_context(
        NodeId(0),
        &[bad_term],
        &crate::expr::variables::VariableMap::default(),
        crate::types::UnqualifiedPathStepPolicy::default(),
    )
    .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::InternalInvariant);
}

#[test]
fn test_aud_17_02_zero_runtime_reparsing_on_compiled_schemas() {
    use super::expr_plan::ExprOrigin;
    use crate::io::bitstream::{BitReader, BitWriter};
    use crate::io::sink::VecByteSink;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::builder::SchemaBuilder;
    use crate::schema::common::{
        CompiledAssert, CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, FailureType,
        NilKind, TestKind,
    };
    use crate::schema::ir::DfdlPropExpr;

    // Pair valid precompiled ASTs with unparseable raw text (`{ %%%must_not_reparse }`) so any
    // runtime fallback to `parse_expr()` would immediately fail parse/unparse/lookup.
    let poisoned_raw = "{ %%%must_not_reparse }";
    let mut b = SchemaBuilder::new();

    let mut leaf_a_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        choice_branch_key: Some(alloc::string::String::from("a")),
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some(alloc::string::String::from(poisoned_raw)),
            escape_character_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("'^'").unwrap(),
            )),
            ..Default::default()
        })),
        nil_kind: NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(poisoned_raw),
            ast: crate::expr::parse_expr("'NIL'").unwrap(),
        }))),
        ..Default::default()
    };
    leaf_a_props.ext_mut().use_nil_for_default = true;
    leaf_a_props.asserts.push(CompiledAssert {
        test_kind: TestKind::Expression,
        test_expr: alloc::string::String::from(poisoned_raw),
        test_ast: Some(crate::expr::parse_expr("fn:true()").unwrap()),
        compiled_regex: None,
        message: None,
        failure_type: FailureType::ProcessingError,
    });
    let leaf_a = b
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: true,
                default_value: None,
            }),
            leaf_a_props,
        )
        .unwrap();

    // Also test a scheme without `escape_character_ast`, verifying EscapeScheme ExprId resolution
    // in SIR without falling back to DynamicProperty or runtime reparsing.
    let leaf_b_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        choice_branch_key: Some(alloc::string::String::from("b")),
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            escape_character: Some(alloc::string::String::from("{ '^' }")),
            escape_character_ast: None,
            ..Default::default()
        })),
        ..Default::default()
    };
    let leaf_b = b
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
            leaf_b_props,
        )
        .unwrap();

    let choice_props = ResolvedProperties {
        choice_dispatch_key: Some(alloc::string::String::from(poisoned_raw)),
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            crate::expr::parse_expr("'a'").unwrap(),
        )),
        ..Default::default()
    };
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: alloc::vec![leaf_a, leaf_b],
            }),
            choice_props,
        )
        .unwrap();

    let seq_props = ResolvedProperties {
        separator_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(poisoned_raw),
            ast: crate::expr::parse_expr("','").unwrap(),
        }))),
        ..Default::default()
    };
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![ch_id],
            }),
            seq_props,
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    b.set_root(root_id);

    let sem = b.build_semantic().unwrap();

    // Verify EscapeScheme AST lookup works even when CompiledEscapeScheme.escape_character_ast is None.
    assert!(sem
        .term_expr_ast(leaf_b, ExprOrigin::EscapeScheme("escapeCharacter"))
        .is_some());
    assert!(sem.lookup_dfdl_property_ast(leaf_b, "escapeCharacter").is_some());

    // Roundtrip executes purely via precompiled ASTs despite poisoned raw expression strings.
    let mut reader = BitReader::new(
        SliceByteSource::new(b"hi^,there"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sem, &mut reader);
    let doc = parser.parse_document().unwrap();

    let mut sink = VecByteSink::new();
    {
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&sem, &mut writer);
        unparser.unparse_document(&doc).unwrap();
    }
    assert_eq!(sink.into_vec(), b"hi^,there");
    assert_eq!(sem.lookup_dfdl_property(leaf_a, "escapeCharacter").unwrap(), poisoned_raw);
    assert!(sem.lookup_dfdl_property_ast(leaf_a, "escapeCharacter").is_some());
}

#[test]
fn test_aud_17_02_runtime_value_dynamic_none_rejected() {
    use super::expr_plan::RuntimeValue;
    use super::lowering::SemanticTermKind;
    use crate::error::DFDLErrorKind;
    use crate::io::traits::BitOrder;
    use crate::schema::ir::DfdlPropExpr;

    let dyn_ast = crate::expr::parse_expr("'littleEndian'").unwrap();
    let props = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_prop: Some(DfdlProp::Constant(2)),
        byte_order_prop: DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ 'littleEndian' }"),
            ast: dyn_ast,
        })),
        ..Default::default()
    };
    let elem = simple_elem_term(0, "x", DfdlSimpleType::UnsignedShort, 1, Some(1), false, props);
    let mut bad = SemanticSchema::lower(&[elem]);
    bad.mutate_semantic_term_for_test(NodeId(0), |s| {
        if let SemanticTermKind::SimpleElement { ref mut codec, .. } = s.kind {
            *codec = PhysicalCodecPlan::BinaryStandardInt {
                simple_type: DfdlSimpleType::UnsignedShort,
                signed: false,
                implicit_bits: 16,
                explicit_bits: Some(16),
                dynamic_length: false,
                byte_order: RuntimeValue::Dynamic(None),
                bit_order: BitOrder::MostSignificantBitFirst,
            };
        }
    });
    assert_eq!(
        bad.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

#[test]
fn test_qual_17_02_schema_capabilities_edge_cases_and_mutations() {
    use super::lowering::SchemaCapabilities;
    use crate::error::DFDLErrorKind;
    use crate::schema::ir::DfdlPropExpr;

    fn dyn_expr<T>(expr_str: &str, raw: &str) -> DfdlProp<T> {
        let ast = crate::expr::parse_expr(expr_str).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    // 1. Hidden GroupRef sets HAS_HIDDEN_GROUPS; clearing capabilities fails verification.
    let target_child = simple_elem_term(
        2,
        "h_leaf",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties::default(),
    );
    let hidden_seq = CompiledTerm {
        id: NodeId(1),
        name: QName::local("h_seq"),
        kind: TermKind::Sequence(CompiledSequence {
            members: alloc::vec![NodeId(2)],
        }),
        properties: alloc::sync::Arc::new(ResolvedProperties::default()),
    };
    let mut gref_props = ResolvedProperties {
        is_hidden: true,
        ..Default::default()
    };
    gref_props.ext_mut().hidden_group_ref = Some(alloc::string::String::from("h_seq"));
    let hidden_ref = CompiledTerm {
        id: NodeId(0),
        name: QName::local("h_ref"),
        kind: TermKind::GroupRef(NodeId(1)),
        properties: alloc::sync::Arc::new(gref_props),
    };
    let hidden_terms = [hidden_ref, hidden_seq, target_child];
    let mut hidden_sem = SemanticSchema::lower(&hidden_terms);
    assert!(hidden_sem.capabilities().has_hidden_groups());
    hidden_sem.verify_invariants(&hidden_terms).unwrap();
    hidden_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        hidden_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. dfdl:property(...) conservatively sets HAS_LENGTH_FN_EXPRS; unparsed expr entry must also require it.
    let dyn_prop_elem = simple_elem_term(
        0,
        "dyn_prop",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            input_value_calc_prop: Some(dyn_expr(
                "dfdl:property('length')",
                "{ dfdl:property('length') }",
            )),
            ..Default::default()
        },
    );
    let mut prop_sem = SemanticSchema::lower(&[dyn_prop_elem]);
    assert!(prop_sem.capabilities().has_length_fn_exprs());
    prop_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        prop_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // Unparsed expression entry + cleared capabilities must be rejected by verify_capabilities.
    let plain_ivc_elem = simple_elem_term(
        0,
        "ivc",
        DfdlSimpleType::Int,
        1,
        Some(1),
        false,
        ResolvedProperties {
            input_value_calc_prop: Some(dyn_expr("42", "{ 42 }")),
            ..Default::default()
        },
    );
    let mut unparsed_sem = SemanticSchema::lower(&[plain_ivc_elem]);
    assert!(!unparsed_sem.capabilities().has_length_fn_exprs());
    unparsed_sem.mutate_expr_inventory_for_test(|inv| {
        if let Some(entry) = inv.first_mut() {
            entry.parsed = false;
        }
    });
    assert_eq!(
        unparsed_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Unsignaled UTF-16 sets HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF; clearing capabilities fails.
    let mut utf16_props = ResolvedProperties {
        encoding: EncodingKind::Utf16Be,
        encoding_prop: DfdlProp::Constant(EncodingKind::Utf16Be),
        ..Default::default()
    };
    utf16_props.ext_mut().unsignaled_utf_bits = 16;
    let utf16_elem = simple_elem_term(0, "u16", DfdlSimpleType::String, 1, Some(1), false, utf16_props);
    let mut utf16_sem = SemanticSchema::lower(&[utf16_elem]);
    assert!(utf16_sem.capabilities().has_dynamic_bo_enc_or_unsignaled_utf());
    utf16_sem.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        utf16_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

#[test]
fn test_qual_17_02_property_based_lowering_invariants() {
    use crate::schema::ir::DfdlPropExpr;

    fn next_u64(state: &mut u64) -> u64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *state
    }
    fn expr_prop<T>(expr: &str, raw: &str) -> DfdlProp<T> {
        let ast = crate::expr::parse_expr(expr).unwrap();
        DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(raw),
            ast,
        }))
    }

    let mut rng = 0x5EED_1702_A1DF_0001u64;
    for case_idx in 0..36u32 {
        let use_hidden = (next_u64(&mut rng) & 1) != 0;
        let use_len_fn = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_bo = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_enc = (next_u64(&mut rng) & 1) != 0;
        let use_unsignaled_utf = (next_u64(&mut rng) & 1) != 0;
        let use_dyn_len = (next_u64(&mut rng) & 1) != 0;
        let use_choice = (next_u64(&mut rng) & 1) != 0;

        let mut leaf_props = ResolvedProperties {
            byte_order_prop: if use_dyn_bo {
                expr_prop("'bigEndian'", "{ 'bigEndian' }")
            } else {
                DfdlProp::Constant(ByteOrder::BigEndian)
            },
            encoding: if use_unsignaled_utf {
                EncodingKind::Utf16Be
            } else {
                EncodingKind::Ascii
            },
            encoding_prop: if use_dyn_enc {
                expr_prop("'ASCII'", "{ 'ASCII' }")
            } else if use_unsignaled_utf {
                DfdlProp::Constant(EncodingKind::Utf16Be)
            } else {
                DfdlProp::Constant(EncodingKind::Ascii)
            },
            length_kind: if use_dyn_len {
                LengthKind::Explicit
            } else {
                LengthKind::Implicit
            },
            length_prop: if use_dyn_len {
                Some(expr_prop("2", "{ 2 }"))
            } else {
                None
            },
            input_value_calc_prop: if use_len_fn {
                Some(expr_prop(
                    "dfdl:contentLength(../e0, 'bytes')",
                    "{ dfdl:contentLength(../e0, 'bytes') }",
                ))
            } else {
                None
            },
            ..Default::default()
        };
        if use_unsignaled_utf {
            leaf_props.ext_mut().unsignaled_utf_bits = 16;
        }
        if use_hidden {
            leaf_props.is_hidden = true;
        }

        let e0 = simple_elem_term(
            1,
            "e0",
            DfdlSimpleType::Int,
            1,
            Some(1),
            false,
            ResolvedProperties::default(),
        );
        let e1 = simple_elem_term(
            2,
            "e1",
            if use_len_fn || use_dyn_len {
                DfdlSimpleType::Int
            } else {
                DfdlSimpleType::String
            },
            1,
            Some(1),
            false,
            leaf_props,
        );
        let container_kind = if use_choice {
            TermKind::Choice(CompiledChoice {
                branches: alloc::vec![NodeId(1), NodeId(2)],
            })
        } else {
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![NodeId(1), NodeId(2)],
            })
        };
        let root = CompiledTerm {
            id: NodeId(0),
            name: QName::local("root"),
            kind: container_kind,
            properties: alloc::sync::Arc::new(ResolvedProperties::default()),
        };
        let terms = [root, e0, e1];
        let sem = SemanticSchema::lower(&terms);
        sem.verify_invariants(&terms)
            .unwrap_or_else(|e| panic!("case {case_idx} failed verify_invariants: {e:?}"));
        sem.verify_self_invariants()
            .unwrap_or_else(|e| panic!("case {case_idx} failed verify_self_invariants: {e:?}"));

        let caps = sem.capabilities();
        assert_eq!(caps.has_hidden_groups(), use_hidden, "case {case_idx}");
        assert_eq!(caps.has_length_fn_exprs(), use_len_fn, "case {case_idx}");
        assert_eq!(
            caps.has_dynamic_bo_enc_or_unsignaled_utf(),
            use_dyn_bo || use_dyn_enc || use_unsignaled_utf,
            "case {case_idx}"
        );
    }
}
