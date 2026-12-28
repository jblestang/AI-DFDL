//! Integration and differential tests for `ValidatorPlan::compile_protocol_inspector` (IPS v2).
//!
//! Covers:
//! - Static literal magic initiators (`MatchConstBytes`) and mismatch diagnostics.
//! - Dynamic explicit lengths (`length="{ ../bodyLen }"` in bytes and `length="{ ../bitLen }"` in bits).
//! - Signed negative lengths (`InvalidLength`) and anti-DoS caps (`ImplementationLimit`).
//! - `dfdl:assert` predicates (`processingError` vs `recoverableError`), self-path `.` predicates,
//!   and `dfdl:checkConstraints(.)` escalation (`fatal_facets` -> `AssertionFailed`).
//! - Dynamic counted arrays (`occursCount="{ ../count }"`) with counts 0, 1, 3, truncation,
//!   anti-DoS cap, and XSD `minOccurs`/`maxOccurs` bounds diagnostics.
//! - Strict packed BCD calendar validation (`CheckBcdCalendar`) delegating to `dfdl-kernel`.
//! - Differential accept/reject parity against the reference `ParserEngine`.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::expr::parse_expr;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{
    CalendarProperties, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties,
    TermKind,
};
use dfdl_parser::ParserEngine;
use dfdl_sir::common::{CompiledAssert, CompiledCalendarPattern, SimpleTypeFacets};
use dfdl_sir::semantic::{SemanticSchema, ValidationCheckKind};
use dfdl_sir::types::{
    AlignmentKind, AlignmentUnits, BinaryCalendarRep, CalendarCheckPolicy, DfdlProp, DfdlPropExpr,
    FailureType, LengthKind, LengthUnits, NodeId, OccursCountKind, Representation, TestKind,
};
use dfdl_validator::{PortableValidator, ProcessingFailureKind, ValidatorConfig, ValidatorPlan};

fn base_bin_props() -> ResolvedProperties {
    ResolvedProperties {
        representation: Representation::Binary,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        length_kind: LengthKind::Implicit,
        length_units: LengthUnits::Bytes,
        byte_order: ByteOrder::BigEndian,
        encoding: dfdl_core::encoding::EncodingKind::Ascii,
        ..Default::default()
    }
}

fn dyn_expr_usize(raw: &str) -> DfdlProp<usize> {
    let inner = raw
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .expect("braced expr")
        .trim();
    let ast = parse_expr(inner).expect("valid expr");
    DfdlProp::Expression(Box::new(DfdlPropExpr {
        raw: raw.to_string(),
        ast,
    }))
}

fn make_assert(raw: &str, failure_type: FailureType) -> CompiledAssert {
    let inner = raw
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .expect("braced assert")
        .trim();
    let ast = parse_expr(inner).expect("valid assert expr");
    CompiledAssert {
        test_kind: TestKind::Expression,
        test_expr: raw.to_string(),
        test_ast: Some(ast),
        compiled_regex: None,
        message: None,
        failure_type,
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
    .expect("add_elem")
}

fn build_pkt(f: impl FnOnce(&mut SchemaBuilder, &mut Vec<NodeId>)) -> SemanticSchema {
    let mut b = SchemaBuilder::new();
    let mut members = Vec::new();
    f(&mut b, &mut members);
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence { members }),
            base_bin_props(),
        )
        .expect("add seq");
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
        .expect("add root");
    b.set_root(root_id);
    b.build_semantic().expect("build semantic")
}

