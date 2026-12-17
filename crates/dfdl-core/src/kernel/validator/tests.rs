//! Differential and soundness tests for the Gate 7A portable binary validator.

extern crate alloc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{
    PortableValidator, ProcessingFailureKind, ValidatorConfig, ValidatorOp, ValidatorPlan,
};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use crate::kernel::parser::ParserEngine;
use crate::schema::builder::SchemaBuilder;
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, CompiledChoice, CompiledElement, CompiledSequence, CompiledType,
    LengthKind, LengthUnits, NodeId, OccursCountKind, Representation, ResolvedProperties,
    SimpleTypeFacets, TermKind,
};
use crate::schema::semantic::{CapabilityStatus, UnsupportedReason, ValidationCheckKind, ValidationSeverity};
use crate::schema::semantic::SemanticSchema;
use crate::types::QName;

fn base_bin_props() -> ResolvedProperties {
    ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        length_units: LengthUnits::Bytes,
        byte_order: ByteOrder::BigEndian,
        encoding: crate::encoding::EncodingKind::Ascii,
        ..Default::default()
    }
}

fn add_elem(
    b: &mut SchemaBuilder,
    name: &str,
    st: DfdlSimpleType,
    min_occurs: usize,
    max_occurs: Option<usize>,
    props: ResolvedProperties,
) -> NodeId {
    b.add_term_with_props(
        QName::local(name),
        TermKind::Element(CompiledElement {
            name: QName::local(name),
            type_ir: CompiledType::Simple(st),
            min_occurs,
            max_occurs,
            is_nillable: false,
            default_value: None,
        }),
        props,
    )
    .unwrap()
}

fn build_packet_schema(props_fn: impl FnOnce(&mut SchemaBuilder, &mut Vec<NodeId>)) -> crate::schema::semantic::SemanticSchema {
    let mut b = SchemaBuilder::new();
    let mut members = Vec::new();
    props_fn(&mut b, &mut members);
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members }),
            base_bin_props(),
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root_id);
    b.build_semantic().unwrap()
}

fn parse_with_reference(schema: &SemanticSchema, bytes: &[u8]) -> (bool, usize, usize) {
    let src = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut parser = ParserEngine::new(schema, &mut reader);
    parser.set_validation_mode(crate::kernel::parser::ValidationMode::Full);
    match parser.parse_document_with_diagnostics() {
        Ok((_, val_errs)) => (val_errs.is_empty(), parser.validation_errors_dropped, val_errs.len()),
        Err(_) => (false, parser.validation_errors_dropped, 0),
    }
}

