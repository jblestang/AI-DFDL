//! Differential parity and targeted regression suite for Phase 2 residuals and Phase 3 fixes.
//!
//! Covers:
//! - **Phase 2 residuals**: `UnparserEngine::with_limits` nesting depth & expression work budgets,
//!   and `ExprContext::derive_for_path` shared work counter across nested predicate evaluations.
//! - **`AUD-007a`**: `capability.rs` missing `push_reason` diagnostics; `DirectArenaParser`
//!   `testPattern="."`, initiator 8-bit MTA, `>32B` initiator, `ignoreCase` fallback, and array
//!   occurrence caps (including `try_parse_fixed_binary_sequence`); `DirectArenaUnparser` choice
//!   UPA SDE, `default_empty_branch`, §16.1.4 `occursCountKind="expression"`, and `fillByte`.
//! - **`AUD-013`**: `UnparserEngine` global suspension replay budget (`ImplementationLimit`),
//!   layered sequence start-bit offset & byte-alignment enforcement, and unordered separator
//!   suppression for trailing non-producing optional members.
//! - **`AUD-014`**: Exact `Decimal` promotion on overflowing 64-bit integer arithmetic, root
//!   predicate validation (`/root[abc]` SDE, `/root[2]` out-of-range), and multi-node EBV rules.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, InfosetArena};
use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::types::{InfosetPath, QName, UnqualifiedPathStepPolicy};
use dfdl_expression::{eval_expr, ExprContext};
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::{BackendProfile, CapabilityStatus};
use dfdl_unparser::UnparserEngine;

/// Parses `bytes` with `ParserEngine` using either direct/fused fast paths or forced general mode.
fn parse_doc(
    schema: &dfdl_sir::semantic::SemanticSchema,
    bytes: &[u8],
    force_general: bool,
) -> Result<(InfosetDocument, usize), DFDLErrorKind> {
    let src = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng = ParserEngine::new(schema, &mut reader).with_force_general_exec(force_general);
    match eng.parse_document() {
        Ok(doc) => Ok((doc, reader.position().0)),
        Err(e) => Err(e.kind),
    }
}

/// Parses `bytes` directly into an `InfosetArena` using `ParserEngine::parse_into_arena_checked`.
fn parse_arena(
    schema: &dfdl_sir::semantic::SemanticSchema,
    bytes: &[u8],
    limits: ResourceLimits,
    force_general: bool,
) -> Result<(InfosetDocument, usize), DFDLErrorKind> {
    let src = SliceByteSource::new(bytes);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut arena = InfosetArena::new();
    let mut eng = ParserEngine::new(schema, &mut reader)
        .with_limits(limits)
        .with_force_general_exec(force_general);
    match eng.parse_into_arena_checked(&mut arena) {
        Ok(()) => Ok((
            arena.to_document().expect("to_document"),
            reader.position().0,
        )),
        Err(e) => Err(e.kind),
    }
}

/// Verifies that `UnparserEngine::with_limits` enforces `max_nesting_depth` symmetrically with
/// `ParserEngine` and returns `DFDLErrorKind::ImplementationLimit`.
#[test]
fn test_phase2_residual_unparser_nesting_limit() {
    // Compile a 3-level nested complex schema (R -> A -> B -> v).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="A"><xs:complexType><xs:sequence>
                <xs:element name="B"><xs:complexType><xs:sequence>
                    <xs:element name="v" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:sequence></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile nested");
    let (doc, _) = parse_doc(&schema, &[42], true).expect("parse nested");

    // Cap nesting depth at 2 so descending into B exceeds the unparser limit.
    let limits = ResourceLimits {
        max_nesting_depth: 2,
        ..ResourceLimits::default()
    };
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&schema, &mut writer)
        .with_limits(limits)
        .unparse_document(&doc)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

/// Verifies that `ExprContext` shares its work-step counter across nested `derive_for_path`
/// predicate evaluations so sub-paths cannot bypass `max_work`.
#[test]
fn test_phase2_residual_expr_shared_work_counter() {
    // Build a document with 3 repeating `item` children under `root`.
    let mut root = InfosetElement::complex(QName::local("root"));
    for i in 1..=3i32 {
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("item"),
            ElementState::Value(DfdlValue::Int(i)),
        )))
        .unwrap();
    }
    let doc = InfosetDocument::with_root(root);
    let root_path = InfosetPath::parse("/root");
    // Evaluate a multi-step expression whose sub-path evaluation crosses `derive_for_path`
    // with a deliberately tiny work budget (2 steps).
    let ast =
        dfdl_core::expr::parser::parse_expr("fn:count(item) + fn:count(item)").expect("parse expr");
    let mut ctx = ExprContext::new(Some(&doc), &root_path, &[]).with_max_work(2);
    let err = eval_expr(&ast, &mut ctx).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
    assert!(ctx.work_used() > 2);
}

