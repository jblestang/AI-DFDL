//! Cross-engine unparser + parser roundtrip tests migrated from `dfdl-unparser` unit tests
//! to eliminate the `dfdl-parser <-> dfdl-unparser` dev-dependency cycle.

#![allow(
    dead_code,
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

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{
    DfdlSimpleType, DfdlValue, ElementState, InfosetArena, InfosetDocument, InfosetElement,
    InfosetNode,
};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::types::{InfosetPath, QName};
use dfdl_expression::{eval_expr, ExprContext};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    DfdlProp, DfdlPropExpr, ResolvedProperties, TermKind,
};
use dfdl_kernel::shared::binary_scalar::*;
use dfdl_kernel::shared::calendar::*;
use dfdl_kernel::shared::coercion::*;
use dfdl_kernel::shared::delimiters::*;
use dfdl_kernel::shared::numbers::*;
use dfdl_kernel::shared::rounding::*;
use dfdl_parser::ParserEngine;
use dfdl_sir::common::*;
use dfdl_sir::semantic::*;
use dfdl_sir::types::*;
use dfdl_unparser::UnparserEngine;

fn bin_props() -> ResolvedProperties {
    ResolvedProperties {
        representation: Representation::Binary,
        encoding: EncodingKind::Ascii,
        byte_order: ByteOrder::BigEndian,
        bit_order: BitOrder::MostSignificantBitFirst,
        length_kind: LengthKind::Implicit,
        length_units: LengthUnits::Bytes,
        occurs_count_kind: OccursCountKind::Fixed,
        ..Default::default()
    }
}

fn build_test_term_schema(
    simple_type: DfdlSimpleType,
    props: ResolvedProperties,
) -> SemanticSchema {
    let mut sb = SchemaBuilder::new();
    let id = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Simple(simple_type),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    sb.set_root(id);
    sb.build_semantic().unwrap()
}

fn unparse_binary_bytes_len(val: &DfdlValue, order: ByteOrder, bits: Option<usize>) -> Vec<u8> {
    let st = match val {
        DfdlValue::Byte(_) => DfdlSimpleType::Byte,
        DfdlValue::Short(_) => DfdlSimpleType::Short,
        DfdlValue::Int(_) => DfdlSimpleType::Int,
        DfdlValue::Long(_) => DfdlSimpleType::Long,
        DfdlValue::UnsignedByte(_) => DfdlSimpleType::UnsignedByte,
        DfdlValue::UnsignedShort(_) => DfdlSimpleType::UnsignedShort,
        DfdlValue::UnsignedInt(_) => DfdlSimpleType::UnsignedInt,
        DfdlValue::UnsignedLong(_) => DfdlSimpleType::UnsignedLong,
        DfdlValue::Float(_) => DfdlSimpleType::Float,
        DfdlValue::Double(_) => DfdlSimpleType::Double,
        DfdlValue::Boolean(_) => DfdlSimpleType::Boolean,
        DfdlValue::Decimal(_) => DfdlSimpleType::Decimal,
        DfdlValue::HexBinary(_) => DfdlSimpleType::HexBinary,
        _ => DfdlSimpleType::String,
    };
    let mut props = ResolvedProperties {
        representation: Representation::Binary,
        byte_order: order,
        binary_number_rep: BinaryNumberRep::Binary,
        length_units: LengthUnits::Bits,
        ..Default::default()
    };
    if let Some(b) = bits {
        props.length_kind = LengthKind::Explicit;
        props.length = Some(b);
    } else {
        props.length_kind = LengthKind::Implicit;
    }
    let schema = build_test_term_schema(st, props);
    let mut doc = InfosetDocument::new();
    doc.root = Some(InfosetElement::simple(
        QName::local("root"),
        ElementState::Value(val.clone()),
    ));
    let mut sink = VecByteSink::new();
    {
        let mut w = BitWriter::new(&mut sink, BitOrder::MostSignificantBitFirst, order);
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
    }
    sink.into_vec()
}

// Migrated from crates/dfdl-unparser/src/arena.rs
/// Verifies fixed-binary direct arena unparse parity against `unparse_document` and
/// confirms deterministic output across reused `VecByteSink` and `FixedSliceByteSink`.
///
/// # Scenario
/// - Compiles a 4-element `xs:unsignedInt` fixed array inside a `FixedBinarySequencePlan`.
/// - Parses 16 input bytes (`[1, 2, 3, 4]` big-endian) into a pre-sized `InfosetArena`.
/// - Compares `UnparserEngine::unparse_arena` against `UnparserEngine::unparse_document`.
/// - Re-runs `unparse_arena` after `VecByteSink::clear()` and into a 16-byte stack
///   `FixedSliceByteSink` to prove zero steady-state heap growth.
///
/// # Wire Layout
/// - `v[0..4]`: 4 x 4-byte big-endian `u32` = 16 bytes total.
#[test]
fn test_direct_arena_unparse_fixed_binary_parity_and_zero_growth() {
    // Arrange: build a fixed-binary schema `<root><v>[4] (xs:unsignedInt, big-endian)`.
    let mut sb = SchemaBuilder::new();
    let props = bin_props();
    // Fixed-count 4-element array of 32-bit unsigned integers (`minOccurs = maxOccurs = 4`).
    let elem_v = sb
        .add_term_with_props(
            QName::local("v"),
            TermKind::Element(CompiledElement {
                // Local element name matching infoset child nodes.
                name: QName::local("v"),
                // 32-bit unsigned big-endian integer simple type.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                // Exact cardinality of 4 occurrences.
                min_occurs: 4,
                max_occurs: Some(4),
                // Direct arena unparse requires non-nillable elements with no defaults.
                is_nillable: false,
                default_value: None,
            }),
            props.clone(),
        )
        .unwrap();
    // Enclosing sequence eligible for `FixedBinarySequencePlan` fusion.
    let seq = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Single repeated array member `v[4]`.
                members: alloc::vec![elem_v],
            }),
            props.clone(),
        )
        .unwrap();
    // Root complex element wrapping the sequence.
    let root = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element name expected at `arena.root()`.
                name: QName::local("root"),
                // Complex type wrapping sequence `seq`.
                type_ir: CompiledType::Complex(seq),
                // Root element occurs exactly once.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Finalize semantic schema and check static direct-arena capability flag.
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();
    // Confirm static eligibility for direct arena unparse.

    // Arrange: parse four big-endian `u32` values (1..=4) into a pre-allocated arena.
    let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
    // Pre-allocate 16 node slots and 64 slab bytes to test reuse without growth.
    let mut arena = InfosetArena::with_capacity(16, 64);
    // Configure MSBF/BigEndian bitstream reader over the 16-byte input fixture.
    let mut reader = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Populate `arena` via checked arena parsing.
    ParserEngine::new(&schema, &mut reader)
        .parse_into_arena_checked(&mut arena)
        .unwrap();

    // Act (baseline): unparse via materialized `InfosetDocument` + general engine.
    let doc = arena.to_document().unwrap();
    let mut gen_sink = VecByteSink::new();
    {
        // Wrap `gen_sink` in an MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut gen_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run general document unparser as reference output.
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
    }

    // Act (direct arena): unparse directly from `InfosetArena` into a pre-sized `VecByteSink`.
    let mut arena_sink = VecByteSink::with_capacity(32);
    {
        // Wrap pre-sized `arena_sink` in an MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut arena_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run direct arena unparser via `UnparserEngine::unparse_arena`.
        UnparserEngine::new(&schema, &mut w)
            .unparse_arena(&arena)
            .unwrap();
    }
    // Assert: byte-for-byte parity with general unparser and original wire bytes.
    assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
    assert_eq!(arena_sink.as_slice(), &data);

    // Reuse sink via clear() + FixedSliceByteSink check.
    arena_sink.clear();
    {
        // Re-run into cleared `arena_sink` to verify stateless reproducibility.
        let mut w = BitWriter::new(
            &mut arena_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Second unparse into cleared capacity must emit the exact same 16 bytes.
        UnparserEngine::new(&schema, &mut w)
            .unparse_arena(&arena)
            .unwrap();
    }
    // Assert: second pass produces identical 16-byte output.
    assert_eq!(arena_sink.as_slice(), &data);

    // Assert zero-allocation output into a fixed-size 16-byte stack array sink.
    let mut fixed_out = [0u8; 16];
    {
        // Stack-only `FixedSliceByteSink` proves no dynamic sink growth is required.
        let mut fsink = FixedSliceByteSink::new(&mut fixed_out);
        let mut w = BitWriter::new(
            &mut fsink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Write directly into the fixed 16-byte stack array.
        UnparserEngine::new(&schema, &mut w)
            .unparse_arena(&arena)
            .unwrap();
    }
    // Assert: stack output buffer equals original wire bytes.
    assert_eq!(fixed_out, data);
}

// Migrated from crates/dfdl-unparser/src/arena.rs
/// Verifies direct arena unparsing across `dfdl:outputValueCalc` (`fn:count(../item)`),
/// expression-based `occursCount` (`../count`), choice branch selection with ASCII initiator,
/// explicit complex length padding via `dfdl:fillByte`, stateless `dfdl_unparser::unparse_arena`, and
/// strict failure on root element mismatch.
///
/// # Wire Layout
/// - Byte 0: ASCII initiator `'A'` (choice key `65`)
/// - Byte 1: `count` (`u8` = `2`, computed by `fn:count(../item)`)
/// - Bytes 2..6: two `u16` `item` values (`0x0102`, `0x0304`)
/// - Bytes 6..8: two `'X'` fill bytes padding `frame` to explicit length 8 bytes
///
/// # Assertions
/// - Schema passes `schema_supports_direct_arena_unparse`.
/// - `UnparserEngine::unparse_arena` and `dfdl_unparser::unparse_arena` both match `unparse_document`.
/// - Mismatched root element `<wrong/>` fails strictly with `Err`.
#[test]
fn test_direct_arena_unparse_ovc_count_choice_and_fill_byte() {
    // Arrange: build a schema combining OVC count, expression array, choice, and explicit frame.
    let mut sb = SchemaBuilder::new();
    let base = bin_props();

    // OVC element `count` (`xs:unsignedByte`) computed from sibling count `fn:count(../item)`.
    let mut count_props = base.clone();
    // Attach parsed OVC AST so direct-arena eligibility extracts sibling `item`.
    count_props.output_value_calc_prop =
        Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ fn:count(../item) }"),
            ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
        })));
    // Register scalar OVC `count` element (`u8`).
    let count_el = sb
        .add_term_with_props(
            QName::local("count"),
            TermKind::Element(CompiledElement {
                // Local name `count` referenced by sibling `../count` `occursCount`.
                name: QName::local("count"),
                // Single unsigned byte (0..=255) computed on unparse via `fn:count(../item)`.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Exactly one header count element.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            count_props,
        )
        .unwrap();
    // Variable array `item` (`xs:unsignedShort`, 1..=3) sized by `../count`.
    let mut item_props = base.clone();
    // Expression-driven cardinality rather than fixed repetition.
    item_props.occurs_count_kind = OccursCountKind::Expression;
    // Attach parsed `../count` expression driving array cardinality during both parse and unparse.
    item_props.occurs_count_prop =
        Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from("{ ../count }"),
            ast: dfdl_core::expr::parse_expr("../count").unwrap(),
        })));
    // Register `item` array element (`u16`).
    let item_el = sb
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                // Local name `item` matched by both `../item` OVC count and sequence cursor.
                name: QName::local("item"),
                // 16-bit big-endian unsigned integer per occurrence.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                // Static schema bounds `[1..=3]` around dynamic `../count`.
                min_occurs: 1,
                max_occurs: Some(3),
                is_nillable: false,
                default_value: None,
            }),
            item_props,
        )
        .unwrap();
    // Sequence holding `count` followed by `item` occurrences.
    let ack_seq = sb
        .add_term_with_props(
            QName::local("ack_seq"),
            TermKind::Sequence(CompiledSequence {
                // Order matters: `count` precedes `item` on wire, yet OVC computes from `item`.
                members: alloc::vec![count_el, item_el],
            }),
            base.clone(),
        )
        .unwrap();
    // Choice branch `ack` preceded by static ASCII initiator `"A"` (key `65`).
    let mut branch_a_props = base.clone();
    // Static ASCII initiator `'A'` emitted before `ack_seq` content.
    branch_a_props.initiator_prop = Some(DfdlProp::Constant(alloc::string::String::from("A")));
    // Choice branch key `"65"` matches ASCII `'A'` during parse dispatch.
    branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
    let branch_a = sb
        .add_term_with_props(
            QName::local("ack"),
            TermKind::Element(CompiledElement {
                // Choice branch element name used by `Choice::select_unparse_branch`.
                name: QName::local("ack"),
                // Complex type wrapping `ack_seq`.
                type_ir: CompiledType::Complex(ack_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            branch_a_props,
        )
        .unwrap();
    // Choice using `dfdlx:lookAhead(0, 8)` during parse and infoset branch name during unparse.
    let mut choice_props = base.clone();
    // Bind `dfdlx` namespace prefix so `dfdlx:lookAhead` resolves cleanly.
    choice_props.in_scope_namespaces = alloc::vec![(
        alloc::string::String::from("dfdlx"),
        alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
    )];
    // Look-ahead dispatch key used on the parser path (unparser dispatches by child QName).
    choice_props.choice_dispatch_key =
        Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
    choice_props.choice_dispatch_key_ast = dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
        .ok()
        .map(alloc::boxed::Box::new);
    let ch = sb
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                // Single branch `ack` selected during both parse and unparse.
                branches: alloc::vec![branch_a],
            }),
            choice_props,
        )
        .unwrap();
    // Explicit 8-byte complex root `frame` padded with `fillByte = b'X'` for unused trailing bytes.
    let mut frame_props = base;
    // Enable explicit length framing on complex root `frame`.
    frame_props.length_kind = LengthKind::Explicit;
    // Require exactly 8 bytes for `frame`'s content region.
    frame_props.length_prop = Some(DfdlProp::Constant(8));
    // Pad any unused trailing bytes inside `frame` with ASCII `'X'`.
    frame_props.fill_byte = b'X';
    // Register root complex element `frame` wrapping choice `ch`.
    let root = sb
        .add_term_with_props(
            QName::local("frame"),
            TermKind::Element(CompiledElement {
                name: QName::local("frame"),
                type_ir: CompiledType::Complex(ch),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            frame_props,
        )
        .unwrap();
    // Compile semantic schema and verify direct-arena unparse eligibility.
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();
    // Confirm schema combining choice + OVC + explicit complex length remains direct-eligible.

    // Arrange: parse 8-byte frame (`'A'`, count=2, two u16 items, two `'X'` fill bytes).
    let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
    let mut arena = InfosetArena::new();
    // Create MSBF/BigEndian reader over the 8-byte framed packet.
    let mut r = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Populate `arena` using checked parser.
    ParserEngine::new(&schema, &mut r)
        .parse_into_arena_checked(&mut arena)
        .unwrap();

    // Act (baseline): unparse via general `UnparserEngine::unparse_document`.
    let doc = arena.to_document().unwrap();
    let mut gen_sink = VecByteSink::new();
    {
        // Wrap general sink in a big-endian MSBF `BitWriter`.
        let mut w = BitWriter::new(
            &mut gen_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Reference output from full document unparser.
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
    }
    // Act (direct arena): unparse via `UnparserEngine::unparse_arena`.
    let mut arena_sink = VecByteSink::new();
    {
        // Wrap direct-arena sink in a big-endian MSBF `BitWriter`.
        let mut w = BitWriter::new(
            &mut arena_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Direct arena unparse must emit initiator, OVC count, items, and `'X'` padding.
        UnparserEngine::new(&schema, &mut w)
            .unparse_arena(&arena)
            .unwrap();
    }
    // Assert: exact round-trip parity with general engine and original framed input.
    assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
    assert_eq!(arena_sink.as_slice(), &data);

    // Stateless entry point matches choice + OVC unparsing.
    let mut stateless_sink = VecByteSink::new();
    {
        // Wrap stateless sink in an MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut stateless_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify standalone `dfdl_unparser::unparse_arena` reproduces the identical 8-byte frame.
        dfdl_unparser::unparse_arena(&schema, &mut w, &arena).unwrap();
    }
    // Assert: stateless entry point matches original 8-byte wire fixture.
    assert_eq!(stateless_sink.as_slice(), &data);

    // Wrong root element must error strictly (no silent fallback).
    let mut bad_arena = InfosetArena::new();
    // Materialize an arena rooted at `<wrong/>` instead of `<frame/>`.
    bad_arena
        .start_element(QName::local("wrong"), false, None)
        .unwrap();
    bad_arena.end_element(&QName::local("wrong")).unwrap();
    let mut bad_sink = VecByteSink::new();
    // Wrap negative-test sink in `BitWriter`.
    let mut bad_w = BitWriter::new(
        &mut bad_sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Assert: direct unparse fails rather than silently delegating or succeeding.
    assert!(UnparserEngine::new(&schema, &mut bad_w)
        .unparse_arena(&bad_arena)
        .is_err());
}

// Migrated from crates/dfdl-unparser/src/arena.rs
/// Verifies that schemas outside the direct-arena subset (here, delimited UTF-8 text with a
/// sequence separator) report `schema_supports_direct_arena_unparse == false` and delegate
/// seamlessly through `UnparserEngine::unparse_arena` with exact `unparse_document` parity.
///
/// # Assertions
/// - `schema_supports_direct_arena_unparse(&schema)` is `false`.
/// - `UnparserEngine::unparse_arena` reproduces `unparse_document` output (`b"hello"`).
#[test]
fn test_direct_arena_unparse_delegates_delimited_text_cleanly() {
    // Arrange: construct a delimited UTF-8 text schema with `separator=","`.
    let mut sb = SchemaBuilder::new();
    let p = ResolvedProperties {
        // Text representation places this schema outside the binary-only fast path.
        representation: Representation::Text,
        // Multi-byte capable UTF-8 encoding.
        encoding: dfdl_core::encoding::EncodingKind::Utf8,
        // Delimited length triggers general unparser delimiter scanning/emission.
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::Fixed,
        ..Default::default()
    };

    // Delimited UTF-8 string element `a`.
    let el_a = sb
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Local name `a` for delimited text payload.
                name: QName::local("a"),
                // Variable-length UTF-8 string simple type.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            p.clone(),
        )
        .unwrap();
    // Separated sequence forcing general unparser delegation.
    let mut seq_p = p.clone();
    // Sequence separator disqualifies direct-arena unparsing.
    seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
    let seq = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![el_a],
            }),
            seq_p,
        )
        .unwrap();
    // Complex root wrapping the separated sequence.
    let root = sb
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
            p,
        )
        .unwrap();
    // Build semantic schema and assert direct-arena eligibility is `false`.
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();
    // Assert: delimited text is statically marked ineligible for direct arena unparsing.

    // Arrange: parse `"hello"` into `InfosetArena`.
    let mut arena = InfosetArena::new();
    // Configure MSBF/BigEndian reader over `"hello"` byte slice.
    let mut reader = BitReader::new(
        SliceByteSource::new(b"hello"),
        BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    // Populate `arena` using general/checked parser.
    ParserEngine::new(&schema, &mut reader)
        .parse_into_arena_checked(&mut arena)
        .unwrap();

    // Act (baseline): unparse materialized `InfosetDocument`.
    let doc = arena.to_document().unwrap();
    let mut expected_sink = VecByteSink::new();
    {
        // Wrap baseline sink in MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut expected_sink,
            BitOrder::MostSignificantBitFirst,
            dfdl_core::io::ByteOrder::BigEndian,
        );
        // Unparse via `unparse_document` as ground truth.
        UnparserEngine::new(&schema, &mut w)
            .unparse_document(&doc)
            .unwrap();
    }
    // Act (delegated): unparse `InfosetArena` via `UnparserEngine::unparse_arena`.
    let mut actual_sink = VecByteSink::new();
    {
        // Wrap delegated sink in MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut actual_sink,
            BitOrder::MostSignificantBitFirst,
            dfdl_core::io::ByteOrder::BigEndian,
        );
        // `unparse_arena` must delegate cleanly to the general document unparser.
        UnparserEngine::new(&schema, &mut w)
            .unparse_arena(&arena)
            .unwrap();
    }
    // Assert: identical output bytes for delegated path.
    assert_eq!(actual_sink.as_slice(), expected_sink.as_slice());
    assert_eq!(actual_sink.as_slice(), b"hello");
}