#[test]
fn test_validator_differential_mixed_scalars_arrays_and_truncation() {
    let mut sub_props = base_bin_props();
    sub_props.length_kind = LengthKind::Explicit;
    sub_props.length = Some(4);
    sub_props.length_units = LengthUnits::Bits;

    let mut ascii_props = base_bin_props();
    ascii_props.length_kind = LengthKind::Explicit;
    ascii_props.length = Some(3);
    ascii_props.length_units = LengthUnits::Bytes;

    let mut le_props = base_bin_props();
    le_props.byte_order = ByteOrder::LittleEndian;

    let mut hdr_props = base_bin_props();
    hdr_props.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(42));

    let mut arr_props = base_bin_props();
    arr_props.occurs_count_kind = OccursCountKind::Fixed;

    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "hdr", DfdlSimpleType::UnsignedByte, 1, Some(1), hdr_props));
        members.push(add_elem(b, "nibbleA", DfdlSimpleType::UnsignedByte, 1, Some(1), sub_props.clone()));
        members.push(add_elem(b, "nibbleB", DfdlSimpleType::UnsignedByte, 1, Some(1), sub_props));
        members.push(add_elem(b, "leShort", DfdlSimpleType::Short, 1, Some(1), le_props));
        members.push(add_elem(b, "tag", DfdlSimpleType::String, 1, Some(1), ascii_props));
        members.push(add_elem(b, "samples", DfdlSimpleType::UnsignedShort, 2, Some(2), arr_props));
    });

    let plan = ValidatorPlan::compile(&schema).expect("validator plan");
    assert!(plan.skipped_field_count() >= 4, "unconstrained integers must use SkipCheckedBits");
    assert!(plan.checked_field_count() >= 2, "fixed header & ascii string must be checked");
    assert_eq!(plan.exact_wire_bits(), Some(8 + 4 + 4 + 16 + 24 + 32));

    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());

    // Valid packet: hdr=42 (0x2A), nibbles=0xAB, leShort=-2 (0xFE, 0xFF), tag="OK!", samples=[1,2]
    let valid_bytes = [0x2Au8, 0xAB, 0xFE, 0xFF, b'O', b'K', b'!', 0, 1, 0, 2];
    let out = validator.validate(&valid_bytes);
    assert!(out.is_valid);
    assert_eq!(out.consumed_bits, 88);
    assert!(out.processing_error.is_none());
    let (ref_ok, _, _) = parse_with_reference(&schema, &valid_bytes);
    assert!(ref_ok);

    // Non-ASCII character in string triggers NonAsciiChar processing failure
    let mut bad_ascii = valid_bytes;
    bad_ascii[5] = 0x80;
    let out_ascii = validator.validate(&bad_ascii);
    assert!(!out_ascii.is_valid);
    assert_eq!(
        out_ascii.processing_error.unwrap().kind,
        ProcessingFailureKind::NonAsciiChar
    );

    // Truncated packet
    let out_short = validator.validate(&valid_bytes[..9]);
    assert!(!out_short.is_valid);
    assert_eq!(
        out_short.processing_error.unwrap().kind,
        ProcessingFailureKind::Truncated
    );
    let (ref_short_ok, _, _) = parse_with_reference(&schema, &valid_bytes[..9]);
    assert!(!ref_short_ok);

    // Trailing leftover bytes
    let mut extra = valid_bytes.to_vec();
    extra.push(0x99);
    let out_extra = validator.validate(&extra);
    assert!(!out_extra.is_valid);
    assert_eq!(
        out_extra.processing_error.unwrap().kind,
        ProcessingFailureKind::LeftoverData
    );
}