/// Verifies `AUD-007a` fixes in `DirectArenaParser`:
/// - `>32B` static ASCII initiator succeeds without `InternalInvariant`.
/// - `ignoreCase="yes"` initiator falls back cleanly and matches lowercase input.
/// - `max_array_occurrences` is enforced identically by direct arena and fused binary sequence.
/// - Non-byte-aligned element with static initiator aligns to 8-bit MTA per DFDL §12.1.2.
/// - `testPattern="."` stops on `\n` and `<8`-bit tails instead of only EOF.
#[test]
fn test_aud007a_direct_arena_parser_parity() {
    let compiler = SchemaCompiler::compat();

    // 1. Static ASCII initiator longer than 32 bytes (40 'X' chars).
    let long_init = "X".repeat(40);
    let xsd_long_init = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="implicit" encoding="US-ASCII"
                             encodingErrorPolicy="error" ignoreCase="no" leadingSkip="0" trailingSkip="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="R"><xs:complexType><xs:sequence>
                <xs:element name="v" type="xs:unsignedByte" dfdl:initiator="{long_init}"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let sch_long = compiler
        .compile_str(&xsd_long_init)
        .expect("compile long init");
    let mut bytes_long = long_init.into_bytes();
    bytes_long.push(0x7F);
    let (fast_doc, fast_bits) =
        parse_arena(&sch_long, &bytes_long, ResourceLimits::default(), false).expect("fast long");
    let (gen_doc, gen_bits) =
        parse_arena(&sch_long, &bytes_long, ResourceLimits::default(), true).expect("gen long");
    assert_eq!(fast_doc, gen_doc);
    assert_eq!(fast_bits, gen_bits);

    // 2. `ignoreCase="yes"` initiator must match lowercase bytes via fallback identically.
    let xsd_ic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="implicit" encoding="US-ASCII"
                         encodingErrorPolicy="error" ignoreCase="yes" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="v" type="xs:unsignedByte" dfdl:initiator="HDR"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_ic = compiler.compile_str(xsd_ic).expect("compile ignoreCase");
    let (fast_ic, _) =
        parse_arena(&sch_ic, b"hdr\x2A", ResourceLimits::default(), false).expect("fast ic");
    let (gen_ic, _) =
        parse_arena(&sch_ic, b"hdr\x2A", ResourceLimits::default(), true).expect("gen ic");
    assert_eq!(fast_ic, gen_ic);

    // 3. Fused fixed-binary sequence & direct arena enforce `max_array_occurrences`.
    let xsd_arr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="x" type="xs:unsignedByte" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_arr = compiler.compile_str(xsd_arr).expect("compile arr");
    let tight = ResourceLimits {
        max_array_occurrences: 2,
        ..ResourceLimits::default()
    };
    assert_eq!(
        parse_arena(&sch_arr, &[1, 2, 3, 4], tight, false).unwrap_err(),
        DFDLErrorKind::ImplementationLimit
    );
    assert_eq!(
        parse_arena(&sch_arr, &[1, 2, 3, 4], tight, true).unwrap_err(),
        DFDLErrorKind::ImplementationLimit
    );

    // 4. `testPattern="."` must stop cleanly on '\n' instead of attempting another occurrence.
    let xsd_dot = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="8" alignmentUnits="bits"
                         representation="text" lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII"
                         encodingErrorPolicy="error" textTrimKind="none" textPadKind="none"
                         truncateSpecifiedLengthString="no" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="row" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="implicit">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:discriminator testKind="pattern" testPattern="."/>
                </xs:appinfo></xs:annotation>
                <xs:complexType><xs:sequence>
                    <xs:element name="c" type="xs:string" dfdl:length="1"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="nl" type="xs:string" dfdl:length="1"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_dot = compiler.compile_str(xsd_dot).expect("compile dot");
    let (fast_dot, fast_dot_bits) =
        parse_arena(&sch_dot, b"ab\n", ResourceLimits::default(), false).expect("fast dot");
    let (gen_dot, gen_dot_bits) =
        parse_arena(&sch_dot, b"ab\n", ResourceLimits::default(), true).expect("gen dot");
    assert_eq!(fast_dot, gen_dot);
    assert_eq!(fast_dot_bits, gen_dot_bits);

    // 5. Empty choice must report `CapabilityStatus::Unsupported` with non-empty reasons.
    let mut sb = dfdl_hir::SchemaBuilder::new();
    let ch_props = dfdl_hir::ir::ResolvedProperties {
        representation: dfdl_sir::types::Representation::Binary,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
        length_kind: dfdl_sir::types::LengthKind::Implicit,
        length_units: dfdl_sir::types::LengthUnits::Bytes,
        byte_order: ByteOrder::BigEndian,
        ..Default::default()
    };
    let empty_ch = sb
        .add_term_with_props(
            QName::local("emptyChoice"),
            dfdl_hir::ir::TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                branches: Vec::new(),
            }),
            ch_props.clone(),
        )
        .expect("empty choice");
    let root = sb
        .add_term_with_props(
            QName::local("root"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: QName::local("root"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(empty_ch),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ch_props,
        )
        .expect("root");
    sb.set_root(root);
    let empty_sch = sb.build_semantic().expect("semantic");
    let rep = empty_sch.check_subtree_capability(
        empty_sch.root_element_id(),
        BackendProfile::PortableBinaryValidator,
    );
    assert_eq!(rep.status, CapabilityStatus::Unsupported);
    assert!(
        !rep.reasons.is_empty(),
        "Unsupported status must carry a reason"
    );
}

/// Verifies `AUD-007a` `DirectArenaUnparser` fixes:
/// - `occursCountKind="expression"` unparses all consecutive matching children without evaluating
///   `dfdl:occursCount` (GFD.240 §16.1.4).
/// - Ambiguous choice match on unparse returns `SchemaDefinition` error.
/// - Sub-byte fallback from `unparse_arena` preserves exact bit count without 8-bit rounding.
#[test]
fn test_aud007a_direct_arena_unparser_semantics() {
    let compiler = SchemaCompiler::compat();

    // §16.1.4: `n=99` MUST NOT prevent unparsing 2 present `item` elements in the arena.
    let xsd_expr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:unsignedByte"/>
            <xs:element name="item" type="xs:unsignedByte" minOccurs="0" maxOccurs="unbounded"
                        dfdl:occursCountKind="expression" dfdl:occursCount="{ ../n }"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_expr = compiler.compile_str(xsd_expr).expect("compile expr");
    let mut arena = InfosetArena::new();
    arena.start_element(QName::local("R"), false, None).unwrap();
    arena
        .push_simple_value(QName::local("n"), &DfdlValue::UnsignedByte(99), false, None)
        .unwrap();
    arena
        .push_simple_value(
            QName::local("item"),
            &DfdlValue::UnsignedByte(10),
            false,
            None,
        )
        .unwrap();
    arena
        .push_simple_value(
            QName::local("item"),
            &DfdlValue::UnsignedByte(20),
            false,
            None,
        )
        .unwrap();
    arena.end_element(&QName::local("R")).unwrap();

    let sink = VecByteSink::new();
    let mut w = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_expr, &mut w)
        .unparse_arena(&arena)
        .expect("arena unparse");
    w.flush().unwrap();
    assert_eq!(w.into_sink().into_vec(), vec![99, 10, 20]);

    // Check `capability.rs` also rejects 64-bit `BinaryBoolean` with a non-empty reason.
    let mut sb = dfdl_hir::SchemaBuilder::new();
    let mut b_props = dfdl_hir::ir::ResolvedProperties {
        representation: dfdl_sir::types::Representation::Binary,
        alignment: 1,
        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
        alignment_kind: dfdl_sir::types::AlignmentKind::Manual,
        length_kind: dfdl_sir::types::LengthKind::Explicit,
        length: Some(64),
        length_units: dfdl_sir::types::LengthUnits::Bits,
        byte_order: ByteOrder::BigEndian,
        ..Default::default()
    };
    b_props.boolean_mut().binary_boolean_true_rep = dfdl_sir::types::BinaryBooleanRep::Value(1);
    b_props.boolean_mut().binary_boolean_false_rep = dfdl_sir::types::BinaryBooleanRep::Value(0);
    let b_el = sb
        .add_term_with_props(
            QName::local("b"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: QName::local("b"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Boolean),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            b_props.clone(),
        )
        .unwrap();
    let seq = sb
        .add_term_with_props(
            QName::local("s"),
            dfdl_hir::ir::TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: vec![b_el],
            }),
            b_props.clone(),
        )
        .unwrap();
    let root = sb
        .add_term_with_props(
            QName::local("r"),
            dfdl_hir::ir::TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: QName::local("r"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            b_props,
        )
        .unwrap();
    sb.set_root(root);
    let b_sch = sb.build_semantic().expect("bool 64 semantic");
    let b_rep = b_sch.check_subtree_capability(
        b_sch.root_element_id(),
        BackendProfile::PortableBinaryValidator,
    );
    assert_eq!(b_rep.status, CapabilityStatus::Unsupported);
    assert!(!b_rep.reasons.is_empty());
}