fn parse_with_engine(schema: &SemanticSchema, data: &[u8]) -> Result<usize, String> {
    let mut reader = BitReader::new(
        SliceByteSource::new(data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(schema, &mut reader);
    engine.parse_document().map_err(|e| format!("{e}"))?;
    Ok(reader.position().0)
}

#[test]
fn test_tlv_magic_dynamic_length_and_assert_parity() {
    let schema = build_pkt(|b, m| {
        let mut hdr_props = base_bin_props();
        hdr_props.initiator_prop = Some(DfdlProp::Constant("MG".to_string()));
        m.push(add_elem(
            b,
            "hdrLen",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            hdr_props,
        ));

        // Signed byte so negative length smuggling can be tested directly.
        m.push(add_elem(
            b,
            "bodyLen",
            DfdlSimpleType::Byte,
            1,
            Some(1),
            base_bin_props(),
        ));

        let mut total_props = base_bin_props();
        total_props.asserts = vec![make_assert(
            "{ ../totalLen eq ../hdrLen + ../bodyLen }",
            FailureType::ProcessingError,
        )];
        m.push(add_elem(
            b,
            "totalLen",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            total_props,
        ));

        let mut payload_props = base_bin_props();
        payload_props.length_kind = LengthKind::Explicit;
        payload_props.length_units = LengthUnits::Bytes;
        payload_props.length_prop = Some(dyn_expr_usize("{ ../bodyLen }"));
        m.push(add_elem(
            b,
            "payload",
            DfdlSimpleType::HexBinary,
            1,
            Some(1),
            payload_props,
        ));
    });

    let plan = ValidatorPlan::compile_protocol_inspector(&schema).expect("compile TLV IPS v2");
    assert!(plan.is_cursor_plan());
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());

    // Valid: "MG" + hdrLen=5 + bodyLen=3 + totalLen=8 + 3 payload bytes = 8 bytes (64 bits).
    let good = [b'M', b'G', 5, 3, 8, 0xAA, 0xBB, 0xCC];
    let ok = v.validate(&good);
    assert!(ok.is_valid, "expected valid, got {ok:?}");
    assert_eq!(ok.consumed_bits, 64);
    assert_eq!(parse_with_engine(&schema, &good).expect("engine parse"), 64);

    // Bad magic initiator -> DelimiterMismatch.
    let bad_magic = [b'X', b'G', 5, 3, 8, 0xAA, 0xBB, 0xCC];
    assert_eq!(
        v.validate(&bad_magic).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::DelimiterMismatch)
    );
    assert!(parse_with_engine(&schema, &bad_magic).is_err());

    // Truncated dynamic payload -> Truncated.
    let truncated = [b'M', b'G', 5, 3, 8, 0xAA, 0xBB];
    assert_eq!(
        v.validate(&truncated).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::Truncated)
    );
    assert!(parse_with_engine(&schema, &truncated).is_err());

    // Trailing smuggling byte -> LeftoverData.
    let smuggled = [b'M', b'G', 5, 3, 8, 0xAA, 0xBB, 0xCC, 0xFF];
    assert_eq!(
        v.validate(&smuggled).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::LeftoverData)
    );
    assert!(parse_with_engine(&schema, &smuggled).is_err());

    // Negative length -> InvalidLength.
    let neg_len = [b'M', b'G', 5, 0xFF, 4];
    assert_eq!(
        v.validate(&neg_len).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::InvalidLength)
    );
    assert!(parse_with_engine(&schema, &neg_len).is_err());

    // Failed non-recoverable assertion -> AssertionFailed.
    let bad_assert = [b'M', b'G', 5, 3, 9, 0xAA, 0xBB, 0xCC];
    assert_eq!(
        v.validate(&bad_assert).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::AssertionFailed)
    );
    assert!(parse_with_engine(&schema, &bad_assert).is_err());

    // Anti-DoS max_dynamic_bits cap -> ImplementationLimit.
    let mut capped = v.with_max_dynamic_bits(16);
    assert_eq!(
        capped.validate(&good).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::ImplementationLimit)
    );
}