#[test]
fn test_validator_severity_profiles_rep_type_and_bounded_issues() {
    let mut fixed_props = base_bin_props();
    fixed_props.ext_mut().fixed_value = Some(DfdlValue::UnsignedByte(10));

    let mut enum_props = base_bin_props();
    enum_props.facets = SimpleTypeFacets {
        enumeration: vec![String::from("1"), String::from("2")],
        ..Default::default()
    };

    let mut range_props = base_bin_props();
    range_props.facets = SimpleTypeFacets {
        min_inclusive: Some(String::from("5")),
        max_inclusive: Some(String::from("20")),
        ..Default::default()
    };

    let mut rep_props = base_bin_props();
    rep_props.ext_mut().rep_type = Some(String::from("tns:u8"));
    rep_props.ext_mut().rep_simple_type = Some(DfdlSimpleType::UnsignedByte);
    rep_props.facets = SimpleTypeFacets {
        rep_values: vec![(String::from("ALPHA"), String::from("1")), (String::from("BETA"), String::from("2"))],
        rep_values_numeric: vec![(1, String::from("ALPHA")), (2, String::from("BETA"))],
        ..Default::default()
    };

    let schema = build_packet_schema(|b, members| {
        members.push(add_elem(b, "f1", DfdlSimpleType::UnsignedByte, 1, Some(1), fixed_props.clone()));
        members.push(add_elem(b, "f2", DfdlSimpleType::UnsignedByte, 1, Some(1), fixed_props));
        members.push(add_elem(b, "en", DfdlSimpleType::UnsignedByte, 1, Some(1), enum_props));
        members.push(add_elem(b, "rg", DfdlSimpleType::UnsignedByte, 1, Some(1), range_props));
        members.push(add_elem(b, "code", DfdlSimpleType::String, 1, Some(1), rep_props));
    });

    let plan = ValidatorPlan::compile(&schema).expect("plan");

    // 1. Strict default mode reports errors on fixed/enum/range mismatches.
    let mut strict = PortableValidator::new(plan.clone(), ValidatorConfig::default());
    let mismatch = [99u8, 99, 77, 1, 1];
    let out_strict = strict.validate(&mismatch);
    assert!(!out_strict.is_valid);
    assert_eq!(out_strict.issues_count, 4);
    assert_eq!(strict.issues()[0].kind, ValidationCheckKind::FixedValue);
    assert_eq!(strict.issues()[0].severity, ValidationSeverity::Error);

    // 2. Monitoring profile downgrades fixed/enum to Warning while keeping range Error & normative repType fatal.
    let mut mon = PortableValidator::new(plan.clone(), ValidatorConfig::monitoring());
    let warn_only = [99u8, 99, 77, 10, 2]; // range=10 OK, rep=2 OK, only fixed+enum fail
    let out_mon = mon.validate(&warn_only);
    assert!(out_mon.is_valid, "monitoring profile allows fixed/enum warnings when no errors occur");
    assert_eq!(out_mon.issues_count, 3);
    assert!(mon.issues().iter().all(|i| i.severity == ValidationSeverity::Warning));

    let bad_rep = [10u8, 10, 1, 10, 9]; // rep=9 not in rep_values -> normative ProcessingError
    let out_rep = mon.validate(&bad_rep);
    assert!(!out_rep.is_valid);
    assert_eq!(
        out_rep.processing_error.unwrap().kind,
        ProcessingFailureKind::InvalidRepValue
    );

    // 3. Bounded max_issues records issues_dropped and preserves invalidity on dropped Error.
    let mut capped = PortableValidator::new(
        plan,
        ValidatorConfig {
            max_issues: 2,
            ..ValidatorConfig::default()
        },
    );
    let out_capped = capped.validate(&mismatch);
    assert!(!out_capped.is_valid);
    assert_eq!(out_capped.issues_count, 2);
    assert_eq!(out_capped.issues_dropped, 2);
}