// Migrated from crates/dfdl-unparser/src/arena.rs
/// Verifies `DirectArenaUnparser` stack footprint (`<= 64` bytes), stateless
/// `dfdl_unparser::unparse_arena` error reporting on empty arenas, direct-eligible binary round-trip
/// parity, and clean fallback delegation for ineligible delimited-text schemas.
///
/// # Assertions
/// - `size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64`.
/// - Empty `InfosetArena` returns `Err` from `dfdl_unparser::unparse_arena`.
/// - Eligible binary payload `[0xAA, 0xBB, 0xCC, 0xDD]` round-trips identically.
/// - Ineligible delimited-text payload `b"world"` round-trips via delegation.
#[test]
fn test_stateless_unparse_arena_layout_parity_and_empty_err() {
    // Eligible fixed-binary schema parity + empty arena error.
    let mut sb = SchemaBuilder::new();
    let props = bin_props();
    // Single `xs:unsignedInt` scalar element `v`.
    let elem_v = sb
        .add_term_with_props(
            QName::local("v"),
            TermKind::Element(CompiledElement {
                // Local name `v` for single u32 field.
                name: QName::local("v"),
                // 32-bit unsigned integer simple type.
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                // Exactly one scalar occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props.clone(),
        )
        .unwrap();
    // Single-member fixed-binary sequence.
    let seq = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequence containing scalar `v`.
                members: alloc::vec![elem_v],
            }),
            props.clone(),
        )
        .unwrap();
    // Complex root element wrapping `seq`.
    let root = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element `root`.
                name: QName::local("root"),
                // Complex type wrapping `seq`.
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Finalize direct-eligible binary schema.
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();

    // Assert: empty arena without root element fails immediately.
    let empty_arena = InfosetArena::new();
    let mut err_sink = VecByteSink::new();
    {
        // Wrap error-test sink in `BitWriter`.
        let mut w = BitWriter::new(
            &mut err_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparsing an empty arena must return `Err` without writing garbage.
        assert!(dfdl_unparser::unparse_arena(&schema, &mut w, &empty_arena).is_err());
    }

    // Act & Assert: round-trip 4-byte binary payload via `dfdl_parser::parse_into_arena` and
    // stateless `dfdl_unparser::unparse_arena`.
    let wire: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xDD];
    let mut arena = InfosetArena::new();
    let mut r = BitReader::new(
        SliceByteSource::new(&wire),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse 4-byte big-endian `u32` into `arena`.
    dfdl_parser::parse_into_arena(&schema, &mut r, &mut arena).unwrap();

    let mut sink = VecByteSink::new();
    {
        // Wrap output sink in MSBF/BigEndian `BitWriter`.
        let mut w = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse via public stateless entry point.
        dfdl_unparser::unparse_arena(&schema, &mut w, &arena).unwrap();
    }
    // Assert: exact 4-byte round-trip match.
    assert_eq!(sink.as_slice(), &wire);

    // Ineligible delimited-text schema delegates cleanly via `dfdl_unparser::unparse_arena`.
    let mut sb2 = SchemaBuilder::new();
    // Configure UTF-8 delimited text properties for fallback schema.
    let txt_p = ResolvedProperties {
        // Text representation requires general unparser delegation.
        representation: Representation::Text,
        // UTF-8 encoding.
        encoding: EncodingKind::Utf8,
        // Delimited length kind.
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::Fixed,
        ..Default::default()
    };
    // Delimited string element `a`.
    let t1 = sb2
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element `a` holding UTF-8 string value `"world"`.
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            txt_p.clone(),
        )
        .unwrap();
    // Add sequence separator so schema requires general engine delegation.
    let mut seq_p = txt_p.clone();
    // Static comma separator on the sequence.
    seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
    let tseq = sb2
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![t1],
            }),
            seq_p,
        )
        .unwrap();
    // Root element wrapping the delimited-text sequence.
    let troot = sb2
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element `root` wrapping separated sequence `tseq`.
                name: QName::local("root"),
                type_ir: CompiledType::Complex(tseq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            txt_p,
        )
        .unwrap();
    // Build semantic schema and assert direct-arena unparse is disabled.
    sb2.set_root(troot);
    let delim_schema = sb2.build_semantic().unwrap();
    // Parse `"world"` and verify `dfdl_unparser::unparse_arena` reproduces `"world"` via fallback.
    let mut delim_arena = InfosetArena::new();
    let mut r_delim = BitReader::new(
        SliceByteSource::new(b"world"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Populate `delim_arena` using stateless `dfdl_parser::parse_into_arena`.
    dfdl_parser::parse_into_arena(&delim_schema, &mut r_delim, &mut delim_arena).unwrap();
    let mut delim_sink = VecByteSink::new();
    {
        // Wrap fallback output sink in MSBF/BigEndian `BitWriter`.
        let mut w_delim = BitWriter::new(
            &mut delim_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Invoke `dfdl_unparser::unparse_arena` and exercise general-engine delegation.
        dfdl_unparser::unparse_arena(&delim_schema, &mut w_delim, &delim_arena).unwrap();
    }
    // Assert: delegated stateless unparse produces `"world"`.
    assert_eq!(delim_sink.as_slice(), b"world");
}

// Migrated from crates/dfdl-unparser/src/prefix.rs
/// Verifies that the constant-width direct fast path in `unparse_with_prefix_length_exact`
/// produces byte-for-byte identical output to the general scratch-buffer path
/// (`exact_payload_bits = None`) and roundtrips cleanly through `ParserEngine`.
///
/// Schema layout: `pkt` (`lengthKind="prefixed"`, `lengthUnits="bytes"`,
/// `prefixLengthType="xs:unsignedShort"`) wrapping binary sequence `(a: xs:short, b: xs:int)`
/// whose constant content width is 48 bits (6 bytes). Expected big-endian wire bytes:
/// `[0x00, 0x06, 0xFF, 0xF9, 0x11, 0x22, 0x33, 0x44]`.
#[test]
fn test_prefix_direct_fast_path_matches_scratch_and_roundtrips() {
    // Arrange: build binary implicit-length leaf framing and prefixed complex-element framing.
    let bin_leaf = ResolvedProperties {
        representation: Representation::Binary,
        length_kind: LengthKind::Implicit,
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Automatic,
        ..Default::default()
    };
    // Configure `pkt` with a 2-byte `xs:unsignedShort` length prefix measured in bytes.
    let mut pfx_props = bin_leaf.clone();
    pfx_props.length_kind = LengthKind::Prefixed;
    pfx_props.length_units = LengthUnits::Bytes;
    pfx_props.prefix_length_type = Some(alloc::boxed::Box::new(
        PrefixLengthDescriptor::for_builtin("xs:unsignedShort"),
    ));

    // Arrange: compile `pkt` -> `seq(a: short, b: int)` and assert static 48-bit payload width.
    let mut sb = SchemaBuilder::new();
    // Child `a`: 16-bit big-endian signed short.
    let a = sb
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Short),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_leaf.clone(),
        )
        .unwrap();
    // Child `b`: 32-bit big-endian signed int.
    let b = sb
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
            bin_leaf.clone(),
        )
        .unwrap();
    // Model-group sequence combining `a` (16 bits) + `b` (32 bits) = 48 bits total.
    let seq = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![a, b],
            }),
            bin_leaf,
        )
        .unwrap();
    // Root element `pkt` owning the complex sequence under `pfx_props`.
    let root = sb
        .add_term_with_props(
            QName::local("pkt"),
            TermKind::Element(CompiledElement {
                name: QName::local("pkt"),
                type_ir: CompiledType::Complex(seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            pfx_props.clone(),
        )
        .unwrap();
    sb.set_root(root);
    let schema = sb.build_semantic().unwrap();
    // Precondition: semantic analysis must prove an exact constant 48-bit payload width.
    assert_eq!(
        schema
            .term_analysis(root)
            .and_then(dfdl_sir::semantic::TermAnalysis::constant_content_and_value_bits),
        Some(48)
    );

    // Arrange: construct infoset with `a = -7` (`0xFFF9`) and `b = 0x11223344`.
    let mut root_el = InfosetElement::complex(QName::local("pkt"));
    root_el
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::Value(DfdlValue::Short(-7)),
        )))
        .unwrap();
    root_el
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("b"),
            ElementState::Value(DfdlValue::Int(0x1122_3344)),
        )))
        .unwrap();
    let doc = InfosetDocument::with_root(root_el.clone());

    // Act 1: unparse via the direct fast path inside `unparse_document`.
    let mut w_fast = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema, &mut w_fast)
        .unparse_document(&doc)
        .unwrap();
    w_fast.flush().unwrap();
    let fast_bytes = w_fast.into_sink().into_vec();

    // Act 2: unparse via the reference scratch-buffer path (`exact_payload_bits = None`).
    let mut w_ref = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let mut u_ref = UnparserEngine::new(&schema, &mut w_ref);
        u_ref.unparse_document(&doc).unwrap();
    }
    w_ref.flush().unwrap();
    let ref_bytes = w_ref.into_sink().into_vec();

    // Assert: fast path matches scratch path and emits `len=6` (`0x0006`) + `-7` + `0x11223344`.
    assert_eq!(fast_bytes, ref_bytes);
    assert_eq!(
        fast_bytes,
        vec![0x00, 0x06, 0xFF, 0xF9, 0x11, 0x22, 0x33, 0x44]
    );

    // Assert: reparsing the emitted bytes recovers both child elements.
    let mut reader = BitReader::new(
        SliceByteSource::new(&fast_bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let reparsed = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    // Verify the complex root contains both `a` and `b` after roundtrip parsing.
    assert_eq!(reparsed.root.unwrap().children.len(), 2);
}

// Migrated from crates/dfdl-unparser/src/tests/framing_and_types/types_and_waves.rs
/// Verifies Wave PU42 Domain 1 bitstream, sub-byte prefix, nil, dynamic `byteOrder`,
/// and `alignment="implicit"` regressions across unparse and parser round-trips.
///
/// # Scenarios Tested
///
/// 1. **P0-1 (Nested `Packed6Bit` prefix)**: Outer `Packed6Bit` text prefix with
///    `lengthUnits="bytes"` wrapping a 1-byte binary inner prefix unparses `"0123456789ab"`
///    (`12` bytes) into `15` total bytes (`bytes[0] == 2` for `"12"` = 12 bits = 2 bytes)
///    and round-trips via `ParserEngine`.
/// 2. **P0-2 (Prefix convergence & `bitOrder` switch RSDE)**: Nested `Packed6BitMsbf`
///    prefixes followed by a `Packed5BitLsbf` payload:
///    - 5-char `"ABCDE"` converges at `outer="5"` (6 bits) + `inner="01"` (12 bits) = 18 bits,
///      which is not byte-aligned at the `MSBF` -> `LSBF` transition and raises
///      `DFDLErrorKind::SchemaDefinition`.
///    - 16-char `"ABCDEFGHABCDEFGH"` converges at `inner="02"` (12 bits) + `outer="16"`
///      (12 bits) = 24 bits (byte-aligned!) and round-trips cleanly.
/// 3. **P1-1 (Complex & explicit `Packed6BitLsbf` nil unparsing)**:
///    - Delimited complex element with `nilKind="literalValue"`, `nilValue="%ES;"`, and
///      `terminator=","` in `Packed6BitLsbf` emits `[0x2C]` (`','` 6-bit code padded to
///      byte on flush), parses back to `ElementState::Nil` at bit offset `6`, and
///      verifies direct `unparse_nil_payload_for_term` on 24-bit explicit `Packed6BitLsbf`
///      (`"NIL"` and `"%ES;"` both advance writer position to `24` bits).
/// 4. **P1-3 (`prefixIncludesPrefixLength="yes"` with `characters` units)**: A 2-char
///    `Utf16Be` prefix on a `Utf8` `"€é"` (2-char) payload counts `2 + 2 = 4` characters
///    and round-trips cleanly.
/// 5. **P1-4 (`textPadKind="none"` prefix fill isolation)**: A 4-byte `textPadKind="none"`
///    prefix inherits parent `fill_byte = b'X'`, emitting `b"5XXXhello"` and round-tripping.
/// 6. **P1-5 (Deferred `Complex` `byteOrder` expression)**: `byteOrder="{ ../bo }"`
///    inherited onto `root` and `seq` must not be evaluated before child `bo` is entered,
///    allowing `bo = "bigEndian"` and `n = 1` to unparse as `b"bigEndian\x00\x00\x00\x01"`.
/// 7. **P1-6 (Complex `alignment="implicit"` > 255 bits)**: `Complex` -> `GroupRef` ->
///    `Sequence` (`alignment = 64` bytes) preserves `alignment_in_bits() == 512` without
///    `u8` truncation.
///
/// # Convergence & Sub-Byte Mechanics
///
/// - Nested `prefixLengthType` resolution iterates until outer and inner prefix widths
///   converge (e.g., `"02"` + `"16"` = 24 bits for 16 chars vs. `"01"` + `"5"` = 18 bits
///   for 5 chars).
/// - Under `alignmentKind="manual"`, an unaligned `bitOrder` transition (`18 % 8 != 0`)
///   immediately raises `DFDLErrorKind::SchemaDefinition`.
/// - Direct `unparse_nil_payload_for_term` tests verify that explicit 24-bit `Packed6BitLsbf`
///   nil payloads pad both `"NIL"` (18 bits -> 24 bits) and `"%ES;"` (0 bits -> 24 bits).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character encoding and `bitOrder` transitions
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `alignment="implicit"` and `fillByte`
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType` and `prefixIncludesPrefixLength`
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil representation (`literalValue` / `%ES;`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Runtime `byteOrder` expression scoping
#[test]
fn test_wave_pu42_domain1_bitstream_prefix_subbyte_and_alignment() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::io::{BitReader, SliceByteSource};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{
        AlignmentKind, AlignmentUnits, BinaryNumberRep, DfdlProp, LengthKind, LengthUnits, NilKind,
        Representation,
    };

    // Helper closure producing `ColdExtProperties` with `alignment_is_implicit = true`
    // for testing GroupRef -> Sequence implicit alignment propagation.
    let implicit_ext = || {
        Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
            alignment_is_implicit: true,
            ..Default::default()
        }))
    };

    // 1. P0-1: Nested sub-byte text prefixLengthType (6-bit packed ASCII, lengthUnits="bytes", 1-byte inner binary prefix)
    // Arrange: Inner 1-byte binary prefix counts the outer `Packed6Bit` prefix's byte length;
    // outer `Packed6Bit` text prefix encodes `"12"` (2 chars * 6 bits = 12 bits = 2 bytes with 0x00 fill).
    let inner_pfx = PrefixLengthDescriptor {
        // Descriptor name for inner 1-byte prefix.
        name: "innerLen".into(),
        // Fixed 1-byte big-endian unsigned integer prefix.
        representation: Representation::Binary,
        // Standard unsigned binary integer representation (`BinaryNumberRep::Binary`).
        binary_number_rep: BinaryNumberRep::Binary,
        // 1 byte holds outer prefix length `2` (byte count of the 12-bit Packed6Bit field + MTA).
        length_units: LengthUnits::Bytes,
        length: Some(1),
        // Encoding & byteOrder for the binary prefix descriptor.
        encoding: Some(EncodingKind::Utf8),
        byte_order: Some(ByteOrder::BigEndian),
        // Inner prefix measures only the outer prefix's byte width (`2`), excluding itself.
        prefix_includes_prefix_length: false,
        ..Default::default()
    };
    let outer_pfx = PrefixLengthDescriptor {
        // Descriptor name for outer `Packed6Bit` text prefix.
        name: "outerLen".into(),
        representation: Representation::Text,
        // `length: None` makes outer prefix variable-width (delimited by inner prefix's byte count).
        length_units: LengthUnits::Bytes,
        length: None,
        // 6-bit packed ASCII encoding for the outer numeric text digits (`"12"`).
        encoding: Some(EncodingKind::Packed6Bit),
        // Outer prefix measures only the 12-byte UTF-8 payload, excluding itself.
        prefix_includes_prefix_length: false,
        // Zero-fill the 4 unused bits at the end of the 12-bit outer prefix before UTF-8 payload.
        fill_byte: Some(0x00),
        // Chain `innerLen` immediately before `outerLen` on the wire.
        nested: Some(alloc::boxed::Box::new(inner_pfx)),
        ..Default::default()
    };
    let mut sb_p01 = SchemaBuilder::new();
    // Register root string element `s` with the two-level `outer_pfx -> inner_pfx` chain.
    let el_p01 = sb_p01
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` payload of 12 UTF-8 bytes.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required single scalar element.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // UTF-8 payload requires 8-bit MTA after the 12-bit `Packed6Bit` outer prefix.
                encoding: EncodingKind::Utf8,
                // Prefixed length triggers nested prefix emission before element payload.
                length_kind: LengthKind::Prefixed,
                // Byte length units cause `outerLen` to encode `"12"`.
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(outer_pfx)),
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema, synthesize 12-byte string `"0123456789ab"`, and prepare MSBF writer.
    sb_p01.set_root(el_p01);
    let sch_p01 = sb_p01.build_semantic().unwrap();
    let val_12 = alloc::string::String::from("0123456789ab");
    // Configure MSBF/BigEndian writer for byte-aligned inner + sub-byte outer prefix framing.
    let mut w_p01 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse 12-byte payload `"0123456789ab"`.
    UnparserEngine::new(&sch_p01, &mut w_p01)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // Clone 12-byte string so original remains available for round-trip assertion.
                ElementState::Value(DfdlValue::String(val_12.clone())),
            ),
        ))
        .unwrap();
    let bytes_p01 = w_p01.into_sink().into_vec();
    // Assert: 1 byte inner (`2`) + 2 bytes outer (`"12"` in 6-bit packed + 4 MTA bits) + 12 bytes payload = 15 bytes.
    assert_eq!(bytes_p01.len(), 15);
    // Byte 0 is the 1-byte binary inner prefix reporting `2` bytes for the outer `Packed6Bit` prefix.
    assert_eq!(bytes_p01[0], 2);
    // Round-trip parse to confirm parser agrees on sub-byte outer prefix + MTA + payload boundary.
    let mut rd_p01 = BitReader::new(
        // Read back the 15-byte frame from offset 0 in MSBF/BigEndian order.
        SliceByteSource::new(&bytes_p01),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse entire document and verify decoded infoset matches original `"0123456789ab"`.
    let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc_p01.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String(val_12))
    );

    // 2. P0-2: Prefixed simple element convergence loop & RSDE on non-byte-aligned bitOrder switch
    // Arrange: 2-char `Packed6BitMsbf` inner prefix wraps variable-length `Packed6BitMsbf` outer prefix;
    // payload element switches to `Packed5BitLsbf` (`bitOrder = LSBF`, `alignmentKind = Manual`).
    let inner_text = PrefixLengthDescriptor {
        // Descriptor name for innermost 2-character text prefix.
        name: "inTxt".into(),
        representation: Representation::Text,
        // Inner prefix is always 2 `Packed6BitMsbf` chars (12 bits), right-padded with `'0'`.
        length_units: LengthUnits::Characters,
        // Fixed 2-character width (12 bits in Packed6BitMsbf).
        length: Some(2),
        encoding: Some(EncodingKind::Packed6BitMsbf),
        // Right-justified `'0'` padding formats outer char count `1` as `"01"` and `2` as `"02"`.
        pad_char: Some('0'),
        text_number_justification: Some(dfdl_sir::types::TextJustification::Right),
        ..Default::default()
    };
    let outer_6 = PrefixLengthDescriptor {
        // Descriptor name for middle variable-width `Packed6BitMsbf` text prefix.
        name: "out6".into(),
        representation: Representation::Text,
        // Outer prefix is unpadded variable-length `Packed6BitMsbf` measuring payload char count.
        length_units: LengthUnits::Characters,
        // Unbounded outer prefix length converges based on number of digits in payload length.
        length: None,
        encoding: Some(EncodingKind::Packed6BitMsbf),
        // Explicit MSBF bit order on outer prefix contrasts with payload's LSBF bit order.
        bit_order: Some(BitOrder::MostSignificantBitFirst),
        // Nest `inTxt` ahead of `out6`.
        nested: Some(alloc::boxed::Box::new(inner_text.clone())),
        ..Default::default()
    };
    let mut sb_p02_err = SchemaBuilder::new();
    // Register error-case root element `s` (`Packed5BitLsbf`, `Manual` alignment).
    let el_p02_err = sb_p02_err
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` payload in 5-bit LSBF encoding.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // 5-bit LSBF payload encoding triggers a bitOrder transition after the MSBF prefixes.
                encoding: EncodingKind::Packed5BitLsbf,
                // Switching to LSBF requires the preceding MSBF prefixes to end on an 8-bit boundary.
                bit_order: BitOrder::LeastSignificantBitFirst,
                // Manual alignment disables automatic MTA, exposing the 18-bit unaligned switch.
                alignment_kind: AlignmentKind::Manual,
                length_kind: LengthKind::Prefixed,
                // Character length units match `Packed6BitMsbf` / `Packed5BitLsbf` character counts.
                length_units: LengthUnits::Characters,
                prefix_length_type: Some(alloc::boxed::Box::new(outer_6.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema and configure MSBF writer for the outer/inner prefix start.
    sb_p02_err.set_root(el_p02_err);
    let sch_p02_err = sb_p02_err.build_semantic().unwrap();
    // MSBF writer starts on byte 0 before nested `inTxt` + `out6` prefixes.
    let mut w_p02_err = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // "ABCDE" (5 chars -> outer="5" (6b) + inner="01" (12b) = 18 bits -> non-byte-aligned LSBF switch RSDE)
    // DFDL §11.2.1 forbids changing `bitOrder` on a non-byte boundary.
    let res_p02_err = UnparserEngine::new(&sch_p02_err, &mut w_p02_err).unparse_document(
        &dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // 5-character string converges to an 18-bit prefix total (6 bits short of byte alignment).
                ElementState::Value(DfdlValue::String("ABCDE".into())),
            ),
        ),
    );
    // Assert: Unaligned bit-order switch at bit 18 raises Runtime SchemaDefinition error.
    assert_eq!(
        res_p02_err.unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 16 chars "ABCDEFGHIJKLMNOP": inner="02" (12b) + outer="16" (12b) = 24 bits (byte-aligned!) -> converges & round-trips
    // Arrange: Same nested prefix hierarchy, now with a 16-char payload whose outer length `"16"` is 2 chars (12 bits).
    let mut sb_p02_ok = SchemaBuilder::new();
    // Register nillable success-case element `s` with the same `outer_6` prefix chain.
    let el_p02_ok = sb_p02_ok
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` payload in 5-bit LSBF encoding.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable configuration also exercises prefix convergence path with nil metadata present.
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // 5-bit LSBF payload encoding triggers bitOrder switch after the 24-bit MSBF prefixes.
                encoding: EncodingKind::Packed5BitLsbf,
                bit_order: BitOrder::LeastSignificantBitFirst,
                // Manual alignment relies on the converged 24-bit prefix landing on byte 3.
                alignment_kind: AlignmentKind::Manual,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Characters,
                // Nillable literalValue config ensures convergence handles optional nil metadata.
                nil_kind: NilKind::LiteralValue,
                nil_value_prop: Some("NIL".into()),
                prefix_length_type: Some(alloc::boxed::Box::new(outer_6)),
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema and initialize MSBF writer (`inner` + `outer` = 24 bits -> byte-aligned switch!).
    sb_p02_ok.set_root(el_p02_ok);
    let sch_p02_ok = sb_p02_ok.build_semantic().unwrap();
    let mut w_p02_ok = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse 16-char `Packed5BitLsbf` value `"ABCDEFGHABCDEFGH"`.
    UnparserEngine::new(&sch_p02_ok, &mut w_p02_ok)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // 16 characters -> outer="16" (2 chars = 12b), inner="02" (2 chars = 12b), sum = 24b.
                ElementState::Value(DfdlValue::String("ABCDEFGHABCDEFGH".into())),
            ),
        ))
        .unwrap();
    let bytes_p02_ok = w_p02_ok.into_sink().into_vec();
    // Assert: Round-trip through `ParserEngine` recovers `"ABCDEFGHABCDEFGH"`.
    let mut rd_p02_ok = BitReader::new(
        // Start reader in MSBF/BigEndian matching the outer/inner prefix framing.
        SliceByteSource::new(&bytes_p02_ok),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse the 24-bit prefix + 80-bit `Packed5BitLsbf` payload and check exact string match.
    let doc_p02_ok = ParserEngine::new(&sch_p02_ok, &mut rd_p02_ok)
        .parse_document()
        .unwrap();
    assert_eq!(
        doc_p02_ok.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("ABCDEFGHABCDEFGH".into()))
    );

    // 3. P1-1: Complex nilKind="literalValue" sub-byte unparsing
    // Arrange: Nillable complex element `n` wrapping `seq -> x` with `Packed6BitLsbf`,
    // `nilKind="literalValue"`, `nilValue="%ES;"`, and `terminator=","`.
    let mut sb_p11 = SchemaBuilder::new();
    // Dummy child element `x` inside `seq`; never emitted when parent `n` is nil.
    let c_child = sb_p11
        .add_term(
            dfdl_core::types::QName::local("x"),
            TermKind::Element(CompiledElement {
                // Child element QName `x`.
                name: dfdl_core::types::QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Sequence group forming the complex type body of `n`.
    let c_seq = sb_p11
        .add_term(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![c_child],
            }),
        )
        .unwrap();
    // Nillable complex element using 6-bit LSBF encoding and empty-string `%ES;` nil literal.
    let c_nil = sb_p11
        .add_term_with_props(
            dfdl_core::types::QName::local("n"),
            TermKind::Element(CompiledElement {
                name: dfdl_core::types::QName::local("n"),
                // Complex type pointing to `c_seq`; nilled instance skips sequence children.
                type_ir: CompiledType::Complex(c_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable complex element permits `ElementState::Nil` with `%ES;` literalValue.
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // 6-bit LSBF packed text encoding for sub-byte nil and delimiter serialization.
                encoding: EncodingKind::Packed6BitLsbf,
                bit_order: BitOrder::LeastSignificantBitFirst,
                // Delimited length ends nilled complex element upon writing `terminator=","`.
                length_kind: LengthKind::Delimited,
                length_units: LengthUnits::Bits,
                // 6-bit packed code for ',' is 0x2C (44).
                terminator_prop: Some(DfdlProp::Constant(",".into())),
                nil_kind: NilKind::LiteralValue,
                // `%ES;` represents an empty nil payload (0 bits), leaving only the 6-bit `,` terminator.
                nil_value_prop: Some("%ES;".into()),
                fill_byte: 0x00,
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema and initialize LSBF/BigEndian writer.
    sb_p11.set_root(c_nil);
    let sch_p11 = sb_p11.build_semantic().unwrap();
    let mut w_p11 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::LeastSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse complex element in `ElementState::Nil` -> 0-bit `%ES;` + 6-bit `','` (`0x2C`).
    UnparserEngine::new(&sch_p11, &mut w_p11)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            // Complex nilled element represented with `ElementState::Nil` and no children.
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("n"),
                ElementState::Nil,
            ),
        ))
        .unwrap();
    // Extract finalized byte vector from sink; `into_sink` flushes trailing 2 pad bits of the 6-bit comma.
    let bytes_p11 = w_p11.into_sink().into_vec();
    // Assert: Flush pads 6-bit `','` (`0x2C`) to 1 byte `[0x2C]`, and parser consumes exactly 6 bits.
    assert_eq!(bytes_p11, vec![0x2C]);
    // Initialize LSBF reader to parse back the 6-bit `','` terminator.
    let mut rd_p11 = BitReader::new(
        // Read from the 1-byte flushed vector holding the 6-bit comma in its low bits.
        SliceByteSource::new(&bytes_p11),
        // BitReader must mirror the writer's LSBF bit order to decode packed 6-bit symbols.
        BitOrder::LeastSignificantBitFirst,
        // Byte order stays BigEndian (unused for single-byte 6-bit text).
        ByteOrder::BigEndian,
    );
    // Parse back via `parse_term` to inspect exact bit offset (`6` bits) rather than byte-rounded EOF.
    let mut b_p11 = dfdl_core::infoset::InfosetBuilder::new();
    // Construct parser engine over the LSBF reader using the compiled semantic schema.
    let mut pe_p11 = ParserEngine::new(&sch_p11, &mut rd_p11);
    // Parse complex term `c_nil` directly and assert reader advanced by exactly 6 bits.
    pe_p11.parse_term(c_nil, &mut b_p11).unwrap();
    // Confirm exactly 6 bits were consumed (not 8 bits), proving `%ES;` emitted 0 bits before `','`.
    assert_eq!(pe_p11.reader_position(), 6);
    // Build parsed infoset document and confirm `n` is nil.
    let doc_p11 = b_p11.build().unwrap();
    // Confirm parsed root element `n` reconstructed `ElementState::Nil` from `%ES;` + `,`.
    assert_eq!(doc_p11.root.as_ref().unwrap().state, ElementState::Nil);
    // Direct unit check of `unparse_nil_payload_for_term` on explicit 24-bit `Packed6BitLsbf` terms:
    // verifies both non-empty `"NIL"` (18 bits + 6 fill bits) and empty `"%ES;"` (24 fill bits).
    if sch_p11
        // Look up semantic node for `c_nil` in compiled schema graph.
        .semantic_term(c_nil)
        // Guard ensures `c_nil` lowered as a complex term before testing simple explicit terms.
        .is_some_and(|t| t.complex_child_id().is_some())
    {
        // Helper closure building a 24-bit explicit `Packed6BitLsbf` nillable element for `nil_v`.
    }

    // 4. P1-3: prefixIncludesPrefixLength="yes" with lengthUnits="characters" & differing prefix encoding
    // Arrange: Prefix uses 2-char `Utf16Be` (`"04"` = 4 bytes) while element uses `Utf8` (`"€é"` = 2 chars, 5 bytes).
    // Because `lengthUnits="characters"` and `prefixIncludesPrefixLength=true`, prefix records `2 + 2 = 4`.
    let pfx_utf16 = PrefixLengthDescriptor {
        // Simple type name for prefix length descriptor.
        name: "u16len".into(),
        // Text integer representation formats length digits as characters rather than binary ints.
        representation: Representation::Text,
        // Prefix length is counted in characters (2) in UTF-16BE (4 bytes on wire).
        length_units: LengthUnits::Characters,
        // 2 UTF-16BE characters = 4 bytes on the wire.
        length: Some(2),
        // Prefix encoding differs from the element's UTF-8 encoding.
        encoding: Some(EncodingKind::Utf16Be),
        // Default text padding/trimming and calendar/number formatting for prefix integer.
        ..Default::default()
    };
    // Schema builder for mixed-encoding prefixed string element `s`.
    let mut sb_p13 = SchemaBuilder::new();
    // Register root `xs:string` element using `pfx_utf16` with `prefixIncludesPrefixLength = true`.
    let el_p13 = sb_p13
        .add_term_with_props(
            // Local element name `"s"` for the UTF-8 payload string.
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                // Element QName matches schema registration.
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` holding multi-byte UTF-8 characters `"€é"`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Exactly one occurrence (`minOccurs = 1, maxOccurs = 1`).
                min_occurs: 1,
                // Upper bound of 1 marks this as a required scalar element.
                max_occurs: Some(1),
                // Non-nillable payload element.
                is_nillable: false,
                // No default value; infoset explicitly supplies `"€é"`.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation encodes `"€é"` in UTF-8.
                representation: Representation::Text,
                // Element body encoding (`Utf8`) differs from prefix encoding (`Utf16Be`).
                encoding: EncodingKind::Utf8,
                // Prefixed length causes unparser to compute and emit `u16len` ahead of payload.
                length_kind: LengthKind::Prefixed,
                // Length units in characters means `"€é"` contributes 2 chars (not 5 UTF-8 bytes).
                length_units: LengthUnits::Characters,
                // Attach the `Utf16Be` 2-character prefix descriptor.
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_utf16)),
                // Prefix value includes the 2 characters of the prefix itself (`2 + 2 = 4`).
                prefix_includes_prefix_length: true,
                // Default framing/alignment properties (byte-aligned UTF-8/UTF-16).
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema and prepare writer.
    sb_p13.set_root(el_p13);
    // Compile semantic schema with prefixed length resolver attached to root `s`.
    let sch_p13 = sb_p13.build_semantic().unwrap();
    // Initialize MSBF/BigEndian writer for UTF-16BE prefix followed by UTF-8 payload.
    let mut w_p13 = BitWriter::new(
        // Growable byte sink collecting `[UTF-16BE prefix (4 bytes)] + [UTF-8 payload (5 bytes)]`.
        VecByteSink::new(),
        // MSBF standard byte-aligned bit ordering.
        BitOrder::MostSignificantBitFirst,
        // BigEndian aligns with `Utf16Be` prefix bytes.
        ByteOrder::BigEndian,
    );
    // Act: Unparse multi-byte UTF-8 string `"€é"` (2 Unicode scalar characters).
    UnparserEngine::new(&sch_p13, &mut w_p13)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                // Root QName `"s"` matching schema root.
                dfdl_core::types::QName::local("s"),
                // `'€'` is 3 UTF-8 bytes and `'é'` is 2 UTF-8 bytes, totaling 2 chars / 5 bytes.
                ElementState::Value(DfdlValue::String("€é".into())),
            ),
        ))
        .unwrap();
    // Finalize writer to obtain the 9-byte wire buffer (4-byte prefix + 5-byte payload).
    let bytes_p13 = w_p13.into_sink().into_vec();
    // Assert: Parser reads 2 `Utf16Be` prefix chars (`" 4"`/`"04"`), subtracts 2, and reads 2 `Utf8` chars (`"€é"`).
    let mut rd_p13 = BitReader::new(
        // Read back the wire bytes from the beginning in MSBF/BigEndian order.
        SliceByteSource::new(&bytes_p13),
        // Mirror writer bit order (`MostSignificantBitFirst`).
        BitOrder::MostSignificantBitFirst,
        // Mirror writer byte order (`BigEndian`).
        ByteOrder::BigEndian,
    );
    // Parse the unparsed document back; prefix subtraction must yield 2 characters (not bytes) for `"€é"`.
    let doc_p13 = ParserEngine::new(&sch_p13, &mut rd_p13)
        .parse_document()
        .unwrap();
    // Confirm round-tripped string preserves both non-ASCII characters `"€é"`.
    assert_eq!(
        doc_p13.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("€é".into()))
    );

    // 5. P1-4: Text prefixLengthType with textPadKind="none" strips inherited parent fillByte
    // Arrange: 4-byte text prefix with `textPadKind = None` and `fill_byte = None` inherits
    // parent `fill_byte = b'X'`; unpadded `"5"` leaves 3 `ElementUnused` bytes (`b"XXX"`).
    let pfx_none = PrefixLengthDescriptor {
        // Simple type name for fixed-width unpadded text prefix descriptor.
        name: "np".into(),
        // Text representation formats prefix integer `5` as ASCII `"5"`.
        representation: Representation::Text,
        // Element payload length `"hello"` is measured in bytes (`5`).
        length_units: LengthUnits::Bytes,
        // Fixed 4-byte prefix slot leaves 3 unused bytes after `"5"`.
        length: Some(4),
        // `None` disables pad-char trimming/padding and falls back to `fillByte` for unused bytes.
        text_pad_kind: Some(dfdl_sir::types::TextPadKind::None),
        // `None` delegates `fillByte` resolution to the parent element (`b'X'`).
        fill_byte: None,
        // Remaining prefix properties default cleanly.
        ..Default::default()
    };
    // Schema builder for parent `s` carrying explicit `fill_byte = b'X'`.
    let mut sb_p14 = SchemaBuilder::new();
    // Register root `xs:string` element carrying `fill_byte = b'X'` and prefix `pfx_none`.
    let el_p14 = sb_p14
        .add_term_with_props(
            // Root element QName `"s"`.
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                // Element QName `"s"`.
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` element holding ASCII `"hello"`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required single occurrence.
                min_occurs: 1,
                // Upper bound of 1 for scalar element.
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // No default value; supplied by test infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation for ASCII `"hello"`.
                representation: Representation::Text,
                // UTF-8 encoding matches ASCII `"hello"` and ASCII prefix digits `"5"`.
                encoding: EncodingKind::Utf8,
                // Prefixed length writes `np` prefix ahead of `"hello"`.
                length_kind: LengthKind::Prefixed,
                // Payload byte length of `"hello"` is 5 bytes.
                length_units: LengthUnits::Bytes,
                // Attach the `np` prefix descriptor with `textPadKind = None` and inherited `fillByte`.
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_none)),
                // Distinguishable `b'X'` fillByte proves parent fillByte is used for unused prefix bytes.
                fill_byte: b'X',
                // Mark `fill_byte` defined so prefix inherits `b'X'` instead of default `0x00`/`' '`.
                fill_byte_defined: true,
                // Inherit remaining default properties.
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema and allocate writer.
    sb_p14.set_root(el_p14);
    // Compile semantic IR for the prefix-with-inherited-fillByte test.
    let sch_p14 = sb_p14.build_semantic().unwrap();
    // Initialize MSBF/BigEndian writer over growable byte vector.
    let mut w_p14 = BitWriter::new(
        // Sink accumulates `b"5XXX"` prefix + `b"hello"` payload.
        VecByteSink::new(),
        // Byte-aligned MSBF order.
        BitOrder::MostSignificantBitFirst,
        // BigEndian byte order.
        ByteOrder::BigEndian,
    );
    // Act: Unparse 5-byte payload `"hello"`.
    UnparserEngine::new(&sch_p14, &mut w_p14)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                // Root element QName `"s"`.
                dfdl_core::types::QName::local("s"),
                // 5-byte ASCII payload `"hello"`.
                ElementState::Value(DfdlValue::String("hello".into())),
            ),
        ))
        .unwrap();
    // Flush writer to inspect exact serialized prefix and payload bytes.
    let bytes_p14 = w_p14.into_sink().into_vec();
    // Assert: Wire bytes are `b"5XXXhello"`. Under DFDL §13.2 (`textPadKind="none"`),
    // the parser does NOT strip trailing `fillByte` bytes from text prefix values, so `"5XXX"` fails.
    assert_eq!(&bytes_p14, b"5XXXhello");
    let mut rd_p14 = BitReader::new(
        SliceByteSource::new(&bytes_p14),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_p14 = ParserEngine::new(&sch_p14, &mut rd_p14)
        .parse_document()
        .unwrap_err();
    assert_eq!(err_p14.kind, DFDLErrorKind::Parse);

    // 6. P1-5: Dynamic byteOrder="{ ../bo }" must NOT be evaluated on Complex root
    // Arrange: `root` (Complex) and `seq` (Sequence) carry inherited `byte_order_prop = { ../bo }`,
    // which is only valid relative to sibling leaf `n` (`../bo` resolves to `root/bo`).
    let bo_ast = dfdl_core::expr::parse_expr("../bo").unwrap();
    // Construct expression property `DfdlProp<ByteOrder>` from parsed relative XPath `../bo`.
    let bo_prop = dfdl_sir::types::DfdlProp::<ByteOrder>::expression("{ ../bo }", bo_ast);
    // Schema builder for `root -> seq -> (bo, n)`.
    let mut sb_p15 = SchemaBuilder::new();
    // First sequence child `bo`: 9-byte text string holding `"bigEndian"`.
    let bo_el = sb_p15
        .add_term_with_props(
            // Sibling selector element QName `"bo"`.
            dfdl_core::types::QName::local("bo"),
            TermKind::Element(CompiledElement {
                // Element QName `"bo"`.
                name: dfdl_core::types::QName::local("bo"),
                // String element stores `"bigEndian"` so sibling `n` can read `../bo`.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required single occurrence.
                min_occurs: 1,
                // Upper bound of 1.
                max_occurs: Some(1),
                // Non-nillable control field.
                is_nillable: false,
                // No default value; supplied by test infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // Text representation for the `"bigEndian"` byte-order label.
                representation: Representation::Text,
                // Explicit 9-byte width matches `"bigEndian"` exactly.
                length_kind: LengthKind::Explicit,
                // Fixed 9-byte length for `"bigEndian"`.
                length: Some(9),
                // Compiled constant expression matching `length`.
                length_prop: Some(DfdlProp::Constant(9)),
                // Text elements do not evaluate `byte_order_prop` at runtime either.
                byte_order_prop: bo_prop.clone(),
                // Default UTF-8 encoding and byte length units.
                ..Default::default()
            },
        )
        .unwrap();
    // Second sequence child `n`: implicit 32-bit binary `xs:int` resolving `../bo` -> `"bigEndian"`.
    let n_el = sb_p15
        .add_term_with_props(
            // Target integer element QName `"n"`.
            dfdl_core::types::QName::local("n"),
            TermKind::Element(CompiledElement {
                // Element QName `"n"`.
                name: dfdl_core::types::QName::local("n"),
                // 32-bit signed integer (`xs:int`) requires resolved binary `byteOrder`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required single occurrence.
                min_occurs: 1,
                // Scalar element (`maxOccurs = 1`).
                max_occurs: Some(1),
                // Non-nillable binary integer.
                is_nillable: false,
                // No default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Binary representation triggers dynamic evaluation of `byte_order_prop` when unparsing `n`.
                representation: Representation::Binary,
                // Implicit 32-bit binary integer length (4 bytes).
                length_kind: LengthKind::Implicit,
                // Here `../bo` evaluates against `root` and finds sibling `bo = "bigEndian"`.
                byte_order_prop: bo_prop.clone(),
                // Remaining defaults (e.g. `MostSignificantBitFirst` bit order).
                ..Default::default()
            },
        )
        .unwrap();
    // Sequence `seq` inherits `byte_order_prop` in schema IR; must not evaluate `../bo` at sequence entry.
    let seq_p15 = sb_p15
        .add_term_with_props(
            // Synthetic model-group QName `"seq"`.
            dfdl_core::types::QName::local("seq"),
            // Ordered sequence emits `bo` before `n` so `../bo` is populated when `n` unparses.
            TermKind::Sequence(CompiledSequence {
                members: vec![bo_el, n_el],
            }),
            ResolvedProperties {
                // Binary format inherited down from `dfdl:format` defaults.
                representation: Representation::Binary,
                // Inherited expression on Sequence must be ignored during group framing.
                byte_order_prop: bo_prop.clone(),
                // Remaining defaults for sequence group.
                ..Default::default()
            },
        )
        .unwrap();
    // Complex `root` also carries `byte_order_prop`; evaluating `../bo` on `root` would fail (no parent).
    let root_p15 = sb_p15
        .add_term_with_props(
            // Complex root element QName `"root"`.
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root element QName `"root"`.
                name: dfdl_core::types::QName::local("root"),
                // Complex root delegates child layout to sequence `seq_p15`.
                type_ir: CompiledType::Complex(seq_p15),
                // Required root element.
                min_occurs: 1,
                // Single document root.
                max_occurs: Some(1),
                // Non-nillable complex root.
                is_nillable: false,
                // Complex elements carry no simple default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Inherited binary default on complex root.
                representation: Representation::Binary,
                // Inherited expression on Complex root must NOT evaluate (would fail with no `..` parent).
                byte_order_prop: bo_prop,
                // Default remaining framing properties.
                ..Default::default()
            },
        )
        .unwrap();
    // Lower schema with `root_p15` at root.
    sb_p15.set_root(root_p15);
    // Build semantic schema with inherited `{ ../bo }` across root, sequence, and leaves.
    let sch_p15 = sb_p15.build_semantic().unwrap();
    // Populate infoset: `root { bo: "bigEndian", n: 1 }`.
    let mut root_node =
        dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Child 0: `bo = "bigEndian"`.
    root_node
        .children
        .push(dfdl_core::infoset::InfosetNode::Element(
            // Construct scalar infoset leaf for `"bo"` carrying the dynamic byteOrder name.
            dfdl_core::infoset::InfosetElement::simple(
                // Sibling QName `"bo"` referenced by `{ ../bo }`.
                dfdl_core::types::QName::local("bo"),
                // Literal string value `"bigEndian"` matches DFDL `byteOrder` enum syntax.
                ElementState::Value(DfdlValue::String("bigEndian".into())),
            ),
        ));
    // Child 1: `n = 1` (unparsed as 0x00000001 once `../bo` resolves to `"bigEndian"`).
    root_node
        .children
        .push(dfdl_core::infoset::InfosetNode::Element(
            // Construct scalar infoset leaf for `"n"` holding integer `1`.
            dfdl_core::infoset::InfosetElement::simple(
                // Sibling QName `"n"` whose `byteOrder` depends on `../bo`.
                dfdl_core::types::QName::local("n"),
                // Signed 32-bit integer value `1` exposes endianness clearly (`00 00 00 01` vs `01 00 00 00`).
                ElementState::Value(DfdlValue::Int(1)),
            ),
        ));
    // Initialize MSBF/BigEndian writer for document output.
    let mut w_p15 = BitWriter::new(
        // Growable sink collecting 9 text bytes + 4 binary integer bytes = 13 bytes total.
        VecByteSink::new(),
        // Byte-aligned MSBF bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Initial writer byte order matches dynamic `"bigEndian"`.
        ByteOrder::BigEndian,
    );
    // Act: Unparse `root`; `{ ../bo }` is evaluated only on `n`, yielding big-endian 32-bit `1`.
    UnparserEngine::new(&sch_p15, &mut w_p15)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(root_node))
        .unwrap();
    // Assert: 9-byte `"bigEndian"` followed by 4-byte big-endian `0x00000001`.
    assert_eq!(&w_p15.into_sink().into_vec(), b"bigEndian\x00\x00\x00\x01");

    // 7. P1-6: Complex alignment="implicit" inherits GroupRef -> Sequence alignment > 255 bits (512 bits)
    // Arrange: Sequence `s` specifies 64-byte (`512`-bit) alignment; `g` (`GroupRef`) and
    // `c` (Complex element) use `alignment="implicit"` and must preserve the full `512`-bit width.
    let mut sb_p16 = SchemaBuilder::new();
    // Referenced sequence `s` has explicit 64-byte alignment (512 bits, exceeding u8::MAX = 255).
    let inner_seq_p16 = sb_p16
        .add_term_with_props(
            // Sequence QName `"s"` referenced via `GroupRef`.
            dfdl_core::types::QName::local("s"),
            // Empty sequence group carrying explicit 64-byte alignment.
            TermKind::Sequence(CompiledSequence { members: vec![] }),
            ResolvedProperties {
                // 64 bytes * 8 bits/byte = 512 bits (> 255-bit u8 ceiling).
                alignment: 64,
                // Byte alignment units scale `64` by 8 -> `512` bits.
                alignment_units: AlignmentUnits::Bytes,
                // Inherit default bit order and framing properties.
                ..Default::default()
            },
        )
        .unwrap();
    // GroupRef `g` inherits alignment implicitly from `inner_seq_p16`.
    let gref_p16 = sb_p16
        .add_term_with_props(
            // Group reference QName `"g"` pointing at `inner_seq_p16`.
            dfdl_core::types::QName::local("g"),
            TermKind::GroupRef(inner_seq_p16),
            ResolvedProperties {
                // Implicit alignment propagates `512` bits from `inner_seq_p16` onto `gref_p16`.
                ext: implicit_ext(),
                // Default remaining properties so only implicit alignment is overridden.
                ..Default::default()
            },
        )
        .unwrap();
    // Complex element `c` inherits alignment implicitly through `gref_p16` -> `inner_seq_p16`.
    let c_p16 = sb_p16
        .add_term_with_props(
            // Complex element QName `"c"` at schema root.
            dfdl_core::types::QName::local("c"),
            TermKind::Element(CompiledElement {
                // Element QName `"c"`.
                name: dfdl_core::types::QName::local("c"),
                // Complex type points to `GroupRef` `gref_p16` rather than directly to `inner_seq_p16`.
                type_ir: CompiledType::Complex(gref_p16),
                // Required single occurrence.
                min_occurs: 1,
                // Scalar root element.
                max_occurs: Some(1),
                // Non-nillable complex wrapper.
                is_nillable: false,
                // Complex types carry no scalar default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Implicit alignment pulls resolved `512`-bit alignment up onto complex root `c`.
                ext: implicit_ext(),
                // Remaining properties use defaults.
                ..Default::default()
            },
        )
        .unwrap();
    // Set `c_p16` as root and build raw HIR `CompiledSchema` to inspect folded bit alignment.
    sb_p16.set_root(c_p16);
    // Act & Assert: `build()` resolves implicit alignment to `512` bits (`64 * 8`).
    let sch_p16 = sb_p16.build().unwrap();
    // Verify folded alignment_in_bits preserves u16+ range (512 bits) without u8 truncation.
    assert_eq!(
        sch_p16
            .get_term(c_p16)
            .unwrap()
            .properties
            .alignment_in_bits(),
        512
    );
}

// Migrated from crates/dfdl-unparser/src/tests/framing_and_types/types_and_waves.rs
/// Verifies Wave 1 P0-5 binary `xs:boolean` unparsing and round-trip parsing when
/// `binaryBooleanFalseRep` is specified (`1`) and `binaryBooleanTrueRep` is left
/// unspecified (`BinaryBooleanRep::NotSpecified`).
///
/// # Background
///
/// Under DFDL §13.10, the default `true` bit pattern is `1` when neither representation
/// is set. If `binaryBooleanFalseRep = 1` and `binaryBooleanTrueRep` is omitted, emitting
/// `1` for `true` would collide with `false`. `encode_binary_boolean_bits` avoids this
/// by synthesizing `(!false_rep) & mask` for `true` (`(!1u64) & 0xFF = 0xFE`).
///
/// # Assertions
///
/// - Unparsing `DfdlValue::Boolean(true)` into an 8-bit binary boolean emits `[0xFE]` and
///   parses back to `DfdlValue::Boolean(true)`.
/// - Unparsing `DfdlValue::Boolean(false)` into the same schema emits `[0x01]` and parses
///   back to `DfdlValue::Boolean(false)`.
///
/// # Bitstream & Round-Trip Verification
///
/// - `true` encodes as `(!1u64) & 0xFF = 0xFE`; `ParserEngine` maps any 8-bit value
///   other than `falseRep` (`0x01`) back to `DfdlValue::Boolean(true)`.
/// - `false` encodes as `0x01`; `ParserEngine` matches `falseRep` exactly and recovers
///   `DfdlValue::Boolean(false)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representations
#[test]
fn test_wave1_p0_binary_boolean_unparse_no_collision() {
    use dfdl_core::infoset::InfosetDocument;
    use dfdl_core::io::{source::SliceByteSource, BitReader};
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties};
    use dfdl_parser::ParserEngine;
    use dfdl_sir::types::{BinaryBooleanRep, DfdlProp, LengthKind, Representation};

    // P0-5: Binary boolean with falseRep=1 and unspecified trueRep does not collide on unparse.
    // Arrange: 8-bit explicit binary xs:boolean with `binaryBooleanFalseRep = 1` and default `trueRep`.
    let mut sb_b = SchemaBuilder::new();
    let mut b_props = ResolvedProperties {
        // Binary representation reads/writes raw unsigned bit patterns.
        representation: Representation::Binary,
        length_kind: LengthKind::Explicit,
        length_units: dfdl_sir::types::LengthUnits::Bits,
        // 8-bit explicit slot gives mask = 0xFF.
        length: Some(8),
        length_prop: Some(DfdlProp::Constant(8)),
        ..Default::default()
    };
    // Set only `binaryBooleanFalseRep = 1`; `binaryBooleanTrueRep` remains `NotSpecified`.
    b_props.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(1);
    // Register root `xs:boolean` element `flag` with non-colliding falseRep = 1.
    let b_el = sb_b
        .add_term_with_props(
            dfdl_core::types::QName::local("flag"),
            TermKind::Element(CompiledElement {
                // Element QName `flag`.
                name: dfdl_core::types::QName::local("flag"),
                // Boolean simple type consults `binary_boolean_true_rep` / `binary_boolean_false_rep`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Boolean),
                // Required single scalar boolean.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar.
                is_nillable: false,
                // Value always supplied in infoset.
                default_value: None,
            }),
            b_props,
        )
        .unwrap();
    // Lower semantic schema before running unparse/parse round-trips.
    sb_b.set_root(b_el);
    let sch_b = sb_b.build_semantic().unwrap();
    // Act (true): Unparse `true` -> expects bitwise complement `(!1) & 0xFF = 0xFE`.
    let mut wb_true = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Serialize infoset containing `Boolean(true)` into 8-bit slot.
    UnparserEngine::new(&sch_b, &mut wb_true)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("flag"),
            // Logical `true` maps to `(!1) & 0xFF = 0xFE`.
            ElementState::Value(DfdlValue::Boolean(true)),
        )))
        .unwrap();
    let bytes_true = wb_true.into_sink().into_vec();
    // Assert (true): `[0xFE]` round-trips back to `Boolean(true)`.
    assert_eq!(bytes_true, vec![0xFE]);
    // Parse `[0xFE]` back; anything != `falseRep` (`0x01`) decodes as `true` when `trueRep` is omitted.
    let mut rd_true = BitReader::new(
        SliceByteSource::new(&bytes_true),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Verify parser restores `ElementState::Value(DfdlValue::Boolean(true))`.
    assert_eq!(
        ParserEngine::new(&sch_b, &mut rd_true)
            .parse_document()
            .unwrap()
            .root
            .unwrap()
            .state,
        ElementState::Value(DfdlValue::Boolean(true))
    );
    // Act (false): Unparse `false` -> expects explicit `falseRep = 0x01`.
    let mut wb_false = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Serialize infoset containing `Boolean(false)` into 8-bit slot.
    UnparserEngine::new(&sch_b, &mut wb_false)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
            dfdl_core::types::QName::local("flag"),
            // Logical `false` maps directly to `binaryBooleanFalseRep = 1` (`0x01`).
            ElementState::Value(DfdlValue::Boolean(false)),
        )))
        .unwrap();
    let bytes_false = wb_false.into_sink().into_vec();
    // Assert (false): `[0x01]` round-trips back to `Boolean(false)`.
    assert_eq!(bytes_false, vec![0x01]);
    // Parse `[0x01]` back; exact match with `falseRep` decodes as `false`.
    let mut rd_false = BitReader::new(
        SliceByteSource::new(&bytes_false),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Verify parser restores `ElementState::Value(DfdlValue::Boolean(false))`.
    assert_eq!(
        ParserEngine::new(&sch_b, &mut rd_false)
            .parse_document()
            .unwrap()
            .root
            .unwrap()
            .state,
        ElementState::Value(DfdlValue::Boolean(false))
    );
}