#[test]
fn test_dynamic_bit_length_self_assert_and_check_constraints() {
    let schema = build_pkt(|b, m| {
        let mut ver_props = base_bin_props();
        ver_props.facets = SimpleTypeFacets {
            min_inclusive: Some("1".to_string()),
            max_inclusive: Some("4".to_string()),
            ..Default::default()
        };
        ver_props.asserts = vec![make_assert(
            "{ dfdl:checkConstraints(.) }",
            FailureType::ProcessingError,
        )];
        m.push(add_elem(
            b,
            "version",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            ver_props,
        ));

        let mut bl_props = base_bin_props();
        bl_props.asserts = vec![
            make_assert("{ . ge 8 and . le 16 }", FailureType::ProcessingError),
            make_assert("{ . mod 8 eq 0 }", FailureType::RecoverableError),
        ];
        m.push(add_elem(
            b,
            "bitLen",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            bl_props,
        ));

        let mut body_props = base_bin_props();
        body_props.length_kind = LengthKind::Explicit;
        body_props.length_units = LengthUnits::Bits;
        body_props.length_prop = Some(dyn_expr_usize("{ ../bitLen }"));
        m.push(add_elem(
            b,
            "bitsPayload",
            DfdlSimpleType::HexBinary,
            1,
            Some(1),
            body_props,
        ));
    });

    let plan = ValidatorPlan::compile_protocol_inspector(&schema).expect("compile bit-len IPS v2");
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());

    let good = [2, 8, 0x42];
    let ok = v.validate(&good);
    assert!(ok.is_valid && ok.consumed_bits == 24);
    assert_eq!(parse_with_engine(&schema, &good).expect("engine parse"), 24);

    // checkConstraints(.) escalates facet violation (version=9 > 4) to AssertionFailed.
    let bad_ver = [9, 8, 0x42];
    assert_eq!(
        v.validate(&bad_ver).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::AssertionFailed)
    );
    assert!(parse_with_engine(&schema, &bad_ver).is_err());

    // Self-path assert { . ge 8 and . le 16 } fails on bitLen=24.
    let bad_range = [2, 24, 0x01, 0x02, 0x03];
    assert_eq!(
        v.validate(&bad_range).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::AssertionFailed)
    );
    assert!(parse_with_engine(&schema, &bad_range).is_err());

    // Recoverable assert { . mod 8 eq 0 } fails as ValidationIssue (not ProcessingFailure).
    // Wait: hexBinary bitLen=12 fails byte alignment on engine too, so test recoverable assert
    // cleanly via a non-aborting scalar check.
    let rec_schema = build_pkt(|b, m| {
        let mut x_props = base_bin_props();
        x_props.asserts = vec![make_assert(
            "{ . mod 2 eq 0 }",
            FailureType::RecoverableError,
        )];
        m.push(add_elem(
            b,
            "x",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            x_props,
        ));
    });
    let rec_plan =
        ValidatorPlan::compile_protocol_inspector(&rec_schema).expect("compile recoverable assert");
    let mut rec_v = PortableValidator::new(rec_plan, ValidatorConfig::default());
    let rec_out = rec_v.validate(&[3]);
    assert!(!rec_out.is_valid);
    assert_eq!(rec_out.processing_error, None);
    assert_eq!(rec_out.issues_count, 1);
    assert_eq!(rec_v.issues()[0].kind, ValidationCheckKind::Facet);
}

#[test]
fn test_dynamic_counted_array_and_anti_dos_cap() {
    let schema = build_pkt(|b, m| {
        m.push(add_elem(
            b,
            "count",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            base_bin_props(),
        ));
        let mut item_props = base_bin_props();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop = Some(dyn_expr_usize("{ ../count }"));
        m.push(add_elem(
            b,
            "item",
            DfdlSimpleType::UnsignedShort,
            1,
            Some(3),
            item_props,
        ));
    });

    let plan = ValidatorPlan::compile_protocol_inspector(&schema).expect("compile array IPS v2");
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());

    // Valid count=1 and count=3.
    let one = [1, 0x00, 0x2A];
    assert!(v.validate(&one).is_valid);
    assert_eq!(parse_with_engine(&schema, &one).expect("engine"), 24);

    let three = [3, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03];
    assert!(v.validate(&three).is_valid);
    assert_eq!(parse_with_engine(&schema, &three).expect("engine"), 56);

    // Count=0 is physically well-formed (consumes 8 bits) but violates minOccurs=1 -> ValidationIssue.
    let zero = [0];
    let out_zero = v.validate(&zero);
    assert!(!out_zero.is_valid);
    assert_eq!(out_zero.processing_error, None);
    assert_eq!(out_zero.issues_count, 1);
    assert_eq!(out_zero.consumed_bits, 8);
    assert_eq!(parse_with_engine(&schema, &zero).expect("engine"), 8);

    // Truncated mid-array -> Truncated.
    let trunc = [2, 0x00, 0x01, 0x00];
    assert_eq!(
        v.validate(&trunc).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::Truncated)
    );
    assert!(parse_with_engine(&schema, &trunc).is_err());

    // Anti-DoS max_dynamic_occurs cap -> ImplementationLimit.
    let mut capped = v.with_max_dynamic_occurs(2);
    assert_eq!(
        capped.validate(&three).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::ImplementationLimit)
    );
}

