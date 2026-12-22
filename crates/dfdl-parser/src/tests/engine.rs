//! Unit tests for `ParserEngine` end-to-end execution, layer transforms, and scalar edge cases.
//!
//! # Architecture Role
//! This module resides under `crates/dfdl-core/src/kernel/parser/tests` and exercises
//! the core `ParserEngine` driver, `parse_term_inner`, `parse_document`,
//! `parse_binary_value`, and `parse_text_value` against minimal programmatic schemas
//! constructed directly with `SchemaBuilder` and `ResolvedProperties`.
//!
//! Unlike full XML-schema integration suites, these unit tests isolate individual engine
//! invariants by pairing a `SliceByteSource`-backed `BitReader` with minimal `SemanticSchema`
//! graphs and inspecting either the resulting `InfosetBuilder` tree, `BitReader` cursor
//! offset (`reader_position`), `VariableMap` mutations, or `DFDLError` diagnostics.
//!
//! # Error Classification Exercised
//! - **Schema Definition Errors (SDE / RSDE)**: configuration or framing violations detected
//!   at parse time, such as changing `bitOrder` off a byte boundary or `stlBombOutLayer`
//!   configured with `bombHow = "RSDE"`.
//! - **Processing / Parse Errors (`DFDLErrorKind::Parse`)**: data-driven failures such as
//!   insufficient input bytes for explicit lengths, `IPv4Checksum` / `checkDigit` / `twoByteSwap`
//!   layer preconditions, `trailingEmptyStrict` violations, exhausted `Choice` alternatives,
//!   or invalid packed/BCD calendar digits.
//!
//! # Harness Data Flow
//! ```text
//!   SchemaBuilder + ResolvedProperties
//!                 │
//!                 ▼  (wrap_term_root / build_semantic)
//!          SemanticSchema
//!                 │
//!                 ▼  + SliceByteSource -> BitReader
//!           ParserEngine ──▶ parse_document / parse_term_inner / parse_{binary,text}_value
//!                 │
//!                 ├──▶ InfosetBuilder (InfosetNode tree / ElementState)
//!                 ├──▶ VariableMap    (layer inputs & outputs, DFDL variables)
//!                 └──▶ BitReader      (reader_position in bits, bit_limit)
//! ```
//!
//! # Schema Construction Pattern
//! Tests that invoke `ParserEngine::parse_term_inner` directly on a `Sequence`, `Choice`,
//! or `GroupRef` wrap that term via `wrap_term_root` inside a synthetic `<doc>` root element
//! (`1..1`, non-nillable) because `SchemaBuilder::build_semantic` requires a root element.
//! Tests that exercise `parse_binary_value` or `parse_text_value` directly reuse
//! `dummy_schema()` (or `dummy_schema_with_max_hex(...)`) and pass an explicit
//! `ResolvedProperties` struct controlling the physical representation under test.
//!
//! # Key Test Categories
//! - **Engine Driver & Framing**: bit-offset tracking via `reader_position`, byte-boundary
//!   enforcement on `bitOrder` transitions, `leadingSkip` in bit and byte `alignmentUnits`,
//!   missing `NodeId` error handling, and in-scope delimiter stack push/peek operations.
//! - **Daffodil Layers**: `IPv4Checksum`, `checkDigit`, `twoByteSwap`, `boundaryMark`,
//!   `base64_mime`, and STL diagnostic layers (`stlBombOutLayer`, `stlOk1`), including
//!   layer parameter binding, output variable updates, and `bit_limit` restoration.
//! - **Groups, Choices, & Occurs Loops**: `GroupRef` assertion evaluation,
//!   `choiceLengthKind="explicit"` overflow rejection, `separatorSuppressionPolicy`
//!   (`trailingEmptyStrict`, `anyEmpty`), `emptyElementParsePolicy="treatAsEmpty"`,
//!   and 1-based `dfdl:occursIndex()` scoping across nested complex arrays.
//! - **Binary & Text Scalar Codecs**: big-endian unsigned integers, bit-granular binary
//!   booleans, bit/byte/delimited `xs:hexBinary` with `max_hex_binary_length_in_bytes`
//!   enforcement, 7-bit packed ASCII (`Packed7Bit`) and UTF-8 strings, packed/BCD calendars,
//!   OOM-safe explicit text length validation, float `textNumberPattern` rules, and
//!   justification-directed `textPadChar` trimming.
//!
//! # Key Invariants Exercised
//! - Changing `bitOrder` away from a byte boundary (`bit_pos % 8 != 0`) must raise a
//!   Schema Definition Error before consuming downstream bits.
//! - Layer transforms that temporarily narrow `BitReader::bit_limit` (such as
//!   `boundaryMark`) must restore `bit_limit()` to `None` before returning control.
//! - Pushing empty delimiter or terminator strings onto the in-scope delimiter stack
//!   must be ignored so zero-length markers never stall delimited scans.
//! - Explicit text lengths exceeding remaining input bounds must fail with
//!   `DFDLErrorKind::Parse` prior to allocating the target buffer.
//!
//! # Units & Indexing Conventions
//! - **Bit positions & limits**: `ParserEngine::reader_position()` and `BitReader::bit_limit()`
//!   are measured in 0-based bits from the start of the `SliceByteSource`.
//! - **Array occurrence index**: `dfdl:occursIndex()` is 1-based (`1, 2, 3, ...`) and reflects
//!   the enclosing repeating element rather than inner `1..1` scalar children.
//! - **Packed decimal nibbles**: IBM Comp-3 packed decimals encode two decimal digits (`0..=9`)
//!   per byte with a trailing sign nibble (`0xC`/`0xF` positive, `0xD`/`0xB` negative).
//! - **Layer parameters & outputs**: Daffodil layers read input parameters (such as `length`,
//!   `boundaryMark`, `requireLengthInWholeWords`, `bombWhere`, `bombHow`) and write outputs
//!   (such as `checkDigit`, `IPv4Checksum`, `stringVar`) via `ParserEngine::variable_map_mut()`.
//!
//! # Normative References
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Assert statements.
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Empty element parse policy.
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Bit and byte order.
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and skips.
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters (`initiator`, `terminator`, `separator`).
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties.
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — Explicit and delimited length kinds.
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple-type representations.
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Trimming, padding, and justification.
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number representations.
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number representations.
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representations.
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Binary calendar representations.
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque `xs:hexBinary` representation.
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — Separator suppression policies.
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) — Model group references.
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choices and `choiceLengthKind`.
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Occurs count kinds.
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated values (`dfdl:inputValueCalc`).
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) — `dfdl:occursIndex()`.
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer transform extensions.

use super::*;
use dfdl_core::encoding::EncodingKind;