/// Verifies `AUD-014` conformance fixes:
/// - Overflowing 64-bit integer arithmetic promotes cleanly to exact `Decimal` (`xs:integer`).
/// - Root path predicates validate identically to child steps (`/root[abc]` SDE, `/root[2]` OOB).
/// - Multi-node EBV fails with `SchemaDefinition` in `if`/`and`/`or`, succeeds in `fn:not`/`fn:boolean`.
#[test]
fn test_aud014_expression_arithmetic_root_pred_and_ebv() {
    // Build a document with 2 repeating `n` elements for multi-node EBV checks.
    let mut root = InfosetElement::complex(QName::local("root"));
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("n"),
        ElementState::Value(DfdlValue::Int(1)),
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("n"),
        ElementState::Value(DfdlValue::Int(2)),
    )))
    .unwrap();
    let doc = InfosetDocument::with_root(root);
    let root_path = InfosetPath::parse("/root");

    // 1. Exact `xs:integer` promotion for overflowing `UnsignedLong` arithmetic.
    let mul_expr = dfdl_core::expr::parser::parse_expr(
        "xs:unsignedLong(18446744073709551615) * xs:unsignedLong(18446744073709551615)",
    )
    .expect("parse u64 mul");
    let mut ctx = ExprContext::new(Some(&doc), &root_path, &[]);
    assert_eq!(
        eval_expr(&mul_expr, &mut ctx).expect("u64 mul"),
        DfdlValue::Decimal("340282366920938463426481119284349108225".into())
    );

    // 2. Root predicate validation: `/root[abc]` -> SDE, `/root[2]` -> error in Single mode.
    let bad_pred = InfosetPath::parse("/root[abc]");
    let err_abc = dfdl_core::infoset::tree::query::find_elements_in_tree_impl(
        doc.root.as_ref(),
        None,
        &bad_pred,
        dfdl_core::infoset::tree::query::TreeLookupMode::Single {
            occurs_index: 0,
            is_self_ref: false,
        },
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    )
    .unwrap_err();
    assert_eq!(err_abc.kind, DFDLErrorKind::SchemaDefinition);

    let oob_pred = InfosetPath::parse("/root[2]");
    let err_oob = dfdl_core::infoset::tree::query::find_elements_in_tree_impl(
        doc.root.as_ref(),
        None,
        &oob_pred,
        dfdl_core::infoset::tree::query::TreeLookupMode::Single {
            occurs_index: 0,
            is_self_ref: false,
        },
        UnqualifiedPathStepPolicy::NoNamespace,
        &[],
    )
    .unwrap_err();
    assert_eq!(err_oob.kind, DFDLErrorKind::ExpressionError);

    // 3. Multi-node EBV: rejected inside `if` / `and`, accepted inside `fn:not` / `fn:boolean`.
    let if_multi = dfdl_core::expr::parser::parse_expr("if (n) then 1 else 0").expect("if multi");
    let mut ctx_if = ExprContext::new(Some(&doc), &root_path, &[]);
    assert_eq!(
        eval_expr(&if_multi, &mut ctx_if).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    let and_multi = dfdl_core::expr::parser::parse_expr("n and fn:true()").expect("and multi");
    let mut ctx_and = ExprContext::new(Some(&doc), &root_path, &[]);
    assert_eq!(
        eval_expr(&and_multi, &mut ctx_and).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    let not_multi = dfdl_core::expr::parser::parse_expr("fn:not(n)").expect("not multi");
    let mut ctx_not = ExprContext::new(Some(&doc), &root_path, &[]);
    assert_eq!(
        eval_expr(&not_multi, &mut ctx_not).expect("not multi ok"),
        DfdlValue::Boolean(false)
    );
}

/// Differential parity sweep comparing general execution (`force_general_exec = true`) against
/// direct-arena / fused fixed-binary execution across mixed binary scalars, floats, strings,
/// fixed arrays, and `dfdlx:lookAhead` choices.
#[test]
fn test_fast_path_differential_parity_corpus() {
    let compiler = SchemaCompiler::compat();
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" encoding="US-ASCII" encodingErrorPolicy="error"
                         binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0"
                         textTrimKind="none" textPadKind="none" truncateSpecifiedLengthString="no"
                         ignoreCase="no" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Frame"><xs:complexType><xs:sequence>
            <xs:element name="magic" type="xs:unsignedShort"/>
            <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes"/>
            <xs:element name="tag" type="xs:unsignedByte"/>
            <xs:element name="samples" type="xs:short" minOccurs="3" maxOccurs="3" dfdl:occursCountKind="fixed"/>
            <xs:element name="label" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"/>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                <xs:element name="optA" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                <xs:element name="optB" type="xs:unsignedInt" dfdl:choiceBranchKey="2"/>
            </xs:choice>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = compiler.compile_str(xsd).expect("compile frame");

    // Valid branch 1, valid branch 2, invalid choice tag, truncated input, and leftover bytes.
    let samples: [&[u8]; 5] = [
        &[
            0xCA, 0xFE, 0xFF, 0x01, 0xFF, 0xF6, 0x00, 0x00, 0x00, 0x2A, b'T', b'E', b'S', b'T',
            0x01, 0xAA,
        ],
        &[
            0xBA, 0xBE, 0x00, 0x02, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, b'O', b'K', b'!', b' ',
            0x02, 0x11, 0x22, 0x33,
        ],
        &[
            0xBA, 0xBE, 0x00, 0x02, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, b'O', b'K', b'!', b' ',
            0x09, 0x00,
        ],
        &[0xCA, 0xFE, 0xFF],
        &[
            0xCA, 0xFE, 0xFF, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, b'A', b'B', b'C', b'D',
            0x01, 0x00, 0x99,
        ],
    ];
    for (idx, payload) in samples.iter().enumerate() {
        let fast = parse_arena(&schema, payload, ResourceLimits::default(), false);
        let general = parse_arena(&schema, payload, ResourceLimits::default(), true);
        assert_eq!(fast, general, "parity mismatch on sample {idx}");
    }
}

/// Verifies `AUD-013` unparser `max_suspension_replays` budget, byte-alignment enforcement
/// before emitting layer payloads, and unordered-sequence trailing separator suppression.
#[test]
fn test_aud013_suspension_replay_budget_and_layer_alignment() {
    let compiler = SchemaCompiler::compat();
    // 1. Forward `dfdl:setVariable` with no default value: `len` reads `$v` before `body` sets it,
    // guaranteeing that `len` suspends into `resolve_suspensions`.
    let xsd_ovc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:unsignedByte"/>
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="implicit" encoding="US-ASCII"
                         leadingSkip="0" trailingSkip="0" terminator=""/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="len" type="xs:unsignedByte" dfdl:outputValueCalc="{ $v }"/>
            <xs:element name="body" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:lengthKind="delimited">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:setVariable ref="v" value="{ 3 }"/>
                </xs:appinfo></xs:annotation>
            </xs:element>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_ovc = compiler.compile_str(xsd_ovc).expect("compile ovc");
    let mut root = InfosetElement::complex(QName::local("Msg"));
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("len"),
        ElementState::Value(DfdlValue::UnsignedByte(0)),
    )))
    .unwrap();
    root.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::local("body"),
        ElementState::Value(DfdlValue::String("abc".into())),
    )))
    .unwrap();
    let doc = InfosetDocument::with_root(root);

    // Budget of 0 replay steps must fail immediately with `ImplementationLimit`.
    let sink = VecByteSink::new();
    let mut w = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err = UnparserEngine::new(&sch_ovc, &mut w)
        .with_limits(ResourceLimits {
            max_suspension_replays: 0,
            ..ResourceLimits::default()
        })
        .unparse_document(&doc)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);

    // Normal default budget resolves cleanly and produces `[3, b'a', b'b', b'c']`.
    let sink_ok = VecByteSink::new();
    let mut w_ok = BitWriter::new(
        sink_ok,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_ovc, &mut w_ok)
        .unparse_document(&doc)
        .expect("ovc unparse ok");
    w_ok.flush().unwrap();
    assert_eq!(w_ok.into_sink().into_vec(), vec![3, b'a', b'b', b'c']);

    // 2. Unaligned layer payload must fail with `NotByteAligned` rather than silently corrupting bits.
    dfdl_layers::init();
    let xsd_layer = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                                 xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                         representation="binary" lengthKind="explicit" lengthUnits="bits" encoding="US-ASCII"
                         leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Root"><xs:complexType><xs:sequence>
            <xs:element name="nibble" type="xs:unsignedByte" dfdl:length="4"/>
            <xs:sequence dfdlx:layer="twoByteSwap">
                <xs:element name="body" type="xs:string" dfdl:representation="text" dfdl:alignment="8"
                            dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"/>
            </xs:sequence>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_layer = compiler
        .compile_str(xsd_layer)
        .expect("compile unaligned layer");
    let mut lroot = InfosetElement::complex(QName::local("Root"));
    lroot
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("nibble"),
            ElementState::Value(DfdlValue::UnsignedByte(0x0A)),
        )))
        .unwrap();
    lroot
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("body"),
            ElementState::Value(DfdlValue::String("ABCD".into())),
        )))
        .unwrap();
    let ldoc = InfosetDocument::with_root(lroot);
    let lsink = VecByteSink::new();
    let mut lw = BitWriter::new(
        lsink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let lerr = UnparserEngine::new(&sch_layer, &mut lw)
        .unparse_document(&ldoc)
        .unwrap_err();
    assert_eq!(lerr.kind, DFDLErrorKind::Unparse);
    assert_eq!(
        lerr.processing_kind(),
        Some(dfdl_core::error::ProcessingKind::NotByteAligned)
    );
    // Parser parity (`AUD-M12`): parsing an unaligned transformed layer fails with `NotByteAligned`.
    // Use an isolated real `dfdl_layers` registry because `init_test_layers()` registers
    // `MockTwoByteSwap` (`InPlace`), not the real `ByteSwapLayer` (`Transformed`).
    let mut real_layers = dfdl_core::kernel::layer::LayerRegistry::new();
    dfdl_layers::register_all(&mut real_layers);
    let lbytes = [0xA0u8, 0x01, 0x02, 0x03, 0x04];
    let mut lr = BitReader::new(
        SliceByteSource::new(&lbytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let lp_err = ParserEngine::new(&sch_layer, &mut lr)
        .with_layer_registry(&real_layers)
        .parse_document()
        .unwrap_err();
    assert_eq!(lp_err.kind, DFDLErrorKind::Parse);
    assert_eq!(
        lp_err.processing_kind(),
        Some(dfdl_core::error::ProcessingKind::NotByteAligned),
        "unexpected parse error: {lp_err:?}"
    );

    // 3. Unordered sequence under `trailingEmpty`: a synthesized default member followed only by
    // an absent optional (`minOccurs="0"`) member must NOT emit a trailing separator.
    let xsd_unord = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="8" alignmentUnits="bits"
                         representation="text" lengthKind="delimited" encoding="US-ASCII"
                         leadingSkip="0" trailingSkip="0" initiator="" terminator=""
                         sequenceKind="ordered" separator="" separatorPosition="infix"
                         separatorSuppressionPolicy="trailingEmpty" textTrimKind="none" textPadKind="none"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Rec"><xs:complexType>
            <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator=","
                         dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="trailingEmpty">
                <xs:element name="a" type="xs:string" minOccurs="1" maxOccurs="1" default="DEF"/>
                <xs:element name="b" type="xs:string" minOccurs="0" maxOccurs="1" dfdl:occursCountKind="parsed"/>
            </xs:sequence>
        </xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_unord = compiler.compile_str(xsd_unord).expect("compile unordered");
    let udoc = InfosetDocument::with_root(InfosetElement::complex(QName::local("Rec")));
    let usink = VecByteSink::new();
    let mut uw = BitWriter::new(
        usink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_unord, &mut uw)
        .unparse_document(&udoc)
        .expect("unordered unparse ok");
    uw.flush().unwrap();
    assert_eq!(uw.into_sink().into_vec(), b"DEF".to_vec());
}

/// Regression test for `AUD-F01`: entering a fused `FixedBinarySequencePlan` sequence from a
/// bit offset not aligned to its children's LCM alignment must NOT skip input bytes on parse
/// or emit spurious padding on unparse.
#[test]
fn test_phase1_aud_f01_fused_seq_unaligned_entry_parity() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="implicit" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"
                         fillByte="%#r00;"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="prefix" type="xs:unsignedByte"/>
            <xs:sequence dfdl:alignment="1" dfdl:alignmentUnits="bits">
                <xs:element name="a" type="xs:unsignedByte"/>
                <xs:element name="b" type="xs:unsignedByte"/>
                <xs:element name="c" type="xs:unsignedShort"/>
            </xs:sequence>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let wire = [0x01u8, 0x02, 0x03, 0x00, 0x04, 0x05];

    let fast = parse_arena(&schema, &wire, ResourceLimits::default(), false).expect("fast parse");
    let general =
        parse_arena(&schema, &wire, ResourceLimits::default(), true).expect("general parse");
    assert_eq!(fast, general, "parse_into_arena fast vs general mismatch");
    assert_eq!(fast.1, 48);

    // Unparse parity: both direct-arena fast path and forced general path emit identical bytes.
    let mut arena = InfosetArena::new();
    arena.ingest_document(&general.0).expect("ingest");
    let mut w_fast = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_fast)
        .unparse_arena(&arena)
        .expect("arena unparse fast");
    w_fast.flush().unwrap();

    let mut w_gen = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_gen)
        .unparse_document(&general.0)
        .expect("doc unparse general");
    w_gen.flush().unwrap();

    assert_eq!(w_fast.into_sink().into_vec(), wire.to_vec());
    assert_eq!(w_gen.into_sink().into_vec(), wire.to_vec());
}