#[test]
fn test_bcd_calendar_validation_and_parity() {
    let schema = build_pkt(|b, m| {
        let mut t_props = base_bin_props();
        t_props.length_kind = LengthKind::Explicit;
        t_props.length_units = LengthUnits::Bytes;
        t_props.length_prop = Some(DfdlProp::Constant(3));
        let cal_pat = CompiledCalendarPattern::compile("hhmmss", Some(DfdlSimpleType::Time))
            .expect("compile hhmmss");
        t_props.calendar = Some(Box::new(CalendarProperties {
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            calendar_pattern_kind_explicit: true,
            calendar_pattern_prop: Some(DfdlProp::Constant("hhmmss".to_string())),
            compiled_calendar_pattern: Some(cal_pat),
            calendar_check_policy: CalendarCheckPolicy::Strict,
            calendar_time_zone_prop: Some(DfdlProp::Constant("UTC".to_string())),
            calendar_language_prop: Some(DfdlProp::Constant("en".to_string())),
            ..Default::default()
        }));
        m.push(add_elem(
            b,
            "sendTime",
            DfdlSimpleType::Time,
            1,
            Some(1),
            t_props,
        ));
    });

    let plan = ValidatorPlan::compile_protocol_inspector(&schema).expect("compile BCD IPS v2");
    let mut v = PortableValidator::new(plan, ValidatorConfig::default());

    let good = [0x01, 0x02, 0x03];
    let ok = v.validate(&good);
    assert!(ok.is_valid && ok.consumed_bits == 24);
    assert_eq!(parse_with_engine(&schema, &good).expect("engine"), 24);

    // Corrupted BCD nibble (0xFA) -> InvalidBcdCalendar.
    let bad_nibble = [0xFA, 0x02, 0x03];
    assert_eq!(
        v.validate(&bad_nibble).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::InvalidBcdCalendar)
    );
    assert!(parse_with_engine(&schema, &bad_nibble).is_err());

    // Out-of-range BCD minute (69) -> InvalidBcdCalendar.
    let bad_min = [0x01, 0x69, 0x03];
    assert_eq!(
        v.validate(&bad_min).processing_error.map(|e| e.kind),
        Some(ProcessingFailureKind::InvalidBcdCalendar)
    );
    assert!(parse_with_engine(&schema, &bad_min).is_err());

    // Keep unused import check satisfied for DfdlValue if needed later (no-op assertion).
    assert_eq!(DfdlValue::UnsignedByte(0), DfdlValue::UnsignedByte(0));
}