#[test]
fn test_validator_tagged_choice_liveness_rollback_and_unsupported_rejection() {
    let mut b = SchemaBuilder::new();
    let tag_id = add_elem(&mut b, "msgType", DfdlSimpleType::UnsignedByte, 1, Some(1), base_bin_props());

    // Branch 1 (key = 1): [u16, f32]
    let br1_a = add_elem(&mut b, "br1A", DfdlSimpleType::UnsignedShort, 1, Some(1), base_bin_props());
    let br1_b = add_elem(&mut b, "br1B", DfdlSimpleType::Float, 1, Some(1), base_bin_props());
    let br1_seq = b
        .add_term_with_props(
            QName::local("br1"),
            TermKind::Sequence(CompiledSequence {
                members: vec![br1_a, br1_b],
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("1")),
                ..base_bin_props()
            },
        )
        .unwrap();

    // Branch 2 (key = 2): [u8]
    let mut br2_props = base_bin_props();
    br2_props.choice_branch_key = Some(String::from("2"));
    let br2 = add_elem(&mut b, "br2", DfdlSimpleType::UnsignedByte, 1, Some(1), br2_props);

    let choice_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![br1_seq, br2],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ ../msgType }")),
                choice_dispatch_key_ast: crate::expr::parse_expr("../msgType").ok().map(alloc::boxed::Box::new),
                ..base_bin_props()
            },
        )
        .unwrap();
    let root_seq = b
        .add_term_with_props(
            QName::local("rootSeq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![tag_id, choice_id],
            }),
            base_bin_props(),
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(root_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    let plan = ValidatorPlan::compile(&schema).expect("tagged choice plan");
    assert_eq!(plan.slot_count(), 1, "msgType tag must be retained in ValueSlotId(0)");
    assert!(matches!(
        &plan.ops()[0],
        ValidatorOp::CheckScalar(sc) if sc.retain_slot.is_some()
    ));

    let mut v = PortableValidator::new(plan, ValidatorConfig::default());
    assert!(v.validate(&[1, 0, 5, 0x3F, 0x80, 0, 0]).is_valid);
    assert!(v.validate(&[2, 99]).is_valid);
    let unk = v.validate(&[9, 0]);
    assert!(!unk.is_valid);
    assert_eq!(
        unk.processing_error.unwrap().kind,
        ProcessingFailureKind::NoMatchingChoiceBranch
    );

    // Unsupported schema returns CapabilityReport instead of silently skipping features.
    let mut b_bad = SchemaBuilder::new();
    let delim_props = ResolvedProperties {
        length_kind: LengthKind::Delimited,
        representation: Representation::Text,
        ..Default::default()
    };
    let d_el = add_elem(&mut b_bad, "d", DfdlSimpleType::String, 1, Some(1), delim_props.clone());
    let d_seq = b_bad
        .add_term_with_props(
            QName::local("s"),
            TermKind::Sequence(CompiledSequence {
                members: vec![d_el],
            }),
            delim_props,
        )
        .unwrap();
    let d_root = b_bad
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(d_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b_bad.set_root(d_root);
    let bad_schema = b_bad.build_semantic().unwrap();
    let cap_err = ValidatorPlan::compile(&bad_schema).unwrap_err();
    assert_eq!(cap_err.status, CapabilityStatus::Unsupported);
    assert!(cap_err
        .reasons
        .iter()
        .any(|r| matches!(r.reason, UnsupportedReason::UnsupportedLengthKind(LengthKind::Delimited))));
}

#[test]
fn test_parser_engine_and_portable_validator_shared_choice_dispatch_parity() {
    let mut b = SchemaBuilder::new();
    let msg_type_id = add_elem(
        &mut b,
        "msgType",
        DfdlSimpleType::UnsignedByte,
        1,
        Some(1),
        base_bin_props(),
    );
    let mut br1_props = base_bin_props();
    br1_props.choice_branch_key = Some(String::from("1"));
    let br1 = add_elem(&mut b, "alpha", DfdlSimpleType::UnsignedShort, 1, Some(1), br1_props);

    let mut br2_props = base_bin_props();
    br2_props.choice_branch_key = Some(String::from("2"));
    let br2 = add_elem(&mut b, "beta", DfdlSimpleType::UnsignedInt, 1, Some(1), br2_props);

    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![br1, br2],
            }),
            ResolvedProperties {
                // Directly exercises `InfosetBuilderView` inside `ParserEngine::parse_choice_term`.
                choice_dispatch_key: Some(String::from("{ xs:string(./msgType) }")),
                choice_dispatch_key_ast: crate::expr::parse_expr("xs:string(./msgType)")
                    .ok()
                    .map(alloc::boxed::Box::new),
                ..base_bin_props()
            },
        )
        .unwrap();
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![msg_type_id, ch_id],
            }),
            base_bin_props(),
        )
        .unwrap();
    let root_id = b
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            base_bin_props(),
        )
        .unwrap();
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    let plan = ValidatorPlan::compile(&schema).expect("plan");
    let mut validator = PortableValidator::new(plan, ValidatorConfig::default());

    for (payload, expected_ok) in [
        (&[1u8, 0x12, 0x34][..], true),
        (&[2u8, 0, 0, 0, 99][..], true),
        (&[9u8, 0][..], false),
        (&[1u8, 0x12][..], false),
    ] {
        let val_out = validator.validate(payload);
        let (parser_ok, _, _) = parse_with_reference(&schema, payload);
        assert_eq!(val_out.is_valid, expected_ok, "payload {:?}", payload);
        assert_eq!(parser_ok, expected_ok, "parser mismatch on payload {:?}", payload);
    }
}