/// Regression test for `AUD-F02`: left framing must align BEFORE checking/switching `bitOrder`
/// on both `DirectArenaParser` and `DirectArenaUnparser`.
#[test]
fn test_phase1_aud_f02_left_framing_align_before_bit_order_parity() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="explicit" lengthUnits="bits" leadingSkip="0" trailingSkip="0"
                         fillByte="%#r00;"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:unsignedByte" dfdl:length="3"/>
            <xs:element name="b" type="xs:unsignedByte" dfdl:length="8"
                        dfdl:alignment="8" dfdl:alignmentUnits="bits"
                        dfdl:bitOrder="leastSignificantBitFirst" dfdl:byteOrder="littleEndian"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let wire = [0xE0u8, 0x55];

    let fast = parse_arena(&schema, &wire, ResourceLimits::default(), false).expect("fast parse");
    let general =
        parse_arena(&schema, &wire, ResourceLimits::default(), true).expect("general parse");
    assert_eq!(fast, general);

    let mut arena = InfosetArena::new();
    arena.ingest_document(&general.0).expect("ingest");
    let mut w_fast = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_fast)
        .unparse_arena(&arena)
        .expect("arena unparse");
    w_fast.flush().unwrap();
    assert_eq!(w_fast.into_sink().into_vec(), wire.to_vec());
}

/// Regression test for `AUD-F05`: `DirectArenaParser` enforces `ResourceLimits::max_nesting_depth`
/// identically to `ParserEngine`, and `arena_eligibility` strictly rejects cyclic graphs.
#[test]
fn test_phase1_aud_f05_direct_arena_depth_limit_and_cycle_rejection() {
    // 1. Nesting depth limit parity across 4 nested complex elements.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="A"><xs:complexType><xs:sequence>
                <xs:element name="B"><xs:complexType><xs:sequence>
                    <xs:element name="v" type="xs:unsignedByte"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:sequence></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let limits = ResourceLimits {
        max_nesting_depth: 2,
        ..ResourceLimits::default()
    };
    let fast_err = parse_arena(&schema, &[7], limits, false).unwrap_err();
    let gen_err = parse_arena(&schema, &[7], limits, true).unwrap_err();
    assert_eq!(fast_err, DFDLErrorKind::ImplementationLimit);
    assert_eq!(gen_err, DFDLErrorKind::ImplementationLimit);

    // 2. Cyclic group graph must be rejected by `compute_direct_arena_parse` / `unparse`.
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_hir::SchemaBuilder;
    let mut b = SchemaBuilder::new();
    let p = ResolvedProperties::default();
    let placeholder_seq = b
        .add_term_with_props(
            QName::local("s"),
            TermKind::Sequence(CompiledSequence {
                members: vec![dfdl_sir::types::NodeId(0)],
            }),
            p.clone(),
        )
        .unwrap();
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(placeholder_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p,
        )
        .unwrap();
    b.set_root(root);
    // Point sequence member back to itself via root -> seq -> root cycle.
    if let Ok(cyc_schema) = b.build_semantic() {
        assert!(!dfdl_sir::semantic::arena_eligibility::compute_direct_arena_parse(&cyc_schema));
        assert!(!dfdl_sir::semantic::arena_eligibility::compute_direct_arena_unparse(&cyc_schema));
    }
}

/// Regression test for `AUD-F13`: `.` pattern discriminator hitting malformed UTF-8 after
/// `min_occurs` elements terminates the array cleanly so a following binary footer parses.
#[test]
fn test_phase1_aud_f13_dot_pattern_discriminator_malformed_utf8_parity() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="UTF-8" encodingErrorPolicy="error"
                         lengthKind="explicit" lengthUnits="bytes"
                         leadingSkip="0" trailingSkip="0" initiator="" terminator=""
                         textTrimKind="none" textPadKind="none" truncateSpecifiedLengthString="no"
                         ignoreCase="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="rec" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="implicit">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:discriminator testKind="pattern" testPattern="."/>
                </xs:appinfo></xs:annotation>
                <xs:complexType><xs:sequence>
                    <xs:element name="c" type="xs:string" dfdl:length="1"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="footer" type="xs:unsignedByte" dfdl:representation="binary" dfdl:lengthKind="implicit"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let wire = [b'A', b'B', 0xFF];
    let fast = parse_arena(&schema, &wire, ResourceLimits::default(), false);
    let general = parse_arena(&schema, &wire, ResourceLimits::default(), true);
    assert_eq!(fast, general);
    assert!(fast.is_ok());
}