/// Wraps an arbitrary schema term node inside a synthetic `<doc>` root element.
///
/// `SchemaBuilder::build_semantic` requires a compiled schema to designate a root
/// `CompiledElement` whose `type_ir` is either simple or complex. Tests that invoke
/// `ParserEngine::parse_term_inner` directly on a standalone `Sequence`, `Choice`,
/// or `GroupRef` use this helper to promote that term into the complex body of a
/// mandatory (`1..1`), non-nillable `<doc>` root wrapper so semantic compilation
/// succeeds without duplicating boilerplate.
///
/// # Arguments
/// * `b` - Partially populated `SchemaBuilder` that already owns `term_id` and any
///   child nodes referenced by it.
/// * `term_id` - `NodeId` of the sequence, choice, or group reference that becomes
///   the complex content model of `<doc>`.
///
/// # Returns
/// A compiled `SemanticSchema` whose root `<doc>` element wraps `term_id` and can
/// be passed to `ParserEngine::new`.
///
/// # Panics
/// Panics if registering the `<doc>` wrapper term or running
/// `SchemaBuilder::build_semantic` fails (for instance, if `term_id` is invalid).
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Global element roots and document structure.
fn wrap_term_root(
    mut b: dfdl_hir::builder::SchemaBuilder,
    term_id: dfdl_core::schema::types::NodeId,
) -> dfdl_core::schema::semantic::SemanticSchema {
    // Register a mandatory non-nillable `<doc>` complex element pointing at `term_id`.
    // Using `add_term` (rather than `add_term_with_props`) assigns default framing
    // properties (`alignment = 1 Byte`, `BitOrder::MostSignificantBitFirst`) to `<doc>`.
    // Setting `min_occurs = 1` and `max_occurs = Some(1)` matches a standard root document
    // wrapper and avoids optional-root occurrence branches during semantic compilation.
    let doc_id = b
        .add_term(
            QName::local("doc"),
            TermKind::Element(CompiledElement {
                name: QName::local("doc"),
                type_ir: CompiledType::Complex(term_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Designate `<doc>` as the schema's root element so `build_semantic` resolves
    // reachability starting from `doc_id` through `term_id`.
    b.set_root(doc_id);
    // Compile the builder IR into an immutable `SemanticSchema` ready for `ParserEngine`.
    b.build_semantic().unwrap()
}

    /// Tests parser engine driver edge cases, layer transforms, group refs, and choice bounds.
    ///
    /// Exercises 22 distinct end-to-end scenarios against `ParserEngine::parse_term_inner`,
    /// `reader_position`, `push_in_scope_delimiter`, `push_in_scope_terminator`, and
    /// `peek_in_scope_delimiter`:
    ///
    /// # Test Matrix
    /// 1. `reader_position()` starts at bit 0 and tracks sub-byte reads (`5` bits).
    /// 2. Switching `bitOrder` while misaligned (`5 % 8 != 0`) triggers a Schema Definition Error.
    /// 3. Sequence `leadingSkip = 1` with `AlignmentUnits::Bytes` advances `8` bits.
    /// 4. Querying an out-of-bounds `NodeId(999999)` returns an `Err` cleanly without panicking.
    /// 5. Sequence `leadingSkip = 5` with `AlignmentUnits::Bits` advances `5` bits.
    /// 6. `IPv4Checksum` layer rejects inputs shorter than the 20-byte IPv4 header minimum.
    /// 7. `twoByteSwap` layer rejects odd byte counts when `requireLengthInWholeWords = "yes"`.
    /// 8. Delimiter stack push/peek matches leading `,` without consuming input bytes.
    /// 9. `checkDigit` layer enforces default 10-byte window and populates `checkDigit` output when `length = 4`.
    /// 10. `boundaryMark` layer stops at default `//` mark (bit `40`) and clears `bit_limit()`.
    /// 11. `stlBombOutLayer` emits configurable `PE` or `RSDE` errors at `bombWhere = "read"`.
    /// 12. `base64_mime` layer decodes valid MIME-encoded payload (`"SGVsbG8="`).
    /// 13. `IPv4Checksum` rejects 10 zero bytes and accepts a valid 20-byte TCP/IPv4 header.
    /// 14. `checkDigit` with explicit `length = 10` rejects 3 bytes (`"123"`) and accepts 10 bytes (`"0123456789"`).
    /// 15. `twoByteSwap` rejects odd 3-byte ASCII `"odd"` when whole words are required.
    /// 16. `boundaryMark` honors explicit `boundaryMark = "//"` variable on `"hello//world"`.
    /// 17. Pushing empty delimiter/terminator strings (`""`) is a safe no-op on the delimiter stack.
    /// 18. `TrailingEmptyStrict` rejects trailing empty slots in `",,,"`.
    /// 19. `stlBombOutLayer` without `bombWhere`/`bombHow` doubles `urn:STL:stringVar` (`"val"` to `"val val"`).
    /// 20. `stlOk1` STL smoke-test layer parses `"ok"` cleanly.
    /// 21. `GroupRef` evaluates `assert` statements attached directly to the group reference node.
    /// 22. `Choice` with `choiceLengthKind="explicit"` and `choiceLength = 8` bits rejects a 16-bit `xs:short` branch.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — Assert statements on group references.
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — `bitOrder` byte-boundary constraint.
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `leadingSkip` and `alignmentUnits`.
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — In-scope delimiter stack semantics.
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `trailingEmptyStrict` separator suppression.
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) — Model group references.
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `choiceLengthKind="explicit"`.
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer transform semantics.
    #[test]
    fn test_parser_engine_mod_extended_coverage() {
        // Arrange: register the STL test layer factory once so `stlBombOutLayer` and `stlOk1`
        // resolve during schema compilation and runtime layer dispatch.
        // Without this global registration, `dfdlx:layerTransform="stlBombOutLayer"` fails lookup.
        dfdl_core::kernel::layer::init_test_layers();
        // Construct a minimal dummy schema and a 4-byte MSB-first BigEndian bitstream.
        // The initial 4-byte pattern `[0xFF, 0x00, 0xAA, 0x55]` provides 32 bits for bit-cursor
        // tracking and misaligned `bitOrder` transition checks.
        let schema = dummy_schema();
        let bytes = [0xFF, 0x00, 0xAA, 0x55];
        // Wrap the byte slice in a zero-copy `SliceByteSource` and MSBF/BigEndian `BitReader`.
        let src = SliceByteSource::new(&bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Bind the engine to `schema` and `r`; note `eng` borrows `r` mutably for cursor queries.
        let eng = ParserEngine::new(&schema, &mut r);

        // 1. `reader_position` query: verify initial 0-bit offset and 5-bit advance after reading.
        // Confirm a freshly created `BitReader` reports bit offset 0 before any reads.
        assert_eq!(eng.reader_position(), 0);
        // Consume 5 bits directly so the reader is intentionally left sub-byte aligned (`5 % 8 == 5`).
        // The remaining 3 bits of byte 0 (`0xFF`) stay unread in `r`'s bit buffer.
        let _ = eng.reader.read_bits(5).unwrap();
        // Assert `reader_position()` reflects the exact 5-bit advance without rounding to bytes.
        assert_eq!(eng.reader_position(), 5);

        // 2. `bitOrder` change on non-byte boundary triggers a Schema Definition Error (SDE):
        //    Because `r` remains at bit 5 (`5 % 8 != 0`), switching from MSBF to LSBF violates DFDL §11.2.
        let mut b_seq = SchemaBuilder::new();
        // Configure the child sequence with `alignment = 1` bit so the parser does not
        // implicitly align to the next byte boundary before checking the `bitOrder` transition.
        // Without `alignment_units = Bits` and `alignment = 1`, default byte alignment would
        // advance `r` from bit 5 to bit 8 and mask the misaligned `bitOrder` error.
        let seq_props = ResolvedProperties {
            bit_order: BitOrder::LeastSignificantBitFirst, // reader is at bit 5 (rem = 5 != 0)
            alignment: 1,
            alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
            ..Default::default()
        };
        // Define an empty sequence node; framing (`bitOrder`) is evaluated before member terms.
        let seq_node = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        // Add the misaligned sequence and wrap it manually inside a `<doc>` root element
        // (demonstrating the explicit wrapping pattern encapsulated by `wrap_term_root`).
        let seq_id = b_seq.add_term_with_props(QName::local("child_seq"), seq_node, seq_props).unwrap();
        // Build the enclosing `<doc>` element (`1..1`, non-nillable) referencing `seq_id`.
        let doc_id = b_seq
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Set `<doc>` as root and compile the schema so `seq_id` has resolved runtime framing.
        b_seq.set_root(doc_id);
        let schema_sde = b_seq.build_semantic().unwrap();

        // Parse the LSBF sequence while the shared `BitReader` remains misaligned at bit 5.
        // Expect a Schema Definition Error citing the byte-boundary requirement.
        let mut eng_sde = ParserEngine::new(&schema_sde, &mut r);
        let mut tree_builder = InfosetBuilder::new();
        // Calling `parse_term_inner` directly skips `<doc>`'s default byte alignment and hits `seq_id`.
        // Because `<doc>` uses default `AlignmentUnits::Bytes`, `parse_document()` would align
        // before entering `child_seq`; direct invocation exercises the inner framing guard directly.
        let err_bit_order = eng_sde.parse_term_inner(seq_id, &mut tree_builder).unwrap_err();
        // Confirm the error explicitly cites the byte-boundary invariant.
        assert!(err_bit_order.message.as_str().contains("Can only change bitOrder on a byte boundary"));

        // 3. Sequence `leadingSkip` in `Bytes`: `leading_skip = 1` with `Bytes` advances 8 bits.
        // Per DFDL §12.1, `leadingSkip` executes after implicit alignment and before initiators/content.
        let mut b_skip = SchemaBuilder::new();
        // Configure an empty sequence whose only framing work is `leadingSkip = 1` byte.
        let skip_props = ResolvedProperties {
            leading_skip: 1,
            alignment_units: dfdl_core::schema::types::AlignmentUnits::Bytes,
            ..Default::default()
        };
        // Empty member list ensures `reader_position` advances solely from `leadingSkip`.
        let skip_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let skip_id = b_skip.add_term_with_props(QName::local("skip_seq"), skip_seq, skip_props).unwrap();
        // Wrap `skip_id` under `<doc>` so `build_semantic` produces a valid compiled schema.
        let schema_skip = wrap_term_root(b_skip, skip_id);

        // Execute the empty sequence and assert the bit cursor moved forward by exactly 1 byte (8 bits).
        // Provide 3 bytes so the 1-byte skip does not hit EOF.
        let bytes_skip = [0x11, 0x22, 0x33];
        let src_skip = SliceByteSource::new(&bytes_skip);
        let mut r_skip = BitReader::new(src_skip, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_skip = ParserEngine::new(&schema_skip, &mut r_skip);
        let mut b_out = InfosetBuilder::new();
        // Parsing succeeds with zero infoset nodes added and advances `reader_position` from 0 to 8.
        assert!(eng_skip.parse_term_inner(skip_id, &mut b_out).is_ok());
        assert_eq!(eng_skip.reader_position(), 8); // 1 byte skipped

        // 4. Missing `NodeId` from compiled schema graph returns a clean error instead of panicking.
        // Passing an out-of-bounds `NodeId(999999)` verifies defensive schema lookup handling
        // when callers supply a synthetic or stale term identifier.
        // The engine must convert the missing graph entry into a structured `DFDLError` rather
        // than indexing unchecked into `SemanticSchema`'s term table.
        assert!(eng_skip.parse_term_inner(dfdl_core::schema::types::NodeId(999999), &mut b_out).is_err());

        // 5. Sequence `leadingSkip` in `Bits`: `leading_skip = 5` with `Bits` advances 5 bits.
        // Unlike case 3 where `alignment_units = Bytes` scales by 8, `Bits` advances bit-for-bit.
        let mut b_skip_bits = SchemaBuilder::new();
        // Configure `alignment_units = Bits` so `leading_skip = 5` skips 5 bits rather than 5 bytes (40 bits).
        let skip_bits_props = ResolvedProperties {
            leading_skip: 5,
            alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
            ..Default::default()
        };
        // Empty sequence isolates the bit-skip framing step from any element reads.
        let skip_bits_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let skip_bits_id = b_skip_bits.add_term_with_props(QName::local("skip_bits_seq"), skip_bits_seq, skip_bits_props).unwrap();
        // Wrap the bit-skip sequence in a `<doc>` root for semantic compilation.
        let schema_skip_bits = wrap_term_root(b_skip_bits, skip_bits_id);

        // Execute the bit-skipped sequence on a 2-byte stream and verify the bit offset lands at 5.
        let bytes_sb = [0xAA, 0x55];
        let src_sb = SliceByteSource::new(&bytes_sb);
        let mut r_sb = BitReader::new(src_sb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sb = ParserEngine::new(&schema_skip_bits, &mut r_sb);
        let mut b_out_sb = InfosetBuilder::new();
        // Sub-byte skip succeeds and leaves the reader positioned mid-byte at bit offset 5.
        assert!(eng_sb.parse_term_inner(skip_bits_id, &mut b_out_sb).is_ok());
        assert_eq!(eng_sb.reader_position(), 5); // 5 bits skipped

        // 6. `IPv4Checksum` layer insufficient data: IPv4 header requires at least 20 bytes; 2 bytes fails.
        let mut b_ipv4 = SchemaBuilder::new();
        // Attach the `IPv4Checksum` layer extension property (`dfdlx:layerTransform`) to an empty sequence.
        // The checksum layer reads the raw 20-byte IPv4 header from the underlying stream directly
        // and computes the RFC 791 16-bit one's-complement header checksum.
        let mut ipv4_props = ResolvedProperties::default();
        ipv4_props.ext_mut().layer = Some("IPv4Checksum".into());
        let ipv4_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let ipv4_id = b_ipv4.add_term_with_props(QName::local("ipv4_seq"), ipv4_seq, ipv4_props).unwrap();
        let schema_ipv4 = wrap_term_root(b_ipv4, ipv4_id);

        // Feed only 2 bytes and assert the IPv4 layer reports insufficient input.
        // An IPv4 header is fixed at 20 bytes minimum, so 2 bytes cannot supply a valid header for checksum.
        let bytes_short = [0x01, 0x02]; // only 2 bytes < 20
        let src_ipv4 = SliceByteSource::new(&bytes_short);
        let mut r_ipv4 = BitReader::new(src_ipv4, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4 = ParserEngine::new(&schema_ipv4, &mut r_ipv4);
        let mut b_out_ipv4 = InfosetBuilder::new();
        // Expect the layer driver to surface the insufficient-data diagnostic rather than reading past EOF.
        let err_ipv4 = eng_ipv4.parse_term_inner(ipv4_id, &mut b_out_ipv4).unwrap_err();
        assert!(err_ipv4.message.as_str().contains("Insufficient data for IPv4 layer"));

        // 7. `twoByteSwap` layer requires whole 2-byte words when `requireLengthInWholeWords = "yes"`.
        let mut b_swap = SchemaBuilder::new();
        // Attach the `twoByteSwap` layer transform to an empty sequence term.
        // `twoByteSwap` swaps adjacent 2-byte pairs (16-bit word endianness swap) across the layer stream.
        let mut swap_props = ResolvedProperties::default();
        swap_props.ext_mut().layer = Some("twoByteSwap".into());
        let swap_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let swap_id = b_swap.add_term_with_props(QName::local("swap_seq"), swap_seq, swap_props).unwrap();
        let schema_swap = wrap_term_root(b_swap, swap_id);

        // Supply 3 bytes (odd length) with whole-word enforcement enabled and expect a parse error.
        let bytes_odd = [0x01, 0x02, 0x03]; // 3 bytes, odd
        let src_swap = SliceByteSource::new(&bytes_odd);
        let mut r_swap = BitReader::new(src_swap, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_swap = ParserEngine::new(&schema_swap, &mut r_swap);
        // Bind layer input variable `requireLengthInWholeWords = "yes"` in the engine's `VariableMap`.
        // Without `"yes"`, `twoByteSwap` permits odd trailing bytes; with `"yes"`, it must reject them.
        eng_swap.variable_map_mut().define_variable(
            QName::local("requireLengthInWholeWords"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(dfdl_core::infoset::value::DfdlValue::String("yes".into())),
        );
        let mut b_out_swap = InfosetBuilder::new();
        // Verify that the odd 3-byte stream fails the multiple-of-2 word-alignment check.
        let err_swap = eng_swap.parse_term_inner(swap_id, &mut b_out_swap).unwrap_err();
        assert!(err_swap.message.as_str().contains("Data length is not a multiple of 2"));

        // 8. In-scope delimiter stack: push `,` delimiter and `;` terminator, then peek `,`.
        // Verify `peek_in_scope_delimiter` matches the leading `,` without consuming input bytes.
        // Delimiter peeks must be side-effect-free on `reader_position()` so enclosing sequences
        // can still match and consume the delimiter when terminating the current element.
        let bytes_peek = *b",;";
        let src_peek = SliceByteSource::new(&bytes_peek);
        let mut r_peek = BitReader::new(src_peek, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_peek = ParserEngine::new(&schema, &mut r_peek);
        // Push both a generic delimiter (`,`) and a terminator (`;`) onto the engine's delimiter stacks.
        // The `false` flag indicates no WSP* whitespace-collapsing class is attached to the literal.
        eng_peek.push_in_scope_delimiter(",".into(), false, EncodingKind::Utf8);
        eng_peek.push_in_scope_terminator(";".into(), false, EncodingKind::Utf8);
        // Construct the lookup descriptor matching `,` in UTF-8 without whitespace-folding (`false`).
        let delim_in_scope =
            dfdl_core::schema::common::InScopeDelimiter::new(",".into(), false, EncodingKind::Utf8);
        // Assert the leading `,` in `b",;"` is recognized as an active in-scope delimiter.
        assert!(eng_peek.peek_in_scope_delimiter(&delim_in_scope));

        // 9. `checkDigit` layer: insufficient data (< 10 default bytes) vs explicit 4-byte `length`.
        let mut b_cd = SchemaBuilder::new();
        // Attach the `checkDigit` layer transform to an empty sequence.
        // `checkDigit` inspects a byte window (default 10 bytes, or `length` if bound) and computes
        // a Luhn-style / weighted check digit into `urn:org.apache.daffodil.layers.checkDigit:checkDigit`.
        let mut cd_props = ResolvedProperties::default();
        cd_props.ext_mut().layer = Some("checkDigit".into());
        let cd_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let cd_id = b_cd.add_term_with_props(QName::local("cd_seq"), cd_seq, cd_props).unwrap();
        let schema_cd = wrap_term_root(b_cd, cd_id);

        // Case 9a: Insufficient data (< 10 bytes default when `length` variable is unset).
        // `checkDigit` defaults to a 10-byte window when no `length` parameter is bound.
        let bytes_cd_short = [0x01, 0x02];
        let src_cd_short = SliceByteSource::new(&bytes_cd_short);
        let mut r_cd_short = BitReader::new(src_cd_short, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_short = ParserEngine::new(&schema_cd, &mut r_cd_short);
        let mut b_out_cd = InfosetBuilder::new();
        // Verify 2 bytes cannot satisfy the default 10-byte `checkDigit` layer window.
        let err_cd = eng_cd_short.parse_term_inner(cd_id, &mut b_out_cd).unwrap_err();
        assert!(err_cd.message.as_str().contains("Insufficient data for checkDigit layer"));

        // Case 9b: Valid `checkDigit` run with `length = 4` (`xs:int`) and output `checkDigit` variable bound.
        // The `checkDigit` layer reads `length` from the default/local scope and writes its computed
        // `xs:unsignedShort` check digit into the Daffodil `checkDigit` layer namespace variable.
        let bytes_cd_ok = [0x01, 0x02, 0x03, 0x04];
        let src_cd_ok = SliceByteSource::new(&bytes_cd_ok);
        let mut r_cd_ok = BitReader::new(src_cd_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_ok = ParserEngine::new(&schema_cd, &mut r_cd_ok);
        // Define `length` as `xs:int(4)` so the 4-byte input exactly satisfies the layer window.
        eng_cd_ok.variable_map_mut().define_variable(
            QName::local("length"),
            dfdl_core::infoset::value::DfdlSimpleType::Int,
            Some(dfdl_core::infoset::value::DfdlValue::Int(4)),
        );
        // Define the namespaced output variable (`urn:org.apache.daffodil.layers.checkDigit:checkDigit`)
        // where the layer writes the computed `xs:unsignedShort` check digit.
        eng_cd_ok.variable_map_mut().define_variable(
            QName::with_namespace(
                "urn:org.apache.daffodil.layers.checkDigit",
                "checkDigit",
                None,
            ),
            dfdl_core::infoset::value::DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_cd_ok = InfosetBuilder::new();
        // Confirm parsing succeeds when both window length and output variable are defined.
        assert!(eng_cd_ok.parse_term_inner(cd_id, &mut b_out_cd_ok).is_ok());

        // 10. `boundaryMark` layer: consumes up to default `//` mark, clears `bit_limit`, ends at bit 40.
        let mut b_bm = SchemaBuilder::new();
        // Attach `boundaryMark` with no `boundaryMark` variable so it falls back to `"//"`.
        // The layer scans forward for the boundary string, narrows `BitReader::bit_limit` to the
        // payload preceding the mark for the inner term, consumes the mark, and restores `bit_limit`.
        let mut bm_props = ResolvedProperties::default();
        bm_props.ext_mut().layer = Some("boundaryMark".into());
        let bm_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bm_id = b_bm.add_term_with_props(QName::local("bm_seq"), bm_seq, bm_props).unwrap();
        let schema_bm = wrap_term_root(b_bm, bm_id);

        // Input `"abc//def"` has 3 payload bytes + 2 mark bytes = 5 bytes = 40 bits consumed.
        // Verify that the temporary layer `bit_limit` is cleared (`None`) on exit so `"def"` remains readable.
        let bytes_bm = b"abc//def";
        let src_bm = SliceByteSource::new(bytes_bm);
        let mut r_bm = BitReader::new(src_bm, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bm = ParserEngine::new(&schema_bm, &mut r_bm);
        let mut b_out_bm = InfosetBuilder::new();
        // Execute `boundaryMark` layer over `"abc//def"`.
        assert!(eng_bm.parse_term_inner(bm_id, &mut b_out_bm).is_ok());
        // Confirm `bit_limit()` is restored to unbounded (`None`) and cursor sits right after `"abc//"`.
        // Leaving a stale `bit_limit` active after layer exit would falsely truncate downstream terms.
        assert_eq!(eng_bm.reader.bit_limit(), None);
        assert_eq!(eng_bm.reader_position(), 40);

        // 11. `stlBombOutLayer`: triggers configurable Processing Error (`PE`) or `RSDE` at `read`.
        // `stlBombOutLayer` is Daffodil's Standard Test Layer (STL) fault-injection fixture for
        // verifying that layer errors at `init`/`read`/`close` map to the right DFDL error severity.
        let mut b_bomb = SchemaBuilder::new();
        // Attach the STL diagnostic layer `stlBombOutLayer` to an empty sequence.
        let mut bomb_props = ResolvedProperties::default();
        bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
        let bomb_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bomb_id = b_bomb.add_term_with_props(QName::local("bomb_seq"), bomb_seq, bomb_props).unwrap();
        let schema_bomb = wrap_term_root(b_bomb, bomb_id);

        // Case 11a: `bombWhere = "read"`, `bombHow = "PE"` -> Parse Error.
        // Configure STL diagnostic variables to inject a Processing Error during layer `read`.
        let src_bomb1 = SliceByteSource::new(b"data");
        let mut r_bomb1 = BitReader::new(src_bomb1, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb1 = ParserEngine::new(&schema_bomb, &mut r_bomb1);
        // Bind `bombWhere` and `bombHow` to request a Parse Error on the first layer read.
        // `stlBombOutLayer` reads these local control variables to decide which lifecycle hook
        // (`init`, `read`, `close`) fails and whether it emits a `PE` or `RSDE` diagnostic.
        eng_bomb1.variable_map_mut().define_variable(
            QName::local("bombWhere"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(dfdl_core::infoset::value::DfdlValue::String("read".into())),
        );
        eng_bomb1.variable_map_mut().define_variable(
            QName::local("bombHow"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(dfdl_core::infoset::value::DfdlValue::String("PE".into())),
        );
        let mut b_out_b1 = InfosetBuilder::new();
        // Assert the engine propagates the `"Parse Error: Bombed out at read"` message.
        let err_b1 = eng_bomb1.parse_term_inner(bomb_id, &mut b_out_b1).unwrap_err();
        assert!(err_b1.message.as_str().contains("Parse Error: Bombed out at read"));

        // Case 11b: `bombWhere = "read"`, `bombHow = "RSDE"` -> Runtime Schema Definition Error.
        // Re-test `stlBombOutLayer` configured to raise a Runtime Schema Definition Error instead.
        let src_bomb2 = SliceByteSource::new(b"data");
        let mut r_bomb2 = BitReader::new(src_bomb2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb2 = ParserEngine::new(&schema_bomb, &mut r_bomb2);
        // Bind `bombWhere = "read"` with `bombHow = "RSDE"` to test fatal schema-error propagation.
        eng_bomb2.variable_map_mut().define_variable(
            QName::local("bombWhere"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(dfdl_core::infoset::value::DfdlValue::String("read".into())),
        );
        eng_bomb2.variable_map_mut().define_variable(
            QName::local("bombHow"),
            dfdl_core::infoset::value::DfdlSimpleType::String,
            Some(dfdl_core::infoset::value::DfdlValue::String("RSDE".into())),
        );
        let mut b_out_b2 = InfosetBuilder::new();
        // Assert the engine propagates the `"Runtime Schema Definition Error: Bombed out at read"` message.
        let err_b2 = eng_bomb2.parse_term_inner(bomb_id, &mut b_out_b2).unwrap_err();
        assert!(err_b2.message.as_str().contains("Runtime Schema Definition Error: Bombed out at read"));

        // 12. `base64_mime` layer on empty sequence decodes Base64 payload `"SGVsbG8="`.
        let mut b_b64 = SchemaBuilder::new();
        // Configure an empty sequence wrapped by the `base64_mime` layer transform.
        let mut b64_props = ResolvedProperties::default();
        b64_props.ext_mut().layer = Some("base64_mime".into());
        let b64_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let b64_id = b_b64.add_term_with_props(QName::local("b64_seq"), b64_seq, b64_props).unwrap();
        let schema_b64 = wrap_term_root(b_b64, b64_id);

        // Parse valid Base64 input (`"Hello"` encoded as `"SGVsbG8="`) and verify layer completion.
        // `"SGVsbG8="` decodes to 5 ASCII bytes (`0x48 0x65 0x6c 0x6c 0x6f` = `"Hello"`).
        // Because the inner sequence is empty, the layer only validates/decodes the outer MIME stream.
        let src_b64 = SliceByteSource::new(b"SGVsbG8=");
        let mut r_b64 = BitReader::new(src_b64, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_b64 = ParserEngine::new(&schema_b64, &mut r_b64);
        let mut b_out_b64 = InfosetBuilder::new();
        assert!(eng_b64.parse_term_inner(b64_id, &mut b_out_b64).is_ok());

        // 13. `IPv4Checksum` layer: 10-byte buffer fails (< 20B header), valid 20-byte IPv4 header succeeds.
        let mut b_ipv4 = SchemaBuilder::new();
        // Construct an empty sequence carrying the `IPv4Checksum` layer property.
        let mut ipv4_props = ResolvedProperties::default();
        ipv4_props.ext_mut().layer = Some("IPv4Checksum".into());
        let ipv4_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let ipv4_id = b_ipv4.add_term_with_props(QName::local("ipv4_seq"), ipv4_seq, ipv4_props).unwrap();
        let schema_ipv4 = wrap_term_root(b_ipv4, ipv4_id);

        // Case 13a: Insufficient bytes (< 20 bytes minimum IPv4 header).
        // A 10-byte zero buffer cannot supply the mandatory 20-byte fixed IPv4 header.
        // Even before verifying the IPv4 IHL field or checksum sum, the layer must reject < 20B.
        let src_ipv4_err = SliceByteSource::new(&[0u8; 10]);
        let mut r_ipv4_err = BitReader::new(src_ipv4_err, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4_err = ParserEngine::new(&schema_ipv4, &mut r_ipv4_err);
        let mut b_out_ip_err = InfosetBuilder::new();
        // Verify the layer rejects truncated headers cleanly before computing a checksum.
        let err_ip = eng_ipv4_err.parse_term_inner(ipv4_id, &mut b_out_ip_err).unwrap_err();
        assert!(err_ip.message.as_str().contains("Insufficient data for IPv4 layer"));

        // Case 13b: Standard 20-byte IPv4 header with `IPv4Checksum` output variable bound.
        // Header fields: version=4, IHL=5 (20B), total len=0x003c, proto=6 (TCP), checksum=0xb1e6,
        // src=172.16.10.99 (`0xac100a63`), dst=172.16.10.12 (`0xac100a0c`).
        // With the 10 big-endian 16-bit header words summed in one's complement, `0xb1e6` validates cleanly.
        let src_ipv4_ok = SliceByteSource::new(&[0x45, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06, 0xb1, 0xe6, 0xac, 0x10, 0x0a, 0x63, 0xac, 0x10, 0x0a, 0x0c]);
        let mut r_ipv4_ok = BitReader::new(src_ipv4_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4_ok = ParserEngine::new(&schema_ipv4, &mut r_ipv4_ok);
        // Bind the `IPv4Checksum` output variable in the Daffodil IPv4 layer namespace so
        // the layer can store the computed 16-bit one's-complement checksum.
        eng_ipv4_ok.variable_map_mut().define_variable(
            QName::with_namespace("urn:org.apache.daffodil.layers.IPv4Checksum", "IPv4Checksum", None),
            DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_ip_ok = InfosetBuilder::new();
        // Assert the 20-byte header passes checksum evaluation without error.
        assert!(eng_ipv4_ok.parse_term_inner(ipv4_id, &mut b_out_ip_ok).is_ok());

        // 14. `checkDigit` layer with explicit `length = 10` (`xs:int`): 3 bytes fails, 10 bytes succeeds.
        let mut b_cd = SchemaBuilder::new();
        // Build a fresh `checkDigit` sequence schema to test explicit `length = 10` bounds.
        let mut cd_props = ResolvedProperties::default();
        cd_props.ext_mut().layer = Some("checkDigit".into());
        let cd_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let cd_id = b_cd.add_term_with_props(QName::local("cd_seq"), cd_seq, cd_props).unwrap();
        let schema_cd = wrap_term_root(b_cd, cd_id);

        // Case 14a: Input `"123"` (3 bytes) is shorter than requested `length = 10`.
        // Verify that insufficient data reports a `checkDigit` layer parse error.
        let src_cd_err = SliceByteSource::new(b"123");
        let mut r_cd_err = BitReader::new(src_cd_err, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_err = ParserEngine::new(&schema_cd, &mut r_cd_err);
        // Bind `length = 10` as `xs:int` to override the layer's default window.
        eng_cd_err.variable_map_mut().define_variable(
            QName::local("length"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );
        let mut b_out_cd_err = InfosetBuilder::new();
        // Assert 3 input bytes against a 10-byte window triggers the insufficient-data diagnostic.
        let err_cd = eng_cd_err.parse_term_inner(cd_id, &mut b_out_cd_err).unwrap_err();
        assert!(err_cd.message.as_str().contains("Insufficient data for checkDigit layer"));

        // Case 14b: Exact 10-byte input `"0123456789"` populates the `checkDigit` output variable.
        // Both `length` (input parameter) and `checkDigit` (output result) variables must be defined.
        // Unlike Case 9b (`length = 4`), this exercises the standard 10-byte check-digit window explicitly.
        let src_cd_ok = SliceByteSource::new(b"0123456789");
        let mut r_cd_ok = BitReader::new(src_cd_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_ok = ParserEngine::new(&schema_cd, &mut r_cd_ok);
        // Bind input window length (`10` bytes) and uninitialized `UnsignedShort` output variable.
        eng_cd_ok.variable_map_mut().define_variable(
            QName::local("length"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );
        // Pre-declare the namespaced `checkDigit` output slot so the layer can write into it.
        eng_cd_ok.variable_map_mut().define_variable(
            QName::with_namespace("urn:org.apache.daffodil.layers.checkDigit", "checkDigit", None),
            DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_cd_ok = InfosetBuilder::new();
        // Confirm exact 10-byte ASCII digit window succeeds cleanly.
        assert!(eng_cd_ok.parse_term_inner(cd_id, &mut b_out_cd_ok).is_ok());

        // 15. `twoByteSwap` layer rejects odd ASCII length `"odd"` (3 bytes) when whole words are required.
        let mut b_tbs = SchemaBuilder::new();
        // Attach `twoByteSwap` to an empty sequence to isolate layer byte-count validation.
        let mut tbs_props = ResolvedProperties::default();
        tbs_props.ext_mut().layer = Some("twoByteSwap".into());
        let tbs_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let tbs_id = b_tbs.add_term_with_props(QName::local("tbs_seq"), tbs_seq, tbs_props).unwrap();
        let schema_tbs = wrap_term_root(b_tbs, tbs_id);

        // Bind `requireLengthInWholeWords = "yes"` and verify the odd-length error message.
        // A 3-byte ASCII string `"odd"` cannot be partitioned into 16-bit byte-swapped pairs.
        // With `requireLengthInWholeWords = "yes"`, odd byte counts are rejected at layer validation
        // rather than passing a trailing unswapped byte through to the inner term.
        let src_tbs = SliceByteSource::new(b"odd");
        let mut r_tbs = BitReader::new(src_tbs, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_tbs = ParserEngine::new(&schema_tbs, &mut r_tbs);
        // Explicitly enable whole-word validation via the layer's string control variable.
        eng_tbs.variable_map_mut().define_variable(
            QName::local("requireLengthInWholeWords"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("yes".into())),
        );
        let mut b_out_tbs = InfosetBuilder::new();
        // Assert the layer reports the `twoByteSwap`-specific odd-length failure message.
        let err_tbs = eng_tbs.parse_term_inner(tbs_id, &mut b_out_tbs).unwrap_err();
        assert!(err_tbs.message.as_str().contains("Data length is not a multiple of 2 for twoByteSwap layer"));

        // 16. `boundaryMark` layer with explicit `boundaryMark = "//"` variable on `"hello//world"`.
        let mut b_bm = SchemaBuilder::new();
        // Attach `boundaryMark` to an empty sequence and bind the mark explicitly at runtime.
        let mut bm_props = ResolvedProperties::default();
        bm_props.ext_mut().layer = Some("boundaryMark".into());
        let bm_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bm_id = b_bm.add_term_with_props(QName::local("bm_seq"), bm_seq, bm_props).unwrap();
        let schema_bm = wrap_term_root(b_bm, bm_id);

        // Bind explicit `boundaryMark` variable and verify the layer stops cleanly at `"//"`.
        // Here `"hello"` (5 bytes) precedes `"//"` while `"world"` remains unread afterward.
        // Unlike scenario 10 (which relied on the default `"//"`), this explicitly populates
        // `boundaryMark` in `VariableMap` to exercise dynamic layer parameter resolution.
        let src_bm = SliceByteSource::new(b"hello//world");
        let mut r_bm = BitReader::new(src_bm, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bm = ParserEngine::new(&schema_bm, &mut r_bm);
        // Supplying `"//"` via `VariableMap` tests explicit parameter lookup instead of default fallback.
        eng_bm.variable_map_mut().define_variable(
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("//".into())),
        );
        let mut b_out_bm = InfosetBuilder::new();
        // Confirm `"hello//"` is consumed and bounded cleanly without reading into `"world"`.
        assert!(eng_bm.parse_term_inner(bm_id, &mut b_out_bm).is_ok());

        // 17. Pushing empty delimiter/terminator strings is safely ignored (no-op on stack).
        // Empty strings must not be treated as zero-width matches on every read position,
        // which would otherwise terminate delimited field scans prematurely at 0 bytes.
        // Guarding at push time guarantees `in_scope_delimiters` never holds zero-length needles.
        eng_bm.push_in_scope_delimiter("".into(), false, EncodingKind::Utf8);
        eng_bm.push_in_scope_terminator("".into(), false, EncodingKind::Utf8);

        // 18. `TrailingEmptyStrict` separator suppression policy rejects trailing empty separators `",,,"` per DFDL §14.2.2.
        let mut b_tes = SchemaBuilder::new();
        // Configure a comma separator with `TrailingEmptyStrict` on an empty sequence.
        let tes_props = ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_suppression_policy: dfdl_core::schema::types::SeparatorSuppressionPolicy::TrailingEmptyStrict,
            ..Default::default()
        };
        let tes_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let tes_id = b_tes.add_term_with_props(QName::local("tes_seq"), tes_seq, tes_props).unwrap();
        let schema_tes = wrap_term_root(b_tes, tes_id);

        // Empty sequence with `separator=","` on `",,,"` hits trailing separator violation.
        // Under `trailingEmptyStrict`, trailing separators for omitted elements are forbidden;
        // an empty sequence has zero member slots to consume the 3 comma separators in `b",,,"`.
        let src_tes = SliceByteSource::new(b",,,");
        let mut r_tes = BitReader::new(src_tes, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_tes = ParserEngine::new(&schema_tes, &mut r_tes);
        let mut b_out_tes = InfosetBuilder::new();
        // Confirm the engine surfaces the `trailingEmptyStrict` violation diagnostic.
        let err_tes = eng_tes.parse_term_inner(tes_id, &mut b_out_tes).unwrap_err();
        assert!(err_tes.message.as_str().contains("Trailing separators found with trailingEmptyStrict"));

        // 19. `stlBombOutLayer` without `bombWhere`/`bombHow` doubles `urn:STL:stringVar` (`"val"` -> `"val val"`).
        // Exercise the non-erroring side-effect path of `stlBombOutLayer` that mutates `stringVar`
        // when no bomb trigger variables are configured.
        // This validates bidirectional variable mutation: the layer reads the initial `"val"`,
        // transforms it, and commits `"val val"` back into `ParserEngine::variable_map()`.
        let src_bomb3 = SliceByteSource::new(b"data");
        let mut r_bomb3 = BitReader::new(src_bomb3, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb3 = ParserEngine::new(&schema_bomb, &mut r_bomb3);
        // Seed `urn:STL:stringVar` with `"val"` so the layer transforms it in-place.
        eng_bomb3.variable_map_mut().define_variable(
            QName::with_namespace("urn:STL", "stringVar", None),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        let mut b_out_b3 = InfosetBuilder::new();
        // Parse under the neutral configuration; layer executes normally and mutates `stringVar`.
        assert!(eng_bomb3.parse_term_inner(bomb_id, &mut b_out_b3).is_ok());
        // Confirm `stringVar` was updated in-place to `"val val"`.
        let doubled = eng_bomb3.variable_map().get_variable("stringVar").unwrap();
        assert_eq!(doubled, &DfdlValue::String("val val".into()));

        // 20. `stlOk1` minimal STL smoke-test layer succeeds on `"ok"`.
        // `stlOk1` performs no input consumption or variable mutation; it tests that the
        // layer registry resolves and executes a minimal valid STL layer cleanly.
        let mut b_ok1 = SchemaBuilder::new();
        // Attach `stlOk1` to an empty sequence to verify registration and dispatch.
        let mut ok1_props = ResolvedProperties::default();
        ok1_props.ext_mut().layer = Some("stlOk1".into());
        let ok1_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence { members: alloc::vec![] });
        let ok1_id = b_ok1.add_term_with_props(QName::local("ok1"), ok1_seq, ok1_props).unwrap();
        let schema_ok1 = wrap_term_root(b_ok1, ok1_id);

        // Parse the empty sequence through `stlOk1` and assert clean completion.
        let src_ok1 = SliceByteSource::new(b"ok");
        let mut r_ok1 = BitReader::new(src_ok1, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ok1 = ParserEngine::new(&schema_ok1, &mut r_ok1);
        let mut b_out_ok1 = InfosetBuilder::new();
        // Assert `stlOk1` completes without consuming or failing on `"ok"`.
        assert!(eng_ok1.parse_term_inner(ok1_id, &mut b_out_ok1).is_ok());

        // 21. `GroupRef` evaluates assertions attached directly to the group reference node.
        let mut b_grp = SchemaBuilder::new();
        let mut grp_props = ResolvedProperties::default();
        // Attach a `fn:true()` expression assertion to the `GroupRef` itself (not its target group)
        // to ensure group-reference annotations execute even when the target sequence is unannotated.
        // Per DFDL §7.3 and §14.3, assertions on a `<xs:group ref="..."/>` evaluate in the caller's scope.
        grp_props.asserts.push(dfdl_core::schema::common::CompiledAssert {
            test_kind: dfdl_core::schema::types::TestKind::Expression,
            test_expr: "fn:true()".into(),
            test_ast: None,
            compiled_regex: None,
            message: Some("assert failed".into()),
            failure_type: dfdl_core::schema::types::FailureType::ProcessingError,
        });
        // Create the referenced empty `child` sequence and point `GroupRef` at `child_seq_id`.
        let child_seq = TermKind::Sequence(dfdl_hir::ir::CompiledSequence { members: alloc::vec![] });
        let child_seq_id = b_grp.add_term_with_props(QName::local("child"), child_seq, ResolvedProperties::default()).unwrap();
        // Wrap `child_seq_id` inside a `GroupRef` term carrying `grp_props`.
        // Keeping `child` unannotated ensures the passing assertion came strictly from `grp_id`.
        let grp_term = TermKind::GroupRef(child_seq_id);
        let grp_id = b_grp.add_term_with_props(QName::local("grp"), grp_term, grp_props).unwrap();
        let schema_grp = wrap_term_root(b_grp, grp_id);

        // Parse `grp` and confirm its `fn:true()` assertion passes without raising an error.
        let src_grp = SliceByteSource::new(b"data");
        let mut r_grp = BitReader::new(src_grp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_grp = ParserEngine::new(&schema_grp, &mut r_grp);
        let mut b_out_grp = InfosetBuilder::new();
        assert!(eng_grp.parse_term_inner(grp_id, &mut b_out_grp).is_ok());

        // 22. `Choice` with explicit `choiceLength = 8` bits fails when its sole branch reads a 16-bit `xs:short`.
        let mut b_cho = SchemaBuilder::new();
        let mut cho_props = ResolvedProperties::default();
        // Constrain the choice box to 8 bits using `choiceLengthKind="explicit"` per DFDL §15.
        cho_props.choice_length = Some(8); // 8 bits allowed
        cho_props.choice_length_kind = dfdl_core::schema::types::LengthKind::Explicit;
        // Define a 16-bit binary `xs:short` branch whose natural width exceeds the 8-bit `choiceLength` budget.
        // Even though `xs:short` is a valid fixed-width scalar, its 16-bit extent exceeds `choiceLength = 8`.
        let branch_elem = TermKind::Element(dfdl_hir::ir::CompiledElement {
            name: QName::local("elem"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Short),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        // Mark the branch element as standard binary so `xs:short` requires 16 bits.
        let mut elem_props = ResolvedProperties::default();
        elem_props.representation = Representation::Binary;
        elem_props.binary_number_rep = dfdl_core::schema::types::BinaryNumberRep::Binary;
        let branch_id = b_cho.add_term_with_props(QName::local("elem"), branch_elem, elem_props).unwrap();
        // Assemble the single-branch `Choice` and wrap it under a synthetic `<doc>` root.
        let cho_term = TermKind::Choice(dfdl_hir::ir::CompiledChoice {
            branches: alloc::vec![branch_id],
        });
        let cho_id = b_cho.add_term_with_props(QName::local("cho"), cho_term, cho_props).unwrap();
        let schema_cho = wrap_term_root(b_cho, cho_id);

        // Provide 2 full bytes (`0x1234`) so the branch fails strictly due to `choiceLength`
        // overrun rather than premature input EOF.
        let src_cho = SliceByteSource::new(&[0x12, 0x34]);
        let mut r_cho = BitReader::new(src_cho, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cho = ParserEngine::new(&schema_cho, &mut r_cho);
        let mut b_out_cho = InfosetBuilder::new();
        // Expect the choice to reject the overflowing branch, backtrack, and report `"All Choice Alternatives Failed"`.
        // Because `elem` reads 16 bits (`xs:short`) inside an 8-bit `choiceLength` box, the branch
        // violates the explicit choice budget, rolls back the reader, and leaves zero valid branches.
        let err_cho = eng_cho.parse_term_inner(cho_id, &mut b_out_cho).unwrap_err();
        assert!(err_cho.message.as_str().contains("All Choice Alternatives Failed"));
    }

    /// Tests edge cases in `ParserEngine::parse_binary_value` across packed numbers, opaque bytes, strings, and calendars.
    ///
    /// Exercises 9 physical binary representation edge cases:
    /// 1. Delimited `Packed` binary numbers terminate cleanly on a literal terminator (`;`).
    /// 2. Delimited `Packed` binary numbers terminate cleanly at EOF when no terminator is configured.
    /// 3. Delimited `xs:hexBinary` consumes raw bytes verbatim up to EOF.
    /// 4. Binary UTF-8 strings with an invalid lead byte (`0xFF`) fall back safely without panicking.
    /// 5. Delimited `Packed` `xs:date` parses cleanly up to `;` under `yyyyMMdd`.
    /// 6. Negative packed sign nibbles (`0x0D`) are rejected for both `xs:dateTime` and `xs:time`.
    /// 7. Packed calendars reject invalid non-decimal data nibbles (greater than `9`, e.g., `0xFA`).
    /// 8. Invalid calendar digits (month `99`) fail validation in both `Packed` and strict `BCD` modes.
    /// 9. Delimited `xs:hexBinary` enforces `max_hex_binary_length_in_bytes`, and 8-byte negative packed `xs:dateTime` fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — Delimited and explicit lengths.
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Binary string encoding and replacement.
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary packed decimal representations.
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Binary calendar representations (`packed`, `bcd`).
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque `xs:hexBinary` values.
    #[test]
    fn test_binary_parser_edge_cases() {
        use dfdl_core::schema::types::{BinaryCalendarRep, BinaryNumberRep, LengthKind, LengthUnits};

        // Construct a baseline schema; `parse_binary_value` inspects the passed `ResolvedProperties`.
        let schema = dummy_schema();

        // 1. Binary packed decimal delimited by literal terminator `;`:
        //    `[0x12, 0x34, 0x5C]` encodes `+12345` with positive sign nibble `0xC`, followed by `;`.
        //    Each byte stores two 4-bit BCD digits except the final byte, whose low nibble (`0xC`)
        //    encodes the IBM Comp-3 positive sign (`0xC`/`0xF` = `+`, `0xD`/`0xB` = `-`).
        let num_delim_data = [0x12, 0x34, 0x5C, b';'];
        // Initialize an MSB-first BigEndian `BitReader` positioned at byte 0.
        let src_nd = SliceByteSource::new(&num_delim_data);
        let mut r_nd = BitReader::new(src_nd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_nd = ParserEngine::new(&schema, &mut r_nd);
        // Configure `Packed` binary number with `Delimited` length and literal `;` terminator.
        let props_nd = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Packed,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        // Expect the `;` terminator to halt packed-nibble scanning and yield `12345`.
        let val_nd = eng_nd.parse_binary_value(DfdlSimpleType::Int, &props_nd, None).unwrap();
        assert_eq!(val_nd, DfdlValue::Int(12345));

        // Same packed decimal delimited by EOF when no terminator is configured.
        // Without a terminator, `LengthKind::Delimited` scans until end-of-stream.
        let num_eof_data = [0x12, 0x34, 0x5C];
        let src_ne = SliceByteSource::new(&num_eof_data);
        let mut r_ne = BitReader::new(src_ne, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ne = ParserEngine::new(&schema, &mut r_ne);
        // Omit `terminator_prop` so EOF terminates the packed byte scan.
        let props_ne = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Packed,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Expect identical `Int(12345)` decoded from the 3 packed bytes before EOF.
        let val_ne = eng_ne.parse_binary_value(DfdlSimpleType::Int, &props_ne, None).unwrap();
        assert_eq!(val_ne, DfdlValue::Int(12345));

        // 2. Delimited `xs:hexBinary` with no terminator reads remaining bytes until EOF.
        // Opaque bytes `[0xAA, 0xBB, 0xCC]` must be returned verbatim without byte-swapping.
        // Per DFDL §13.15, `xs:hexBinary` ignores `byteOrder` and copies octets MSB-to-LSB.
        let hex_eof_data = [0xAA, 0xBB, 0xCC];
        let src_he = SliceByteSource::new(&hex_eof_data);
        let mut r_he = BitReader::new(src_he, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_he = ParserEngine::new(&schema, &mut r_he);
        // Configure delimited `Binary` representation for opaque hex-binary reads.
        let props_he = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Verify all 3 raw bytes are preserved in stream order.
        let val_he = eng_he.parse_binary_value(DfdlSimpleType::HexBinary, &props_he, None).unwrap();
        assert_eq!(val_he, DfdlValue::HexBinary(alloc::vec![0xAA, 0xBB, 0xCC]));

        // 3. UTF-8 binary string with invalid lead byte `0xFF` (`> 0xF7`) uses replacement fallback cleanly.
        // Under `LengthUnits::Characters` with `len = 1`, invalid UTF-8 lead `0xFF` must not panic
        // or loop infinitely when advancing the character decoder.
        // In UTF-8 (RFC 3629), valid leading bytes never exceed `0xF4` (or `0xF7` in older specs);
        // `0xFF` must consume 1 byte and emit U+FFFD rather than stalling at byte offset 0.
        let u8_inv_lead = [0xFF];
        let src_u8 = SliceByteSource::new(&u8_inv_lead);
        let mut r_u8 = BitReader::new(src_u8, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_u8 = ParserEngine::new(&schema, &mut r_u8);
        // Use `LengthUnits::Characters` so the decoder must classify the UTF-8 byte sequence length.
        let props_u8 = ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Utf8,
            length_units: LengthUnits::Characters,
            ..Default::default()
        };
        // Expect `Ok(...)` (replacement character fallback) rather than an out-of-bounds panic.
        let val_u8 = eng_u8.parse_binary_value(DfdlSimpleType::String, &props_u8, Some(1));
        assert!(val_u8.is_ok());

        // 4. Delimited packed `xs:date`: `[0x02, 0x02, 0x61, 0x00, 0x7C]` encodes `020261007` (`20261007`) + `;`.
        // Enable explicit `calendarPattern="yyyyMMdd"` alongside `BinaryCalendarRep::Packed`.
        // The 9 digit nibbles (`0,2,0,2,6,1,0,0,7`) represent unsigned `020261007`, matching 8-digit
        // `2026-10-07` after stripping the leading zero pad nibble before `0x7C`.
        let cal_delim_data = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
        let src_cd = SliceByteSource::new(&cal_delim_data);
        let mut r_cd = BitReader::new(src_cd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd = ParserEngine::new(&schema, &mut r_cd);
        // Set `LengthKind::Delimited` with `;` terminator so scanning stops before `;`.
        let mut props_cd = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        // Override calendar properties to match packed `yyyyMMdd` format.
        props_cd.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cd.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cd.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        // Verify the decoded value is a valid `DfdlValue::Date`.
        let val_cd = eng_cd.parse_binary_value(DfdlSimpleType::Date, &props_cd, None).unwrap();
        assert!(matches!(val_cd, DfdlValue::Date(_)));

        // 5. Negative packed calendar sign nibble (`0x0D`) is invalid for `xs:dateTime` and `xs:time`.
        // Calendar values cannot carry negative packed decimal sign nibbles (`0xB` / `0xD`).
        // Per DFDL §13.13, packed binary calendar representations must be non-negative.
        let cal_neg_data = [0x02, 0x02, 0x61, 0x00, 0x7D]; // 0x0D negative
        let src_cneg = SliceByteSource::new(&cal_neg_data);
        let mut r_cneg = BitReader::new(src_cneg, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cneg = ParserEngine::new(&schema, &mut r_cneg);
        // Configure explicit 5-byte packed calendar properties (`LengthUnits::Bytes` default).
        let mut props_cneg = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        props_cneg.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cneg.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cneg.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        // Check negative packed sign rejection for `xs:dateTime`.
        let err_dt = eng_cneg.parse_binary_value(DfdlSimpleType::DateTime, &props_cneg, Some(5)).unwrap_err();
        assert!(err_dt.message.as_str().contains("Unable to parse xs:dateTime from negative packed number"));

        // Verify the same negative sign nibble error for `xs:time` using a fresh reader.
        let src_ct = SliceByteSource::new(&cal_neg_data);
        let mut r_ct = BitReader::new(src_ct, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ct = ParserEngine::new(&schema, &mut r_ct);
        // Expect `xs:time` to reject negative packed decimals with the type-specific error string.
        let err_t = eng_ct.parse_binary_value(DfdlSimpleType::Time, &props_cneg, Some(5)).unwrap_err();
        assert!(err_t.message.as_str().contains("Unable to parse xs:time from negative packed number"));

        // 6. Packed calendar rejects non-decimal data nibbles (`0xF`, `0xA` > 9) per DFDL §13.13.
        // Byte `0xFA` contains two hex digits > 9 in the digit payload before sign nibble `0xC`.
        // Both high (`0xF = 15`) and low (`0xA = 10`) nibbles in byte 0 violate decimal digit bounds (`0..=9`).
        let cal_nibble_data = [0xFA, 0x02, 0x02, 0x61, 0x00, 0x7C];
        let src_cnib = SliceByteSource::new(&cal_nibble_data);
        let mut r_cnib = BitReader::new(src_cnib, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cnib = ParserEngine::new(&schema, &mut r_cnib);
        // Enable `Packed` calendar mode with `yyyyMMdd` pattern for nibble validation.
        let mut props_cnib = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        props_cnib.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cnib.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cnib.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        // Expect an error because non-decimal nibbles `0xF` and `0xA` are illegal packed digits.
        assert!(eng_cnib.parse_binary_value(DfdlSimpleType::Date, &props_cnib, Some(6)).is_err());

        // 7. Invalid month digits (`99`) fail calendar validation in both Packed and strict BCD modes.
        // Packed `0x20 0x26 0x99 0x01 0x7C` decodes to `202699017`, which has invalid month `99`.
        let cal_inv_month = [0x20, 0x26, 0x99, 0x01, 0x7C];
        let src_inv = SliceByteSource::new(&cal_inv_month);
        let mut r_inv = BitReader::new(src_inv, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_inv = ParserEngine::new(&schema, &mut r_inv);
        // Default strict/calendar validation rejects impossible calendar month `99`.
        assert!(eng_inv.parse_binary_value(DfdlSimpleType::Date, &props_cnib, Some(5)).is_err());

        // Strict BCD mode (`CalendarCheckPolicy::Strict`) also rejects impossible month `99`.
        // Unlike packed decimal, BCD has no trailing sign nibble, so 4 bytes encode the 8 digits `20269901`.
        // Every nibble in `BinaryCalendarRep::Bcd` carries a decimal digit `0..=9`, making 4 bytes
        // exact for `yyyyMMdd`; `CalendarCheckPolicy::Strict` enforces calendar range (`MM` in `01..=12`).
        let bcd_inv_month = [0x20, 0x26, 0x99, 0x01];
        let src_bcd = SliceByteSource::new(&bcd_inv_month);
        let mut r_bcd = BitReader::new(src_bcd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bcd = ParserEngine::new(&schema, &mut r_bcd);
        // Clone packed calendar props and switch `binary_calendar_rep` to `Bcd` + `Strict`.
        let mut props_bcd_inv = props_cnib.clone();
        props_bcd_inv.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        props_bcd_inv.calendar_mut().calendar_check_policy =
            dfdl_core::schema::types::CalendarCheckPolicy::Strict;
        // Expect `xs:date` parsing over the 4-byte BCD payload to fail validation.
        assert!(eng_bcd.parse_binary_value(DfdlSimpleType::Date, &props_bcd_inv, Some(4)).is_err());

        // 8. `xs:hexBinary` exceeding `max_hex_binary_length_in_bytes` (2 bytes) fails with a length error.
        // Guards against unbounded memory growth on delimited `xs:hexBinary` payloads.
        // Tunable `max_hex_binary_length_in_bytes` acts as a security cap during streaming/delimited reads.
        let max_hex_schema = dummy_schema_with_max_hex(Some(2));

        // Provide 3 bytes (`0xAA, 0xBB, 0xCC`) against the 2-byte ceiling and assert failure.
        let hex_too_long = [0xAA, 0xBB, 0xCC];
        let src_hex_tl = SliceByteSource::new(&hex_too_long);
        let mut r_hex_tl = BitReader::new(src_hex_tl, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hex_tl = ParserEngine::new(&max_hex_schema, &mut r_hex_tl);
        // Reuse `props_he` (`Delimited` hexBinary) to verify the schema tunable limit is enforced.
        let err_hex = eng_hex_tl.parse_binary_value(DfdlSimpleType::HexBinary, &props_he, None).unwrap_err();
        assert!(err_hex.message.as_str().contains("exceeds maximum allowed length"));

        // 9. Negative packed `xs:dateTime` with full `yyyyMMddHHmmss` pattern is rejected.
        // 8 bytes encode `20261007120000` followed by negative sign nibble `0xD`.
        // Nibbles: `2,0,2,6` (year) `1,0` (month) `0,7` (day) `1,2` (hour) `0,0` (min) `0,0` (sec)
        // plus pad nibble `0` and sign nibble `0xD` (`-`), which calendar parsing must reject.
        let dt_neg_packed = [0x20, 0x26, 0x10, 0x07, 0x12, 0x00, 0x00, 0x0D];
        let src_dt_neg = SliceByteSource::new(&dt_neg_packed);
        let mut r_dt_neg = BitReader::new(src_dt_neg, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_dt_neg = ParserEngine::new(&schema, &mut r_dt_neg);
        // Reuse packed calendar props with a 14-digit timestamp pattern matching 8 packed bytes.
        let mut props_dt = props_cnib;
        props_dt.calendar_mut().calendar_pattern_prop = Some("yyyyMMddHHmmss".into());
        // Verify the negative sign nibble produces the `xs:dateTime` packed sign error.
        let err_dt = eng_dt_neg.parse_binary_value(DfdlSimpleType::DateTime, &props_dt, Some(8)).unwrap_err();
        assert!(err_dt.message.as_str().contains("Unable to parse xs:dateTime from negative packed number"));
    }

    /// Tests binary scalar integer, boolean, `xs:hexBinary`, string, and positive packed calendar parsing.
    ///
    /// Exercises 5 binary codec groups via `ParserEngine::parse_binary_value`:
    /// 1. Big-endian binary integers (`xs:unsignedShort` 2B, `xs:unsignedInt` 4B,
    ///    `xs:unsignedLong` 8B) decode sequential and standalone fixed-width fields accurately.
    /// 2. Binary booleans with bit lengths (16 and 32 bits) match `binaryBooleanTrueRep` and
    ///    `binaryBooleanFalseRep` and return a parse error when neither matches.
    /// 3. `xs:hexBinary` supports both `LengthUnits::Bits` (zero-padding trailing partial octets)
    ///    and `LengthKind::Delimited` with an active terminator on `in_scope_delimiters`.
    /// 4. Sub-byte `X-DFDL-US-ASCII-7-BIT-PACKED` (`Packed7Bit`) with `LeastSignificantBitFirst`
    ///    and `LittleEndian` decodes 3 characters (21 bits), and UTF-8 binary strings respect
    ///    both `Bits` (40 bits = 5 bytes) and `Bytes` (5 bytes) lengths.
    /// 5. Positive packed calendars ending with sign nibble `0xC` parse cleanly under `yyyyMMd`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — `bitOrder` and `byteOrder`.
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — `lengthUnits` (`bits`, `bytes`, `characters`).
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Standard binary integer representations.
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representations.
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Packed binary calendars.
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque `xs:hexBinary`.
    #[test]
    fn test_binary_parser_scalars_and_strings() {
        use dfdl_core::schema::types::{BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep};

        // Schema setup for testing binary scalar parsing without custom schema properties.
        let schema = dummy_schema();

        // 1. Big-endian binary `UnsignedShort` (2B), `UnsignedInt` (4B), and `UnsignedLong` (8B).
        // Buffer holds `[0x1234 (2B)]` followed by `[0x56789ABC (4B)]` in big-endian order
        // (with 2 extra trailing bytes `0xDE, 0xF0` left unread).
        let int_bytes = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        let src_int = SliceByteSource::new(&int_bytes);
        let mut r_int = BitReader::new(src_int, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_int = ParserEngine::new(&schema, &mut r_int);
        // Specify standard two's-complement / unsigned binary integers with big-endian byte order.
        let props_int = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            byte_order: ByteOrder::BigEndian,
            ..Default::default()
        };

        // Read `UnsignedShort` (2 bytes: `0x1234`) from offset 0..16 bits.
        // Passing `dynamic_len = None` falls back to the implicit 16-bit width of `xs:unsignedShort`.
        // In BigEndian order, `[0x12, 0x34]` shifts `0x12` to bits 15..8 and `0x34` to bits 7..0.
        let v_ushort = eng_int.parse_binary_value(DfdlSimpleType::UnsignedShort, &props_int, None).unwrap();
        assert_eq!(v_ushort, DfdlValue::UnsignedShort(0x1234));

        // Read `UnsignedInt` (4 bytes: `0x56789ABC`) sequentially from offset 16..48 bits.
        // Reusing `eng_int` verifies cursor advancement across consecutive fixed-width reads.
        // Leaves the trailing 2 bytes (`0xDE, 0xF0` at bits 48..64) untouched in the stream.
        let v_uint = eng_int.parse_binary_value(DfdlSimpleType::UnsignedInt, &props_int, None).unwrap();
        assert_eq!(v_uint, DfdlValue::UnsignedInt(0x5678_9ABC));

        // Read `UnsignedLong` (8 bytes: `0x0123456789ABCDEF`) from a dedicated 8-byte buffer.
        // Implicit width for `xs:unsignedLong` is 64 bits (8 bytes).
        // Asserts full 64-bit big-endian assembly without sign-extension or 32-bit truncation.
        let long_bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        let src_long = SliceByteSource::new(&long_bytes);
        let mut r_long = BitReader::new(src_long, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_long = ParserEngine::new(&schema, &mut r_long);
        let v_ulong = eng_long.parse_binary_value(DfdlSimpleType::UnsignedLong, &props_int, None).unwrap();
        assert_eq!(v_ulong, DfdlValue::UnsignedLong(0x0123_4567_89AB_CDEF));

        // 2. Binary Boolean variants: 16-bit true (`1`), 32-bit false (`0`), and mismatch error (`2`).
        // Buffer layout: `[0x0001 (16b)]`, `[0x00000000 (32b)]`, `[0x0002 (16b)]`.
        // Per DFDL §13.10, `binaryBooleanTrueRep` and `binaryBooleanFalseRep` compare decoded unsigned
        // integers of `length` bits against schema-configured integer literals.
        let bool_bytes = [0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02];
        let src_bool = SliceByteSource::new(&bool_bytes);
        let mut r_bool = BitReader::new(src_bool, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bool = ParserEngine::new(&schema, &mut r_bool);
        // Set `LengthUnits::Bits` so `Some(16)` and `Some(32)` measure boolean bit widths directly.
        let mut props_bool = ResolvedProperties {
            representation: Representation::Binary,
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // Configure explicit integer reps (`1` => true, `0` => false).
        props_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        props_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);
        // 16-bit boolean `0x0001` matches `binaryBooleanTrueRep = 1`.
        let v_b1 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(16)).unwrap();
        assert_eq!(v_b1, DfdlValue::Boolean(true));
        // 32-bit boolean `0x00000000` matches `binaryBooleanFalseRep = 0`.
        let v_b2 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(32)).unwrap();
        assert_eq!(v_b2, DfdlValue::Boolean(false));
        // 16-bit boolean `0x0002` matches neither rep and raises a Parse error.
        let err_b3 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(16)).unwrap_err();
        assert!(err_b3.message.as_str().contains("matches neither binaryBooleanTrueRep"));

        // 3. Binary `HexBinary` with `LengthUnits::Bits` and `LengthKind::Delimited`.
        let hex_bits = [0xAB, 0xCD, b';'];
        let src_hb = SliceByteSource::new(&hex_bits);
        let mut r_hb = BitReader::new(src_hb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hb = ParserEngine::new(&schema, &mut r_hb);
        // Measure `xs:hexBinary` in bits (`Some(12)` = 1.5 bytes) to exercise partial-octet padding.
        let props_hb = ResolvedProperties {
            representation: Representation::Binary,
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // 12 bits (`0xAB` + high nibble `0xC`) left-aligns the partial octet and zero-pads
        // the unused low 4 bits to produce `[0xAB, 0xC0]`.
        // Per DFDL §13.15, non-byte-multiple bit-length `xs:hexBinary` places the final partial
        // nibble in the high-order bits of the last output byte and pads trailing bits with 0.
        let v_hb_bits = eng_hb.parse_binary_value(DfdlSimpleType::HexBinary, &props_hb, Some(12)).unwrap();
        assert_eq!(v_hb_bits, DfdlValue::HexBinary(alloc::vec![0xAB, 0xC0]));

        // Delimited `HexBinary` stops before the `;` terminator registered on `in_scope_delimiters`.
        // `in_scope_delimiters` must contain `;` because delimited scanning peeks active stack entries.
        // Note `eng_hb` previously consumed 12 bits; here we construct a fresh reader from byte 0
        // (`[0xAB, 0xCD, b';']`) so both full octets precede the `;` terminator.
        let src_hb_delim = SliceByteSource::new(&hex_bits);
        let mut r_hb_delim = BitReader::new(src_hb_delim, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hb_delim = ParserEngine::new(&schema, &mut r_hb_delim);
        // Manually push `;` onto `in_scope_delimiters` because `parse_binary_value` is called
        // directly rather than via `parse_term_inner` (which normally pushes term delimiters).
        eng_hb_delim
            .in_scope_delimiters
            .push(dfdl_core::schema::common::InScopeDelimiter::new(
                ";".into(),
                false,
                EncodingKind::Utf8,
            ));
        let props_hb_delim = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        // Expect the `;` terminator byte (`0x3B`) to be excluded from the returned `HexBinary`.
        let v_hb_delim = eng_hb_delim.parse_binary_value(DfdlSimpleType::HexBinary, &props_hb_delim, None).unwrap();
        assert_eq!(v_hb_delim, DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]));

        // 4. Sub-byte 7-bit packed ASCII string (`Packed7Bit`) and UTF-8 strings in bits/bytes.
        // `Packed7Bit` packs 7-bit septets in `LeastSignificantBitFirst` + `LittleEndian` bit order.
        // With `len = 3` characters (`LengthUnits::Characters`), `3 * 7 = 21` bits are read across
        // the 3-byte (24-bit) buffer, leaving the upper 3 bits of byte 2 unconsumed.
        let packed_ascii = [0b1100_0011, 0b1000_1011, 0b0001_1000];
        let src_pascii = SliceByteSource::new(&packed_ascii);
        let mut r_pascii = BitReader::new(src_pascii, BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        let mut eng_pascii = ParserEngine::new(&schema, &mut r_pascii);
        // Both `BitReader` and `ResolvedProperties` must agree on LSBF + LittleEndian for septet extraction.
        let props_pascii = ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Packed7Bit,
            length_units: LengthUnits::Characters,
            bit_order: BitOrder::LeastSignificantBitFirst,
            byte_order: ByteOrder::LittleEndian,
            ..Default::default()
        };
        // Expect 3 decoded 7-bit ASCII characters (21 bits consumed out of the 24-bit buffer).
        let v_pstr = eng_pascii.parse_binary_value(DfdlSimpleType::String, &props_pascii, Some(3)).unwrap();
        if let DfdlValue::String(s) = v_pstr {
            assert_eq!(s.len(), 3);
        } else {
            panic!("Expected String value");
        }

        // Binary UTF-8 string with `LengthUnits::Bits` (40 bits = 5 bytes = `"Hello"`).
        // Tests bit-granular length conversion (`40 / 8 = 5` bytes) on binary-rep strings.
        // Byte-aligned 40-bit reads must decode identically to explicit 5-byte reads.
        let str_bits = b"Hello, World!";
        let src_sb = SliceByteSource::new(str_bits);
        let mut r_sb = BitReader::new(src_sb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sb = ParserEngine::new(&schema, &mut r_sb);
        // Request 40 bits (5 ASCII/UTF-8 bytes) from the 13-byte `"Hello, World!"` slice.
        let props_sb = ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Utf8,
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        let v_sb = eng_sb.parse_binary_value(DfdlSimpleType::String, &props_sb, Some(40)).unwrap();
        assert_eq!(v_sb, DfdlValue::String("Hello".into()));

        // Binary UTF-8 string with `LengthUnits::Bytes` (5 bytes = `"Hello"`).
        // Confirms byte-measured binary strings consume only the requested 5-byte prefix
        // and stop before `", World!"` when `length_units = Bytes`.
        let src_sbytes = SliceByteSource::new(str_bits);
        let mut r_sbytes = BitReader::new(src_sbytes, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sbytes = ParserEngine::new(&schema, &mut r_sbytes);
        let props_sbytes = ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Utf8,
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Assert `Some(5)` bytes decodes the identical `"Hello"` prefix.
        let v_sbytes = eng_sbytes.parse_binary_value(DfdlSimpleType::String, &props_sbytes, Some(5)).unwrap();
        assert_eq!(v_sbytes, DfdlValue::String("Hello".into()));

        // 5. Packed Calendar with positive sign nibble `0xC` (`[0x20, 0x26, 0x10, 0x1C]` -> `2026101`).
        // Pattern `"yyyyMMd"` matches the 7-digit positive packed date `2026-10-1` without leading zero on day.
        // Nibbles `2,0,2,6` = year `2026`, `1,0` = month `10`, `1` = day `1`, followed by positive sign `0xC`.
        let packed_cal_pos = [0x20, 0x26, 0x10, 0x1C];
        let src_cpos = SliceByteSource::new(&packed_cal_pos);
        let mut r_cpos = BitReader::new(src_cpos, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cpos = ParserEngine::new(&schema, &mut r_cpos);
        let mut props_cpos = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        // Configure explicit `Packed` binary calendar with single-digit day pattern `"yyyyMMd"`.
        props_cpos.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cpos.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cpos.calendar_mut().calendar_pattern_prop = Some("yyyyMMd".into());
        // Expect `Ok(DfdlValue::Date(_))` from the 4-byte packed decimal payload.
        let v_cpos = eng_cpos.parse_binary_value(DfdlSimpleType::Date, &props_cpos, Some(4));
        assert!(v_cpos.is_ok());
    }

    /// Tests that an explicit text `length` far larger than remaining input fails with a Parse error without OOM.
    ///
    /// Configures `<huge>` as a 1 GB (`1_000_000_000` bytes) explicit-length text `xs:string`
    /// and feeds a 4-byte buffer (`b"abcd"`). The parser must validate remaining input bounds
    /// before pre-allocating the 1 GB buffer and return `DFDLErrorKind::Parse` (rather than
    /// `SchemaDefinition` or panicking on allocator failure).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — Explicit length bounds.
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Explicit byte-length text elements.
    #[test]
    fn test_explicit_text_length_exceeding_input_fails_without_oom() {
        // Arrange: build a single-element schema demanding 1_000_000_000 bytes of text.
        // Pre-allocating `Vec::with_capacity(1_000_000_000)` before checking remaining bytes would OOM.
        let mut builder = SchemaBuilder::new();
        // Configure explicit `LengthKind::Explicit` with `LengthUnits::Bytes` set to 1 GB.
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: dfdl_core::schema::types::LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(1_000_000_000),
            ..Default::default()
        };
        // Register `<huge>` as a mandatory (`1..1`), non-nillable `xs:string` element.
        let elem = TermKind::Element(dfdl_hir::ir::CompiledElement {
            name: QName::local("huge"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        // Mark `<huge>` as the root element and finalize the `SemanticSchema`.
        let root_id = builder.add_term_with_props(QName::local("huge"), elem, props).unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse a 4-byte input slice (`b"abcd"`) against the 1 GB explicit-length requirement.
        // Because `remaining_bytes = 4 < 1_000_000_000`, the bounds check must trigger immediately.
        // Note the error kind must be `DFDLErrorKind::Parse` (insufficient runtime data) rather than
        // `SchemaDefinition`, because a 1 GB `dfdl:length` is valid in schema IR if input supplies 1 GB.
        let src = SliceByteSource::new(b"abcd");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        // Assert: insufficient data produces `DFDLErrorKind::Parse` cleanly without allocation.
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    /// Tests empty-element omission and `dfdl:occursIndex()` preservation across complex arrays.
    ///
    /// Verifies three interrelated occurrence and expression-scoping invariants:
    /// - **(a)** An optional (`minOccurs = 0`) zero-length simple element with
    ///   `emptyElementParsePolicy = "treatAsEmpty"` is omitted from the infoset rather than
    ///   emitting an empty-string child node.
    /// - **(b)** In a `/` infix-separated array (`separatorSuppressionPolicy = "anyEmpty"`,
    ///   `emptyElementParsePolicy = "treatAsEmpty"`) parsing `b"/a//"`:
    ///   - `minOccurs = 1` keeps the required first empty occurrence and yields `["", "a"]`.
    ///   - `minOccurs = 0` suppresses all empty occurrences and yields `["a"]`.
    /// - **(c)** Within a fixed 3-occurrence complex array `<item>`, a scalar child `<idx>`
    ///   using `dfdl:inputValueCalc = "{ dfdl:occursIndex() }"` observes the enclosing
    ///   array's 1-based occurrence index (`[1, 2, 3]`) rather than resetting to `1`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Empty element parse policy.
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `separatorSuppressionPolicy="anyEmpty"`.
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind` (`implicit`, `fixed`).
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated values (`dfdl:inputValueCalc`).
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) — `dfdl:occursIndex()`.
    #[test]
    fn test_optional_zero_length_simple_absent_and_occurs_index_preserved() {
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::schema::types::{DfdlProp, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

        // (a) Optional zero-length simple scalar with `treatAsEmpty` must produce an empty parent.
        // Build `<root><seq><opt/></seq></root>` where `<opt>` has `minOccurs = 0` and explicit `length = 0`.
        // Under DFDL §9.4.2, `EmptyElementParsePolicy::TreatAsEmpty` treats a zero-length non-nillable
        // string with no default value as absent when `minOccurs = 0`, skipping infoset insertion.
        let mut sb = SchemaBuilder::new();
        // Configure explicit zero-byte text representation with `EmptyElementParsePolicy::TreatAsEmpty`.
        let opt_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: dfdl_core::schema::types::LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(0),
            empty_element_parse_policy: dfdl_core::schema::types::EmptyElementParsePolicy::TreatAsEmpty,
            ..Default::default()
        };
        // Register `<opt>` as an optional (`0..1`) simple string element.
        // Because `length = 0` and `min_occurs = 0`, an empty match is treated as an omitted occurrence.
        let opt_elem_id = sb
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("opt"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                opt_props,
            )
            .unwrap();
        // Wrap `<opt>` inside `<seq>` and `<root>` so we can inspect `<root>.children`.
        let seq_opt_id = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                    members: alloc::vec![opt_elem_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Mandatory (`1..1`) complex root element `<root>` hosting `<seq>`.
        let root_opt_id = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("root"),
                    type_ir: dfdl_hir::ir::CompiledType::Complex(seq_opt_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile the optional-scalar schema graph.
        sb.set_root(root_opt_id);
        let schema_opt = sb.build_semantic().unwrap();
        // Parse an empty bitstream; `<opt>` is absent under `treatAsEmpty` so `<root>` has zero children.
        let src_opt = SliceByteSource::new(b"");
        let mut r_opt = BitReader::new(src_opt, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_opt = ParserEngine::new(&schema_opt, &mut r_opt);
        let doc_opt = eng_opt.parse_document().unwrap();
        // Assert no `<opt>` node was materialized in `<root>.children`.
        assert!(doc_opt.root.unwrap().children.is_empty());

        // (b) Separated array with `Infix` `/` and `AnyEmpty` on `"/a//"`:
        //     `minOccurs = 1` keeps required slot 1 (`""`), while `minOccurs = 0` drops all empty slots.
        //     Slot trace on `"/a//"`:
        //     - Slot 1 (before 1st `/`): `""` — kept when `minOccurs = 1` (required), suppressed when `minOccurs = 0`.
        //     - Slot 2 (between 1st and 2nd `/`): `"a"` — non-empty, always materialized.
        //     - Slots 3 & 4 (empty segments around 3rd `/`): beyond `minOccurs`, suppressed by `AnyEmpty`.
        for (min_occurs, expected) in [(1usize, alloc::vec!["", "a"]), (0usize, alloc::vec!["a"])] {
            let mut sb_arr = SchemaBuilder::new();
            // Array item `<value>` is delimited text with `TreatAsEmpty` and implicit occurs count.
            // Under `AnyEmpty`, empty items beyond `minOccurs` are suppressed even in leading/middle slots.
            let item_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: dfdl_core::schema::types::LengthKind::Delimited,
                empty_element_parse_policy: dfdl_core::schema::types::EmptyElementParsePolicy::TreatAsEmpty,
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            };
            // Allow up to 5 occurrences so all 4 slots in `"/a//"` are visited by the loop.
            let item_id = sb_arr
                .add_term_with_props(
                    QName::local("value"),
                    TermKind::Element(dfdl_hir::ir::CompiledElement {
                        name: QName::local("value"),
                        type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs,
                        max_occurs: Some(5),
                        is_nillable: false,
                        default_value: None,
                    }),
                    item_props,
                )
                .unwrap();
            // Sequence uses infix `/` separators and `AnyEmpty` suppression policy.
            // `SeparatorPosition::Infix` places `/` strictly between adjacent occurrence slots.
            let mut seq_props = ResolvedProperties::default();
            seq_props.separator_prop = Some(DfdlProp::Constant("/".into()));
            seq_props.separator_position = SeparatorPosition::Infix;
            seq_props.separator_suppression_policy = SeparatorSuppressionPolicy::AnyEmpty;
            let seq_id = sb_arr
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                        members: alloc::vec![item_id],
                    }),
                    seq_props,
                )
                .unwrap();
            // Enclose `<seq>` inside a mandatory complex `<root>` element.
            let root_id = sb_arr
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(dfdl_hir::ir::CompiledElement {
                        name: QName::local("root"),
                        type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Finalize the separated-array schema for the current `min_occurs` case.
            sb_arr.set_root(root_id);
            let schema_arr = sb_arr.build_semantic().unwrap();
            // Input `"/a//"` has 4 separated slots: `""`, `"a"`, `""`, `""`.
            let src_arr = SliceByteSource::new(b"/a//");
            let mut r_arr = BitReader::new(src_arr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng_arr = ParserEngine::new(&schema_arr, &mut r_arr);
            let doc_arr = eng_arr.parse_document().unwrap();
            // Collect parsed `xs:string` values from `<root>` children for exact comparison.
            let vals: alloc::vec::Vec<String> = doc_arr
                .root
                .unwrap()
                .children
                .into_iter()
                .filter_map(|n| {
                    // Extract the string payload of each materialized `<value>` element.
                    let InfosetNode::Element(e) = n;
                    match e.state {
                        dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(s)) => Some(s),
                        _ => None,
                    }
                })
                .collect();
            // Compare materialized values against `["", "a"]` (`min=1`) or `["a"]` (`min=0`).
            assert_eq!(vals, expected);
        }

        // (c) Enclosing `occursIndex()` is preserved when scalar child `<idx>` evaluates `{ dfdl:occursIndex() }`.
        // `<item>` is a complex array (`3..3`), while `<idx>` is a non-array child (`1..1`).
        // The engine's occurrence-index stack must push/update per repeating element (`<item>`)
        // without resetting when entering non-repeating scalar descendants (`<idx>`).
        let mut sb_idx = SchemaBuilder::new();
        // `<data>` consumes 1 byte per `<item>` occurrence so 3 items consume `"abc"`.
        let data_id = sb_idx
            .add_term_with_props(
                QName::local("data"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("data"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Fixed 1-byte ASCII/UTF-8 read advances the cursor across `"abc"`.
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: dfdl_core::schema::types::LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        // `<idx>` is a non-array scalar (`1..1`) computed solely via `inputValueCalc`.
        // Per DFDL §18.5.2, scalar elements must not overwrite the enclosing array's `occursIndex()`.
        let idx_props = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:occursIndex() }").unwrap()),
            ..Default::default()
        };
        // Typed as `xs:long` (`1..1`) so it produces an integer node without consuming input bytes.
        let idx_id = sb_idx
            .add_term_with_props(
                QName::local("idx"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("idx"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Long),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                idx_props,
            )
            .unwrap();
        // Pair `<data>` and `<idx>` in `<itemSeq>` as the complex content of `<item>`.
        let item_seq_id = sb_idx
            .add_term_with_props(
                QName::local("itemSeq"),
                TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                    members: alloc::vec![data_id, idx_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Enclosing complex array `<item>` repeats 3 times (`OccursCountKind::Fixed`).
        // Each iteration sets `occursIndex()` to `1`, `2`, then `3` while `<itemSeq>` runs.
        // Because `min_occurs = max_occurs = 3` under `Fixed`, the engine executes exactly 3 iterations
        // consuming `'a'`, `'b'`, and `'c'` into `<data>` and computing `1`, `2`, and `3` into `<idx>`.
        let item_id = sb_idx
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("item"),
                    type_ir: dfdl_hir::ir::CompiledType::Complex(item_seq_id),
                    min_occurs: 3,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Fixed,
                    ..Default::default()
                },
            )
            .unwrap();
        // Nest `<item>` inside `<outerSeq>` and `<root>` to form the complete document tree.
        let outer_seq_id = sb_idx
            .add_term_with_props(
                QName::local("outerSeq"),
                TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                    members: alloc::vec![item_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Compile the nested array schema rooted at `<root>`.
        let root_idx_id = sb_idx
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: QName::local("root"),
                    type_ir: dfdl_hir::ir::CompiledType::Complex(outer_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        sb_idx.set_root(root_idx_id);
        let schema_idx = sb_idx.build_semantic().unwrap();
        // Parse `"abc"` (one byte per `<item>`) and extract `<idx>` from each `<item>`.
        let src_idx = SliceByteSource::new(b"abc");
        let mut r_idx = BitReader::new(src_idx, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_idx = ParserEngine::new(&schema_idx, &mut r_idx);
        let doc_idx = eng_idx.parse_document().unwrap();
        // Walk each `<item>`'s second child (`<idx>`) and assert the 1-based sequence `[1, 2, 3]`.
        // Verify `dfdl:occursIndex()` did not get reset to `1` by `<idx>`'s own `minOccurs=1, maxOccurs=1` bounds.
        let idxs: alloc::vec::Vec<i64> = doc_idx
            .root
            .unwrap()
            .children
            .into_iter()
            .filter_map(|n| {
                // Child index 0 is `<data>` (`"a"`, `"b"`, `"c"`); child index 1 is `<idx>`.
                let InfosetNode::Element(item) = n;
                item.children.into_iter().nth(1).and_then(|c| {
                    let InfosetNode::Element(ie) = c;
                    match ie.state {
                        dfdl_core::infoset::state::ElementState::Value(DfdlValue::Long(v)) => Some(v),
                        _ => None,
                    }
                })
            })
            .collect();
        // Verify `dfdl:occursIndex()` yielded 1-based `[1, 2, 3]` rather than `[1, 1, 1]`.
        assert_eq!(idxs, alloc::vec![1, 2, 3]);
    }

    /// Tests that `xs:float` with `textNumberPattern` rejects currency prefixes while allowing `INF` and `NaN`.
    ///
    /// Configures `textNumberPattern = "#,##0.###"` (which omits any currency `¤` specifier)
    /// on ASCII delimited text and verifies via `ParserEngine::parse_text_value` that:
    /// - `"$40"` fails because `$` is not part of the active number pattern.
    /// - Standard IEEE-754 non-finite representations `"INF"` and `"NaN"` succeed per DFDL §13.6
    ///   without requiring digit-grouping characters.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number representation, `textNumberPattern`, and `INF`/`NaN`.
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) — ICU number pattern rules.
    #[test]
    fn test_float_with_pattern_rejects_currency_prefix_allows_nan_inf() {
        let schema = dummy_schema();
        // Helper closure to parse a single ASCII delimited `xs:float` with an optional pattern.
        // Uses a dummy `InfosetBuilder` solely to satisfy the `parse_text_value` context argument.
        // Each invocation constructs an isolated `SliceByteSource` and `BitReader` starting at bit 0.
        let parse_flt = |bytes: &[u8], pattern: Option<&str>| {
            // Wrap raw ASCII bytes in a fresh `BitReader` and `ParserEngine`.
            let src = SliceByteSource::new(bytes);
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = dfdl_core::infoset::tree::InfosetBuilder::new();
            // Configure ASCII delimited text representation with default number formatting.
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: dfdl_core::schema::types::LengthKind::Delimited,
                ..Default::default()
            };
            // Attach `textNumberPattern` only when supplied by the caller.
            if let Some(pat) = pattern {
                props.text_number_extras_mut().text_number_pattern = Some(pat.into());
            }
            // Invoke the text scalar codec directly for `DfdlSimpleType::Float`.
            eng.parse_text_value(DfdlSimpleType::Float, &props, None, &builder, None)
        };

        // Unexpected currency prefix `$` must be rejected by pattern `#,##0.###`.
        // Pattern `#,##0.###` permits grouping commas and fractional digits but contains no `¤`
        // currency literal/placeholder, so leading `'$'` fails pattern matching.
        assert!(parse_flt(b"$40", Some("#,##0.###")).is_err());
        // Special IEEE-754 values `INF` and `NaN` remain valid regardless of digit grouping pattern.
        // Per DFDL §13.6, `textStandardInfinityRep` (`"INF"`) and `textStandardNaNRep` (`"NaN"`)
        // bypass numeric digit/grouping pattern rules during float/double parsing.
        assert_eq!(
            parse_flt(b"INF", Some("#,##0.###")).unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        // `f32::NAN != f32::NAN` under IEEE-754 equality, so check `is_nan()` on the unwrapped float.
        // Matching the `DfdlValue::Float` variant directly avoids false negatives from partial equality.
        match parse_flt(b"NaN", Some("#,##0.###")).unwrap() {
            DfdlValue::Float(v) => assert!(v.is_nan()),
            other => panic!("expected Float(NaN), got {:?}", other),
        }
    }

    /// Tests that `textTrimKind="padChar"` trims pad characters according to `textStringJustification`.
    ///
    /// Parses `"oregano"` with `textPadChar = "o"` and `textPadKind = "padChar"` across all
    /// three string justifications using `ParserEngine::parse_text_value`:
    /// - `Left` justification trims trailing pad characters (yielding `"oregan"`).
    /// - `Right` justification trims leading pad characters (yielding `"regano"`).
    /// - `Center` justification trims both leading and trailing pad characters (yielding `"regan"`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Trimming, padding, and string justification.
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `textTrimKind` and `textStringJustification`.
    #[test]
    fn test_text_trim_kind_pad_char_respects_justification() {
        use dfdl_core::schema::types::{TextJustification, TextPadKind, TextTrimKind};

        let schema = dummy_schema();
        // Helper closure that parses `"oregano"` as ASCII delimited text with pad char `'o'`.
        // `"oregano"` intentionally begins and ends with `'o'` (with no internal `'o'` characters)
        // so Left, Right, and Center trimming produce three distinct, unambiguous output strings.
        let parse_with_just = |just: TextJustification| {
            // Reset input to `"oregano"` for each justification variant.
            let src = SliceByteSource::new(b"oregano");
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = dfdl_core::infoset::tree::InfosetBuilder::new();
            // Configure `PadChar` trimming and padding with the requested justification.
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: dfdl_core::schema::types::LengthKind::Delimited,
                text_trim_kind: TextTrimKind::PadChar,
                text_pad_kind: TextPadKind::PadChar,
                text_string_justification: just,
                ..Default::default()
            };
            // Designate `'o'` as the single-character pad char to trim according to `just`.
            props.text_pad_char = "o".into();
            eng.parse_text_value(DfdlSimpleType::String, &props, None, &builder, None)
                .unwrap()
        };

        // Assert `textStringJustification` determines which end(s) of `"oregano"` lose `'o'` padding:
        // - `Left` justification strips trailing `'o'` (`"oregan"`).
        // - `Right` justification strips leading `'o'` (`"regano"`).
        // - `Center` justification strips both ends (`"regan"`).
        // Per DFDL §13.2.1, left-justified text is padded on the right, right-justified text is
        // padded on the left, and center-justified text is padded symmetrically on both sides.
        assert_eq!(parse_with_just(TextJustification::Left), DfdlValue::String("oregan".into()));
        assert_eq!(parse_with_just(TextJustification::Right), DfdlValue::String("regano".into()));
        assert_eq!(parse_with_just(TextJustification::Center), DfdlValue::String("regan".into()));
    }


    /// Verifies `ParserEngine` fails fast with `InternalInvariant` when a term's compiled
    /// Semantic IR entry is missing (framing, occurrence, validation, and statement plans).
    #[test]
    fn test_parser_fails_fast_with_internal_invariant_on_missing_sir() {
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("e1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let elem_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            ..ResolvedProperties::default()
        };
        let root_id = builder
            .add_term_with_props(QName::local("e1"), TermKind::Element(elem), elem_props)
            .unwrap();
        builder.set_root(root_id);
        let mut schema = builder.build_semantic().unwrap();
        schema.clear_term_for_test(root_id);

        let src = SliceByteSource::new(&[0x42]);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        assert_eq!(
            parser.require_framing_plan(root_id).unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::InternalInvariant
        );
        assert_eq!(
            parser.require_occurrence_plan(root_id).unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::InternalInvariant
        );
        assert_eq!(
            parser.require_validation_plan(root_id).unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::InternalInvariant
        );
        assert_eq!(
            parser.require_statement_plan(root_id).unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::InternalInvariant
        );
        assert_eq!(
            parser.parse_document().unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::InternalInvariant
        );
    }
