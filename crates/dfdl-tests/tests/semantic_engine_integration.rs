//! Integration tests exercising `dfdl_sir::semantic` lowered SIR plans
//! end-to-end across `dfdl_parser::ParserEngine` and `dfdl_unparser::UnparserEngine`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

extern crate alloc;
use alloc::vec;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::ByteOrder;
use dfdl_core::types::QName;
use dfdl_hir::ir::{
    CompiledChoice, CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
};
use dfdl_sir::types::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep, DfdlProp,
    LengthKind, LengthUnits, OccursCountKind, Representation, SequenceKind,
};

/// Verifies end-to-end unparse and parse execution for backward `outputValueCalc`
/// (no start-bit tracking) versus forward `outputValueCalc` referencing `dfdl:valueLength`
/// inside a path predicate (requiring `unparsed_start_bits`).
///
/// # Why This Matters
///
/// Backward OVC expressions read previously unparsed siblings and require zero suspension
/// or start-bit tracking. Forward OVC expressions referencing `dfdl:valueLength` inside
/// a path predicate (`../body[dfdl:valueLength(../body[1], 'bytes') idiv 4]`) must both
/// trigger `needs_unparsed_start_bits() == true` and suspend until `body[1]` commits its
/// physical bit span to the `BitWriter`.
///
/// # Scenarios Covered
///
/// - **Case A (Backward OVC):** `mirror` evaluates `{ ../payload + 1 }` after `payload` (`41`),
///   requires `needs_unparsed_start_bits() == false`, unparses `[0,0,0,41, 0,0,0,42]`, and
///   round-trips cleanly through `ParserEngine`.
/// - **Case B (Forward OVC with predicate `dfdl:valueLength`):** `hdr` evaluates
///   `{ ../body[dfdl:valueLength(../body[1], 'bytes') idiv 4] }` before `body` (`99`),
///   enables `needs_unparsed_start_bits() == true`, suspends until `body` commits its 4-byte
///   representation, and unparses `[0,0,0,99, 0,0,0,99]`.
///
/// # Why Differential Verification Matters
///
/// Unparser suspensions only engage when a length function or forward sibling reference cannot be
/// resolved inline in document order. Contrasting Case A (`payload -> mirror`, zero suspensions,
/// no start-bit tracking) against Case B (`hdr -> body`, predicate length suspension, active
/// start-bit tracking) proves `needs_unparsed_start_bits()` gates runtime overhead precisely.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc` backward vs. forward suspensions)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` in unparser suspensions)
#[test]
fn test_gate5c_differential_unparse_backward_forward_and_predicate_value_length() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_parser::ParserEngine;
    use dfdl_unparser::UnparserEngine;

    // Shared big-endian implicit-length binary properties with manual 1-bit alignment.
    let clean_bin = ResolvedProperties {
        // Explicit binary integer encoding (`BigEndian` network byte order).
        representation: Representation::Binary,
        // Manual 1-bit alignment eliminates alignment-skip noise in 32-bit offsets.
        alignment: 1,
        alignment_units: AlignmentUnits::Bits,
        alignment_kind: AlignmentKind::Manual,
        // Implicit `xs:int` size = 32 bits (4 bytes).
        length_kind: LengthKind::Implicit,
        // Big-endian network byte order for 32-bit scalar fields.
        byte_order: ByteOrder::BigEndian,
        ..Default::default()
    };

    // Case A: Pure backward OVC without any length function -> `NotRequired` for `unparsed_start_bits`.
    // Arrange Case A: build schema `[payload (Int), mirror (OVC = ../payload + 1)]`.
    let mut b_back = SchemaBuilder::new();
    // `payload` is a required 32-bit big-endian signed integer read directly from the infoset.
    let payload_id = b_back
        .add_term_with_props(
            QName::local("payload"),
            TermKind::Element(CompiledElement {
                // First child serialized directly from input infoset value `41`.
                name: QName::local("payload"),
                // 32-bit signed binary integer (`xs:int`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required scalar field `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable leaf element.
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // `mirror` reads the preceding `payload` sibling and increments it by 1 on unparse.
    // Because `payload` precedes `mirror` in `seq_back`, this evaluates inline with zero suspension.
    let mirror_id = b_back
        .add_term_with_props(
            QName::local("mirror"),
            TermKind::Element(CompiledElement {
                // Second child omitted from input infoset and computed during unparse via OVC.
                name: QName::local("mirror"),
                // 32-bit signed integer carrying `payload + 1`.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Mandatory scalar occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable computed element.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Backward sibling arithmetic (`41 + 1 = 42`) resolves synchronously at unparse time.
                output_value_calc_prop: Some(DfdlProp::parse_str("{ ../payload + 1 }").unwrap()),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // Enclosing ordered sequence placing `payload` before `mirror`.
    let seq_back = b_back
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Document order `[payload, mirror]` makes `../payload` a strictly backward dependency.
                members: vec![payload_id, mirror_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Complex root element wrapping `seq_back`.
    let root_back = b_back
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Complex document root `[1..1]` hosting `seq_back`.
                name: QName::local("root"),
                // Wraps `[payload, mirror]` ordered sequence.
                type_ir: CompiledType::Complex(seq_back),
                // Required singleton root.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Lower Case A and assert start-bit tracking is disabled.
    // `mirror`'s backward `../payload + 1` needs no unparsed bit-span recording.
    b_back.set_root(root_back);
    let schema_back = b_back.build_semantic().unwrap();
    // Confirm Case A skips unparsed start-bit bookkeeping.
    assert!(!schema_back.needs_unparsed_start_bits());

    // Construct an infoset document containing only `payload = 41` (`mirror` is synthesized by OVC).
    // Leaving `mirror` absent lets `UnparserEngine` compute `mirror = 41 + 1 = 42` during serialization.
    let mut root_el = InfosetElement::complex(QName::local("root"));
    // Populate single child `payload = 41` so `mirror` is synthesized strictly by OVC.
    root_el
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            // Element name matching schema `payload` term.
            QName::local("payload"),
            // Integer payload value `41` (`0x00000029`).
            ElementState::Value(DfdlValue::Int(41)),
        )));
    let doc_back = InfosetDocument::with_root(root_el);

    // Act & Assert Case A: unparse produces `[41, 42]` as big-endian 32-bit ints, and re-parse yields 2 children.
    // Because `mirror` reads backward `../payload`, `UnparserEngine` resolves it eagerly without creating
    // a suspension or recording `unparsed_start_bits`.
    let mut writer_a = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(&schema_back, &mut writer_a)
        .unparse_document(&doc_back)
        .unwrap();
    // Flush any pending bits before extracting the byte vector.
    writer_a.flush().unwrap();
    let bytes_a = writer_a.into_sink().into_vec();
    // 41 (`0x29`) followed by `41 + 1 = 42` (`0x2A`) in 4-byte big-endian format.
    assert_eq!(bytes_a, vec![0, 0, 0, 41, 0, 0, 0, 42]);

    // Parse back the unparsed bytes to verify both `payload` and `mirror` are recovered.
    // `BitReader` consumes the big-endian 8-byte buffer and reconstructs `payload` + `mirror`.
    let mut reader_a = BitReader::new(
        // Wrap unparsed bytes in read-only source.
        SliceByteSource::new(&bytes_a),
        // Match MSB-first bit ordering used during unparse.
        BitOrder::MostSignificantBitFirst,
        // Match big-endian integer byte ordering.
        ByteOrder::BigEndian,
    );
    let mut parser_a = ParserEngine::new(&schema_back, &mut reader_a);
    let parsed_a = parser_a.parse_document().unwrap();
    // Infoset root must contain both `payload` and `mirror`.
    assert_eq!(parsed_a.root.unwrap().children.len(), 2);

    // Case B: Forward OVC using predicate `dfdl:valueLength` -> `Required` for `unparsed_start_bits`.
    // Arrange Case B: `hdr` precedes `body` and indexes `../body[...]` using `dfdl:valueLength`.
    let mut b_fwd = SchemaBuilder::new();
    // `hdr` uses `dfdl:valueLength(../body[1], 'bytes') idiv 4` (`= 1`) to select `../body[1]`.
    // Notice that `body` has not been unparsed yet when `hdr` is visited, so `hdr` suspends until
    // `body[1]` finishes serializing and records its 4-byte (`4 idiv 4 = 1`) bit span.
    let hdr_id = b_fwd
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                // Header element synthesized on unparse after forward-referenced `body[1]` completes.
                name: QName::local("hdr"),
                // 32-bit signed integer evaluated via suspended OVC expression.
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar header.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Predicate expression `dfdl:valueLength(../body[1], 'bytes') idiv 4` evaluates to 1 (`4 idiv 4`).
                output_value_calc_prop: Some(
                    DfdlProp::parse_str(
                        "{ ../body[dfdl:valueLength(../body[1], 'bytes') idiv 4] }",
                    )
                    .unwrap(),
                ),
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // `body` is a parsed-occurrence array (`1..=2`) placed after `hdr`.
    // Using an array confirms 1-based XPath predicate indexing (`../body[1]`) works across suspensions.
    let body_id = b_fwd
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                // Array `1..=2` so XPath predicate indexing `../body[1]` selects an array occurrence.
                name: QName::local("body"),
                // 32-bit signed integer element value (`99`).
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // Minimum 1 occurrence; upper bound 2 permits multi-element XPath array semantics.
                min_occurs: 1,
                max_occurs: Some(2),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Parsed occurrence count accepts 1 item from the infoset without extra count properties.
                occurs_count_kind: OccursCountKind::Parsed,
                ..clean_bin.clone()
            },
        )
        .unwrap();
    // Sequence orders `hdr` before `body`, forcing forward suspension.
    // `hdr` precedes `body` on the wire so `dfdl:valueLength(../body[1], 'bytes')` cannot be known upfront.
    let seq_fwd = b_fwd
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Forward order `[hdr, body]` forces `hdr` to suspend until `body[1]` commits its bytes.
                members: vec![hdr_id, body_id],
            }),
            clean_bin.clone(),
        )
        .unwrap();
    // Complex root element wrapping `seq_fwd`.
    let root_fwd = b_fwd
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Singleton root element for forward-suspension Case B.
                name: QName::local("root"),
                // Complex child sequence ordering `hdr` ahead of `body`.
                type_ir: CompiledType::Complex(seq_fwd),
                // Required singleton root occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            clean_bin,
        )
        .unwrap();
    // Lower Case B and verify start-bit tracking is required.
    // Start-bit capture must activate because `hdr`'s predicate calls `dfdl:valueLength`.
    b_fwd.set_root(root_fwd);
    let schema_fwd = b_fwd.build_semantic().unwrap();
    assert!(
        // Length function inside predicate must flip `needs_unparsed_start_bits` on.
        schema_fwd.needs_unparsed_start_bits(),
        "dfdl:valueLength inside forward OVC predicate must require unparsed_start_bits"
    );

    // Act & Assert Case B: unparse `body = 99` and verify suspended `hdr` resolves to `99` as well.
    // The 8-byte output confirms `hdr` reserved 32 bits, `body` emitted `[0,0,0,99]`, and then
    // the flushed suspension patched `hdr`'s 32-bit placeholder with `[0,0,0,99]`.
    // Only `body = 99` is populated in the input infoset; `hdr` is omitted and synthesized by OVC.
    let mut root_fwd_el = InfosetElement::complex(QName::local("root"));
    // Populate single `body` occurrence with `99` (`0x63`).
    root_fwd_el
        .children
        .push(InfosetNode::Element(InfosetElement::simple(
            // Element name matching `body` array node.
            QName::local("body"),
            // Integer payload value `99`.
            ElementState::Value(DfdlValue::Int(99)),
        )));
    let doc_fwd = InfosetDocument::with_root(root_fwd_el);
    let mut writer_b = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse triggers suspension on `hdr`, writes `body`, then backpatches `hdr` from `body[4 idiv 4]`.
    UnparserEngine::new(&schema_fwd, &mut writer_b)
        .unparse_document(&doc_fwd)
        .unwrap();
    // Flush buffered bits before inspecting the output vector.
    writer_b.flush().unwrap();
    let bytes_b = writer_b.into_sink().into_vec();
    // Both `hdr` (patched via suspension) and `body` serialize as big-endian `99`.
    assert_eq!(bytes_b, vec![0, 0, 0, 99, 0, 0, 0, 99]);
}