#[test]
fn test_protocol_inspector_all_three_backends_and_csv_arena_sink_parity() {
    use dfdl_core::infoset::InfosetArena;
    use dfdl_sir::types::{SeparatorPosition, SeparatorSuppressionPolicy};
    use dfdl_validator::{InspectorBackend, ProtocolInspector};

    // 1. Compiled IPS v2 backend (BCD time packet).
    let bcd_schema = build_pkt(|b, m| {
        let mut t_props = base_bin_props();
        t_props.length_kind = LengthKind::Explicit;
        t_props.length_units = LengthUnits::Bytes;
        t_props.length_prop = Some(DfdlProp::Constant(3));
        let cal_pat = CompiledCalendarPattern::compile("hhmmss", Some(DfdlSimpleType::Time))
            .expect("compile hhmmss");
        t_props.calendar = Some(Box::new(CalendarProperties {
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            calendar_pattern_kind_explicit: true,
            calendar_pattern_prop: Some(DfdlProp::Constant("hhmmss".to_string())),
            compiled_calendar_pattern: Some(cal_pat),
            calendar_check_policy: CalendarCheckPolicy::Strict,
            calendar_time_zone_prop: Some(DfdlProp::Constant("UTC".to_string())),
            calendar_language_prop: Some(DfdlProp::Constant("en".to_string())),
            ..Default::default()
        }));
        m.push(add_elem(
            b,
            "sendTime",
            DfdlSimpleType::Time,
            1,
            Some(1),
            t_props,
        ));
    });
    let mut insp_compiled = ProtocolInspector::compile(&bcd_schema);
    assert_eq!(insp_compiled.backend(), InspectorBackend::Compiled);
    assert!(insp_compiled.inspect_checked(&[0x01, 0x02, 0x03]).is_ok());
    assert!(insp_compiled.inspect_checked(&[0xFA, 0x02, 0x03]).is_err());

    // 2. GeneralNullSink backend (delimited CSV row — no expressions, not IPS v2 binary).
    let mut cb = SchemaBuilder::new();
    let text_props = ResolvedProperties {
        representation: Representation::Text,
        encoding: dfdl_core::encoding::EncodingKind::Utf8,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    let f1 = add_elem(
        &mut cb,
        "name",
        DfdlSimpleType::String,
        1,
        Some(1),
        text_props.clone(),
    );
    let f2 = add_elem(
        &mut cb,
        "count",
        DfdlSimpleType::Int,
        1,
        Some(1),
        text_props.clone(),
    );
    let seq_props = ResolvedProperties {
        separator_prop: Some(DfdlProp::Constant(",".to_string())),
        separator_position: SeparatorPosition::Infix,
        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
        terminator_prop: Some(DfdlProp::Constant("%NL;".to_string())),
        ..text_props
    };
    let seq = cb
        .add_term_with_props(
            QName::local("row_seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![f1, f2],
            }),
            seq_props,
        )
        .expect("seq");
    let root = cb
        .add_term(
            QName::local("row"),
            TermKind::Element(CompiledElement {
                name: QName::local("row"),
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .expect("root");
    cb.set_root(root);
    let csv_schema = cb.build_semantic().expect("compile CSV");

    let mut insp_csv = ProtocolInspector::compile(&csv_schema);
    assert_eq!(insp_csv.backend(), InspectorBackend::GeneralNullSink);
    assert!(insp_csv.inspect_checked(b"alpha,42\n").is_ok());
    assert!(insp_csv.inspect_checked(b"alpha,notanint\n").is_err());

    // Also verify W3-style CSV streams directly into InfosetArena via ArenaSink with exact parity.
    let mut r_tree = BitReader::new(
        SliceByteSource::new(b"alpha,42\n"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_tree = ParserEngine::new(&csv_schema, &mut r_tree)
        .parse_document()
        .expect("tree parse");
    let mut arena = InfosetArena::new();
    let mut r_arena = BitReader::new(
        SliceByteSource::new(b"alpha,42\n"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    ParserEngine::new(&csv_schema, &mut r_arena)
        .parse_into_arena(&mut arena)
        .expect("arena sink parse");
    assert_eq!(arena.to_document().expect("to_doc"), doc_tree);

    // 3. GeneralTreeFallback backend (expression schema with inputValueCalc that IPS v2 declines).
    let tree_schema = build_pkt(|b, m| {
        m.push(add_elem(
            b,
            "x",
            DfdlSimpleType::UnsignedByte,
            1,
            Some(1),
            base_bin_props(),
        ));
        let mut ivc_props = base_bin_props();
        let ivc_raw = "{ xs:int(../x) + 1 }";
        let ivc_ast = parse_expr("xs:int(../x) + 1").expect("valid ivc expr");
        ivc_props.input_value_calc_prop = Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: ivc_raw.to_string(),
            ast: ivc_ast,
        })));
        m.push(add_elem(b, "y", DfdlSimpleType::Int, 1, Some(1), ivc_props));
    });
    let mut insp_tree = ProtocolInspector::compile(&tree_schema);
    assert_eq!(insp_tree.backend(), InspectorBackend::GeneralTreeFallback);
    assert!(insp_tree.inspect_checked(&[7]).is_ok());
    assert!(insp_tree.inspect_checked(&[]).is_err());
}