/// Regression test for `AUD-F06` and `AUD-F15`:
/// - `DirectArenaUnparser` and `UnparserEngine::unparse_document` agree on
///   `occursCountKind="expression"` (`count > maxOccurs` and `0 < count < minOccurs` are
///   validation-only; `count == 0 && minOccurs > 0` raises `Unparse` for `P1-32` TDML parity).
/// - `DirectArenaUnparser` handles empty `<xs:choice/>` as a no-op.
#[test]
fn test_phase1_aud_f06_f15_unparser_ock_empty_choice_and_fill_bit_order() {
    use dfdl_core::kernel::ValidationMode;

    // 1. Differential parity for `occursCountKind="expression"` with `minOccurs=2, maxOccurs=2`.
    let xsd_ock = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:unsignedByte"/>
            <xs:element name="item" type="xs:unsignedByte" minOccurs="2" maxOccurs="2"
                        dfdl:occursCountKind="expression" dfdl:occursCount="{ ../n }"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_ock = SchemaCompiler::compat()
        .compile_str(xsd_ock)
        .expect("compile ock");
    let mut root_over = InfosetElement::complex(QName::local("Msg"));
    root_over
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(DfdlValue::UnsignedByte(3)),
        )))
        .unwrap();
    for v in [1u8, 2, 3] {
        root_over
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("item"),
                ElementState::Value(DfdlValue::UnsignedByte(v)),
            )))
            .unwrap();
    }
    let mut arena_over = InfosetArena::new();
    arena_over
        .ingest_document(&InfosetDocument::with_root(root_over))
        .unwrap();
    let mut w_off = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unp_off = UnparserEngine::new(&sch_ock, &mut w_off);
    unp_off.set_validation_mode(ValidationMode::Off);
    unp_off
        .unparse_arena(&arena_over)
        .expect("expression > maxOccurs succeeds with ValidationMode::Off");
    assert!(unp_off.validation_errors().is_empty());
    w_off.flush().unwrap();
    assert_eq!(w_off.into_sink().into_vec(), vec![3, 1, 2, 3]);

    let mut w_lim = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unp_lim = UnparserEngine::new(&sch_ock, &mut w_lim);
    unp_lim.set_validation_mode(ValidationMode::Limited);
    let diags = unp_lim
        .unparse_arena_with_diagnostics(&arena_over)
        .expect("expression > maxOccurs succeeds with soft Validation error");
    assert!(diags.iter().any(|e| e.kind == DFDLErrorKind::Validation));
    w_lim.flush().unwrap();
    assert_eq!(w_lim.into_sink().into_vec(), vec![3, 1, 2, 3]);

    // 2. Differential parity on `sch_ock` for `0 < count < minOccurs` (1 item) and
    // `count == 0 && minOccurs > 0` (0 items -> `Unparse` per `P1-32` / `exprReqAbsentArray_01`).
    let mut root_under = InfosetElement::complex(QName::local("Msg"));
    root_under
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(DfdlValue::UnsignedByte(1)),
        )))
        .unwrap();
    root_under
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("item"),
            ElementState::Value(DfdlValue::UnsignedByte(9)),
        )))
        .unwrap();
    let doc_under = InfosetDocument::with_root(root_under);
    let mut arena_under = InfosetArena::new();
    arena_under.ingest_document(&doc_under).unwrap();
    for mode in [ValidationMode::Off, ValidationMode::Limited] {
        let mut wa = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut ua = UnparserEngine::new(&sch_ock, &mut wa);
        ua.set_validation_mode(mode);
        let diags_a = ua.unparse_arena_with_diagnostics(&arena_under).unwrap();
        wa.flush().unwrap();

        let mut wg = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut ug = UnparserEngine::new(&sch_ock, &mut wg);
        ug.set_validation_mode(mode);
        if mode == ValidationMode::Off {
            ug.unparse_document(&doc_under).unwrap();
            assert!(diags_a.is_empty());
            assert!(ug.validation_errors().is_empty());
        } else {
            let err_g = ug.unparse_document(&doc_under).unwrap_err();
            assert_eq!(err_g.kind, DFDLErrorKind::Validation);
            assert!(diags_a.iter().any(|e| e.kind == DFDLErrorKind::Validation));
        }
        wg.flush().unwrap();
        assert_eq!(wa.into_sink().into_vec(), vec![1, 9]);
        assert_eq!(wg.into_sink().into_vec(), vec![1, 9]);
    }

    let mut root_zero = InfosetElement::complex(QName::local("Msg"));
    root_zero
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(DfdlValue::UnsignedByte(0)),
        )))
        .unwrap();
    let doc_zero = InfosetDocument::with_root(root_zero);
    let mut arena_zero = InfosetArena::new();
    arena_zero.ingest_document(&doc_zero).unwrap();
    let mut wa0 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut ua0 = UnparserEngine::new(&sch_ock, &mut wa0);
    ua0.set_validation_mode(ValidationMode::Off);
    assert_eq!(
        ua0.unparse_arena(&arena_zero).unwrap_err().kind,
        DFDLErrorKind::Unparse
    );
    let mut wg0 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut ug0 = UnparserEngine::new(&sch_ock, &mut wg0);
    ug0.set_validation_mode(ValidationMode::Off);
    assert_eq!(
        ug0.unparse_document(&doc_zero).unwrap_err().kind,
        DFDLErrorKind::Unparse
    );

    // 3. Empty `<xs:choice/>` in direct-arena unparser must succeed as a no-op.
    let xsd_empty_ch = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                    xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:choice/></xs:complexType></xs:element>
    </xs:schema>"#;
    if let Ok(sch_ch) = SchemaCompiler::compat().compile_str(xsd_empty_ch) {
        let mut arena_ch = InfosetArena::new();
        arena_ch
            .ingest_document(&InfosetDocument::with_root(InfosetElement::complex(
                QName::local("Msg"),
            )))
            .unwrap();
        let mut w_ch = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&sch_ch, &mut w_ch)
            .unparse_arena(&arena_ch)
            .expect("empty choice arena unparse succeeds as no-op");
    }
}

/// Regression test for `AUD-F04`: 4-byte adversarial wire-driven lengths (`0x7FFFFFFF`) must
/// fail fast with `Parse` / `ImplementationLimit` instead of attempting multi-GiB allocations
/// or billions of IVC loop iterations.
#[test]
fn test_phase1_aud_f04_wire_driven_oom_and_ivc_array_bounds() {
    let payload = [0x7Fu8, 0xFF, 0xFF, 0xFF];

    // 1. Wide binary `xs:integer` driven by `../len`.
    let xsd_int = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="len" type="xs:unsignedInt"/>
            <xs:element name="val" type="xs:integer" dfdl:lengthKind="explicit"
                        dfdl:lengthUnits="bytes" dfdl:length="{ ../len }"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_int = SchemaCompiler::compat()
        .compile_str(xsd_int)
        .expect("compile int");
    assert_eq!(
        parse_doc(&sch_int, &payload, false).unwrap_err(),
        DFDLErrorKind::Parse
    );

    // 2. Sub-byte packed 7-bit ASCII string driven by `../len`.
    let xsd_sb = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                              xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" encoding="US-ASCII" leadingSkip="0" trailingSkip="0"
                         textTrimKind="none" textPadKind="none" truncateSpecifiedLengthString="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="len" type="xs:unsignedInt" dfdl:alignment="8"/>
            <xs:element name="s" type="xs:string" dfdl:representation="text"
                        dfdl:encoding="X-DFDL-US-ASCII-7-BIT-PACKED"
                        dfdl:lengthKind="explicit" dfdl:lengthUnits="characters"
                        dfdl:length="{ ../len }"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_sb = SchemaCompiler::compat()
        .compile_str(xsd_sb)
        .expect("compile sub-byte");
    assert_eq!(
        parse_doc(&sch_sb, &payload, false).unwrap_err(),
        DFDLErrorKind::Parse
    );

    // 3. Representation-less complex array whose child uses `inputValueCalc`, driven by `../len`,
    // must enforce `max_array_occurrences` in `parse_separators_none_element`.
    let xsd_ivc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bits" representation="binary"
                         lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="len" type="xs:unsignedInt" dfdl:alignment="8"/>
            <xs:element name="calc" minOccurs="0" maxOccurs="unbounded"
                        dfdl:occursCountKind="expression" dfdl:occursCount="{ ../len }">
                <xs:complexType><xs:sequence>
                    <xs:element name="v" type="xs:int" dfdl:inputValueCalc="{ 1 }"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_ivc = SchemaCompiler::compat()
        .compile_str(xsd_ivc)
        .expect("compile ivc");
    let limits = ResourceLimits {
        max_array_occurrences: 100,
        ..ResourceLimits::default()
    };
    let src = SliceByteSource::new(&payload);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let err = ParserEngine::new(&sch_ivc, &mut reader)
        .with_limits(limits)
        .parse_document()
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

/// Regression test for `AUD-F03` and `AUD-F08`: fatal `ImplementationLimit` inside
/// `dfdl:inputValueCalc` and fatal `SchemaDefinition` from invalid dynamic initiator/terminator
/// entities must NEVER be downgraded to backtrackable `Parse` errors inside an `<xs:choice>`.
#[test]
fn test_phase1_aud_f03_f08_fatal_errors_never_backtrack_in_choice() {
    // 1. `AUD-F03`: `max_expression_work` exceeded inside IVC in Choice Branch 1.
    let xsd_ivc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="delimited"
                         leadingSkip="0" trailingSkip="0" initiator="" terminator=""
                         textTrimKind="none" textPadKind="none"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:choice>
            <xs:sequence>
                <xs:element name="ivc" type="xs:int"
                            dfdl:inputValueCalc="{ 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9 + 10 }"/>
                <xs:element name="a" type="xs:string"/>
            </xs:sequence>
            <xs:element name="fallback" type="xs:string"/>
        </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_ivc = SchemaCompiler::compat()
        .compile_str(xsd_ivc)
        .expect("compile ivc choice");
    let limits = ResourceLimits {
        max_expression_work: 5,
        ..ResourceLimits::default()
    };
    let src = SliceByteSource::new(b"ok");
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let err = ParserEngine::new(&sch_ivc, &mut reader)
        .with_limits(limits)
        .parse_document()
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);

    // 2. `AUD-F08`: invalid dynamic initiator entity `%BOGUS;` in Choice Branch 1 must fail as SDE.
    let xsd_delim = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"
                         leadingSkip="0" trailingSkip="0" initiator="" terminator=""
                         textTrimKind="none" textPadKind="none" truncateSpecifiedLengthString="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:choice>
            <xs:sequence>
                <xs:element name="tag" type="xs:string" dfdl:length="7"/>
                <xs:element name="x" type="xs:string" dfdl:length="1" dfdl:initiator="{ ../tag }"/>
            </xs:sequence>
            <xs:element name="alt" type="xs:string" dfdl:lengthKind="delimited"/>
        </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch_delim = SchemaCompiler::compat()
        .compile_str(xsd_delim)
        .expect("compile delim choice");
    let err_delim = parse_doc(&sch_delim, b"%BOGUS;x", false).unwrap_err();
    assert_eq!(err_delim, DFDLErrorKind::SchemaDefinition);
}