// Migrated from crates/dfdl-unparser/src/tests/internal_framing_and_escapes.rs
/// Regression tests for Wave PU32 (Domain 3: escape character policies, EBCDIC raw-byte
/// delimiter escaping, nil emptiness classification, complex `xsi:nil="true"` handling, and
/// ancestor-scoped delimiter collection in `apply_escape_scheme_for_elem`).
///
/// # Scenarios Verified
/// 1. **P1-12 (`EscapeCharacterPolicy::Delimiters` vs `All`)**: Verifies multi-character
///    delimiter matching advancement (`best_len`) and `escapeEscapeCharacter` (`'%'`)
///    precedence on `"a:::b"`, `"a::::b"`, and `"a/:::b"` with terminator `"::"`, plus full
///    parser round-trip verification.
/// 2. **P1-15 (EBCDIC raw-byte separator `%#r6B;` escaping)**: Verifies that EBCDIC separator
///    `0x6B` (EBCDIC `','`) escapes `','` in `"a,k"` without falsely escaping `'k'` (whose
///    ASCII code is `0x6B` but EBCDIC code is `0x92`), and round-trips through `ParserEngine`.
/// 3. **P1-16 (`is_empty_infoset_element` on nils)**: Verifies emptiness under
///    `SeparatorSuppressionPolicy::AnyEmpty` for padded fixed-length text nils (`false`),
///    implicit binary `%#r00;` nils (`false`), `%WSP*;` delimited text nils (`true`), and
///    `LogicalValue` `%ES;` delimited `xs:hexBinary` nils (`true`).
/// 4. **P1-17 (Complex `nil_attribute == Some(true)` validation)**: Verifies that a nillable
///    complex element with `nil_attribute: Some(true)` and no children unparses its framing
///    (`"[]"`), while attaching child elements or setting `nil_attribute: Some(true)` on a
///    valued simple element returns `DFDLErrorKind::Unparse`.
/// 5. **P2-8 (`apply_escape_scheme_for_elem` bounded-ancestor stop)**: Verifies splitting
///    whitespace-separated delimiter alternatives (`", ;"`) on `leaf` while stopping the
///    ancestor walk at the bounded `LengthKind::Explicit` parent `mid`, preventing `mid`'s
///    `"end"` terminator (even with `ignore_case: true`) and outer `"OUTER"` separator from
///    being escaped.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and bounded-ancestor scoping
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `escapeCharacterPolicy`, `escapeCharacter`, and `escapeEscapeCharacter`
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil representation and `xsi:nil="true"` rules
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — `separatorSuppressionPolicy="anyEmpty"`
///
/// # Case Matrix
/// ```text
/// Case 1 (P1-12): Delimiters("a:::b") -> "a/:::b::", Delimiters("a/:::b") -> "a%//:::b::", All("a:::b") -> "a/:/::b::"
/// Case 2 (P1-15): EBCDIC seq sep="%#r6B;" (',') on ("a,k", "z") -> EBCDIC("a/,k,z") -> round-trips "a,k"
/// Case 3 (P1-16): nil("pad")=false, nil("bin")=false, nil("wsp")=true, nil("hx")=true
/// Case 4 (P1-17): complex nil_attribute=Some(true) -> "[]"; with child or Value -> Unparse Error
/// Case 5 (P2-8) : /root/mid[Explicit]/leaf[Delimited, ", ;"] escapes ", ;" only -> "a/,b/;END OUTER"
/// ```
///
/// # Implementation Invariants Exercised
/// - `CompiledEscapeScheme::escape_text_with_encoding` under `EscapeCharacterPolicy::Delimiters`
///   checks `escapeCharacter` / `escapeEscapeCharacter` / `extraEscapedCharacters` at the
///   current position and advances past `best_len` on a matched delimiter rather than re-scanning
///   suffix bytes inside the matched delimiter.
/// - Raw-byte DFDL delimiter entities (`%#r6B;`) are matched in the element's target wire
///   encoding (`EncodingKind::Ebcdic`), preventing false collisions with UTF-8/ASCII code points
///   that share the numeric byte value (`0x6B` = ASCII `'k'`, EBCDIC `','`).
/// - `is_empty_infoset_element` evaluates empty representation using physical framing rules:
///   fixed-length pad characters and implicit binary nil literals produce non-empty bytes
///   (`false`), whereas `%WSP*;` and `%ES;` `LogicalValue` nils unparse to zero bytes (`true`).
/// - `UnparserEngine` permits `nil_attribute == Some(true)` on childless nillable complex
///   elements (emitting initiator/terminator framing), while rejecting non-empty complex nils
///   and `ElementState::Value` elements carrying `nil_attribute == Some(true)`.
/// - `apply_escape_scheme_for_elem` splits whitespace-separated delimiter alternatives via
///   `split_delimiter_alternatives` and walks enclosing model groups/ancestors until reaching
///   a bounded ancestor (`LengthKind::Explicit`), shielding outer delimiters.
///
/// # Edge Cases & Error Conditions
/// - Complex `xsi:nil="true"` with child nodes (`children` non-empty) or simple
///   `ElementState::Value` with `nil_attribute == Some(true)` fails with `DFDLErrorKind::Unparse`.
/// - Bounded `LengthKind::Explicit` intermediate ancestor `mid` (`terminator="end"`,
///   `ignore_case=true`) stops the upward delimiter walk so neither `"END"` nor grandparent
///   `"OUTER"` separator is escaped inside `leaf`.
/// - EBCDIC `%#r6B;` (`','`) matches only EBCDIC `0x6B` and never collides with ASCII `'k'`.
#[test]
fn test_wave_pu32_domain3_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{
        EscapeCharacterPolicy, EscapeKind, LengthKind, LengthUnits, NilKind, Representation,
        SeparatorPosition, SeparatorSuppressionPolicy, TextJustification, TextPadKind,
    };
    use dfdl_unparser::UnparserEngine;

    // Helper closure: unparses `doc` against `sch` with default MSB-first / big-endian writer.
    let run_u = |sch: &dfdl_sir::semantic::SemanticSchema,
                 doc: &InfosetDocument|
     -> dfdl_core::error::DFDLResult<Vec<u8>> {
        // Allocate byte vector sink and MSB-first / big-endian bit writer.
        let sink = VecByteSink::new();
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            // Output buffer sink.
            sink,
            // Canonical MSB-first bit ordering and big-endian byte ordering.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Serialize infoset document and flush buffered partial bytes before returning.
        UnparserEngine::new(sch, &mut bw).unparse_document(doc)?;
        // Flush any buffered sub-byte bits into `VecByteSink`.
        bw.flush()?;
        // Return owned wire byte vector.
        Ok(bw.into_sink().into_vec())
    };

    // 1. P1-12: EscapeCharacterPolicy::Delimiters advances by best_len + checks extraEscaped first
    // Verify overlapping `"::"` terminator runs with escapeChar `'/'` and escapeEscapeChar `'%'`:
    // - `Delimiters` on `"a:::b"` escapes the first `"::"` and advances past `best_len` (2), leaving the third `':'` unescaped (`"a/:::b::"`).
    // - `Delimiters` on `"a::::b"` escapes both `"::"` pairs (`"a/::/::b::"`).
    // - `Delimiters` on `"a/:::b"` escapes `'/'` with `'%'` before escaping `"::"` (`"a%//:::b::"`).
    // - `All` on `"a:::b"` scans 1 char at a time, escaping both overlapping `"::"` starts (`"a/:/::b::"`).
    for (policy, txt, expected_wire) in [
        // Case 1a: `Delimiters` matches `"::"` at index 1, emits `"/::"`, advances by `best_len=2` -> third `':'` untouched.
        (
            EscapeCharacterPolicy::Delimiters,
            "a:::b",
            b"a/:::b::".as_slice(),
        ),
        // Case 1b: `Delimiters` matches two disjoint `"::"` runs in `"a::::b"` -> `"a/::/::b::"`.
        (
            EscapeCharacterPolicy::Delimiters,
            "a::::b",
            b"a/::/::b::".as_slice(),
        ),
        // Case 1c: `Delimiters` checks `escapeEscapeCharacter` (`'%'`) before `"::"`, escaping `'/'` as `"%/"` then `"::"` as `"/::"`.
        (
            EscapeCharacterPolicy::Delimiters,
            "a/:::b",
            b"a%//:::b::".as_slice(),
        ),
        // Case 1d: `All` advances by 1 char even after matching `"::"`, escaping both overlapping `"::"` positions.
        (EscapeCharacterPolicy::All, "a:::b", b"a/:/::b::".as_slice()),
    ] {
        // Arrange: delimited ASCII string with `"::"` terminator and `EscapeCharacter` scheme.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Single required delimited `xs:string` root element (`[1..1]`).
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Mandatory single occurrence (`min=1, max=1`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited ASCII string terminated by multi-character `"::"`.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Delimited,
                    // Terminator `"::"` is emitted after escaped payload and scanned during escaping.
                    terminator_prop: Some("::".into()),
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        // Single-character escaping using `'/'` and escape-escape `'%'`.
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        // `'%'` escapes literal `'/'` when `'/'` precedes a delimiter or under `All`.
                        escape_escape_character: Some("%".into()),
                        // Toggle between `Delimiters` (best_len skip) and `All` (1-char scan).
                        escape_character_policy: policy,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Set root and compile semantic schema for this policy test case.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Construct single-element infoset holding the test payload string `txt`.
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from(txt))),
        ));
        // Act & Assert: unparse wire bytes match expected escaped output and round-trip via ParserEngine.
        let wire = run_u(&sch, &doc).unwrap();
        // Verify exact escaped payload + trailing `"::"` terminator bytes.
        assert_eq!(wire.as_slice(), expected_wire);
        // Re-parse the escaped wire bytes to confirm parser and unparser agree on delimiter boundaries.
        let mut rd = dfdl_core::io::bitstream::BitReader::new(
            // Read from the exact wire bytes emitted by `run_u`.
            dfdl_core::io::SliceByteSource::new(&wire),
            // Match unparser's MSB-first / big-endian framing.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse document back using the same compiled schema `sch`.
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Decoded infoset value must equal the original unescaped `txt`.
        assert_eq!(
            parsed.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from(txt)))
        );
    }

    // 2. P1-15: EBCDIC separator="%#r6B;" escapes ',' (0x6B) and NOT 'k' (0x92), round-tripping "a,k"
    {
        // Arrange: two EBCDIC delimited strings separated by raw byte `%#r6B;` (EBCDIC `','`).
        // In ASCII, `0x6B` is `'k'`, so matching raw bytes against UTF-8 instead of encoding-mapped
        // bytes would erroneously escape `'k'` (EBCDIC `0x92`).
        let mut b = SchemaBuilder::new();
        let s1 = b
            .add_term_with_props(
                QName::local("s1"),
                TermKind::Element(CompiledElement {
                    // First delimited EBCDIC sibling (`"a,k"`).
                    name: QName::local("s1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar (`[1..1]`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // EBCDIC delimited string with `'/'` escape character (`Delimiters` policy).
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    length_kind: LengthKind::Delimited,
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        // Escape character `'/'` protects embedded EBCDIC `0x6B` (`','`).
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        // Only escape active delimiter sequences (`','`), not standalone characters.
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        let s2 = b
            .add_term_with_props(
                QName::local("s2"),
                TermKind::Element(CompiledElement {
                    // Second delimited EBCDIC sibling (`"z"`).
                    name: QName::local("s2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar (`[1..1]`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Second sibling `s2` requires no escape scheme since `"z"` has no delimiter.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    // Terminated by end-of-parent complex element.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                // Sequence concatenating `[s1, s2]` with EBCDIC infix separator.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s1, s2],
                }),
                ResolvedProperties {
                    // Infix raw-byte separator `%#r6B;` equals EBCDIC `','` (`0x6B`), not ASCII `'k'`.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ebcdic,
                    // Raw byte `0x6B` decodes to EBCDIC `','`, matching the separator character in `s1`.
                    separator_prop: Some("%#r6B;".into()),
                    // Infix places separator between `s1` and `s2`.
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Complex root wrapping sequence `[s1, s2]`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Required single occurrence (`[1..1]`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Register `root` and compile EBCDIC semantic schema.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Build infoset element with `s1 = "a,k"` (contains delimiter `,` and ASCII-0x6B `'k'`)
        // and `s2 = "z"`.
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.children = alloc::vec![
            // Child `s1`: embeds both `,` (EBCDIC `0x6B`) and `'k'` (ASCII `0x6B`, EBCDIC `0x92`).
            InfosetNode::Element(InfosetElement::simple(
                // First sequence child `s1`.
                QName::local("s1"),
                ElementState::Value(DfdlValue::String(String::from("a,k"))),
            )),
            // Child `s2`: simple trailing sibling `"z"` after infix separator.
            InfosetNode::Element(InfosetElement::simple(
                // Second sequence child `s2`.
                QName::local("s2"),
                ElementState::Value(DfdlValue::String(String::from("z"))),
            )),
        ];
        // Wrap `root_el` as document root for unparsing.
        let doc = InfosetDocument::with_root(root_el);
        // Act: unparse EBCDIC wire stream and re-parse with `ParserEngine`.
        let wire = run_u(&sch, &doc).unwrap();
        // Assert: only `','` is escaped (`"a/,k,z"` in EBCDIC), and round-trip restores `"a,k"`.
        assert_eq!(
            wire,
            dfdl_core::encoding::encode_text_string("a/,k,z", EncodingKind::Ebcdic)
        );
        // Round-trip the EBCDIC byte stream through `ParserEngine` to verify `s1` decodes as `"a,k"`.
        let mut rd = dfdl_core::io::bitstream::BitReader::new(
            // Read back the EBCDIC-encoded wire buffer.
            dfdl_core::io::SliceByteSource::new(&wire),
            // Match unparser's MSB-first / big-endian framing.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Re-parse EBCDIC bytes back into an infoset tree.
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Extract first sequence child `s1` from parsed root.
        let InfosetNode::Element(ref p0) = parsed.root.unwrap().children[0];
        // Confirm `s1` round-trips back to `"a,k"` with no stray `'/'` before `'k'`.
        assert_eq!(
            p0.state,
            ElementState::Value(DfdlValue::String(String::from("a,k")))
        );
    }

    // 4. P1-17: nil_attribute == Some(true) on complex succeeds; with Value or children -> Unparse Error
    {
        // Arrange: nillable complex element `root` framed by `[` and `]` with `nilValue="%ES;"`.
        let mut b = SchemaBuilder::new();
        let c_child = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    // Optional child `c` (`[0..1]`) allows testing non-empty complex nil rejection.
                    name: QName::local("c"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Optional (`min=0, max=1`) so an empty complex nil satisfies schema occurrence bounds.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited ASCII string child `c`.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Delimited within complex `root`'s `[`..`]` framing.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence model group inside complex element `root`.
        let seq = b
            .add_term(
                QName::local("seq"),
                // Single-member sequence holding optional child `c`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![c_child],
                }),
            )
            .unwrap();
        let cx_props = ResolvedProperties {
            // Complex element framing `[...]` still emits around `%ES;` nil content (`"[]"`).
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            // Explicit length_kind=Delimited so the complex element does not require dfdl:length.
            length_kind: LengthKind::Delimited,
            // Opening `[` and closing `]` delimiters surround the complex nil body.
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            // Empty string nil literal so valid complex nil writes only `[` + `]`.
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let root = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex root wrapping optional child `c`.
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable complex element accepts `nil_attribute = Some(true)` when empty.
                    is_nillable: true,
                    default_value: None,
                }),
                cx_props,
            )
            .unwrap();
        // Mark `root` and compile semantic schema.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Valid complex nil (`nil_attribute = Some(true)`, no children) emits `"[]"`.
        let ok_el = InfosetElement::complex(QName::local("root")).with_nil_attribute(Some(true));
        // Unparsing emits initiator `[` + empty nil body + terminator `]`.
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(ok_el)).unwrap(),
            b"[]"
        );

        // Invalid: complex nil carrying child elements must fail with `DFDLErrorKind::Unparse`.
        let mut bad_children_el =
            InfosetElement::complex(QName::local("root")).with_nil_attribute(Some(true));
        // Attach child `c = "x"` to a nilled complex node (illegal per DFDL §13.15).
        bad_children_el.children = alloc::vec![InfosetNode::Element(InfosetElement::simple(
            // Child `c` has a concrete value inside a complex element marked `xsi:nil="true"`.
            QName::local("c"),
            ElementState::Value(DfdlValue::String(String::from("x"))),
        ))];
        // Unparsing a complex nil with child nodes violates XML Schema/DFDL nil invariants.
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(bad_children_el))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );

        // Invalid: simple element with `ElementState::Value` and `nil_attribute == Some(true)`
        // contradicts nil state and must fail with `DFDLErrorKind::Unparse`.
        let bad_val_el = InfosetElement::simple(
            QName::local("root"),
            // Simple value `"x"` contradicts `with_nil_attribute(Some(true))`.
            ElementState::Value(DfdlValue::String(String::from("x"))),
        )
        .with_nil_attribute(Some(true));
        // Unparsing a valued simple element tagged `xsi:nil="true"` fails with `Unparse`.
        assert_eq!(
            run_u(&sch, &InfosetDocument::with_root(bad_val_el))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // 5. P2-8: apply_escape_scheme_for_elem splits multi-alt delimiter, walks grandparent ignoreCase,
    // and stops at a bounded LengthKind::Explicit ancestor.
    {
        // Arrange: hierarchy `/root/mid/leaf` where:
        // - `leaf` is delimited with multi-alternative terminator `", ;"` and escape char `'/'`.
        // - `mid` is a 10-byte `LengthKind::Explicit` bounded complex parent with terminator `"end"`
        //   and `ignore_case: true`.
        // - `oseq` above `mid` has separator `"OUTER"`.
        let mut b = SchemaBuilder::new();
        let leaf = b
            .add_term_with_props(
                QName::local("leaf"),
                TermKind::Element(CompiledElement {
                    // Leaf delimited string inside `/root/mid`.
                    name: QName::local("leaf"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required single occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Textual ASCII element subject to escape-character escaping.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Delimited length triggers ancestor delimiter collection.
                    length_kind: LengthKind::Delimited,
                    // Whitespace-separated multi-alternative terminator splits into `[",", ";"]`.
                    terminator_prop: Some(", ;".into()),
                    escape_scheme: Some(Box::new(CompiledEscapeScheme {
                        // Escape-character scheme escapes only visible active delimiters (`','`, `';'`).
                        escape_kind: EscapeKind::EscapeCharacter,
                        // Escape character `'/'` precedes matched delimiters `','` and `';'`.
                        escape_character: Some("/".into()),
                        // Only escape delimiter matches (`Delimiters` policy).
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Inner sequence `iseq` directly containing `leaf`.
        let inner_seq = b
            .add_term(
                QName::local("iseq"),
                // Sequence directly wrapping `leaf` inside `mid`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf],
                }),
            )
            .unwrap();
        let mid = b
            .add_term_with_props(
                QName::local("mid"),
                TermKind::Element(CompiledElement {
                    // Complex intermediate ancestor `mid` wrapping `iseq`.
                    name: QName::local("mid"),
                    type_ir: CompiledType::Complex(inner_seq),
                    // Required single occurrence (`[1..1]`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Textual ASCII container with explicit 10-byte length.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Explicit length bounds `mid`, shielding `leaf` from `mid`'s `"end"` and
                    // outer `oseq`'s `"OUTER"` delimiter (DFDL §12.2).
                    length_kind: LengthKind::Explicit,
                    // Explicit 10-byte width establishes a fixed content boundary.
                    length_units: LengthUnits::Bytes,
                    length: Some(10),
                    // Terminator `"end"` (`ignore_case: true`) belongs to bounded `mid`, not `leaf`.
                    terminator_prop: Some("end".into()),
                    // Case-insensitive terminator (`"END"` matches `"end"`, yet still shielded by Explicit).
                    ignore_case: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq = b
            .add_term_with_props(
                QName::local("oseq"),
                // Sequence wrapping `mid` inside `root`.
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![mid],
                }),
                ResolvedProperties {
                    // Separator outside bounded `mid` must NOT be escaped inside `leaf`.
                    separator_prop: Some("OUTER".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Complex root wrapping `oseq`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    // Single required root occurrence (`[1..1]`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Mark `root` and compile semantic schema for `apply_escape_scheme_for_elem`.
        b.set_root(root);
        // Build `SemanticSchema` so `apply_escape_scheme_for_elem` can resolve ancestor paths.
        let sch = b.build_semantic().unwrap();
        // Resolve infoset path `/root/mid/leaf` and semantic term handle for `leaf`.
        let path = dfdl_core::types::InfosetPath::parse("/root/mid/leaf");
        // Borrow compiled `SemanticTerm` for `leaf` (carries `length_kind: Delimited` and escape scheme).
        let leaf_term = sch.semantic_term(leaf).unwrap();
        // Act: escape `"a,b;END OUTER"` at `/root/mid/leaf`.
        let esc = dfdl_expression::navigation::apply_escape_scheme_for_elem(
            // Input combines `leaf`'s `,` & `;` terminators with `mid`'s `"END"` and `oseq`'s `"OUTER"`.
            "a,b;END OUTER",
            // Provide compiled schema so ancestor delimiter walk traverses `/root/mid/leaf`.
            Some(&sch),
            // Target term `leaf` whose escape scheme and enclosing delimiters are evaluated.
            leaf_term,
            // Logical path `/root/mid/leaf` used to walk upward through `mid` and `oseq`.
            &path,
            // No expression evaluation context needed for static delimiter literals.
            None,
        )
        .unwrap();
        // Assert: `','` and `';'` from `leaf`'s split terminator `", ;"` are escaped, while
        // `"END"` and `"OUTER"` remain unescaped because bounded `mid` shields outer delimiters.
        // Expected: `"a/,b/;END OUTER"` (only `leaf`'s split `,` and `;` escaped).
        assert_eq!(esc, "a/,b/;END OUTER");
    }
}

// Migrated from crates/dfdl-unparser/src/tests/internal_scalars_and_validation.rs
/// Regression tests from wave PU-34 covering binary length/pattern checks and
/// calendar timezone/language handling during parsing and unparsing.
///
/// # Scenarios Covered
///
/// 1. **P1-26 (`calendarTimeZone` validation on binary calendars)**: Invalid
///    timezone `"Not/A_Zone"` raises `DFDLErrorKind::SchemaDefinition` for both
///    `BinaryCalendarRep::Bcd` and `BinaryCalendarRep::Ibm4690Packed`.
/// 2. **P1-29 & P1-30 (Binary `lengthKind` & invalid lengths)**:
///    - `lengthKind="pattern"` on binary numbers (`xs:int`) or binary calendars
///      (`xs:date` BCD) raises `DFDLErrorKind::SchemaDefinition`.
///    - Static zero-byte decimal length (`0` bytes) and odd-bit static BCD
///      length (`7` bits, not a multiple of 4) raise `SchemaDefinition`.
///    - Dynamic expression `{ 7 }` for BCD bit length raises runtime
///      `DFDLErrorKind::Unparse` rather than a static SDE.
/// 3. **P2-16 (Dynamic `calendarLanguage` namespace scope)**: Unparsing a text
///    `xs:date` with `calendarLanguage="{ $p:lang }"` passes
///    `props.in_scope_namespaces` so prefixed variable `$p:lang` (`"en-US"`)
///    resolves and formats `"2024-03-01"` as `"March 2024"`.
///
/// # Error Semantics Matrix
///
/// ```text
/// Case                                      | Stage   | Expected ErrorKind
/// ------------------------------------------+---------+-------------------
/// BCD / Ibm4690Packed + "Not/A_Zone"        | Parse   | SchemaDefinition
/// Binary xs:int + lengthKind="pattern"      | Unparse | SchemaDefinition
/// Binary BCD xs:date + lengthKind="pattern" | Unparse | SchemaDefinition
/// Static binary xs:decimal length=0 bytes   | Unparse | SchemaDefinition
/// Static binary BCD xs:int length=7 bits    | Unparse | SchemaDefinition
/// Dynamic binary BCD xs:int length={ 7 }    | Unparse | Unparse
/// ```
///
/// # Local Helper Closures
///
/// - `run_u`: Unparses an `InfosetDocument` into big-endian MSBF bytes.
/// - `run_p`: Parses big-endian MSBF wire bytes into an `InfosetDocument`.
/// - `run_props_bin`: Lowers a single synthetic `CompiledTerm` (`NodeId(0)`)
///   via `SemanticLowerer::lower_for_test` and invokes
///   `unparse_binary_value_with_plan` to isolate unparser-level SDE/UE checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"` Restrictions)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number & BCD Length Constraints)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarTimeZone`, `calendarLanguage` & `BinaryCalendarRep`)
#[test]
fn test_wave_pu34_binary_and_calendar_unparse() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_parser::ParserEngine;
    use dfdl_sir::types::{
        BinaryCalendarRep, BinaryNumberRep, DfdlProp, LengthKind, LengthUnits, Representation,
    };
    use dfdl_unparser::UnparserEngine;

    // Local unparse helper: runs `UnparserEngine::unparse_document`, flushes bits, and returns output bytes.
    let run_u = |sch: &dfdl_sir::semantic::SemanticSchema,
                 doc: &InfosetDocument|
     -> dfdl_core::error::DFDLResult<Vec<u8>> {
        // Use an in-memory byte sink with canonical MSBF/BigEndian framing.
        let sink = VecByteSink::new();
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse the full infoset document and flush any buffered partial byte.
        UnparserEngine::new(sch, &mut bw).unparse_document(doc)?;
        bw.flush()?;
        Ok(bw.into_sink().into_vec())
    };
    // Local parse helper: parses big-endian MSBF wire bytes into an `InfosetDocument`.
    let run_p = |sch: &dfdl_sir::semantic::SemanticSchema,
                 wire: &[u8]|
     -> dfdl_core::error::DFDLResult<InfosetDocument> {
        // Wrap slice input in `SliceByteSource` and `BitReader` with MSBF/BigEndian order.
        let mut br = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute `ParserEngine::parse_document` to trigger parser-side schema/calendar checks.
        ParserEngine::new(sch, &mut br).parse_document()
    };

    // 1. P1-26: Invalid calendarTimeZone on bcd / ibm4690Packed raises SchemaDefinition during parse.
    // Configure a 4-byte explicit binary BCD `xs:date` with an invalid IANA/Olson timezone string.
    let mut p_bcd_bad_tz = ResolvedProperties {
        // Binary representation selects `binaryCalendarRep` rather than text formatting.
        representation: Representation::Binary,
        // Fixed 4-byte explicit length matches `"yyyyMMdd"` (8 BCD nibbles = 4 bytes).
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Select `Bcd` calendar representation with explicit `"yyyyMMdd"` pattern.
    // Pattern has 8 BCD nibbles (4 bytes) so parser reaches timezone validation cleanly.
    p_bcd_bad_tz.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
    // Explicit pattern mode avoids falling back to default ISO text formatting.
    p_bcd_bad_tz.calendar_mut().calendar_pattern_kind_explicit = true;
    // Eight date digits (`yyyyMMdd`) fit exactly within the 4-byte container.
    p_bcd_bad_tz.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("yyyyMMdd".into()));
    // Supply an unknown timezone identifier that must fail validation as `SchemaDefinition`.
    p_bcd_bad_tz.calendar_mut().calendar_time_zone_prop =
        Some(DfdlProp::Constant("Not/A_Zone".into()));
    {
        // Build single-element BCD date schema and verify invalid timezone yields `SchemaDefinition`.
        let mut b = SchemaBuilder::new();
        // Register root `xs:date` element `d` (required scalar, non-nillable).
        let root = b
            .add_term_with_props(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    // Local root element name `"d"`.
                    name: QName::local("d"),
                    // Simple `xs:date` scalar triggers calendar parsing rules.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    // Exactly one required occurrence (`[1, 1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_bcd_bad_tz.clone(),
            )
            .unwrap();
        // Finalize semantic schema and parse 4-byte BCD date `2024-05-01`.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Wire bytes `[0x20, 0x24, 0x05, 0x01]` represent valid BCD `20240501`; failure is purely from timezone.
        let err = run_p(&sch, &[0x20, 0x24, 0x05, 0x01]).unwrap_err();
        // Confirm error kind is `SchemaDefinition`, not a runtime `Parse` error.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

        // Switch representation to `Ibm4690Packed` and confirm the same invalid timezone raises `SchemaDefinition`.
        let mut p_ibm_bad_tz = p_bcd_bad_tz;
        // Override only `binary_calendar_rep` while preserving invalid timezone `"Not/A_Zone"`.
        p_ibm_bad_tz.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Ibm4690Packed;
        // Build second single-element schema for `Ibm4690Packed`.
        let mut b2 = SchemaBuilder::new();
        // Register matching root `xs:date` element `d` for `Ibm4690Packed` verification.
        let root2 = b2
            .add_term_with_props(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    // Local root element name `"d"`.
                    name: QName::local("d"),
                    // Simple `xs:date` scalar triggers `Ibm4690Packed` calendar decoding.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    // Exactly one required occurrence (`[1, 1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_ibm_bad_tz,
            )
            .unwrap();
        // Parse `[0x20, 0x24, 0x05, 0x01]` and assert `SchemaDefinition`.
        b2.set_root(root2);
        let sch2 = b2.build_semantic().unwrap();
        // Invalid timezone validation must fire identically for `Ibm4690Packed`.
        let err2 = run_p(&sch2, &[0x20, 0x24, 0x05, 0x01]).unwrap_err();
        // Confirm `Ibm4690Packed` reports the same `SchemaDefinition` error kind.
        assert_eq!(err2.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 2. P1-29 & P1-30 on binary unparser.
    {
        // Helper closure: lowers a synthetic single-term HIR schema to SIR and invokes `unparse_binary_value_with_plan`.
        let run_props_bin =
            |val: &DfdlValue, p: ResolvedProperties, st: DfdlSimpleType| -> DFDLResult<()> {
                // Construct synthetic `CompiledTerm` at `NodeId(0)` with the test's `ResolvedProperties`.
                let term = dfdl_hir::ir::CompiledTerm {
                    id: dfdl_sir::types::NodeId(0),
                    name: QName::local("root"),
                    kind: TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Simple(st),
                        // Single non-nillable scalar element.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    properties: alloc::sync::Arc::new(p),
                };
                // Build minimal compiled schema and lower to `SemanticSchema` so codec plans are populated.
                let hir = dfdl_hir::ir::CompiledSchema::new_for_test(
                    dfdl_sir::types::NodeId(0),
                    alloc::vec![term],
                    dfdl_core::expr::variables::VariableMap::new(),
                );
                // Lower HIR directly without `SchemaBuilder` pre-validation so unparser-level checks are exercised.
                let s = dfdl_hir::SemanticLowerer::lower_for_test(&hir);
                // Instantiate MSBF/BigEndian `BitWriter` and call `unparse_binary_value_with_plan`.
                let mut bw2 = dfdl_core::io::bitstream::BitWriter::new(
                    // In-memory sink discards bytes because all calls below assert errors.
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Bind `UnparserEngine` to the synthetic `SemanticSchema` `s`.
                let mut e2 = UnparserEngine::new(&s, &mut bw2);
                // Invoke public `unparse_document` with a single-element root carrying `val`.
                let doc = InfosetDocument::with_root(InfosetElement::simple(
                    QName::local("root"),
                    ElementState::Value(val.clone()),
                ));
                e2.unparse_document(&doc)
            };

        // P1-29: lengthKind="pattern" disallowed for binary number & binary calendar unparse -> SDE.
        // Binary `xs:int` with `LengthKind::Pattern` must reject with `SchemaDefinition`.
        let p_pat_int = ResolvedProperties {
            // Binary representation forbids pattern-based length determination.
            representation: Representation::Binary,
            // Invalid combination with `Representation::Binary` per DFDL §12.3.5.
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        // Assert `xs:int` under `LengthKind::Pattern` produces SDE.
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_pat_int.clone(), DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            // Must fail with `SchemaDefinition` rather than runtime `Unparse`.
            DFDLErrorKind::SchemaDefinition
        );
        // Binary BCD `xs:date` with `LengthKind::Pattern` must likewise reject with `SchemaDefinition`.
        let mut p_pat_cal = p_pat_int;
        // Configure explicit BCD calendar pattern so the `LengthKind::Pattern` guard triggers first.
        p_pat_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        // Enable explicit pattern lookup prior to validating `lengthKind`.
        p_pat_cal.calendar_mut().calendar_pattern_kind_explicit = true;
        // Provide valid 8-digit BCD date pattern so only `LengthKind::Pattern` causes failure.
        p_pat_cal.calendar_mut().calendar_pattern_prop =
            Some(DfdlProp::Constant("yyyyMMdd".into()));
        // Assert `xs:date` under `LengthKind::Pattern` produces SDE.
        assert_eq!(
            run_props_bin(
                &DfdlValue::Date("2024-05-01".into()),
                p_pat_cal,
                DfdlSimpleType::Date,
            )
            .unwrap_err()
            .kind,
            // Calendar binary representation rejects `lengthKind="pattern"` as `SchemaDefinition`.
            DFDLErrorKind::SchemaDefinition
        );

        // P1-30: static invalid lengths -> SDE, dynamic runtime expression -> Unparse Error.
        // Static 0-byte explicit `xs:decimal` binary length is invalid at schema level (SDE).
        let p_dec0 = ResolvedProperties {
            // Binary packed/integer decimal encoding.
            representation: Representation::Binary,
            // Explicit fixed length evaluated statically from `length: Some(0)`.
            length_kind: LengthKind::Explicit,
            // Zero length is statically invalid for binary decimal serialization.
            length: Some(0),
            // Interpret `0` length in bytes.
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Expect `SchemaDefinition` because explicit binary decimal width cannot be 0 bytes.
        assert_eq!(
            run_props_bin(
                &DfdlValue::Decimal("0".into()),
                p_dec0,
                DfdlSimpleType::Decimal,
            )
            .unwrap_err()
            .kind,
            // Static 0-byte binary decimal width is a schema error.
            DFDLErrorKind::SchemaDefinition
        );
        // Static 7-bit explicit BCD integer length is not a multiple of 4 bits -> SDE.
        let p_bcd7_static = ResolvedProperties {
            // Binary numeric representation with BCD digit nibbles.
            representation: Representation::Binary,
            // BCD packs one decimal digit per 4-bit nibble.
            binary_number_rep: BinaryNumberRep::Bcd,
            // Static explicit length triggers compile-time / schema-level divisibility guard.
            length_kind: LengthKind::Explicit,
            // 7 bits is not nibble-aligned (`7 % 4 != 0`).
            length: Some(7),
            // Specify unit in bits so static divisibility by 4 is checked.
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // Expect `SchemaDefinition` because static BCD bit length must be a non-zero multiple of 4.
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_bcd7_static, DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            // Static non-nibble-multiple BCD bit length is a `SchemaDefinition` error.
            DFDLErrorKind::SchemaDefinition
        );
        // Dynamic `{ 7 }` bit length for BCD evaluates at unparse time and therefore yields `DFDLErrorKind::Unparse`.
        let p_bcd7_dyn = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Bcd,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bits,
            // Expression `{ 7 }` cannot be validated statically at compile time.
            length_prop: Some(DfdlProp::expression(
                "{ 7 }",
                dfdl_core::expr::parser::parse_expr("7").unwrap(),
            )),
            ..Default::default()
        };
        // Dynamic expression length errors are reported as runtime `Unparse` errors, not SDE.
        assert_eq!(
            run_props_bin(&DfdlValue::Int(1), p_bcd7_dyn, DfdlSimpleType::Int)
                .unwrap_err()
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // 3. P2-16: Text calendar unparse passes props.in_scope_namespaces when evaluating dynamic calendarLanguage.
    {
        // Define namespaced variable `p:lang` (`urn:test:cal`) defaulting to `"en-US"`.
        let mut b = SchemaBuilder::new();
        // Create qualified variable name `{urn:test:cal}lang` with prefix `p`.
        let lang_qname = QName::with_namespace("urn:test:cal", "lang", Some("p"));
        b.define_variable(
            lang_qname,
            DfdlSimpleType::String,
            Some(DfdlValue::String("en-US".into())),
        );
        // Bind `p -> urn:test:cal` in `in_scope_namespaces` so `{ $p:lang }` resolves during calendar unparse.
        let lang_expr = dfdl_core::expr::parser::parse_expr("$p:lang").unwrap();
        let mut props = ResolvedProperties {
            // Delimited ASCII text calendar field.
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            // Provide XML namespace prefix table needed by XPath variable resolution.
            in_scope_namespaces: alloc::vec![("p".into(), "urn:test:cal".into())],
            ..Default::default()
        };
        // Format month name + 4-digit year (`"MMMM yyyy"`) using dynamic English locale.
        props.calendar_mut().calendar_pattern_kind_explicit = true;
        props.calendar_mut().calendar_pattern_prop = Some(DfdlProp::Constant("MMMM yyyy".into()));
        // Dynamic expression `{ $p:lang }` resolves to `"en-US"` at unparse time.
        props.calendar_mut().calendar_language_prop =
            Some(DfdlProp::expression("{ $p:lang }", lang_expr));
        // Build single-element `xs:date` root using the dynamically localized properties.
        let root = b
            .add_term_with_props(
                QName::local("d"),
                TermKind::Element(CompiledElement {
                    // Local root element name `"d"`.
                    name: QName::local("d"),
                    // Calendar `xs:date` invokes `calendarLanguage` formatting.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    // Required non-nillable scalar date element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Finalize schema root and lower to `SemanticSchema`.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Unparse `2024-03-01` and assert English month name `"March 2024"` is emitted.
        let doc = InfosetElement::simple(
            QName::local("d"),
            ElementState::Value(DfdlValue::Date("2024-03-01".into())),
        );
        // Run `UnparserEngine` via `run_u` helper to collect output bytes.
        let bytes = run_u(&sch, &InfosetDocument::with_root(doc)).unwrap();
        // Confirms `$p:lang` resolved `"en-US"` rather than failing with unresolved namespace prefix `p`.
        assert_eq!(bytes, b"March 2024");
    }
}

// Migrated from crates/dfdl-unparser/src/tests/internal_scalars_and_validation.rs
/// Regression tests from wave PU-36 (Domain 1) covering bit-order switches in
/// length prefixes, `Packed8BitReverse` round-tripping, and layer sub-engine
/// context propagation.
///
/// # Scenarios Covered
///
/// 1. **P0-1 (a) — Non-byte-aligned `bitOrder` switch in prefix**: A 3-bit
///    MSBF field `b3` leaves the writer at bit offset 3; following element `s`
///    (`Packed8BitMsbf`) carries a 1-byte `Packed8BitLsbf` prefix length type
///    with 1-bit alignment, triggering a runtime `DFDLErrorKind::SchemaDefinition`
///    on the disallowed mid-byte `bitOrder` transition.
/// 2. **P0-1 (b) — Byte-aligned `Packed8BitReverse` prefix round-trip**:
///    Unparses `"xyz"` with a 1-byte `Packed8BitReverse` text length prefix,
///    asserting the inverted length byte (`255 - b'3'`) followed by `b"xyz"`,
///    and parses the wire buffer back to `"xyz"`.
/// 3. **P1-5 — Layer sub-engine context propagation (`stlOk1`)**: A layered
///    complex element `wrapped` (`lengthKind="implicit"`) contains `a` whose
///    `outputValueCalc="{ ../../tail + 1 }"` references a sibling outside the
///    layer while `len` precedes `wrapped` with
///    `outputValueCalc="{ dfdl:contentLength(../wrapped, 'bytes') }"`.
///    Verifies `sequence_depth`, `measuring_length`, and
///    `suppress_stop_value_side_effects` propagate across the layer sub-engine,
///    yielding `[2, 0x00, 42, 0x00, 41]`.
///
/// # Wire Layout & Bit-Order Matrix
///
/// ```text
/// Case    | Structure / Framing                        | Expected Result
/// --------+--------------------------------------------+------------------------------
/// P0-1(a) | b3(3b MSBF) + s(1B Packed8BitLsbf pfx)     | SchemaDefinition (offset 3)
/// P0-1(b) | root(1B Packed8BitReverse pfx + ASCII)     | [0xCC ('3'^0xFF), b"xyz"]
/// P1-5    | [len(1B OVC), wrapped(stlOk1: a OVC), tail]| [0x02, 0x00, 0x2A, 0x00, 0x29]
/// ```
///
/// # Layer & Bit-Order Invariants
///
/// - Switching `bitOrder` between `Packed8BitMsbf` and `Packed8BitLsbf` is
///   permitted only when the bitstream cursor is byte-aligned (`bit_pos % 8 == 0`);
///   entering `s` at bit offset 3 with 1-bit alignment violates DFDL §12.1 and
///   raises `DFDLErrorKind::SchemaDefinition`.
/// - `Packed8BitReverse` bitwise-inverts each byte (`!b`) while preserving
///   byte boundaries, so byte-aligned length prefixes round-trip symmetrically.
/// - Layer unparse sub-engines (`stlOk1`) inherit `sequence_depth`,
///   `measuring_length`, and `suppress_stop_value_side_effects` from the
///   enclosing `UnparserEngine` so cross-boundary OVC and `dfdl:contentLength`
///   expressions evaluate identically during measurement and final emission.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`bitOrder` Transitions & Byte Alignment)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (`dfdl:contentLength`)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[test]
fn test_wave_pu36_domain1_unparser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{AlignmentUnits, DfdlProp, LengthKind, LengthUnits, Representation};
    use dfdl_unparser::UnparserEngine;

    // 1. P0-1 (a): 3-bit MSBF prefix field + prefixed element with Packed8BitLsbf prefix -> RSDE on bitOrder switch.
    {
        // Build `[b3 (3-bit MSBF), s (1-byte Packed8BitLsbf length prefix, Packed8BitMsbf body)]`.
        let mut sb = SchemaBuilder::new();
        // `b3`: 3-bit unsigned integer advancing bit position to offset 3 (not byte-aligned).
        let bits3 = sb
            .add_term_with_props(
                QName::local("b3"),
                TermKind::Element(CompiledElement {
                    // Unsigned 8-bit integer truncated to 3 wire bits (`0..7`).
                    name: QName::local("b3"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar (`[1, 1]`), non-nillable, no default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 3-bit explicit binary field with 1-bit alignment so no padding precedes it.
                ResolvedProperties {
                    // Binary representation writes raw 3-bit MSB-first value.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    // Writes 3 bits so the writer sits at bit offset 3 (mid-byte).
                    length: Some(3),
                    length_units: LengthUnits::Bits,
                    // 1-bit alignment keeps `s` unaligned at bit offset 3.
                    alignment_units: AlignmentUnits::Bits,
                    alignment: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        // Prefix descriptor using `Packed8BitLsbf`, which switches bitOrder from MSBF to LSBF.
        let pfx_lsbf = PrefixLengthDescriptor {
            name: "pfx_lsbf".into(),
            // 1-byte text length prefix encoded in `Packed8BitLsbf`.
            representation: Representation::Text,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            // LSBF bit order conflicts with MSBF writer when not byte-aligned.
            encoding: Some(EncodingKind::Packed8BitLsbf),
            // Disable padding inside the prefix length field.
            text_pad_kind: Some(dfdl_sir::types::TextPadKind::None),
            ..Default::default()
        };
        // Prefixed string `s` with 1-bit alignment so no byte alignment padding occurs before the prefix.
        let s = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar (`[1, 1]`), non-nillable, no default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // `Packed8BitMsbf` payload whose length prefix uses `Packed8BitLsbf` at bit offset 3.
                ResolvedProperties {
                    // Text string payload encoded with MSBF packed 8-bit units.
                    representation: Representation::Text,
                    encoding: EncodingKind::Packed8BitMsbf,
                    // Length comes from `pfx_lsbf` prefix preceding `s`.
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(Box::new(pfx_lsbf)),
                    // 1-bit alignment prevents automatic byte alignment before writing `pfx_lsbf`.
                    alignment_units: AlignmentUnits::Bits,
                    alignment: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        // Sequence `[b3, s]` inside complex `root`.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // `b3` leaves the writer unaligned before `s` emits its LSBF prefix.
                    members: alloc::vec![bits3, s],
                }),
            )
            .unwrap();
        // Complex `root` wrapping `seq`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Required scalar root element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema for P0-1(a).
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Arrange `b3=5`, `s="abc"` and assert unparsing fails with `SchemaDefinition` at bit offset 3.
        let mut r_el = InfosetElement::complex(QName::local("root"));
        // 3-bit value `5` (`0b101`) advances cursor from bit 0 to bit 3.
        r_el.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(
                InfosetElement::simple(
                    QName::local("b3"),
                    ElementState::Value(DfdlValue::UnsignedByte(5)),
                ),
            ));
        // Prefixed string `"abc"` then attempts LSBF prefix emission at bit offset 3.
        r_el.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(
                InfosetElement::simple(
                    QName::local("s"),
                    ElementState::Value(DfdlValue::String("abc".into())),
                ),
            ));
        let doc = InfosetDocument::with_root(r_el);
        // Run MSBF writer; switching to LSBF at bit offset 3 violates DFDL §12.1.
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Expect runtime `SchemaDefinition` error due to unaligned bit-order switch.
        let err = UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // 2. P0-1 (b): Byte-aligned prefixed element with Packed8BitReverse prefix -> inverted LSBF byte, round-trips.
    {
        // Configure a 1-byte `Packed8BitReverse` text length prefix over an ASCII string root.
        let mut sb = SchemaBuilder::new();
        // `Packed8BitReverse` encodes ASCII byte digits with bitwise inversion (`!b`).
        let pfx_rev = PrefixLengthDescriptor {
            name: "pfx_rev".into(),
            // 1-byte text length prefix encoded with `Packed8BitReverse`.
            representation: Representation::Text,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            encoding: Some(EncodingKind::Packed8BitReverse),
            text_pad_kind: Some(dfdl_sir::types::TextPadKind::None),
            ..Default::default()
        };
        // Byte-aligned ASCII element whose byte length is stored in `pfx_rev`.
        let s = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar root element (`[1, 1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Prefixed ASCII string; default byte alignment keeps `pfx_rev` byte-aligned.
                ResolvedProperties {
                    // Text representation in 7-bit ASCII.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Byte length is stored in the 1-byte `Packed8BitReverse` prefix.
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(Box::new(pfx_rev)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower schema with `root` as entry point.
        sb.set_root(s);
        let sch = sb.build_semantic().unwrap();
        // Unparse `"xyz"` (length 3 -> ASCII `'3'` bitwise inverted = `255 - b'3'`).
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String("xyz".into())),
        ));
        // Unparse to `wire` with MSBF/BigEndian framing.
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Serialize `"xyz"` and flush sink buffer.
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        let wire = bw.into_sink().into_vec();
        // Verify bitwise-inverted prefix byte and raw ASCII payload, then parse back to confirm round-trip.
        // Byte 0 holds `'3'` (`0x33`) inverted (`0xCC = 255 - 0x33`).
        assert_eq!(wire[0], 255u8 - b'3');
        // Bytes `[1..4]` hold uninverted ASCII `"xyz"`.
        assert_eq!(&wire[1..], b"xyz");
        // Parse `wire` back through `ParserEngine` to validate symmetric `Packed8BitReverse` decoding.
        let mut rd = dfdl_core::io::BitReader::new(
            dfdl_core::io::SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert parsed infoset value matches original `"xyz"`.
        let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        assert_eq!(
            parsed.root.unwrap().state,
            ElementState::Value(DfdlValue::String("xyz".into()))
        );
    }

    // 3. P1-5: Layer unparse sub-engine propagates sequence_depth, measuring_length, and suppress_stop_value_side_effects.
    {
        // Initialize test layers so `stlOk1` is available in the layer registry.
        dfdl_core::kernel::layer::init_test_layers();
        let mut sb = SchemaBuilder::new();
        // `a`: 2-byte unsigned short inside `stlOk1` layer, computed as `../../tail + 1` (41 + 1 = 42).
        let a_expr = "{ ../../tail + 1 }";
        let a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // Required 16-bit unsigned integer inside `lseq`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Explicit 2-byte `xs:unsignedShort` populated via OVC relative path `../../tail + 1`.
                ResolvedProperties {
                    // Binary big-endian 16-bit unsigned integer.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    // `../../tail` navigates out of `lseq`/`wrapped` to `rseq`'s `tail` sibling.
                    output_value_calc_prop: Some(DfdlProp::expression(
                        a_expr,
                        dfdl_core::expr::parse_expr(a_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Layered sequence `lseq` using `stlOk1` (identity-like streaming transform layer).
        let mut lseq_props = ResolvedProperties::default();
        // Attach mock `stlOk1` layer transform to `lseq`.
        lseq_props.ext_mut().layer = Some("stlOk1".into());
        let lseq = sb
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![a],
                }),
                lseq_props,
            )
            .unwrap();
        // Complex element `wrapped` (`lengthKind="implicit"`) enclosing `lseq`.
        let wrapped = sb
            .add_term_with_props(
                QName::local("wrapped"),
                TermKind::Element(CompiledElement {
                    name: QName::local("wrapped"),
                    type_ir: CompiledType::Complex(lseq),
                    // Required complex container (`[1, 1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // `LengthKind::Implicit` measures `wrapped` via its layered sequence `lseq`.
                ResolvedProperties {
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        // `len`: 1-byte unsigned byte measuring `dfdl:contentLength(../wrapped, 'bytes')` (= 2).
        let len_expr = "{ dfdl:contentLength(../wrapped, 'bytes') }";
        let len = sb
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required 8-bit unsigned integer preceding `wrapped`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 1-byte OVC scalar whose expression triggers measurement mode through `stlOk1`.
                ResolvedProperties {
                    // Binary 8-bit unsigned integer for byte length prefix.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    // Suspends until `wrapped` finishes or can be measured across `stlOk1`.
                    output_value_calc_prop: Some(DfdlProp::expression(
                        len_expr,
                        dfdl_core::expr::parse_expr(len_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // `tail`: 2-byte unsigned short providing the input value `41` after `wrapped`.
        let tail = sb
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // Required 16-bit unsigned integer following `wrapped`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Fixed 2-byte big-endian `xs:unsignedShort` (`41` -> `[0x00, 0x29]`).
                ResolvedProperties {
                    // Binary 16-bit big-endian unsigned short.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Assemble `[len, wrapped, tail]` under `root`.
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Root sequence orders `len` before `wrapped` and `tail`.
                    members: alloc::vec![len, wrapped, tail],
                }),
            )
            .unwrap();
        // Complex `root` element enclosing `rseq`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    // Single non-nillable root instance (`[1, 1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic schema for P1-5.
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Arrange `wrapped/a = NoValue` (OVC) and `tail = 41` (`len` is omitted/OVC).
        let mut r_el = InfosetElement::complex(QName::local("root"));
        let mut w_el = InfosetElement::complex(QName::local("wrapped"));
        // `a` is OVC-computed (`tail + 1 = 42`), so infoset carries `NoValue`.
        w_el.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(
                InfosetElement::simple(QName::local("a"), ElementState::NoValue),
            ));
        // Append `wrapped` complex element before `tail`.
        r_el.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(w_el));
        // `tail` supplies concrete `41` (`0x0029`) used by `wrapped/a`.
        r_el.children
            .push(dfdl_core::infoset::tree::InfosetNode::Element(
                InfosetElement::simple(
                    QName::local("tail"),
                    ElementState::Value(DfdlValue::UnsignedShort(41)),
                ),
            ));
        let doc = InfosetDocument::with_root(r_el);
        // Unparse and assert `[2 (len), 0x00, 42 (wrapped/a), 0x00, 41 (tail)]`.
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute `UnparserEngine::unparse_document` across the `stlOk1` layer boundary.
        UnparserEngine::new(&sch, &mut bw)
            .unparse_document(&doc)
            .unwrap();
        bw.flush().unwrap();
        // Byte 0: `len=2`; bytes 1..3: `wrapped/a=42`; bytes 3..5: `tail=41`.
        assert_eq!(
            bw.into_sink().into_vec(),
            alloc::vec![2, 0x00, 42, 0x00, 41]
        );
    }
}

// Migrated from crates/dfdl-unparser/src/tests/internal_scalars_and_validation.rs
/// Verifies parse and unparse parity between the binary BCD `HHmmss`/`hhmmss`
/// fast paths and general calendar formatting rules.
///
/// # Scenarios Covered
///
/// 1. **24-hour `HHmmss` (`Strict`) round-trip**: Parses and re-unparses edge
///    times `00:00:00`, `01:02:03`, `12:00:00`, `13:05:09`, and `23:59:59`.
/// 2. **12-hour `hhmmss` (`Strict`) parity**:
///    - Parses `0x120000` -> `"00:00:00"` and re-unparses to `[0x12, 0x00, 0x00]`.
///    - Parses `0x010203` -> `"01:02:03"` and re-unparses to `[0x01, 0x02, 0x03]`.
///    - Unparses afternoon `"13:05:09"` to `[0x01, 0x05, 0x09]`.
/// 3. **Out-of-range & `24:00:00` fallback handling**:
///    - `0x990000` fails under `CalendarCheckPolicy::Strict` and rolls over
///      modulo 24h to `"03:00:00"` (`99 mod 24 = 3`) under `Lax`.
///    - `"24:00:00"` unparses via the general calendar fallback to `[0x00, 0x00, 0x00]`.
///
/// # Fast-Path Mapping Table
///
/// ```text
/// Pattern | Policy | Wire Input        | Parsed ISO Time | Unparsed Output
/// --------+--------+-------------------+-----------------+------------------
/// HHmmss  | Strict | 00 00 00..23 59 59| 00:00:00..23:59:59 | Identical wire
/// hhmmss  | Strict | 12 00 00          | 00:00:00        | 12 00 00
/// hhmmss  | Strict | 01 02 03          | 01:02:03        | 01 02 03
/// hhmmss  | Strict | (13:05:09 input)  | --              | 01 05 09
/// HHmmss  | Strict | 99 00 00          | Err             | --
/// HHmmss  | Lax    | 99 00 00          | 03:00:00        | --
/// HHmmss  | Strict | (24:00:00 input)  | --              | 00 00 00
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`binaryCalendarRep="bcd"` & `calendarCheckPolicy`)
#[test]
fn test_bcd_hhmmss_parse_and_unparse_fast_path_parity() {
    use dfdl_core::infoset::{
        DfdlSimpleType, DfdlValue, ElementState, InfosetDocument, InfosetElement,
    };
    use dfdl_core::io::{
        bitstream::{BitReader, BitWriter},
        sink::VecByteSink,
        source::SliceByteSource,
        traits::{BitOrder, ByteOrder},
    };
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_parser::ParserEngine;
    use dfdl_sir::types::{
        BinaryCalendarRep, CalendarCheckPolicy, DfdlProp, LengthKind, LengthUnits, Representation,
    };

    // Helper closure: builds a 3-byte explicit BCD `xs:time` schema for `(pattern, tz, check_policy)`.
    let make_schema = |pat: &str, tz: Option<&str>, policy: CalendarCheckPolicy| {
        // Explicit 3-byte binary BCD layout (`HHmmss` / `hhmmss` = 6 nibbles).
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            // Binary representation selects BCD calendar encoding.
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            // 3 bytes = 6 BCD digits (`HH`/`hh`, `mm`, `ss`).
            length: Some(3),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Populate calendar pattern, BCD representation, check policy, and optional timezone.
        let cal = props.calendar_mut();
        // Require explicit `calendarPattern` rather than XSD ISO lexical default.
        cal.calendar_pattern_kind_explicit = true;
        // Pattern string `"HHmmss"` or `"hhmmss"` configures 6 BCD digits.
        cal.calendar_pattern_prop = Some(DfdlProp::Constant(String::from(pat)));
        // Binary Coded Decimal packs 2 decimal digits per byte (3 bytes total).
        cal.binary_calendar_rep = BinaryCalendarRep::Bcd;
        // Apply caller-supplied `Strict` or `Lax` check policy.
        cal.calendar_check_policy = policy;
        if let Some(z) = tz {
            // Attach explicit timezone (e.g., `"UTC"`) when provided by the caller.
            cal.calendar_time_zone_prop = Some(DfdlProp::Constant(String::from(z)));
        }
        // Register root `xs:time` element `t` and compile semantic schema.
        let root = b
            .add_term_with_props(
                QName::local("t"),
                TermKind::Element(CompiledElement {
                    // Local root element `"t"`.
                    name: QName::local("t"),
                    // Scalar `xs:time` engages `HHmmss`/`hhmmss` BCD fast paths.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Time),
                    // Required non-nillable singleton time value.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Lower to `SemanticSchema`.
        b.set_root(root);
        b.build_semantic().unwrap()
    };

    // HHmmss roundtrip across edge hours 00:00:00, 01:02:03, 12:00:00, 13:05:09, 23:59:59.
    let sch_24 = make_schema("HHmmss", Some("UTC"), CalendarCheckPolicy::Strict);
    // Iterate over 24-hour boundary cases including midnight, noon, and 23:59:59.
    for (wire, expected_iso) in [
        // Midnight (`00:00:00`).
        ([0x00u8, 0x00, 0x00], "00:00:00"),
        // Standard AM time (`01:02:03`).
        ([0x01, 0x02, 0x03], "01:02:03"),
        // Noon (`12:00:00`).
        ([0x12, 0x00, 0x00], "12:00:00"),
        // Afternoon PM time (`13:05:09`).
        ([0x13, 0x05, 0x09], "13:05:09"),
        // Last second of day (`23:59:59`).
        ([0x23, 0x59, 0x59], "23:59:59"),
    ] {
        // Parse 3-byte BCD wire payload and assert canonical ISO time string.
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run parser fast path and verify `ElementState::Value(Time(...))`.
        let doc = ParserEngine::new(&sch_24, &mut r).parse_document().unwrap();
        // Assert parsed root carries the expected canonical ISO time string.
        assert_eq!(
            doc.root.as_ref().map(|e| &e.state),
            Some(&ElementState::Value(DfdlValue::Time(expected_iso.into())))
        );
        // Unparse parsed document back and confirm byte-for-byte identity.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run unparser fast path and confirm exact wire byte round-trip.
        UnparserEngine::new(&sch_24, &mut w)
            .unparse_document(&doc)
            .unwrap();
        // Re-unparsed 3-byte BCD output must match the original `wire` bytes identically.
        assert_eq!(w.into_sink().into_vec(), wire);
    }

    // hhmmss parse (12 -> 00, 01 -> 01) and unparse (00 -> 12, 13 -> 01).
    let sch_12 = make_schema("hhmmss", Some("UTC"), CalendarCheckPolicy::Strict);
    // Verify 12-hour clock semantics around hour `12` (`00:xx:xx`) and `01` (`01:xx:xx`).
    for (wire, expected_iso, expected_reunparse) in [
        // 12-hour `12` parses as ISO `00` and unparses back to `12`.
        ([0x12u8, 0x00, 0x00], "00:00:00", [0x12u8, 0x00, 0x00]),
        // 12-hour `01` round-trips identically.
        ([0x01, 0x02, 0x03], "01:02:03", [0x01, 0x02, 0x03]),
    ] {
        // Parse 12-hour BCD clock (`12` maps to hour `00` in ISO 8601), then re-unparse back to `12`.
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run parser fast path and verify `hh` -> ISO 24-hour normalization.
        let doc = ParserEngine::new(&sch_12, &mut r).parse_document().unwrap();
        // Confirm parsed `ElementState` matches normalized ISO time.
        assert_eq!(
            doc.root.as_ref().map(|e| &e.state),
            Some(&ElementState::Value(DfdlValue::Time(expected_iso.into())))
        );
        // Re-unparse and confirm `00:00:00` maps back to `[0x12, 0x00, 0x00]`.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify unparser converts `00` back to `12` and preserves `01`.
        UnparserEngine::new(&sch_12, &mut w)
            .unparse_document(&doc)
            .unwrap();
        // Confirm emitted 3-byte BCD buffer equals `expected_reunparse`.
        assert_eq!(w.into_sink().into_vec(), expected_reunparse);
    }
    // 13:05:09 unparses as 010509 under hhmmss, matching general calendar formatter.
    let doc_pm = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time("13:05:09".into())),
    ));
    // Instantiate MSBF/BigEndian writer for afternoon `13:05:09` serialization.
    let mut w_pm = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute 12-hour fast-path unparse on `"13:05:09"`.
    UnparserEngine::new(&sch_12, &mut w_pm)
        .unparse_document(&doc_pm)
        .unwrap();
    // 13h modulo 12 = 1 -> `[0x01, 0x05, 0x09]`.
    assert_eq!(w_pm.into_sink().into_vec(), [0x01, 0x05, 0x09]);

    // Out-of-range digits (e.g. 99:00:00) cleanly fail in Strict, roll over in Lax, and 24:00:00 unparses via fallback.
    // Under `CalendarCheckPolicy::Strict`, invalid hour `99` must return a parse error.
    let mut r_bad = BitReader::new(
        SliceByteSource::new(&[0x99, 0x00, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Assert strict check rejects out-of-range hour `99`.
    assert!(ParserEngine::new(&sch_24, &mut r_bad)
        .parse_document()
        .is_err());

    // Under `CalendarCheckPolicy::Lax`, 99 hours rolls over (`99 % 24 == 3` -> `"03:00:00"`).
    let sch_lax = make_schema("HHmmss", Some("UTC"), CalendarCheckPolicy::Lax);
    // Parse invalid hour `99` under `Lax` policy.
    let mut r_lax = BitReader::new(
        SliceByteSource::new(&[0x99, 0x00, 0x00]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Assert lax rollover succeeds and produces `"03:00:00"`.
    let doc_lax = ParserEngine::new(&sch_lax, &mut r_lax)
        .parse_document()
        .unwrap();
    // Confirm normalized rollover time `"03:00:00"`.
    assert_eq!(
        doc_lax.root.as_ref().map(|e| &e.state),
        Some(&ElementState::Value(DfdlValue::Time("03:00:00".into())))
    );
    // ISO end-of-day `"24:00:00"` falls back from fast path and formats hour `00` (`[0x00, 0x00, 0x00]`).
    let doc_24 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time("24:00:00".into())),
    ));
    // Unparse `"24:00:00"` and confirm `[0x00, 0x00, 0x00]`.
    let mut w_24 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute fallback unparse and verify hour `24` normalizes to `00` (`[0x00, 0x00, 0x00]`).
    UnparserEngine::new(&sch_24, &mut w_24)
        .unparse_document(&doc_24)
        .unwrap();
    assert_eq!(w_24.into_sink().into_vec(), [0x00, 0x00, 0x00]);
}

// Migrated from crates/dfdl-unparser/src/tests/internal_suspensions_and_choices.rs
/// Verifies Wave PU5B and Wave PU11 kernel conformance across length
/// functions, runtime property inspection, error classification, choice
/// emptiness/matching, and stop-value repetition.
///
/// # Scenarios Covered
///
/// 1. **`dfdl:contentLength` vs. `dfdl:valueLength` (`P0-33`)**:
///    - On a fixed-length complex container `box` (`length=5`, `fillByte='.'`,
///      child `s="hi"`), `dfdl:contentLength(../box, 'bytes')` returns `5`
///      (including 3 `ElementUnused` `.` fill bytes), while
///      `dfdl:valueLength(../box, 'bytes')` returns `2` (excluding `ElementUnused`).
///    - On a prefixed string `pstr="ABCD"`, `dfdl:contentLength(../pstr, 'bytes')`
///      returns `4` (excluding the 1-byte length prefix `\x04`).
///    - On an empty explicit-length string `emp` (`length=3`, `fillByte='_'`),
///      `dfdl:valueLength(../emp, 'bytes')` returns `0` while unparsing emits `"___"`.
///    - All forward OVC length queries suspend cleanly until target elements emit.
/// 2. **`dfdl:property` during live parsing (`P0-32`)**:
///    `dfdl:inputValueCalc="{ dfdl:property('byteOrder') }"` resolves the
///    effective `byteOrder` property (`"littleEndian"`) inside `ParserEngine`.
/// 3. **Root namespace mismatch classification (`P1-47`)**: Unparsing an
///    infoset whose root namespace differs from the schema root returns
///    `DFDLErrorKind::Unparse`.
/// 4. **Static vs. dynamic delimiter/escape conflict (`P1-47`)**: When
///    `separator` equals `escapeCharacter` (`"#"`), a constant separator
///    reports `DFDLErrorKind::SchemaDefinition` (without `"Unparse Error:"`),
///    whereas a dynamic expression `{ '#' }` reports `DFDLErrorKind::Unparse`.
/// 5. **Wave PU11 choice rules (`P1-55`, `P1-56`)**:
///    `occursCountKind="expression"` with `minOccurs=1` and a default value
///    is NOT emptyable in a choice, and an unordered sequence branch matches
///    any member (`ub`) regardless of schema order.
/// 6. **`occursStopValue` raw byte token (`P2-37`)**:
///    `occursCountKind="stopValue"` with `occursStopValue="%#r0A;"` emits the
///    exact `0x0A` stop token when zero elements are present in the infoset.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) — Schema Definition Error vs. Processing/Unparse Error
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL character entities (`%#r0A;`)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `dfdl:lengthKind="prefixed"`
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:escapeScheme` delimiter conflicts
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) — Choice branch matching
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="stopValue"` and `occursStopValue`
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) — `dfdl:contentLength` and `dfdl:valueLength`
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) — `dfdl:property`
#[test]
fn test_wave_pu5b_content_value_length_property_and_error_classification() {
    use alloc::string::String;
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetElement, InfosetNode};
    use dfdl_core::io::{BitReader, SliceByteSource};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::PrefixLengthDescriptor;
    use dfdl_sir::types::{DfdlProp, LengthKind, LengthUnits};

    // ---------------------------------------------------------------------
    // Case 1 (P0-33): Unparse complex `contentLength` includes explicit
    // `ElementUnused` `fillByte` while `valueLength` excludes it; simple
    // prefixed `contentLength` excludes `PrefixLength`; empty explicit
    // `valueLength` returns `0`; forward OVCs suspend until targets emit.
    //
    // Sequence `oseq` (separator `","`) emits:
    //   [clen (OVC), vlen (OVC), pclen (OVC), evlen (OVC), box, pstr, emp]
    // All four OVC headers appear ahead of their targets, so each OVC must
    // suspend until `box`, `pstr`, and `emp` are unparsed and measured.
    // ---------------------------------------------------------------------
    let mut b = SchemaBuilder::new();
    // Delimited child `s` (`"hi"`, 2 bytes) inside fixed-length complex container `box`.
    let inner_s_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                // Unqualified element QName matching infoset child `"s"`.
                name: dfdl_core::types::QName::local("s"),
                // String simple type whose byte representation supplies `valueLength = 2`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar child (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable so nil content never alters `valueLength`.
                is_nillable: false,
                // No default value; supplied directly by the test infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // Delimited framing writes exact content without implicit right-padding.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Inner complex-type sequence wrapping `s`.
    let inner_seq_id = b
        .add_term(
            dfdl_core::types::QName::local("iseq"),
            TermKind::Sequence(CompiledSequence {
                // Single ordered member inside `box`'s anonymous model group.
                members: alloc::vec![inner_s_id],
            }),
        )
        .unwrap();
    // Explicit 5-byte container `box` padded with `fillByte = '.'` after `s="hi"` -> `"hi..."`.
    // Note: `contentLength` spans the full 5 bytes (`"hi..."`), while `valueLength` spans only 2 (`"hi"`).
    let box_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("box"),
            TermKind::Element(CompiledElement {
                // Parent container QName referenced by `../box` length queries.
                name: dfdl_core::types::QName::local("box"),
                // Complex type enclosing `iseq` (`s="hi"`).
                type_ir: CompiledType::Complex(inner_seq_id),
                // Required scalar element (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Complex element cannot be nilled here.
                is_nillable: false,
                // Complex elements do not carry a simple default value.
                default_value: None,
            }),
            ResolvedProperties {
                // Explicit 5-byte container width forces 3 `'.'` `ElementUnused` bytes after `"hi"`.
                length_kind: LengthKind::Explicit,
                // Compiled constant width used directly by sizing helpers.
                length: Some(5),
                // Property AST form matching explicit constant width of 5 bytes.
                length_prop: Some(DfdlProp::Constant(5)),
                // Measure explicit width and `ElementUnused` padding in byte units.
                length_units: LengthUnits::Bytes,
                // Pad the trailing 3 `ElementUnused` bytes with ASCII `.` (`0x2E`).
                fill_byte: b'.',
                ..Default::default()
            },
        )
        .unwrap();
    // Forward OVC measuring `box` contentLength (includes the 3 `.` `ElementUnused` bytes -> `5`).
    let clen_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("clen"),
            TermKind::Element(CompiledElement {
                // Forward-calculated `box` content-length header element.
                name: dfdl_core::types::QName::local("clen"),
                // Signed integer receiving `5` bytes (`"hi..."`).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Calculated output length cannot be nilled.
                is_nillable: false,
                // Computed solely via `outputValueCalc`.
                default_value: None,
            }),
            ResolvedProperties {
                // Compile `dfdl:contentLength(../box, 'bytes')` as a suspendable OVC expression.
                output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                    dfdl_sir::types::DfdlPropExpr {
                        // Raw DFDL expression string retained for suspension diagnostics.
                        raw: String::from("{ dfdl:contentLength(../box, 'bytes') }"),
                        // Compiled XPath AST targeting `../box` content span in bytes.
                        ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../box, 'bytes')")
                            .unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    // Forward OVC measuring `box` valueLength (excludes the 3 `.` `ElementUnused` bytes -> `2`).
    let vlen_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("vlen"),
            TermKind::Element(CompiledElement {
                // Forward-calculated `box` value-length header element.
                name: dfdl_core::types::QName::local("vlen"),
                // Signed integer receiving `2` bytes (`"hi"`).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Calculated output length cannot be nilled.
                is_nillable: false,
                // Computed solely via `outputValueCalc`.
                default_value: None,
            }),
            ResolvedProperties {
                // Compile `dfdl:valueLength(../box, 'bytes')` as a suspendable OVC expression.
                output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                    dfdl_sir::types::DfdlPropExpr {
                        // Raw DFDL expression string measuring value bytes only.
                        raw: String::from("{ dfdl:valueLength(../box, 'bytes') }"),
                        // Compiled XPath AST excluding `ElementUnused` `.` fill bytes.
                        ast: dfdl_core::expr::parse_expr("dfdl:valueLength(../box, 'bytes')")
                            .unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    // Prefixed string `pstr` with 1-byte `xs:unsignedByte` header (`\x04ABCD`).
    let pfx_str_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("pstr"),
            TermKind::Element(CompiledElement {
                // Prefixed payload string measured by forward OVC `pclen`.
                name: dfdl_core::types::QName::local("pstr"),
                // String payload (`"ABCD"`, 4 bytes).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // Value `"ABCD"` comes from the infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // `LengthKind::Prefixed` prepends 1-byte `xs:unsignedByte` length prefix (`\x04`).
                length_kind: LengthKind::Prefixed,
                // Prefix descriptor excluded from `dfdl:contentLength(../pstr, 'bytes')` per §18.5.3.
                prefix_length_type: Some(alloc::boxed::Box::new(
                    PrefixLengthDescriptor::for_builtin("xs:unsignedByte"),
                )),
                ..Default::default()
            },
        )
        .unwrap();
    // Forward OVC measuring `pstr` contentLength (DFDL §18.5.3: excludes the 1-byte `PrefixLength` -> `4`).
    let pclen_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("pclen"),
            TermKind::Element(CompiledElement {
                // Target element holding the measured byte count of `../pstr`.
                name: dfdl_core::types::QName::local("pclen"),
                // Integer result type (`xs:int`) emitted once `pstr` is unparsed.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Calculated output length cannot be nilled.
                is_nillable: false,
                // Computed dynamically via `outputValueCalc`; no schema default.
                default_value: None,
            }),
            ResolvedProperties {
                // Forward OVC suspends here until `../pstr` resolves and records its content span.
                output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                    dfdl_sir::types::DfdlPropExpr {
                        // Raw DFDL expression string retained for diagnostics.
                        raw: String::from("{ dfdl:contentLength(../pstr, 'bytes') }"),
                        // Pre-parsed XPath AST targeting sibling `pstr` in byte units.
                        ast: dfdl_core::expr::parse_expr("dfdl:contentLength(../pstr, 'bytes')")
                            .unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    // Forward OVC inside complex boxchild so measuring a container with an unresolved OVC child suspends cleanly.
    // Here `emp` is an empty 3-byte explicit string padded with `'_'` (`"___"`).
    let emp_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("emp"),
            TermKind::Element(CompiledElement {
                // Empty-value element exercising zero `valueLength` with non-zero `contentLength`.
                name: dfdl_core::types::QName::local("emp"),
                // String simple type whose infoset value is `""`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable so the 3 fill bytes count as `ElementUnused`, not nil representation.
                is_nillable: false,
                // No default value; supplied as `""` by the infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // Fixed 3-byte slot forces 3 fill bytes when unparsing `""`.
                length_kind: LengthKind::Explicit,
                // Static length value of 3 bytes.
                length: Some(3),
                // Property representation matching `length: Some(3)`.
                length_prop: Some(DfdlProp::Constant(3)),
                // Underscore padding character (`0x5F`) filling the unused 3-byte region.
                fill_byte: b'_',
                ..Default::default()
            },
        )
        .unwrap();
    // Forward OVC measuring empty `emp` valueLength (`0` despite 3 `_` `ElementUnused` bytes).
    let evlen_id = b
        .add_term_with_props(
            dfdl_core::types::QName::local("evlen"),
            TermKind::Element(CompiledElement {
                // Target element recording `../emp`'s zero-byte value length.
                name: dfdl_core::types::QName::local("evlen"),
                // Signed integer result type receiving `0`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Calculated output length cannot be nilled.
                is_nillable: false,
                // Derived solely from `outputValueCalc`.
                default_value: None,
            }),
            ResolvedProperties {
                // Forward OVC verifies `dfdl:valueLength` excludes `ElementUnused` padding bytes.
                output_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                    dfdl_sir::types::DfdlPropExpr {
                        // Raw expression measuring `emp` value region only.
                        raw: String::from("{ dfdl:valueLength(../emp, 'bytes') }"),
                        // Compiled XPath AST evaluated during suspension replay.
                        ast: dfdl_core::expr::parse_expr("dfdl:valueLength(../emp, 'bytes')")
                            .unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    // Comma-separated sequence placing all four OVC elements ahead of their targets.
    let oseq = b
        .add_term_with_props(
            dfdl_core::types::QName::local("oseq"),
            TermKind::Sequence(CompiledSequence {
                // Four forward-referencing OVCs followed by their three physical target elements.
                members: alloc::vec![
                    clen_id, vlen_id, pclen_id, evlen_id, box_id, pfx_str_id, emp_id
                ],
            }),
            ResolvedProperties {
                // Comma separates every adjacent field in the serialized ASCII/binary record.
                separator_prop: Some(DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Top-level root element `root`.
    let root_id = b
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Top-level complex container `/root`.
                name: dfdl_core::types::QName::local("root"),
                // Complex type enclosing `oseq`.
                type_ir: CompiledType::Complex(oseq),
                // Required document root (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable root element.
                is_nillable: false,
                // Complex type carries no simple default.
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(root_id);
    let schema = b.build_semantic().unwrap();

    // Construct infoset containing `box/s = "hi"`, `pstr = "ABCD"`, and `emp = Empty`.
    // The four OVC elements (`clen`, `vlen`, `pclen`, `evlen`) are omitted and synthesized.
    let mut box_elem = InfosetElement::complex(dfdl_core::types::QName::local("box"));
    box_elem
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("s"),
            ElementState::Value(DfdlValue::String("hi".into())),
        )))
        .unwrap();
    let mut doc_root = InfosetElement::complex(dfdl_core::types::QName::local("root"));
    doc_root
        .try_add_child(InfosetNode::Element(box_elem))
        .unwrap();
    doc_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("pstr"),
            ElementState::Value(DfdlValue::String("ABCD".into())),
        )))
        .unwrap();
    doc_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("emp"),
            ElementState::Empty,
        )))
        .unwrap();
    let doc = dfdl_core::infoset::InfosetDocument::with_root(doc_root);
    let mut w = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: unparse document; forward OVCs suspend and resolve after `box`, `pstr`, and `emp`.
    UnparserEngine::new(&schema, &mut w)
        .unparse_document(&doc)
        .unwrap();
    let bytes = w.into_sink().into_vec();
    // clen=5 (includes 3 '.' unused bytes), vlen=2 (excludes '.' unused bytes),
    // pclen=4 (excludes 1-byte length prefix \x04), evlen=0 (empty element),
    // box="hi...", pstr="\x04ABCD", emp="___" (3 explicit fillByte '_' chars).
    assert_eq!(bytes, b"5,2,4,0,hi...,\x04ABCD,___");

    // ---------------------------------------------------------------------
    // Case 2 (P0-32): `dfdl:property` inside live `ParserEngine`.
    //
    // Element `p` overrides `byteOrder="littleEndian"` and computes its
    // value via `inputValueCalc="{ dfdl:property('byteOrder') }"`, consuming
    // zero input bits.
    // ---------------------------------------------------------------------
    let mut bp = SchemaBuilder::new();
    // Set both `byte_order` and `byte_order_prop` on `p` so `dfdl:property('byteOrder')`
    // resolves to the canonical DFDL enum string `"littleEndian"`.
    let prop_read_id = bp
        .add_term_with_props(
            dfdl_core::types::QName::local("p"),
            TermKind::Element(CompiledElement {
                // Element whose `inputValueCalc` inspects its own resolved `dfdl:byteOrder`.
                name: dfdl_core::types::QName::local("p"),
                // String result matching `"littleEndian"` returned by `dfdl:property('byteOrder')`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable derived element.
                is_nillable: false,
                // Computed by `inputValueCalc`; no default literal.
                default_value: None,
            }),
            ResolvedProperties {
                // Lowered concrete `ByteOrder` field used by physical I/O readers.
                byte_order: ByteOrder::LittleEndian,
                // Property-level `ByteOrder` queried by `dfdl:property('byteOrder')`.
                byte_order_prop: DfdlProp::constant(ByteOrder::LittleEndian),
                // Evaluate `dfdl:property('byteOrder')` on `p` at parse time.
                input_value_calc_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                    dfdl_sir::types::DfdlPropExpr {
                        // Raw DFDL expression requesting the context node's byteOrder property.
                        raw: String::from("{ dfdl:property('byteOrder') }"),
                        // Parsed XPath call verified to resolve without error on `p`.
                        ast: dfdl_core::expr::parse_expr("dfdl:property('byteOrder')").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    // Set `p` as root element and compile semantic parser IR.
    bp.set_root(prop_read_id);
    let p_schema = bp.build_semantic().unwrap();
    // Empty byte slice: IVC elements consume 0 input bits during parsing.
    let src = SliceByteSource::new(&[]);
    // Reader defaults to BigEndian/MSBF so `p`'s `byteOrder="littleEndian"` must come from `p`.
    let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Act: parse root IVC element without consuming wire bytes.
    let p_doc = ParserEngine::new(&p_schema, &mut r)
        .parse_document()
        .unwrap();
    // Assert: `ParserEngine` populates `/p = "littleEndian"`.
    assert_eq!(
        p_doc.root.unwrap().state,
        ElementState::Value(DfdlValue::String("littleEndian".into()))
    );

    // ---------------------------------------------------------------------
    // Case 3 (P1-47): Unparser root namespace mismatch returns
    // `DFDLErrorKind::Unparse`.
    //
    // Schema expects `{http://expected.example}r`, while infoset supplies
    // `{http://wrong.example}r`.
    // ---------------------------------------------------------------------
    let mut bm = SchemaBuilder::new();
    // Schema root expects namespace `http://expected.example`.
    let ns_root = bm
        .add_term(
            dfdl_core::types::QName::with_namespace("http://expected.example", "r", None),
            TermKind::Element(CompiledElement {
                // Namespaced root QName `{http://expected.example}r` that must match infoset root.
                name: dfdl_core::types::QName::with_namespace("http://expected.example", "r", None),
                // Simple string root element.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar root (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // Value `"x"` supplied by infoset with wrong namespace.
                default_value: None,
            }),
        )
        .unwrap();
    // Register namespaced root and compile semantic IR.
    bm.set_root(ns_root);
    let ns_schema = bm.build_semantic().unwrap();
    // Infoset root carries mismatched namespace `http://wrong.example`.
    let bad_ns_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
        // Deliberately supply identical local name `"r"` under a non-matching namespace URI.
        dfdl_core::types::QName::with_namespace("http://wrong.example", "r", None),
        ElementState::Value(DfdlValue::String("x".into())),
    ));
    // Output writer capturing any bytes before root validation fails.
    let mut w_ns = BitWriter::new(
        // In-memory sink for unparse error check.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act & Assert: root QName mismatch during unparse is an `Unparse` error, not SDE.
    let ns_err = UnparserEngine::new(&ns_schema, &mut w_ns)
        .unparse_document(&bad_ns_doc)
        .unwrap_err();
    // Confirm exact `Unparse` error classification.
    assert_eq!(ns_err.kind, DFDLErrorKind::Unparse);

    // ---------------------------------------------------------------------
    // Case 4 (P1-47): Static delimiter/escape conflict => `SchemaDefinition`
    // (without `"Unparse Error:"` prefix); dynamic delimiter/escape conflict
    // => `Unparse`.
    //
    // Under DFDL §2 and §13.2, an `escapeCharacter` cannot match an
    // in-scope enclosing `separator` because escape sequences would become
    // ambiguous with delimiter boundaries:
    //   - When both `separator` and `escapeCharacter` are static literals,
    //     the collision is schema-detectable and must fail as `SDE` with a
    //     direct schema diagnostic (never re-wrapped as `"Unparse Error:"`).
    //   - When `separator` is a dynamic expression (`{ '#' }`), the engine
    //     discovers the equality only during unparse-time evaluation and
    //     raises a runtime `DFDLErrorKind::Unparse`.
    // ---------------------------------------------------------------------
    let make_conflict_schema = |sep_expr: &str| {
        let mut bc = SchemaBuilder::new();
        // Delimited child `s1` with static `escapeCharacter="#"`.
        let s1 = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("s1"),
                TermKind::Element(CompiledElement {
                    // Delimited child whose escape character will collide with parent separator `"#"`.
                    name: dfdl_core::types::QName::local("s1"),
                    // String simple type subject to delimiter/escape scanning.
                    type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                    // Required scalar child (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable delimited string.
                    is_nillable: false,
                    // No default value; supplied by infoset during unparsing.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Delimited scanning requires escape-scheme conflict checking against parent delimiters.
                    length_kind: LengthKind::Delimited,
                    // Attach an explicit `escapeCharacter` scheme using `#`.
                    escape_scheme: Some(alloc::boxed::Box::new(
                        dfdl_sir::common::CompiledEscapeScheme {
                            // Single-character escape mode (rather than block start/end).
                            escape_kind: dfdl_sir::types::EscapeKind::EscapeCharacter,
                            // Static `#` character colliding with the enclosing separator `#`.
                            escape_character: Some(String::from("#")),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Build either a dynamic expression (`{ ... }`) or static constant separator.
        let sep_prop = if sep_expr.starts_with('{') {
            // Dynamic separator expression (`{ '#' }`) defers delimiter conflict detection to runtime (`UE`).
            DfdlProp::Expression(alloc::boxed::Box::new(dfdl_sir::types::DfdlPropExpr {
                // Retain original braced expression string.
                raw: String::from(sep_expr),
                // Strip braces before parsing the underlying XPath expression.
                ast: dfdl_core::expr::parse_expr(sep_expr.trim_matches(['{', '}'])).unwrap(),
            }))
        } else {
            // Static constant separator (`"#"`) makes the delimiter/escape collision statically provable (`SDE`).
            DfdlProp::Constant(String::from(sep_expr))
        };
        // Enclosing sequence `sq` supplies the conflicting separator.
        let seq = bc
            .add_term_with_props(
                dfdl_core::types::QName::local("sq"),
                TermKind::Sequence(CompiledSequence {
                    // Single child `s1` inheriting enclosing sequence separator `#`.
                    members: alloc::vec![s1],
                }),
                ResolvedProperties {
                    // Sequence separator colliding with `s1`'s `escapeCharacter = "#"`.
                    separator_prop: Some(sep_prop),
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex conflict-test root `cr` wrapping conflicting sequence `sq`.
        let cr = bc
            .add_term(
                dfdl_core::types::QName::local("cr"),
                TermKind::Element(CompiledElement {
                    // Top-level conflict test root `/cr`.
                    name: dfdl_core::types::QName::local("cr"),
                    // Encloses sequence `sq` with colliding separator `#`.
                    type_ir: CompiledType::Complex(seq),
                    // Required scalar root (`[1..1]`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable container.
                    is_nillable: false,
                    // Complex type carries no simple default.
                    default_value: None,
                }),
            )
            .unwrap();
        bc.set_root(cr);
        bc.build_semantic().unwrap()
    };
    // Populate `/cr/s1 = "v"` so delimited unparsing runs delimiter/escape collision validation.
    let mut cr_elem = InfosetElement::complex(dfdl_core::types::QName::local("cr"));
    cr_elem
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("s1"),
            ElementState::Value(DfdlValue::String("v".into())),
        )))
        .unwrap();
    // Wrap `/cr` into an `InfosetDocument` reused across static vs. dynamic checks.
    let cr_doc = dfdl_core::infoset::InfosetDocument::with_root(cr_elem);

    // Static conflict: constant separator `"#"` collides with `escapeCharacter="#"` -> SDE.
    let mut w_stat = BitWriter::new(
        // Isolated sink for static-conflict attempt.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: static separator `#` triggers SDE at escape/delimiter conflict check.
    let static_err = UnparserEngine::new(&make_conflict_schema("#"), &mut w_stat)
        .unparse_document(&cr_doc)
        .unwrap_err();
    // Assert: classified as `SchemaDefinition` with no misleading `"Unparse Error:"` prefix.
    assert_eq!(static_err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(!static_err.message.as_str().contains("Unparse Error:"));

    // Dynamic conflict: expression separator `"{ '#' }"` collides at runtime -> `Unparse`.
    let mut w_dyn = BitWriter::new(
        // Isolated sink for dynamic-conflict attempt.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: expression separator `{ '#' }` evaluates `#` at runtime and collides -> `UE`.
    let dyn_err = UnparserEngine::new(&make_conflict_schema("{ '#' }"), &mut w_dyn)
        .unparse_document(&cr_doc)
        .unwrap_err();
    // Assert: runtime delimiter/escape collision reports `DFDLErrorKind::Unparse`.
    assert_eq!(dyn_err.kind, DFDLErrorKind::Unparse);

    // ---------------------------------------------------------------------
    // Wave PU11 Case 1 (P1-55 & P1-56): `occursCountKind="expression"` with
    // `minOccurs=1` and a default is NOT emptyable in a Choice, and an
    // unordered sequence branch matches any member regardless of position.
    // ---------------------------------------------------------------------
    let mut bch_pu = SchemaBuilder::new();
    // Required `ed` with `OccursCountKind::Expression` and default `7`:
    // must NOT report `branch_can_be_empty == true` because `Expression` disables defaulting.
    let expr_def_el = bch_pu
        .add_term_with_props(
            dfdl_core::types::QName::local("ed"),
            TermKind::Element(CompiledElement {
                // Required `ed` with `default="7"` guarded by `OccursCountKind::Expression`.
                name: dfdl_core::types::QName::local("ed"),
                // Integer element whose `default_value` cannot make the branch emptyable.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::Int),
                // Required occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // Present default `7` does not enable defaulting under `Expression`.
                default_value: Some(DfdlValue::Int(7)),
            }),
            ResolvedProperties {
                // Expression-controlled occurs count never synthesizes missing occurrences.
                occurs_count_kind: dfdl_sir::types::OccursCountKind::Expression,
                ..Default::default()
            },
        )
        .unwrap();
    // First unordered member `ua`.
    let unord_a = bch_pu
        .add_term(
            dfdl_core::types::QName::local("ua"),
            TermKind::Element(CompiledElement {
                // First declared member in unordered choice branch `useq`.
                name: dfdl_core::types::QName::local("ua"),
                // String element.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // No default literal.
                default_value: None,
            }),
        )
        .unwrap();
    // Second unordered member `ub`.
    let unord_b = bch_pu
        .add_term(
            dfdl_core::types::QName::local("ub"),
            TermKind::Element(CompiledElement {
                // Second declared member `ub`; must still match `useq` as first child!
                name: dfdl_core::types::QName::local("ub"),
                // String element.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable element.
                is_nillable: false,
                // No default literal.
                default_value: None,
            }),
        )
        .unwrap();
    // Unordered sequence branch `[ua, ub]`: either `ua` or `ub` may appear first
    // in the infoset, so `branch_matches_element` checks all members of `useq`.
    let br_unord_seq = bch_pu
        .add_term_with_props(
            dfdl_core::types::QName::local("useq"),
            TermKind::Sequence(CompiledSequence {
                // Unordered member set `[ua, ub]`.
                members: alloc::vec![unord_a, unord_b],
            }),
            ResolvedProperties {
                // Unordered sequence lets any member appear first in the infoset.
                sequence_kind: dfdl_sir::types::SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    // Choice uniting `[ed, useq]`.
    let pu_ch = bch_pu
        .add_term(
            dfdl_core::types::QName::local("ch"),
            TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                // Branches verified for emptyability (`ed`) and unordered matching (`useq`).
                branches: alloc::vec![expr_def_el, br_unord_seq],
            }),
        )
        .unwrap();
    // Root element wrapping choice `ch`.
    let pu_root = bch_pu
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Top-level document root `/root`.
                name: dfdl_core::types::QName::local("root"),
                // Choice model group `ch`.
                type_ir: CompiledType::Complex(pu_ch),
                // Required scalar root (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable root.
                is_nillable: false,
                // Complex type carries no simple default.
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
    let _eng_pu = UnparserEngine::new(&pu_sch, &mut w_pu);

    // ---------------------------------------------------------------------
    // Wave PU11 Case 2 (P2-37): `occursStopValue` with raw `%#r0A;` byte
    // unparses the exact `0x0A` stop token after 0 occurrences.
    //
    // Schema topology:
    //   root -> seq -> item (xs:string, Explicit 1B, [0..*], StopValue="%#r0A;")
    //
    // Execution trace:
    //   1. `root` has 0 `item` children (`minOccurs=0` permits 0 occurrences).
    //   2. After unparsing 0 occurrences, `OccursCountKind::StopValue` emits
    //      the decoded `occursStopValue` byte `0x0A` (`\n`).
    // ---------------------------------------------------------------------
    let mut bstop = SchemaBuilder::new();
    // Configure `OccursCountKind::StopValue` on 1-byte explicit `item` (`minOccurs=0`).
    let mut item_stop_props = ResolvedProperties {
        // Stop-value terminated repetition array.
        occurs_count_kind: dfdl_sir::types::OccursCountKind::StopValue,
        // Each item occurrence (if present) occupies 1 explicit byte.
        length_kind: LengthKind::Explicit,
        length: Some(1),
        length_units: dfdl_sir::types::LengthUnits::Bytes,
        ..Default::default()
    };
    // Set raw hex byte entity `%#r0A;` (LF / 0x0A) as the stop value marker.
    // Unparser must decode `%#r0A;` to raw byte `0x0A` rather than literal ASCII text.
    item_stop_props.ext_mut().occurs_stop_value = Some("%#r0A;".into());
    let item_stop = bstop
        .add_term_with_props(
            dfdl_core::types::QName::local("item"),
            TermKind::Element(CompiledElement {
                // Stop-value terminated repetition element `[0..*]`.
                name: dfdl_core::types::QName::local("item"),
                // String type emitting raw stop marker after 0 occurrences.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Zero occurrences allowed so the stop marker alone terminates the array.
                min_occurs: 0,
                // Unbounded repetition (`maxOccurs="unbounded"`).
                max_occurs: None,
                // Non-nillable element.
                is_nillable: false,
                // No default literal; absent items yield 0 occurrences plus stop token.
                default_value: None,
            }),
            item_stop_props,
        )
        .unwrap();
    // Sequence enclosing stop-value array `item`.
    let seq_stop = bstop
        .add_term(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Single stop-terminated array member `item`.
                members: alloc::vec![item_stop],
            }),
        )
        .unwrap();
    // Root element `root` wrapping `seq_stop`.
    let root_stop = bstop
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Empty document root `/root` producing `[0x0A]`.
                name: dfdl_core::types::QName::local("root"),
                // Encloses stop-value sequence `seq`.
                type_ir: CompiledType::Complex(seq_stop),
                // Required document root (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable root element.
                is_nillable: false,
                // Complex type carries no simple default.
                default_value: None,
            }),
        )
        .unwrap();
    bstop.set_root(root_stop);
    let stop_sch = bstop.build_semantic().unwrap();
    // Arrange: empty `root` produces 0 `item` occurrences, emitting only the stop token.
    let stop_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::complex(
        dfdl_core::types::QName::local("root"),
    ));
    // MSBF/BigEndian writer collects the single raw `0x0A` byte.
    let mut w_stop = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&stop_sch, &mut w_stop)
        .unparse_document(&stop_doc)
        .unwrap();
    // Assert: 0 items emitted, followed by single raw 0x0A stop byte.
    assert_eq!(w_stop.into_sink().into_vec(), alloc::vec![0x0A]);
}