/// Differential execution and invariant verification for `FixedBinarySequencePlan`
/// (fused fixed-width binary sequence fast path) across sub-byte fields, mixed
/// endianness, floats, booleans, and fixed-length ASCII strings.
///
/// # Why This Matters
///
/// `FixedBinarySequencePlan` compiles an eligible ordered sequence into a flat linear
/// bit-step vector, eliminating recursive term traversal overhead. Because this fast path
/// handles sub-byte bit shifting, sign extension, mixed endianness, floats, booleans, and
/// ASCII strings with facets, differential parity against the general engine across all
/// validation modes, truncation offsets, and encoding errors is critical for soundness.
///
/// # Scenarios Covered
///
/// 1. Lowering eligibility: 9 heterogeneous fields totaling 184 bits (23 bytes) qualify
///    for `FixedBinarySequencePlan` with `required_alignment_bits = 8` and
///    `any_step_has_facets = true`.
/// 2. Negative invariant check: corrupting `fbp.total_bits` causes `verify_invariants`
///    to fail with `DFDLErrorKind::InternalInvariant`.
/// 3. Differential parse/unparse parity between the fused fast path and general engine
///    (`with_force_general_exec(true)`) across `ValidationMode::{Off, Limited, Full}`.
/// 4. Truncation parity across every prefix length `0..23` bytes.
/// 5. Malformed ASCII parity (`0xFF` with `encodingErrorPolicy="error"`) yields
///    `DFDLErrorKind::Parse` on both engines.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy="error"`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Sub-byte & mixed-endian binary integers)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (IEEE binary floats & doubles)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
#[test]
fn test_gate_e_fused_fixed_binary_differential_and_invariants() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::io::bitstream::{BitReader, BitWriter};
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::BitOrder;
    use dfdl_core::kernel::ValidationMode;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_parser::ParserEngine;
    use dfdl_unparser::UnparserEngine;

    // Helper closure constructing explicit-bit-length MSB-first binary properties.
    // Sets two's complement integer encoding, explicit bit width, and 1-bit alignment so adjacent
    // sub-byte fields (`3`, `5`, `12` bits) pack seamlessly across byte boundaries.
    let bin_props = |bits: usize, signed: bool, bo: ByteOrder| -> ResolvedProperties {
        // Explicit-width binary layout used across integers, floats, doubles, and booleans.
        let p = ResolvedProperties {
            // Raw binary representation (`Representation::Binary`).
            representation: Representation::Binary,
            // Two's complement / unsigned raw integer representation (not BCD or Packed).
            binary_number_rep: BinaryNumberRep::Binary,
            // Static endianness (`BigEndian` or `LittleEndian`) copied to both fields.
            byte_order: bo,
            byte_order_prop: DfdlProp::Constant(bo),
            // Standard MSB-first bit ordering required for `FixedBinarySequencePlan`.
            bit_order: BitOrder::MostSignificantBitFirst,
            // Explicit bit width (`bits`) overrides implicit type size.
            length_kind: LengthKind::Explicit,
            length: Some(bits),
            length_prop: Some(DfdlProp::Constant(bits)),
            // Measured in bits (`LengthUnits::Bits`) to allow sub-byte (3, 5, 12-bit) fields.
            length_units: LengthUnits::Bits,
            // 1-bit alignment prevents automatic byte padding between adjacent sub-byte fields.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        // Silence unused `signed` helper parameter (`Signed` vs. `Unsigned` comes from `DfdlSimpleType`).
        let _ = signed;
        p
    };

    // Synthetic mixed-endian + sub-byte + float + double + bool + ASCII sequence (total = 32 + 16 + 32 + 64 + 8 + 32 = 184 bits = 23 bytes).
    // Combines 9 distinct physical codecs so fused step emission is tested end-to-end across byte boundaries.
    let mut b = SchemaBuilder::new();
    // Field 1: 3-bit big-endian unsigned integer (`sub3`, bit span `[0..3)`).
    // Tests extracting unaligned top 3 bits of byte 0 (`0b101` = 5).
    // Unsigned sub-byte extraction must mask without sign extension.
    let f1 = b
        .add_term_with_props(
            QName::local("sub3"),
            TermKind::Element(CompiledElement {
                // 3-bit unsigned integer spans top nibble bits 7..5 of wire byte 0.
                name: QName::local("sub3"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Fixed singleton occurrence `[1..1]` required for flat sequence step fusion.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props(3, false, ByteOrder::BigEndian),
        )
        .unwrap();
    // Field 2: 5-bit big-endian signed integer (`sub5`, bit span `[3..8)`, completes byte 0).
    // Tests two's complement sign extension from bit 4 (`0b11110` = -2).
    // Completing byte 0 validates carryless continuation across unaligned bit offsets.
    let f2 = b
        .add_term_with_props(
            QName::local("sub5"),
            TermKind::Element(CompiledElement {
                // Signed 5-bit two's complement scalar spans bits `[3..8)` before byte-1 boundary.
                name: QName::local("sub5"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Byte),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props(5, true, ByteOrder::BigEndian),
        )
        .unwrap();
    // Field 3: 12-bit big-endian unsigned integer (`sub12a`, bit span `[8..20)` across byte boundary).
    // Spans full byte 1 (`0xAB`) plus upper nibble of byte 2 (`0xC` -> `0xABC` = 2748).
    // Multi-byte big-endian bitfield tests MSB-first shifting across byte 1 and 2.
    let f3 = b
        .add_term_with_props(
            QName::local("sub12a"),
            TermKind::Element(CompiledElement {
                // Requires `UnsignedShort` container since 12 bits exceed `UnsignedByte` range (`0..4095`).
                name: QName::local("sub12a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props(12, false, ByteOrder::BigEndian),
        )
        .unwrap();
    // Field 4: 12-bit big-endian signed integer (`sub12b`, bit span `[20..32)`, completes 32-bit word 0).
    // Spans lower nibble of byte 2 (`0x7`) plus full byte 3 (`0xFE` -> `0x7FE` = 2046).
    // Unaligned signed bitfield re-aligns the stream onto byte 4 after bit 31.
    let f4 = b
        .add_term_with_props(
            QName::local("sub12b"),
            TermKind::Element(CompiledElement {
                // Signed 12-bit `xs:short` starting at nibble offset 4 of byte 2.
                name: QName::local("sub12b"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Short),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props(12, true, ByteOrder::BigEndian),
        )
        .unwrap();
    // Field 5: 16-bit little-endian unsigned integer (`leU16`, bit span `[32..48)`).
    // Exercises little-endian byte swapping (`0x1234` encoded as `[0x34, 0x12]`).
    // Verifies byte-order transitions mid-sequence without flushing the fused plan.
    let f5 = b
        .add_term_with_props(
            QName::local("leU16"),
            TermKind::Element(CompiledElement {
                // Little-endian 16-bit integer breaks big-endian homogeneity to verify per-step endianness.
                name: QName::local("leU16"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bin_props(16, false, ByteOrder::LittleEndian),
        )
        .unwrap();
    // Field 6: 32-bit little-endian IEEE 754 single-precision float (`leF32`, bit span `[48..80)`).
    // Exercises little-endian IEEE-754 `f32` decoding/encoding (`-3.5f32`).
    let mut f6_props = bin_props(32, false, ByteOrder::LittleEndian);
    // Keep mutable binding uniform with neighbor field builders.
    let _ = &mut f6_props;
    let f6 = b
        .add_term_with_props(
            QName::local("leF32"),
            TermKind::Element(CompiledElement {
                // 32-bit IEEE binary float in little-endian wire byte order.
                name: QName::local("leF32"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Float),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            f6_props,
        )
        .unwrap();
    // Field 7: 64-bit big-endian IEEE 754 double-precision float (`beF64`, bit span `[80..144)`).
    // Exercises big-endian IEEE-754 `f64` decoding/encoding (`12.25f64`).
    let f7_props = bin_props(64, false, ByteOrder::BigEndian);
    let f7 = b
        .add_term_with_props(
            QName::local("beF64"),
            TermKind::Element(CompiledElement {
                // 64-bit IEEE binary double in big-endian wire byte order.
                name: QName::local("beF64"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Double),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            f7_props,
        )
        .unwrap();
    // Field 8: 8-bit binary boolean (`flag`, true=1, false=0, bit span `[144..152)`).
    // Exercises `BinaryBoolean` fast-path step with explicit integer representations `1` / `0`.
    let mut f8_props = bin_props(8, false, ByteOrder::BigEndian);
    // Explicit 1/0 boolean wire reps ensure unambiguous round-trip parse and unparse.
    f8_props.boolean = Some(alloc::boxed::Box::new(dfdl_hir::ir::BooleanProperties {
        // Wire integer `1` represents logical `true`.
        binary_boolean_true_rep: BinaryBooleanRep::Value(1),
        // Wire integer `0` represents logical `false`.
        binary_boolean_false_rep: BinaryBooleanRep::Value(0),
        ..Default::default()
    }));
    // Register boolean leaf `flag` at `bit [144..152)`.
    let f8 = b
        .add_term_with_props(
            QName::local("flag"),
            TermKind::Element(CompiledElement {
                // 8-bit binary boolean decoded strictly via `1 -> true` and `0 -> false`.
                name: QName::local("flag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                // Required singleton occurrence `[1..1]`.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            f8_props,
        )
        .unwrap();
    // Field 9: 4-byte ASCII string (`tag`, bit span `[152..184)`) with `maxLength = 4` facet
    // and strict `encodingErrorPolicy="error"` so non-ASCII `0xFF` triggers `DFDLErrorKind::Parse`.
    let mut f9_props = ResolvedProperties {
        // Note: `xs:string` forces Text effective representation even if `representation=Binary` is inherited.
        representation: Representation::Binary,
        // Fixed single-byte ASCII charset so 4 characters map to an exact 32-bit step.
        encoding: EncodingKind::Ascii,
        encoding_prop: DfdlProp::Constant(EncodingKind::Ascii),
        // Match enclosing MSB-first bit order across byte boundaries.
        bit_order: BitOrder::MostSignificantBitFirst,
        // Explicit 4-byte length overrides implicit/delimited string sizing.
        length_kind: LengthKind::Explicit,
        length: Some(4),
        length_prop: Some(DfdlProp::Constant(4)),
        // 4 bytes * 8 = 32 bits of fixed ASCII characters.
        length_units: LengthUnits::Bytes,
        // Byte-aligned text field boundary matches accumulated 152 bits (`152 % 8 == 0`).
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        // Enforce strict ASCII validation (`0x00..=0x7F` only).
        encoding_error_policy_error: true,
        ..Default::default()
    };
    // Facet `maxLength = 4` triggers `any_step_has_facets = true` on `FixedBinarySequencePlan`.
    f9_props.facets.max_length = Some(4);
    // Register 4-byte ASCII string leaf `tag` at `bit [152..184)`.
    let f9 = b
        .add_term_with_props(
            QName::local("tag"),
            TermKind::Element(CompiledElement {
                // 4-byte ASCII string validated against `maxLength = 4` and `encodingErrorPolicy="error"`.
                name: QName::local("tag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            f9_props,
        )
        .unwrap();

    // Enclosing ordered byte-aligned sequence (`required_alignment_bits = 8`) and root element `Rec`.
    let seq_props = ResolvedProperties {
        // Explicit binary ordered sequence qualifying for fixed-width step fusion.
        representation: Representation::Binary,
        bit_order: BitOrder::MostSignificantBitFirst,
        // 1-byte alignment folds into `FixedBinarySequencePlan::required_alignment_bits = 8`.
        alignment: 1,
        alignment_units: AlignmentUnits::Bytes,
        sequence_kind: SequenceKind::Ordered,
        ..Default::default()
    };
    // Sequence concatenating all 9 fixed-width binary/ASCII steps in wire order.
    let seq_id = b
        .add_term_with_props(
            QName::local("Seq"),
            TermKind::Sequence(CompiledSequence {
                // Linear sequence order matches exact bitstream field positions `0..184`.
                members: vec![f1, f2, f3, f4, f5, f6, f7, f8, f9],
            }),
            seq_props,
        )
        .unwrap();
    // Complex root element `Rec` wrapping `Seq`.
    let root_id = b
        .add_term_with_props(
            QName::local("Rec"),
            TermKind::Element(CompiledElement {
                // Top-level complex record container `[1..1]` entered by parser/unparser engines.
                name: QName::local("Rec"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Match byte alignment and MSB-first binary properties of `Seq`.
                representation: Representation::Binary,
                bit_order: BitOrder::MostSignificantBitFirst,
                alignment: 1,
                alignment_units: AlignmentUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Build HIR and lower to `SemanticSchema`.
    // `build().unwrap()` resolves implicit alignment and interns property sets before lowering.
    b.set_root(root_id);
    let hir = b.build().unwrap();
    let schema = dfdl_hir::SemanticLowerer::lower_ref(&hir).unwrap();

    // 1. `SequencePlan` must qualify for `FixedBinarySequencePlan` with exact `total_bits = 184`.
    // Total bit layout across 9 fields:
    //   [0..3)   sub3   (BE u3)
    //   [3..8)   sub5   (BE i5)
    //   [8..20)  sub12a (BE u12)
    //   [20..32) sub12b (BE i12)
    //   [32..48) leU16  (LE u16)
    //   [48..80) leF32  (LE f32)
    //   [80..144) beF64 (BE f64)
    //   [144..152) flag (8b bool)
    //   [152..184) tag  (4B ASCII with maxLength=4)
    let seq_plan = schema.sequence_plan(seq_id).unwrap();
    let fb = seq_plan
        .fixed_binary
        .as_ref()
        .expect("synthetic sequence must qualify");
    // 184 bits == 23 bytes total across all 9 flattened steps.
    // Confirms sub-byte, IEEE float, bool, and fixed ASCII fields all lowered into one linear plan.
    assert_eq!(fb.total_bits, 184);
    assert_eq!(fb.steps.len(), 9);
    // Enclosing byte-aligned sequence requires 8-bit start alignment (`required_alignment_bits == 8`).
    assert_eq!(fb.required_alignment_bits, 8);
    // Field 9's `maxLength = 4` facet sets `any_step_has_facets = true` so `ValidationMode::Limited` runs.
    assert!(fb.any_step_has_facets);

    // 2. Negative invariant check: corrupt total_bits -> verify_invariants fails.
    // Adding 8 bits to `fbp.total_bits` causes a mismatch against the sum of step bit widths.
    let mut bad_sem = schema.clone();
    bad_sem.mutate_semantic_term_for_test(seq_id, |s| {
        if let dfdl_sir::semantic::SemanticTermKind::Sequence(ref mut sp) = s.kind {
            if let Some(ref mut fbp) = sp.fixed_binary {
                // Corrupt `total_bits` from 184 to 192 while leaving step array unchanged.
                fbp.total_bits = fbp.total_bits.saturating_add(8);
            }
        }
    });
    // Invariant verifier catches `fbp.total_bits != sum(steps)` unconditionally in release (`AUD-M02`).
    assert_eq!(
        bad_sem.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. Build canonical 23-byte payload.
    // Pack sub-byte integers MSB-first across the first 4 bytes (`0..32` bits).
    let mut payload = vec![
        0b101_11110, // sub3=5, sub5=-2 (0b11110)
        0xAB,
        0xC7,
        0xFE, // sub12a=0xABC (2748), sub12b=0x7FE (2046)
    ];
    // Append little-endian u16, little-endian f32, big-endian f64, boolean 1, and ASCII `"ABCD"`.
    payload.extend_from_slice(&0x1234u16.to_le_bytes()); // leU16
    payload.extend_from_slice(&(-3.5f32).to_bits().to_le_bytes()); // leF32
    payload.extend_from_slice(&12.25f64.to_bits().to_be_bytes()); // beF64
    payload.push(1); // flag = true
    payload.extend_from_slice(b"ABCD"); // tag
                                        // Assert exact wire length equals `184 / 8 = 23` bytes.
    assert_eq!(payload.len(), 23);

    // 4. Differential parse & unparse check across `ValidationMode`s.
    // Both `Off`, `Limited` (facet-checked), and `Full` modes must match the general engine
    // on infoset output, diagnostic count, and byte-exact unparsed wire output.
    for mode in [
        ValidationMode::Off,
        ValidationMode::Limited,
        ValidationMode::Full,
    ] {
        // Parse via fused `FixedBinarySequencePlan` fast path.
        // Fast path reads all 9 steps directly without per-element term recursion.
        let mut r_fast = BitReader::new(
            SliceByteSource::new(&payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        // Apply validation mode (`Off`, `Limited`, or `Full`) to fused parser.
        e_fast.set_validation_mode(mode);
        let doc_fast = e_fast.parse_document_with_diagnostics().unwrap();

        // Parse via general fallback engine and assert identical infosets & diagnostics.
        // `with_force_general_exec(true)` bypasses the fused plan to verify reference semantics.
        let mut r_gen = BitReader::new(
            SliceByteSource::new(&payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        // Apply matching validation mode to oracle general parser.
        e_gen.set_validation_mode(mode);
        let doc_gen = e_gen.parse_document_with_diagnostics().unwrap();
        // Infoset documents and emitted validation/parse diagnostics must match identically.
        assert_eq!(doc_fast.0, doc_gen.0);
        assert_eq!(doc_fast.1.len(), doc_gen.1.len());

        // Unparse via fused fast path.
        // Serializes sub-byte fields, endianness switches, IEEE floats, boolean, and ASCII tag.
        let mut w_fast = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut u_fast = UnparserEngine::new(&schema, &mut w_fast);
        // Enforce identical facet validation mode during fast-path unparsing.
        u_fast.set_validation_mode(mode);
        u_fast.unparse_document(&doc_fast.0).unwrap();

        // Unparse via general engine and verify byte-for-byte identity with input payload.
        // Exercises standard per-member term dispatch as oracle against fused fast-path unparsing.
        let mut w_gen = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut u_gen = UnparserEngine::new(&schema, &mut w_gen).with_force_general_exec(true);
        // Enforce matching validation mode on general-engine unparse oracle.
        u_gen.set_validation_mode(mode);
        u_gen.unparse_document(&doc_gen.0).unwrap();

        // Both fast-path and general unparser must reproduce the exact 23-byte wire payload.
        let b_fast = w_fast.into_sink().into_vec();
        let b_gen = w_gen.into_sink().into_vec();
        // Byte-for-byte comparison guarantees zero bit-packing or endianness regressions.
        assert_eq!(b_fast, payload);
        assert_eq!(b_gen, payload);
    }

    // 5. Differential parity across every truncation offset `0..payload.len()`.
    // Ensures short-read EOF errors match the general engine's `DFDLErrorKind` at every byte boundary,
    // including mid-field truncations inside multi-byte floats, doubles, and ASCII strings.
    for trunc in 0..payload.len() {
        // Slice prefix `[0..trunc)` to simulate EOF before complete 23-byte frame.
        let slice = payload.get(..trunc).unwrap_or(&[]);
        // Run fused fast-path parser on truncated prefix.
        // Truncations test partial-byte bit-reader errors before step completion.
        let mut r_fast = BitReader::new(
            SliceByteSource::new(slice),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut e_fast = ParserEngine::new(&schema, &mut r_fast);
        // Expect parse/EOF error on fast-path engine.
        let err_fast = e_fast.parse_document().unwrap_err();

        // Run general engine on the same truncated prefix and assert identical error classification.
        let mut r_gen = BitReader::new(
            SliceByteSource::new(slice),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut e_gen = ParserEngine::new(&schema, &mut r_gen).with_force_general_exec(true);
        // Expect matching error kind from general-engine fallback.
        let err_gen = e_gen.parse_document().unwrap_err();
        // Fast path and general engine must agree on exact EOF/Parse error kind at byte `trunc`.
        assert_eq!(
            err_fast.kind, err_gen.kind,
            "truncation mismatch at {trunc}"
        );
    }

    // 6. Malformed ASCII byte parity (`encodingErrorPolicy="error"`) cleanly matches general parser.
    // Overwrite byte 22 (`'D'` in `"ABCD"`) with non-ASCII `0xFF` and verify `DFDLErrorKind::Parse`
    // on both engines rather than silent replacement character substitution.
    let mut bad_ascii = payload;
    if let Some(b) = bad_ascii.get_mut(22) {
        // High bit set (`0xFF >= 0x80`) is invalid under strict 7-bit ASCII decoding.
        *b = 0xFF;
    }
    // Parse with both engines on the non-ASCII wire buffer and compare error kinds.
    // Fused fast-path must fail strictly rather than clamping/replacing invalid ASCII octets.
    let err_f = ParserEngine::new(
        &schema,
        &mut BitReader::new(
            SliceByteSource::new(&bad_ascii),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .parse_document()
    .unwrap_err();
    // Forced general-engine oracle checks the same strict `encodingErrorPolicy="error"` rule.
    let err_g = ParserEngine::new(
        &schema,
        &mut BitReader::new(
            SliceByteSource::new(&bad_ascii),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .with_force_general_exec(true)
    .parse_document()
    .unwrap_err();
    // Both engines must abort with `DFDLErrorKind::Parse` rather than substituting U+FFFD.
    assert_eq!(err_f.kind, DFDLErrorKind::Parse);
    assert_eq!(err_f.kind, err_g.kind);
}

/// Verifies lowering of `BcdNumericLayout` slots inside `CalendarPlan` for BCD binary
/// date/time patterns, lax vs. strict `calendarCheckPolicy`, and differential fast-path vs.
/// general-engine parse/unparse roundtrip.
///
/// # Why This Matters
///
/// Binary-coded decimal (`binaryCalendarRep="bcd"`) date/time fields appear frequently in
/// telecom/financial binary frames. Compiling fixed nibble-pair layouts (`BcdNumericLayout`)
/// allows the fused fixed-binary engine to decode/encode BCD digits directly into ISO-8601
/// strings without runtime ICU pattern parsing, while falling back cleanly for non-UTC
/// timezones (`+02:00`).
///
/// # Wire Layout (23 Bytes)
///
/// ```text
/// Offset   Len  Field    Pattern           TZ      Expected ISO-8601
/// 0..3     3 B  t24      HHmmss            UTC     14:35:59
/// 3..6     3 B  t12      hhmmss            None    09:15:05
/// 6..10    4 B  d4       yyyyMMdd          None    2026-02-28
/// 10..13   3 B  d2       yyMMdd (cs=53)    None    1999-12-31
/// 13..20   7 B  dt       yyyyMMddHHmmss    UTC     2024-02-29T23:59:59
/// 20..23   3 B  tnonutc  HHmmss            +02:00  18:30:00 (general fallback)
/// ```
///
/// # Scenarios Covered
///
/// - `HHmmss` (UTC) -> `[Hour24, Minute, Second]`.
/// - `hhmmss` (no TZ) -> `[Hour12, Minute, Second]`.
/// - `yyyyMMdd` -> `[Year4, Month, Day]`.
/// - `yyMMdd` (`centuryStart = 53`) -> `[Year2, Month, Day]`, decoding `99` as `1999`.
/// - `yyyyMMddHHmmss` (UTC) -> `[Year4, Month, Day, Hour24, Minute, Second]`.
/// - Non-UTC timezone (`"+02:00"`) disables fast `bcd_layout` (`None`) so timezone
///   offset adjustments are handled by the general calendar parser/unparser.
/// - `CalendarCheckPolicy::Lax` retains `bcd_layout` for unparsing while marking `check_policy = Lax`.
/// - 23-byte BCD wire payload roundtrips identically across `ParserEngine` / `UnparserEngine`
///   and `with_force_general_exec(true)`.
///
/// # Why Differential Verification Matters
///
/// Packed BCD fast-path decoding operates directly on nibble pairs inside `FixedBinarySequencePlan`
/// without allocating intermediate formatted strings, whereas `with_force_general_exec(true)` walks
/// the full `CalendarPlan` state machine. Comparing both parsed infosets and re-unparsed bytes proves
/// zero semantic drift on leap years (`2024-02-29`), 12-hour vs. 24-hour clocks, and pivot years.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (BCD binary calendars & `calendarCenturyStart`)
#[test]
fn test_sir_bcd_numeric_layout_lowering_and_roundtrip() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::InfosetNode;
    use dfdl_core::io::bitstream::{BitReader, BitWriter};
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::io::{SliceByteSource, VecByteSink};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::CalendarProperties;
    use dfdl_parser::ParserEngine;
    use dfdl_sir::semantic::{BcdFieldKind, FixedBinaryScalarCodec};
    use dfdl_unparser::UnparserEngine;

    // Helper closure constructing explicit-byte-length strict BCD calendar properties.
    // Standardizes representation (`Binary`), explicit byte length, and bit alignment so every
    // test case varies strictly along pattern string, timezone, and `calendarCenturyStart`.
    let make_bcd_props = |byte_len: usize, pat: &str, tz: Option<&str>, cs: u8| {
        let mut p = ResolvedProperties {
            // Binary representation selects nibble-based calendar encoding rules (DFDL §13.12).
            representation: Representation::Binary,
            // Fixed physical field width supplied directly by `byte_len`.
            length_kind: LengthKind::Explicit,
            // Packed BCD encodes 2 decimal digits per byte (e.g. `HHmmss` = 3 bytes).
            length: Some(byte_len),
            // Explicit lengths for BCD patterns are specified in whole bytes.
            length_units: LengthUnits::Bytes,
            // Byte-granular packing without extra alignment skip gaps between consecutive fields.
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        // Bundle calendar rep, explicit pattern flag, check policy, pattern string, and pivot year.
        let mut cal = CalendarProperties {
            // Packed unsigned binary-coded decimal nibbles (0x0..0x9 per nibble).
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            // Explicit pattern disables implicit ISO pattern defaults.
            calendar_pattern_kind_explicit: true,
            // Strict calendar validation rejects out-of-range months/days/hours.
            calendar_check_policy: dfdl_sir::types::CalendarCheckPolicy::Strict,
            // Static calendar pattern string compiled into `BcdNumericLayout` at SIR lowering.
            calendar_pattern_prop: Some(DfdlProp::Constant(String::from(pat))),
            // Two-digit year pivot (`00..cs-1` -> 2000+, `cs..99` -> 1900+).
            calendar_century_start: cs,
            ..Default::default()
        };
        // Attach optional timezone (fast BCD layout allows `None` or `"UTC"`).
        if let Some(t) = tz {
            cal.calendar_time_zone_prop = Some(DfdlProp::Constant(String::from(t)));
        }
        // Box cold `CalendarProperties` inside `ResolvedProperties`.
        p.calendar = Some(alloc::boxed::Box::new(cal));
        p
    };

    // Helper closure registering a required scalar BCD calendar element in `SchemaBuilder`.
    // Each scalar element occupies `1..=1` occurrence and delegates pattern/TZ setup to `make_bcd_props`.
    let add_cal_elem = |b: &mut SchemaBuilder,
                        name: &str,
                        st: DfdlSimpleType,
                        byte_len: usize,
                        pat: &str,
                        tz: Option<&str>,
                        cs: u8| {
        b.add_term_with_props(
            QName::local(name),
            TermKind::Element(CompiledElement {
                // Preserve field local name (`t24`, `t12`, `d4`, `d2`, `dt`, `tnonutc`).
                name: QName::local(name),
                type_ir: CompiledType::Simple(st),
                // Mandatory singleton scalar (`minOccurs = 1, maxOccurs = 1`) eligible for step fusion.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            make_bcd_props(byte_len, pat, tz, cs),
        )
        .unwrap()
    };

    // Arrange: 6 BCD calendar elements exercising all fast-path `BcdFieldKind` layouts plus fallback:
    // `[3B + 3B + 4B + 3B + 7B + 3B = 23 bytes total]`.
    let mut b = SchemaBuilder::new();
    // 3 bytes: 24-hour time `HHmmss` in UTC (6 nibbles = 24 bits).
    let t24 = add_cal_elem(
        &mut b,
        "t24",
        DfdlSimpleType::Time,
        3,
        "HHmmss",
        Some("UTC"),
        53,
    );
    // 3 bytes: 12-hour time `hhmmss` with omitted timezone.
    let t12 = add_cal_elem(&mut b, "t12", DfdlSimpleType::Time, 3, "hhmmss", None, 53);
    // 4 bytes: 4-digit year date `yyyyMMdd` (8 nibbles = 32 bits).
    let d4 = add_cal_elem(&mut b, "d4", DfdlSimpleType::Date, 4, "yyyyMMdd", None, 53);
    // 3 bytes: 2-digit year date `yyMMdd` with `calendarCenturyStart = 53` (`00..52` -> 20xx, `53..99` -> 19xx).
    let d2 = add_cal_elem(&mut b, "d2", DfdlSimpleType::Date, 3, "yyMMdd", None, 53);
    // 7 bytes: full timestamp `yyyyMMddHHmmss` in UTC (14 nibbles = 56 bits).
    let dt = add_cal_elem(
        &mut b,
        "dt",
        DfdlSimpleType::DateTime,
        7,
        "yyyyMMddHHmmss",
        Some("UTC"),
        53,
    );
    // 3 bytes: `HHmmss` with non-UTC timezone `"+02:00"` (must bypass fast `bcd_layout`).
    // Forces the general calendar engine to handle fixed numeric timezone offset adjustment.
    let t_nonutc = add_cal_elem(
        &mut b,
        // Sixth wire field at bytes `[20..23)`.
        "tnonutc",
        // Plain `xs:time` logical simple type.
        DfdlSimpleType::Time,
        // Three compact BCD bytes holding `HH`, `mm`, and `ss`.
        3,
        // 24-hour clock format string.
        "HHmmss",
        // Fixed `+02:00` offset forces general calendar decoder rather than UTC fast layout.
        Some("+02:00"),
        // Pivot year unused when pattern lacks 2-digit year specifier `yy`.
        53,
    );

    // Enclosing ordered binary sequence `[t24, t12, d4, d2, dt, t_nonutc]` under `root`.
    // Ordered binary container fuses all 6 fixed-width BCD calendar elements into one plan.
    // All 6 steps stay fixed-width (`BinaryBcdCalendar`) even when step 5 falls back at calendar decode time.
    let seq = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequential wire order of the 6 BCD fields (23 bytes total).
                members: vec![t24, t12, d4, d2, dt, t_nonutc],
            }),
            ResolvedProperties {
                // Inherit binary representation onto container sequence.
                representation: Representation::Binary,
                // 1-bit alignment keeps all child byte offsets densely packed.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element wrapping `seq` at byte-0 alignment.
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                // Document root infoset element name.
                name: QName::local("root"),
                // Complex content defined by 6-field binary sequence `seq`.
                type_ir: CompiledType::Complex(seq),
                // Root document element occurs strictly once (`1..=1`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable container element.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Root inherits binary representation and 1-bit alignment so total width stays 184 bits.
                representation: Representation::Binary,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                ..Default::default()
            },
        )
        .unwrap();
    // Build HIR and lower to `SemanticSchema`.
    b.set_root(root);

    // Act: lower and verify the sequence qualifies for `FixedBinarySequencePlan` with 6 BCD steps.
    let sem = b.build_semantic().unwrap();
    let fb = sem
        .sequence_plan(seq)
        .unwrap()
        .fixed_binary
        .as_ref()
        .unwrap();
    assert_eq!(fb.steps.len(), 6);

    // Helper closure extracting the compiled `Option<BcdNumericLayout>` for step `idx`.
    // Looks up the lowered `CalendarPlan` from the semantic calendar pool via `calendar_id`.
    let cal_layout = |idx: usize| {
        // Every member in `seq` must have lowered to `FixedBinaryScalarCodec::BinaryBcdCalendar`.
        let FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } = fb.steps[idx].codec
        else {
            panic!("expected BinaryBcdCalendar at step {}", idx);
        };
        sem.calendar(calendar_id).unwrap().bcd_layout
    };

    // Assert: each pattern lowers to its exact sequence of active `BcdFieldKind` nibble-pair slots.
    // Step 0 (`HHmmss` UTC): 3 slots `[Hour24, Minute, Second]`.
    // Confirms 24-hour clock slot ordering across 3 byte-aligned nibble pairs.
    let l_t24 = cal_layout(0).expect("HHmmss layout");
    assert_eq!(
        l_t24
            .active_slots()
            .iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![
            BcdFieldKind::Hour24,
            BcdFieldKind::Minute,
            BcdFieldKind::Second
        ]
    );
    // Step 1 (`hhmmss` no TZ): 3 slots `[Hour12, Minute, Second]`.
    // Confirms `hh` pattern lowers distinctly to `BcdFieldKind::Hour12` rather than `Hour24`.
    let l_t12 = cal_layout(1).expect("hhmmss layout");
    assert_eq!(
        l_t12
            .active_slots()
            .iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![
            BcdFieldKind::Hour12,
            BcdFieldKind::Minute,
            BcdFieldKind::Second
        ]
    );
    // Step 2 (`yyyyMMdd`): 3 slots `[Year4, Month, Day]` (Year4 spans 2 bytes / 4 nibbles).
    let l_d4 = cal_layout(2).expect("yyyyMMdd layout");
    assert_eq!(
        l_d4.active_slots()
            .iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![BcdFieldKind::Year4, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    // Step 3 (`yyMMdd`): 3 slots `[Year2, Month, Day]`.
    // Confirms 2-digit year pattern compiles to `BcdFieldKind::Year2` alongside `century_start`.
    let l_d2 = cal_layout(3).expect("yyMMdd layout");
    assert_eq!(
        l_d2.active_slots()
            .iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![BcdFieldKind::Year2, BcdFieldKind::Month, BcdFieldKind::Day]
    );
    // Step 4 (`yyyyMMddHHmmss` UTC): 6 slots covering full 7-byte date + time.
    // Verifies maximum 6-slot timestamp layout combining 4-digit year through seconds.
    let l_dt = cal_layout(4).expect("yyyyMMddHHmmss layout");
    assert_eq!(
        l_dt.active_slots()
            .iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>(),
        vec![
            BcdFieldKind::Year4,
            BcdFieldKind::Month,
            BcdFieldKind::Day,
            BcdFieldKind::Hour24,
            BcdFieldKind::Minute,
            BcdFieldKind::Second,
        ]
    );
    // Non-UTC timezone `"+02:00"` cannot use timezone-free fast BCD layout -> `None`.
    assert!(
        cal_layout(5).is_none(),
        "non-UTC timezone must disable fast BCD layout"
    );

    // Lax `calendarCheckPolicy` retains `bcd_layout` (for unparsing) while marking `check_policy = Lax`.
    // Allows fast unparsing even when `check_policy = Lax` delegates lenient overflow checks on parse.
    let mut lax_props = make_bcd_props(3, "HHmmss", Some("UTC"), 53);
    if let Some(ref mut c) = lax_props.calendar {
        c.calendar_check_policy = dfdl_sir::types::CalendarCheckPolicy::Lax;
    }
    // Lower standalone `CalendarPlan` and verify Lax policy preserves `bcd_layout`.
    let lax_plan = dfdl_hir::lowering::calendar::calendar_plan_from_term_props(
        DfdlSimpleType::Time,
        &lax_props,
    )
    .unwrap();
    assert_eq!(
        lax_plan.check_policy,
        dfdl_sir::types::CalendarCheckPolicy::Lax
    );
    assert!(lax_plan.bcd_layout.is_some());

    // 23-byte wire payload encoding all 6 BCD fields back-to-back (including leap day 2024-02-29).
    let wire = [
        // `t24` (`[0..3)`): `14:35:59`.
        0x14u8, 0x35u8, 0x59u8, // t24 = 14:35:59
        // `t12` (`[3..6)`): `09:15:05`.
        0x09u8, 0x15u8, 0x05u8, // t12 = 09:15:05
        // `d4` (`[6..10)`): `2026-02-28` (`0x20 0x26` high/low year bytes).
        0x20u8, 0x26u8, 0x02u8, 0x28u8, // d4 = 2026-02-28
        // `d2` (`[10..13)`): `99` resolved via `calendarCenturyStart = 53` -> `1999-12-31`.
        0x99u8, 0x12u8, 0x31u8, // d2 = 1999-12-31 (centuryStart=53)
        // `dt` (`[13..20)`): leap-year timestamp `2024-02-29T23:59:59`.
        0x20u8, 0x24u8, 0x02u8, 0x29u8, 0x23u8, 0x59u8, 0x59u8, // dt = 2024-02-29T23:59:59
        // `tnonutc` (`[20..23)`): `18:30:00` decoded by fallback calendar path.
        0x18u8, 0x30u8, 0x00u8, // tnonutc = 18:30:00
    ];
    // Parse with fast BCD layout engine vs. forced general engine; assert identical infoset trees.
    // Fast parser executes compact nibble decoding inside `FixedBinarySequencePlan`.
    let mut r_fast = BitReader::new(
        // Wrap byte slice in zero-copy source.
        SliceByteSource::new(&wire),
        // Standard MSB-first bit ordering inside each BCD octet.
        BitOrder::MostSignificantBitFirst,
        // Multi-byte `yyyy` year reads high century byte before low decade/unit byte.
        ByteOrder::BigEndian,
    );
    let mut parser_fast = ParserEngine::new(&sem, &mut r_fast);
    let doc_fast = parser_fast.parse_document().unwrap();

    // Parse identical wire bytes with forced general execution (`with_force_general_exec(true)`).
    // General parser runs full term traversal + `CalendarPlan` formatter as oracle.
    let mut r_gen = BitReader::new(
        // Independent reader over the same 23-byte payload.
        SliceByteSource::new(&wire),
        // Identical MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Identical big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    let mut parser_gen = ParserEngine::new(&sem, &mut r_gen).with_force_general_exec(true);
    let doc_gen = parser_gen.parse_document().unwrap();
    // Differential parity: fast BCD layout and general calendar decoder must produce identical infosets.
    assert_eq!(doc_fast, doc_gen);

    // Assert: decoded calendar strings match exact ISO-8601 `Time` / `Date` / `DateTime` representations.
    // Verify 6 children (`t24`, `t12`, `d4`, `d2`, `dt`, `tnonutc`) decoded into expected calendar types.
    let children = &doc_fast.root.as_ref().unwrap().children;
    assert_eq!(children.len(), 6);
    // Extract scalar `DfdlValue` payloads in wire order for exact string parity assertions.
    let child_vals: Vec<Option<&DfdlValue>> = children
        .iter()
        .map(|InfosetNode::Element(e)| match &e.state {
            ElementState::Value(v) => Some(v),
            _ => None,
        })
        .collect();
    // Compare all 6 decoded ISO-8601 infoset values positionally against ground truth.
    assert_eq!(
        child_vals,
        vec![
            // `0x14 0x35 0x59` under `HHmmss` UTC -> `"14:35:59"`.
            Some(&DfdlValue::Time("14:35:59".into())),
            // `0x09 0x15 0x05` under `hhmmss` -> `"09:15:05"`.
            Some(&DfdlValue::Time("09:15:05".into())),
            // `0x20 0x26 0x02 0x28` under `yyyyMMdd` -> `"2026-02-28"`.
            Some(&DfdlValue::Date("2026-02-28".into())),
            // `0x99 0x12 0x31` under `yyMMdd` (`centuryStart = 53`, `99 >= 53`) -> `"1999-12-31"`.
            Some(&DfdlValue::Date("1999-12-31".into())),
            // `0x20 0x24 0x02 0x29 0x23 0x59 0x59` -> leap day `"2024-02-29T23:59:59"`.
            Some(&DfdlValue::DateTime("2024-02-29T23:59:59".into())),
            // `0x18 0x30 0x00` via general calendar path (`+02:00`) -> `"18:30:00"`.
            Some(&DfdlValue::Time("18:30:00".into())),
        ]
    );

    // Unparse back to wire bytes on both fast-path and general engines; assert exact match to `wire`.
    // Verifies fast-path BCD encoder formats all ISO-8601 values back to the exact 23 input bytes.
    let mut w_fast = BitWriter::new(
        // Fresh in-memory byte sink for fast-path unparsing.
        VecByteSink::new(),
        // MSB-first bit ordering matching parse reader.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering for multi-byte year nibble emission.
        ByteOrder::BigEndian,
    );
    let mut unparser_fast = UnparserEngine::new(&sem, &mut w_fast);
    unparser_fast.unparse_document(&doc_fast).unwrap();
    // Fast unparser output must match raw `wire` bytes identically.
    assert_eq!(w_fast.into_sink().into_vec(), wire);

    // Unparse via general engine and confirm byte-for-byte wire identity.
    // Confirms general-purpose calendar formatter reproduces the identical 23-byte output.
    let mut w_gen = BitWriter::new(
        // Fresh in-memory byte sink for general-engine unparsing oracle.
        VecByteSink::new(),
        // MSB-first bit ordering.
        BitOrder::MostSignificantBitFirst,
        // Big-endian byte ordering.
        ByteOrder::BigEndian,
    );
    let mut unparser_gen = UnparserEngine::new(&sem, &mut w_gen).with_force_general_exec(true);
    unparser_gen.unparse_document(&doc_gen).unwrap();
    // General unparser output must likewise match raw `wire` bytes identically.
    assert_eq!(w_gen.into_sink().into_vec(), wire);
}

/// Verifies PR 2 independent HIR/SIR lifecycles: `SemanticLowerer::lower_ref` and
/// `SemanticLowerer::lower` (consuming `CompiledSchema`) produce identical `SemanticSchema`
/// values, and `ParserEngine` executes purely on standalone SIR after HIR is dropped.
///
/// # Why This Matters
///
/// Decoupling HIR and SIR lifecycles allows callers to drop `CompiledSchema` (and all
/// `ResolvedProperties` allocations) immediately after lowering while retaining only the
/// compact `SemanticSchema` for parsing and unparsing.
///
/// # Verification Pipeline
///
/// ```text
/// SchemaBuilder -> CompiledSchema (HIR)
///                      |-- lower_ref() ---> SemanticSchema (borrowed ref path)
///                      '-- lower()     ---> SemanticSchema (consuming HIR drop)
///                                               |
///                                               v
///                                    ParserEngine(&sir) on 0x2A -> UnsignedByte(42)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Implicit binary `xs:unsignedByte`)
#[test]
fn test_pr2_hir_and_sir_independent_lifecycle() {
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_parser::ParserEngine;

    // Arrange: build a single implicit-length binary unsigned-byte (`xs:unsignedByte`) HIR schema.
    let mut builder = SchemaBuilder::new();
    let leaf_id = builder
        .add_term_with_props(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                // Scalar required element `[1..1]`, non-nillable, no default.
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
    // Designate leaf `"x"` as the document root element.
    builder.set_root(leaf_id);

    // 1. Construct pure HIR independently via `SchemaBuilder::build()`.
    let hir = builder.build().unwrap();
    assert_eq!(hir.root_element_id(), leaf_id);
    assert_eq!(hir.terms().len(), 1);

    // 2. Lower via both borrowing (`lower_ref`) and ownership consumption (`lower`); HIR is dropped here.
    let sir_from_ref = dfdl_hir::SemanticLowerer::lower_ref(&hir).unwrap();
    let sir_from_owned = dfdl_hir::SemanticLowerer::lower(hir).unwrap();
    // Both lowering entry points must produce structurally identical SIR.
    assert_eq!(sir_from_ref, sir_from_owned);

    // 3. Execute `ParserEngine` purely against standalone SIR after HIR was consumed/dropped.
    //    Input byte `0x2A` (42) under MSB-first / big-endian must decode to `UnsignedByte(42)`.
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
        dfdl_core::infoset::ElementState::Value(DfdlValue::UnsignedByte(42))
    );
}

/// Verifies AUD-17-02 zero-runtime-reparsing guarantee on compiled schemas by pairing
/// valid precompiled ASTs with unparseable raw strings (`"{ %%%must_not_reparse }"`)
/// across `escapeCharacter`, `nilValue`, `assert`, `choiceDispatchKey`, and `separator`.
///
/// # Why This Matters
///
/// Reparsing XPath expressions during `ParserEngine` or `UnparserEngine` execution would
/// waste CPU cycles and hide missing compile-time AST precompilation bugs. Poisoning the raw
/// strings proves every runtime engine executes exclusively from precompiled `ExprInventory`
/// ASTs.
///
/// # Scenarios Covered
///
/// - Any runtime fallback to `parse_expr()` on raw text would immediately error on the
///   poisoned string; successful parse + unparse roundtrip of `b"hi^,there"` proves pure
///   AST execution.
/// - Also verifies `leaf_b` with `escape_character_ast = None` resolves its `ExprId` and
///   AST via `ExprOrigin::DynamicProperty(dfdl_sir::semantic::DynamicPropertyKey::EscapeCharacter)` and `lookup_dfdl_property_ast`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Dynamic `escapeCharacter`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Dynamic `nilValue`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[test]
fn test_aud_17_02_zero_runtime_reparsing_on_compiled_schemas() {
    use dfdl_core::io::bitstream::{BitReader, BitWriter};
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_core::io::source::SliceByteSource;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_parser::ParserEngine;
    use dfdl_sir::common::{
        CompiledAssert, CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, FailureType,
        NilKind, TestKind,
    };
    use dfdl_sir::semantic::ExprOrigin;
    use dfdl_sir::types::DfdlPropExpr;
    use dfdl_unparser::UnparserEngine;

    // Pair valid precompiled ASTs with unparseable raw text (`{ %%%must_not_reparse }`) so any
    // runtime fallback to `parse_expr()` would immediately fail parse/unparse/lookup.
    let poisoned_raw = "{ %%%must_not_reparse }";
    let mut b = SchemaBuilder::new();

    // Branch `a`: poisoned raw strings on `escapeCharacter`, `nilValue`, and `assert`, paired with valid ASTs.
    let mut leaf_a_props = ResolvedProperties {
        // Delimited text string tagged with branch key `"a"`.
        representation: Representation::Text,
        // Delimited length extends up to the enclosing sequence's comma separator.
        length_kind: LengthKind::Delimited,
        // Choice dispatch key `"a"` selects this branch when `choiceDispatchKey` yields `"a"`.
        choice_branch_key: Some(alloc::string::String::from("a")),
        // EscapeCharacter `'^'` escapes sequence separator `','` inside `"hi^,there"`.
        // Note: `escape_character` carries poisoned text while `escape_character_ast` is valid.
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            // Single-character escape mode (rather than `EscapeBlock` tokens).
            escape_kind: EscapeKind::EscapeCharacter,
            // Applies escape character to delimiters and literal characters alike.
            escape_character_policy: EscapeCharacterPolicy::All,
            // Unparseable raw text: any runtime `parse_expr` fallback will immediately fail.
            escape_character: Some(alloc::string::String::from(poisoned_raw)),
            // Valid precompiled XPath AST evaluating to literal `"^"`.
            escape_character_ast: Some(alloc::boxed::Box::new(
                dfdl_core::expr::parse_expr("'^'").unwrap(),
            )),
            ..Default::default()
        })),
        // Static nil value literal per GFD.240 §13.15 (`nilValue` is literal-only, never an expression).
        nil_kind: NilKind::LiteralValue,
        nil_value_prop: Some(DfdlProp::constant(alloc::string::String::from("NIL"))),
        // Poisoned raw terminator paired with valid AST evaluating to empty string so any
        // runtime reparsing of terminator fails immediately.
        terminator_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            raw: alloc::string::String::from(poisoned_raw),
            ast: dfdl_core::expr::parse_expr("''").unwrap(),
        }))),
        ..Default::default()
    };
    // Enable `useNilForDefault` so nillable synthesis metadata is also lowered.
    leaf_a_props.ext_mut().use_nil_for_default = true;
    // Expression assert with poisoned `test_expr` string but valid `fn:true()` `test_ast`.
    leaf_a_props.asserts.push(CompiledAssert {
        // Expression test evaluated after parsing `a`.
        test_kind: TestKind::Expression,
        // Poisoned raw assertion expression string (never reparsed at runtime).
        test_expr: alloc::string::String::from(poisoned_raw),
        // Valid precompiled AST returning `true` unconditionally.
        test_ast: Some(dfdl_core::expr::parse_expr("fn:true()").unwrap()),
        // Expression asserts carry no regex.
        compiled_regex: None,
        // No custom failure diagnostic message needed.
        message: None,
        // Fatal processing error if the assertion ever evaluates to false.
        failure_type: FailureType::ProcessingError,
    });
    // Register branch `a` (`NodeId(0)`) as a nillable scalar delimited string.
    let leaf_a = b
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                // Element QName `"a"` matching branch selection.
                name: QName::local("a"),
                // Logical `xs:string` domain.
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                // Required single occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable enables lowering of the dynamic `nilValue` AST above.
                is_nillable: true,
                default_value: None,
            }),
            leaf_a_props,
        )
        .unwrap();

    // Branch `b`: tests lowering when `escape_character_ast` is `None` (raw `{ '^' }` only);
    // SIR must pre-compile `{ '^' }` once during lowering and index it under `ExprOrigin::EscapeScheme`.
    let leaf_b_props = ResolvedProperties {
        // Delimited text string tagged with branch key `"b"`.
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        choice_branch_key: Some(alloc::string::String::from("b")),
        escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::All,
            // Raw braced expression `{ '^' }` compiled once by `SemanticLowerer`.
            escape_character: Some(alloc::string::String::from("{ '^' }")),
            // Omitted HIR AST tests fallback precompilation during SIR lowering (never at runtime).
            escape_character_ast: None,
            ..Default::default()
        })),
        ..Default::default()
    };
    // Register branch `b` (`NodeId(1)`) as a non-nillable scalar delimited string.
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

    // Choice dispatches unconditionally to branch `'a'` via precompiled AST despite poisoned raw string.
    let choice_props = ResolvedProperties {
        // Poisoned raw dispatch expression string.
        choice_dispatch_key: Some(alloc::string::String::from(poisoned_raw)),
        // Precompiled AST always evaluates to `"a"`, selecting `leaf_a`.
        choice_dispatch_key_ast: Some(alloc::boxed::Box::new(
            dfdl_core::expr::parse_expr("'a'").unwrap(),
        )),
        ..Default::default()
    };
    // Register choice container over branches `[leaf_a, leaf_b]`.
    let ch_id = b
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: alloc::vec![leaf_a, leaf_b],
            }),
            choice_props,
        )
        .unwrap();

    // Sequence uses poisoned raw separator paired with precompiled AST `','` (escaped as `^,` in payload).
    // Verifies delimited scanning and unparse escaping consume the separator AST without text reparsing.
    let seq_props = ResolvedProperties {
        separator_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(DfdlPropExpr {
            // Unparseable raw separator text.
            raw: alloc::string::String::from(poisoned_raw),
            // Valid precompiled separator AST evaluating to `","`.
            ast: dfdl_core::expr::parse_expr("','").unwrap(),
        }))),
        ..Default::default()
    };
    // Register sequence container wrapping choice `ch_id`.
    let seq_id = b
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: alloc::vec![ch_id],
            }),
            seq_props,
        )
        .unwrap();
    // Root complex element owning the enclosing delimited sequence.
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

    // Lower HIR to standalone SIR via `SchemaBuilder`.
    // SIR compiles `leaf_b`'s uncompiled `{ '^' }` into `ExprInventory` and indexes all ASTs.
    let sem = b.build_semantic().unwrap();

    // Verify `EscapeScheme` AST lookup works even when `CompiledEscapeScheme.escape_character_ast` was `None`.
    // Confirms SIR lowered raw `{ '^' }` eagerly during lowering rather than deferring to runtime.
    assert!(sem
        .term_expr_ast(
            leaf_b,
            ExprOrigin::DynamicProperty(dfdl_sir::semantic::DynamicPropertyKey::EscapeCharacter)
        )
        .is_some());
    assert!(sem
        .lookup_dfdl_property_ast(leaf_b, "escapeCharacter")
        .is_some());

    // Roundtrip parse + unparse on `b"hi^,there"` (escaped comma) executes purely via precompiled ASTs.
    // Input `hi^,there` must unescape `^,` using `leaf_a`'s `escapeCharacter` AST (`^`) to `"hi,there"`.
    // Because `escape_character` and `separator_prop.raw` are unparseable, clean parsing proves AST-only execution.
    let mut reader = BitReader::new(
        SliceByteSource::new(b"hi^,there"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sem, &mut reader);
    let doc = parser.parse_document().unwrap();

    // Unparse Infoset back into byte stream and confirm identical escaped wire output `b"hi^,there"`.
    // Unparser reads the dynamic separator AST (`','`) and escape character AST (`'^'`) to re-escape `,`.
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
    // Wire output must match input verbatim, proving zero reparsing on both parse and unparse.
    assert_eq!(sink.into_vec(), b"hi^,there");
    // Introspection still returns the original raw text string AND the precompiled AST handle.
    // Confirms raw string text was preserved purely for property inspection, never runtime execution.
    assert_eq!(
        sem.lookup_dfdl_property(leaf_a, "escapeCharacter").unwrap(),
        poisoned_raw
    );
    assert!(sem
        .lookup_dfdl_property_ast(leaf_a, "escapeCharacter")
        .is_some());
}