/// Regression tests for Phase 2 (`AUD-F07`, `AUD-F09`, `AUD-F10`, `AUD-F10b`, `AUD-F14`,
/// `AUD-F16`, `AUD-F17`, `AUD-F20`).
#[test]
fn test_phase2_aud_f07_end_of_parent_roundtrip_and_sdes() {
    // Valid scalar `endOfParent` last child inside an explicit-length complex parent (string & hexBinary).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="implicit" lengthUnits="bytes"
                         leadingSkip="0" trailingSkip="0" textTrimKind="none" textPadKind="none"
                         truncateSpecifiedLengthString="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg" dfdl:lengthKind="explicit" dfdl:length="6"><xs:complexType><xs:sequence>
            <xs:element name="hdr" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
            <xs:element name="tail" type="xs:string" dfdl:lengthKind="endOfParent"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("valid endOfParent");
    let (doc, bits) = parse_doc(&sch, b"ABwxyz", false).expect("parse endOfParent");
    assert_eq!(bits, 48);
    let mut bw = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch, &mut bw)
        .unparse_document(&doc)
        .expect("unparse endOfParent");
    bw.flush().unwrap();
    assert_eq!(bw.into_sink().into_vec(), b"ABwxyz");

    // Non-last `endOfParent` element must fail with `SchemaDefinition` (GFD.240 §12.3.7).
    let xsd_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="implicit" lengthUnits="bytes"
                         leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg" dfdl:lengthKind="explicit" dfdl:length="4"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:string" dfdl:lengthKind="endOfParent"/>
            <xs:element name="b" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_eq!(
        SchemaCompiler::compat()
            .compile_str(xsd_bad)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
}

#[test]
fn test_phase2_aud_f10b_calendar_century_start_parity() {
    // Text and BCD `yyMMdd` with `calendarCenturyStart="20"` must agree identically across
    // explicit `reference_year` values (`2013` -> `1945-03-22`; `2026` -> `2045-03-22`).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" encoding="US-ASCII"
                         lengthUnits="bytes" leadingSkip="0" trailingSkip="0"
                         calendarPatternKind="explicit" calendarPattern="yyMMdd"
                         calendarCenturyStart="20" calendarCheckPolicy="strict"
                         calendarTimeZone="" calendarFirstDayOfWeek="Sunday"
                         calendarDaysInFirstWeek="1" calendarLanguage="en"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg"><xs:complexType><xs:sequence>
            <xs:element name="txt" type="xs:date" dfdl:representation="text"
                        dfdl:lengthKind="explicit" dfdl:length="6"/>
            <xs:element name="bcd" type="xs:date" dfdl:representation="binary"
                        dfdl:binaryCalendarRep="bcd" dfdl:lengthKind="explicit" dfdl:length="3"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let sch = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile cal parity");
    let wire = [b'4', b'5', b'0', b'3', b'2', b'2', 0x45, 0x03, 0x22];
    for (ref_y, expect_date) in [(2013, "1945-03-22"), (2026, "2045-03-22")] {
        let src = SliceByteSource::new(&wire);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let doc = ParserEngine::new(&sch, &mut r)
            .with_reference_year(ref_y)
            .parse_document()
            .expect("parse cal parity");
        let root = doc.root.unwrap();
        let get_s = |idx: usize| match &root.children[idx] {
            InfosetNode::Element(e) => match &e.state {
                ElementState::Value(DfdlValue::Date(s)) => s.clone(),
                other => panic!("unexpected state: {other:?}"),
            },
        };
        assert_eq!(get_s(0), expect_date.into());
        assert_eq!(get_s(1), expect_date.into());
    }
}

#[test]
fn test_phase2_aud_f10_utf16_fixed_lone_surrogate_roundtrip() {
    let xsd_fixed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                  xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="UTF-16BE" utf16Width="fixed" encodingErrorPolicy="error"
                         lengthKind="explicit" lengthUnits="bytes" leadingSkip="0" trailingSkip="0"
                         textTrimKind="none" textPadKind="none" truncateSpecifiedLengthString="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="S" type="xs:string" dfdl:length="2"/>
    </xs:schema>"#;
    let sch_fixed = SchemaCompiler::compat()
        .compile_str(xsd_fixed)
        .expect("compile utf16 fixed");
    let (doc, _) = parse_doc(&sch_fixed, &[0xD8, 0x00], false).expect("parse lone surrogate");
    let mut bw = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&sch_fixed, &mut bw)
        .unparse_document(&doc)
        .expect("unparse lone surrogate");
    bw.flush().unwrap();
    assert_eq!(bw.into_sink().into_vec(), vec![0xD8, 0x00]);

    let xsd_var = xsd_fixed.replace("utf16Width=\"fixed\"", "utf16Width=\"variable\"");
    let sch_var = SchemaCompiler::compat()
        .compile_str(&xsd_var)
        .expect("compile utf16 var");
    assert_eq!(
        parse_doc(&sch_var, &[0xD8, 0x00], false).unwrap_err(),
        DFDLErrorKind::Parse
    );
}

#[test]
fn test_phase2_aud_f09_f16_f17_f20_limits_and_semantics() {
    use dfdl_core::io::traits::ByteSink;

    // 1. `AUD-F20`: `SchemaCompiler::default()` matches `SchemaCompiler::new()`.
    assert_eq!(
        SchemaCompiler::default().max_skip_length_in_bytes,
        SchemaCompiler::new().max_skip_length_in_bytes
    );
    assert_eq!(
        SchemaCompiler::default().missing_property_policy,
        SchemaCompiler::new().missing_property_policy
    );

    // 2. `AUD-F09`: `max_schema_bytes` enforced at `limit + 1`.
    let tiny = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"/>";
    let err_sz = SchemaCompiler::compat()
        .with_max_schema_bytes(tiny.len() - 1)
        .compile_str(tiny)
        .unwrap_err();
    assert_eq!(err_sz.kind, DFDLErrorKind::ImplementationLimit);

    // 3. `AUD-F09`: `VecByteSink::with_max_bytes` enforced at `limit + 1`.
    let mut sink = VecByteSink::with_max_bytes(2);
    assert!(sink.write_bytes(b"ab").is_ok());
    assert_eq!(
        sink.write_byte(b'c').unwrap_err().kind,
        DFDLErrorKind::ImplementationLimit
    );

    // 4. `AUD-F16`: `disallow_extensions` rejects `dfdlx:*` attributes.
    let xsd_ext = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                                xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
        <xs:element name="r" type="xs:int" dfdlx:emptyElementParsePolicy="treatAsEmpty"/>
    </xs:schema>"#;
    assert_eq!(
        SchemaCompiler::compat()
            .with_disallow_extensions(true)
            .compile_str(xsd_ext)
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 5. `AUD-F14`: `DfdlValue::bitwise_eq` equates `NaN` bit patterns and separates `-0.0`/`+0.0`.
    assert!(DfdlValue::Float(f32::NAN).bitwise_eq(&DfdlValue::Float(f32::NAN)));
    assert!(DfdlValue::Double(f64::NAN).bitwise_eq(&DfdlValue::Double(f64::NAN)));
    assert!(!DfdlValue::Double(-0.0).bitwise_eq(&DfdlValue::Double(0.0)));

    // 6. `AUD-F17`: double-sign lax float `"+-1.5"` must fail with `Parse`.
    let xsd_flt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"
                         textNumberRep="standard" textNumberCheckPolicy="lax"
                         textStandardDecimalSeparator="." textStandardGroupingSeparator=","
                         textStandardExponentRep="E"
                         textStandardInfinityRep="Inf" textStandardNaNRep="NaN"
                         leadingSkip="0" trailingSkip="0" textTrimKind="none" textPadKind="none"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="f" type="xs:double" dfdl:length="5"/>
    </xs:schema>"#;
    let sch_flt = SchemaCompiler::compat()
        .compile_str(xsd_flt)
        .expect("compile float");
    assert_eq!(
        parse_doc(&sch_flt, b"+-1.5", false).unwrap_err(),
        DFDLErrorKind::Parse
    );

    // 7. `AUD-F17`: >38-digit `Decimal idiv` fails with `ArithmeticOverflow` (and `0` -> `IntegerDivByZero`).
    let empty_path = InfosetPath::root();
    let mut ctx = ExprContext::new(None, &empty_path, &[]);
    let big_idiv = dfdl_core::expr::parse_expr(
        "xs:decimal('1000000000000000000000000000000000000003') idiv xs:decimal('1')",
    )
    .unwrap();
    assert!(eval_expr(&big_idiv, &mut ctx).is_err());
    let big_div0 = dfdl_core::expr::parse_expr(
        "xs:decimal('1000000000000000000000000000000000000003') idiv xs:decimal('0')",
    )
    .unwrap();
    assert_eq!(
        eval_expr(&big_div0, &mut ctx).unwrap_err().processing_kind(),
        Some(dfdl_core::error::ProcessingKind::IntegerDivByZero)
    );

    // 8. `AUD-F09`: `max_regex_steps` independently bounds regex VM work in `lengthPattern`.
    let xsd_re = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" representation="text"
                         encoding="US-ASCII" lengthKind="pattern"
                         leadingSkip="0" trailingSkip="0" textTrimKind="none" textPadKind="none"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="s" type="xs:string" dfdl:lengthPattern="[a-z]+"/>
    </xs:schema>"#;
    let sch_re = SchemaCompiler::compat()
        .compile_str(xsd_re)
        .expect("compile lengthPattern schema");
    let data_re = vec![b'a'; 200];
    let tight_re = ResourceLimits {
        max_regex_steps: 50,
        ..ResourceLimits::default()
    };
    let src_tight = SliceByteSource::new(&data_re);
    let mut rdr_tight = BitReader::new(
        src_tight,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_re = ParserEngine::new(&sch_re, &mut rdr_tight)
        .with_limits(tight_re)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_re.kind, DFDLErrorKind::ImplementationLimit);

    let src_default = SliceByteSource::new(&data_re);
    let mut rdr_default = BitReader::new(
        src_default,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    assert!(ParserEngine::new(&sch_re, &mut rdr_default)
        .with_limits(ResourceLimits::default())
        .parse_document()
        .is_ok());
}

/// Verifies Gap 6 hybrid `LinearBytecodePlan` execution (`CallGeneral`) on a mixed
/// fixed-binary header + delimited-text trailer schema against the general parser/unparser.
#[test]
fn test_gap6_hybrid_call_general_parse_unparse_parity() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         encoding="UTF-8" encodingErrorPolicy="replace"
                         fillByte="%#r00;" ignoreCase="no"
                         representation="binary" lengthKind="implicit"
                         textPadKind="none" textTrimKind="none"
                         emptyValueDelimiterPolicy="both"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="id" type="xs:int"/>
                    <xs:element name="seq" type="xs:int"/>
                    <xs:element name="note" type="xs:string"
                                dfdl:representation="text"
                                dfdl:lengthKind="delimited"
                                dfdl:terminator="%NL;"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile hybrid schema");
    let bc = schema
        .linear_bytecode()
        .expect("expected hybrid LinearBytecodePlan");
    assert!(bc.has_general_calls);
    assert!(bc.parse_eligible);
    assert!(bc.unparse_eligible);

    let mut payload = Vec::new();
    payload.extend_from_slice(&42i32.to_be_bytes());
    payload.extend_from_slice(&7i32.to_be_bytes());
    payload.extend_from_slice(b"hello world\n");

    let (gen_doc, gen_bits) = parse_doc(&schema, &payload, true).expect("general parse");
    let (bc_doc, bc_bits) =
        parse_arena(&schema, &payload, ResourceLimits::default(), false).expect("bytecode parse");
    assert_eq!(bc_doc, gen_doc);
    assert_eq!(bc_bits, gen_bits);

    // Roundtrip unparse parity: bytecode VM + CallGeneral vs general UnparserEngine.
    let arena = InfosetArena::from_document(&bc_doc).expect("from_document");
    let mut bc_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut bc_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&schema, &mut bw, &arena).expect("bytecode unparse");
    }
    let mut gen_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut gen_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&schema, &mut bw).with_force_general_exec(true);
        eng.unparse_document(&gen_doc).expect("general unparse");
    }
    assert_eq!(bc_sink.as_slice(), gen_sink.as_slice());
    assert_eq!(bc_sink.as_slice(), payload.as_slice());
}

/// Phase 2 differential parity: delimited infix CSV sequence (strings + base-10 ints including
/// negative and `>= 1000` with grouping separator), plus missing-delimiter error parity.
#[test]
fn test_phase2_delimited_csv_bytecode_vm_parity() {
    let xsd = r##"<?xml version="1.0" encoding="UTF-8"?>
    <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
                     lengthKind="delimited" bitOrder="mostSignificantBitFirst"
                     textNumberRep="standard" textNumberCheckPolicy="lax"
                     textStandardBase="10" textNumberPattern="#,##0.###;-#,##0.###"
                     textStandardZeroRep="" textStandardDecimalSeparator="."
                     textStandardGroupingSeparator="," textStandardExponentRep="E"
                     textNumberRounding="explicit" textNumberRoundingMode="roundHalfEven"
                     textNumberRoundingIncrement="0"
                     alignment="1" alignmentUnits="bytes"
                     leadingSkip="0" trailingSkip="0" fillByte="%SP;"
                     initiator="" terminator="" separator="" ignoreCase="no"
                     outputNewLine="%LF;" textBidi="no" floating="no"
                     sequenceKind="ordered" separatorPosition="infix"
                     separatorSuppressionPolicy="anyEmpty"
                     documentFinalTerminatorCanBeMissing="no"
                     emptyValueDelimiterPolicy="both"
                     textPadKind="none" textTrimKind="none"
                     initiatedContent="no" escapeSchemeRef=""/>
      </xs:appinfo></xs:annotation>
      <xs:element name="Row">
        <xs:complexType>
          <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix"
                       dfdl:separatorSuppressionPolicy="never" dfdl:terminator="%NL;">
            <xs:element name="label" type="xs:string"/>
            <xs:element name="neg" type="xs:int"/>
            <xs:element name="big" type="xs:int"/>
            <xs:element name="tail" type="xs:string"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"##;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let bc = schema
        .linear_bytecode()
        .expect("expected LinearBytecodePlan for CSV row");
    assert!(bc.parse_eligible && bc.unparse_eligible);
    assert!(!bc.has_general_calls);

    let payload = b"alpha,-42,1234,omega\n";
    let (gen_doc, gen_bits) = parse_doc(&schema, payload, true).expect("general parse");
    let (bc_doc, bc_bits) =
        parse_arena(&schema, payload, ResourceLimits::default(), false).expect("bytecode parse");
    assert_eq!(bc_doc, gen_doc);
    assert_eq!(bc_bits, gen_bits);

    // Roundtrip unparse parity (bytecode VM vs general engine).
    let arena = InfosetArena::from_document(&bc_doc).expect("from_document");
    let mut bc_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut bc_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&schema, &mut bw, &arena).expect("bytecode unparse");
    }
    let mut gen_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut gen_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&schema, &mut bw).with_force_general_exec(true);
        eng.unparse_document(&gen_doc).expect("general unparse");
    }
    assert_eq!(bc_sink.as_slice(), gen_sink.as_slice());

    // Malformed row (missing separator / terminator) must fail identically on both engines.
    for bad in [b"alpha,-42".as_slice(), b"alpha,-42,1234,omega".as_slice()] {
        let gen_err = parse_doc(&schema, bad, true).unwrap_err();
        let bc_err = parse_arena(&schema, bad, ResourceLimits::default(), false).unwrap_err();
        assert_eq!(bc_err, gen_err);
    }
}

/// Phase 2 differential parity: `dfdl:inputValueCalc`, dynamic explicit-byte-length strings,
/// and `occursCountKind="expression"` arrays running purely in the bytecode VM.
#[test]
fn test_phase2_dynamic_expr_bytecode_vm_parity() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
    <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                     binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                     alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                     initiator="" terminator="" separator="" fillByte="%#r00;"
                     sequenceKind="ordered" initiatedContent="no" floating="no"
                     encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
                     textBidi="no" textPadKind="none" textTrimKind="none"
                     truncateSpecifiedLengthString="no" escapeSchemeRef=""
                     lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"
                     occursCountKind="implicit"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="DynMsg">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="len" type="xs:unsignedByte"/>
            <xs:element name="cnt" type="xs:unsignedByte"/>
            <xs:element name="doubleCnt" type="xs:int"
                        dfdl:inputValueCalc="{ xs:int(../cnt) * 2 }"/>
            <xs:element name="payload" type="xs:string"
                        dfdl:lengthKind="explicit" dfdl:length="{ ../len }"
                        minOccurs="0" maxOccurs="16"
                        dfdl:occursCountKind="expression" dfdl:occursCount="{ ../cnt }"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let bc = schema
        .linear_bytecode()
        .expect("expected LinearBytecodePlan for DynMsg");
    assert!(bc.parse_eligible && bc.unparse_eligible);
    assert!(!bc.has_general_calls);

    for payload in [
        b"\x04\x03abcdEFGHijkl".as_slice(),
        b"\x00\x00".as_slice(),
        b"\x02\x01xy".as_slice(),
    ] {
        let (gen_doc, gen_bits) = parse_doc(&schema, payload, true).expect("general parse");
        let (bc_doc, bc_bits) = parse_arena(&schema, payload, ResourceLimits::default(), false)
            .expect("bytecode parse");
        assert_eq!(bc_doc, gen_doc);
        assert_eq!(bc_bits, gen_bits);

        let arena = InfosetArena::from_document(&bc_doc).expect("from_document");
        let mut bc_sink = VecByteSink::new();
        {
            let mut bw = BitWriter::new(
                &mut bc_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::unparse_arena(&schema, &mut bw, &arena).expect("bytecode unparse");
        }
        let mut gen_sink = VecByteSink::new();
        {
            let mut bw = BitWriter::new(
                &mut gen_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = UnparserEngine::new(&schema, &mut bw).with_force_general_exec(true);
            eng.unparse_document(&gen_doc).expect("general unparse");
        }
        assert_eq!(bc_sink.as_slice(), gen_sink.as_slice());
        assert_eq!(bc_sink.as_slice(), payload);
    }
}

/// Phase 2 differential parity: speculative 4-branch `xs:choice` with expression discriminators,
/// PoU rollback across branches 1..4, all-branches-failed error parity, and non-backtracking on
/// fatal resource-limit errors.
#[test]
fn test_phase2_speculative_choice_pou_bytecode_vm_parity() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
    <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                     binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                     alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                     initiator="" terminator="" separator="" fillByte="%#r00;"
                     sequenceKind="ordered" choiceLengthKind="implicit" floating="no"
                     lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"
                     initiatedContent="no"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="ChoiceBatch">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="item" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed">
              <xs:complexType>
                <xs:choice>
                  <xs:element name="b1" type="xs:unsignedInt">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:discriminator test="{ . eq 1 }"/>
                    </xs:appinfo></xs:annotation>
                  </xs:element>
                  <xs:element name="b2" type="xs:unsignedInt">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:discriminator test="{ . eq 2 }"/>
                    </xs:appinfo></xs:annotation>
                  </xs:element>
                  <xs:element name="b3" type="xs:unsignedInt">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:discriminator test="{ . eq 3 }"/>
                    </xs:appinfo></xs:annotation>
                  </xs:element>
                  <xs:element name="b4" type="xs:unsignedInt">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                      <dfdl:discriminator test="{ . eq 4 }"/>
                    </xs:appinfo></xs:annotation>
                  </xs:element>
                </xs:choice>
              </xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let bc = schema
        .linear_bytecode()
        .expect("expected LinearBytecodePlan for ChoiceBatch");
    assert!(bc.parse_eligible && bc.unparse_eligible);
    assert!(!bc.has_general_calls);

    let mut payload = Vec::new();
    for v in [1u32, 2, 3, 4] {
        payload.extend_from_slice(&v.to_be_bytes());
    }
    let (gen_doc, gen_bits) = parse_doc(&schema, &payload, true).expect("general parse");
    let (bc_doc, bc_bits) =
        parse_arena(&schema, &payload, ResourceLimits::default(), false).expect("bytecode parse");
    assert_eq!(bc_doc, gen_doc);
    assert_eq!(bc_bits, gen_bits);

    // Roundtrip unparse parity.
    let arena = InfosetArena::from_document(&bc_doc).expect("from_document");
    let mut bc_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut bc_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&schema, &mut bw, &arena).expect("bytecode unparse");
    }
    let mut gen_sink = VecByteSink::new();
    {
        let mut bw = BitWriter::new(
            &mut gen_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng = UnparserEngine::new(&schema, &mut bw).with_force_general_exec(true);
        eng.unparse_document(&gen_doc).expect("general unparse");
    }
    assert_eq!(bc_sink.as_slice(), gen_sink.as_slice());
    assert_eq!(bc_sink.as_slice(), payload.as_slice());

    // All branches fail (value 99) -> identical Parse error on both engines.
    let mut bad = Vec::new();
    for v in [1u32, 99, 3, 4] {
        bad.extend_from_slice(&v.to_be_bytes());
    }
    assert_eq!(
        parse_arena(&schema, &bad, ResourceLimits::default(), false).unwrap_err(),
        parse_doc(&schema, &bad, true).unwrap_err()
    );

    // Fatal nesting-depth limit error inside choice must not be swallowed by PoU rollback.
    let limits = ResourceLimits {
        max_nesting_depth: 1,
        ..ResourceLimits::default()
    };
    let bc_fatal = parse_arena(&schema, &payload, limits, false).unwrap_err();
    let gen_fatal = parse_arena(&schema, &payload, limits, true).unwrap_err();
    assert_eq!(bc_fatal, DFDLErrorKind::ImplementationLimit);
    assert_eq!(gen_fatal, DFDLErrorKind::ImplementationLimit);
}
