//! Wave PU24 and Wave PU36 regression tests for Domain 1 I/O, framing, layers, and length prefixes.
//!
//! This submodule exercises kernel-level `ParserEngine` and `UnparserEngine` round-trips
//! and error diagnostics constructed directly via `SchemaBuilder` IR primitives without
//! XML Schema front-end parsing. Each test case pins a targeted regression fix across
//! bit-level framing, Daffodil-compatible layer streams, prefixed length descriptors,
//! regex pattern scanning, bit-order/byte-order propagation, and expression scoping.
//!
//! # Architecture & Coverage
//!
//! - **`test_wave_pu24_domain1_io_and_framing` (PU-24)**:
//!   1. `LayerParseInput::InPlace` 0-based relative alignment inside `boundaryMark` and
//!      mid-byte exit byte-alignment symmetry in unbounded `stlOk1` layers.
//!   2. Odd-nibble (12-bit) `BinaryNumberRep::Bcd`, `Packed`, and `Ibm4690Packed`
//!      `prefixLengthType` parse/unparse round-trips.
//!   3. Over-64-bit (`128`-bit / `16`-byte) `xs:nonNegativeInteger` binary `prefixLengthType`
//!      round-trips in both `BigEndian` and `LittleEndian`.
//!   4. UTF-8 `lengthUnits="characters"` text `prefixLengthType` with multi-byte pad
//!      character `'°'` and `prefixIncludesPrefixLength="true"`.
//!   5. `LengthKind::Pattern` Mandatory Text Alignment (`MTA`) enforcement prior to peeking
//!      encoded bytes.
//!   6. `precheck_sequence_bit_order_boundaries` with byte-aligned `LeastSignificantBitFirst`
//!      transitions combined with a 4-bit `leadingSkip`.
//!   7. Suppression of dynamic `dfdl:byteOrder` expression evaluation for UTF-8 `xs:string`
//!      elements under both `Text` and inherited `Binary` representations.
//!   8. Inherently-MSBF 6-bit `EncodingKind::Icao` delimiter and prefix symmetry under
//!      outer `LeastSignificantBitFirst` / `LittleEndian` framing.
//! - **`test_wave_pu36_domain1_parser` (PU-36)**:
//!   1. `LengthKind::Pattern` adherence to `encodingErrorPolicy="error"` on invalid byte
//!      sequences vs. valid non-matching characters terminating zero-length matches.
//!   2. `evaluate_pattern_match` and `peek_first_pattern_char` enforcement of
//!      `required_bit_order()` and `SchemaDefinition` errors (`RSDE`) on unaligned `HexLsbf`.
//!   3. `read_prefix_length_desc` handling of `textNumberPattern` (e.g. `"L000;-L000"`),
//!      distinguishing parse mismatches from negative-length `SchemaDefinition` errors.
//!   4. Dynamic effective `dfdl:encoding` evaluation inside `enclosing_complex_elements`
//!      for `dfdl:contentLength(..., 'characters')`.
//!   5. Layer parse `BitReader` inheritance of dynamic `eff_byte_order` for
//!      `LayerParseInput::Transformed` (`identityTransformed`).
//!
//! # Key Invariants Verified
//!
//! - **Layer Stream Isolation**: `InPlace` layers align members relative to the layer
//!   origin and pad/skip trailing partial bits on mid-byte exit symmetrically across parse
//!   and unparse; `Transformed` layers inherit resolved dynamic `byteOrder`.
//! - **Bit-Order & Alignment Ordering**: `MTA` precedes pattern peeking; bit-order changes
//!   from `HexLsbf` or `Icao` are scoped to the term and restored on exit.
//! - **Prefix Descriptor Fidelity**: Sub-byte, odd-nibble BCD/packed, `>64`-bit binary,
//!   multi-byte padded UTF-8, and `textNumberPattern`-formatted prefixes obey spec units.
//!
//! # Test Matrix & Regression Origins
//!
//! | Case | Wave / Ticket | Subsystem Exercised | Core Invariant Pinned |
//! | :--- | :--- | :--- | :--- |
//! | 1a | PU-24 P0-1 | `LayerParseInput::InPlace` (`boundaryMark`) | Alignment modulo resets to 0 at layer start |
//! | 1b | PU-24 P0-1 | Unbounded `InPlace` (`stlOk1`) | Mid-byte layer exit skips/pads to byte boundary |
//! | 2 | PU-24 P0-2 | `PrefixLengthDescriptor` (BCD/Packed/IBM4690) | Odd-nibble 12-bit prefix round-trips cleanly |
//! | 3 | PU-24 P1-2 | 128-bit binary `prefixLengthType` | `>64`-bit prefix honors BE and LE byte orders |
//! | 4 | PU-24 P1-3 | UTF-8 character-unit text prefix | Multi-byte pad `'°'` counts chars, not bytes |
//! | 5 | PU-24 P1-4 | `LengthKind::Pattern` framing | `MTA` aligns before peeking encoded bytes |
//! | 6 | PU-24 P1-5 | `precheck_sequence_bit_order_boundaries` | Byte-aligned `LSBF` switch accounts for `leadingSkip` |
//! | 7 | PU-24 P1-6 | `xs:string` UTF-8 `byteOrder` elision | Dynamic `byteOrder` is never evaluated on UTF-8 strings |
//! | 8 | PU-24 P2-1 | `EncodingKind::Icao` under outer `LSBF` | 6-bit MSBF overrides `LSBF` across prefix & delimiters |
//! | 9 | PU-36 P1-1 | `LengthKind::Pattern` + `encodingErrorPolicy` | Invalid byte raises `Parse`; valid non-match stops cleanly |
//! | 10 | PU-36 P1-2 | `HexLsbf` pattern discriminator & assert | Scoped `bit_order` restores MSBF; misaligned triggers `RSDE` |
//! | 11 | PU-36 P1-3 | `read_prefix_length_desc` + `textNumberPattern` | `"L000;-L000"` validates literals and rejects negative lengths |
//! | 12 | PU-36 P1-4 | `enclosing_complex_elements` + `contentLength` | Dynamic `encoding` resolves before character-unit count |
//! | 13 | PU-36 P2-3 | `LayerParseInput::Transformed` sub-reader | Transformed layer reader inherits resolved `eff_byte_order` |
//!
//! # Wire Framing Summary (Selected Cases)
//!
//! ```text
//! PU24 #1a (boundaryMark): [a:0x01][layer start: b=0x02 | align2 pad=0x00 | c=0x0304][mark="//"]
//! PU24 #1b (stlOk1 5-bit): [in5: 5 MSBF bits 10101 | 3 exit-skip bits 000][after: 0xAA]
//! PU24 #2  (12b BCD pfx):  Parse [0x00 0x4 | 0xF (4b=15)] -> Unparse [0x00 0x8 | 0x0F (8b=15) | 0x0]
//! PU24 #4  (UTF-8 pad °):  "°°8" (3 chars, 5 bytes) + "hello" (5 chars, 5 bytes) = 8 total chars
//! PU24 #5  (Pattern MTA):  [flag: 3 bits 101 | 5 MTA bits 00000][payload: b"AB"]
//! PU24 #6  (LSBF + skip4): [byte0: 4 skip bits 0x0 | e1=0xA][byte1: e2=0xFF]
//! PU24 #8  (ICAO in LSBF): [1-char pfx][init "A"][content "BC"][term "Z"] = 5 * 6 = 30 MSBF bits
//! ```
//!
//! # Kernel IR & Engine Architecture Notes
//!
//! - `SchemaBuilder` compiles typed IR (`CompiledElement`, `CompiledSequence`,
//!   `CompiledChoice`, `ResolvedProperties`) directly into `SemanticSchema`, bypassing
//!   XML Schema text parsing so bit-level framing edge cases remain isolated.
//! - `ParserEngine` and `UnparserEngine` drive `BitReader` and `BitWriter` over
//!   in-memory `SliceByteSource` and `VecByteSink` buffers using explicit `BitOrder`
//!   (`MostSignificantBitFirst` / `LeastSignificantBitFirst`) and `ByteOrder`
//!   (`BigEndian` / `LittleEndian`).
//! - Dynamic DFDL expressions (`DfdlProp::expression`) and extension properties
//!   (`ColdExtProperties::layer`, `length_pattern`) exercise runtime evaluation paths
//!   against `InfosetDocument` and `VariableMap`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Assertions)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding and `encodingErrorPolicy`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, and `leadingSkip`)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Byte Order and Bit Order)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Text Alignment)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiators and Terminators)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Representation)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:contentLength`)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Daffodil Layer Framework)

// Permit test-ergonomic unwraps, indexing, and arithmetic inside kernel IR unit tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Import parent test module harness (`SchemaBuilder`, `ParserEngine`, `BitReader`, etc.).
use super::super::*;
// Keep `Box` in scope for `ColdExtProperties` and `PrefixLengthDescriptor` allocations.
#[allow(unused_imports)]
use alloc::boxed::Box;

/// Verifies Wave PU36 Domain 1 parser regressions across pattern length, bit order, prefixes, expressions, and layers.
///
/// Exercises five parser edge cases:
/// 1. `LengthKind::Pattern` honoring `encodingErrorPolicy="error"` on malformed initial
///    bytes while halting cleanly on valid non-matching characters or empty inputs.
/// 2. `evaluate_pattern_match` and `peek_first_pattern_char` enforcing `required_bit_order()`
///    for `EncodingKind::HexLsbf` and emitting `SchemaDefinition` (`RSDE`) when misaligned.
/// 3. `read_prefix_length_desc` applying `textNumberPattern` (`"L000;-L000"`) during
///    prefixed-length parsing and distinguishing parse failures from negative prefix values.
/// 4. Dynamic effective `dfdl:encoding` resolution in `enclosing_complex_elements` when
///    evaluating `dfdl:contentLength(.., 'characters')`.
/// 5. Dynamic `eff_byte_order` propagation into the sub-`BitReader` created for
///    `LayerParseInput::Transformed` (`identityTransformed`).
///
/// # Subtest Breakdown
///
/// - **Case 1 (P1-1)**: `LengthKind::Pattern` (`"[a-z]+"` and `"[a-z]*"`) under
///   `encodingErrorPolicy="error"` raises `DFDLErrorKind::Parse` on invalid start byte
///   `0xFF`, halts cleanly on valid non-matching `'9'` before `0xFF`, and accepts `b""`.
/// - **Case 2 (P1-2)**: `EncodingKind::HexLsbf` pattern discriminator `"AB"` decodes
///   `0xBA` in `LSBF` and restores `MSBF` on exit; misaligned `HexLsbf` pattern assertions
///   (`"A"`, `"."`) at bit offset `3` raise `DFDLErrorKind::SchemaDefinition` (`RSDE`).
/// - **Case 3 (P1-3)**: `textNumberPattern="L000;-L000"` on a 4-byte ASCII prefix parses
///   `"L005hello"` to `"hello"`, rejects `"X005hello"` as `Parse`, and rejects `"-L03hello"`
///   (`-3`) as `SchemaDefinition`.
/// - **Case 4 (P1-4)**: `enclosing_complex_elements` resolves dynamic `{ ../enc }`
///   (`"UTF-16BE"`) when evaluating `dfdl:contentLength(.., 'characters')` (`8B -> 4`).
/// - **Case 5 (P2-3)**: `LayerParseInput::Transformed` (`identityTransformed`) propagates
///   dynamic `eff_byte_order` (`"littleEndian"`) so `[0x34, 0x12]` parses as `0x1234`.
///
/// # Preconditions & Side Effects
///
/// - Case 5 invokes `dfdl_core::kernel::layer::init_test_layers()` so the mock
///   `identityTransformed` layer is registered in the global layer registry.
/// - All cases execute against in-memory `SliceByteSource` buffers with explicit
///   `BitOrder` and `ByteOrder` settings.
///
/// # Invariants & Error Semantics
///
/// - **Encoding Errors vs. Non-Match**: With `encodingErrorPolicy="error"`, an invalid
///   UTF-8 byte at the cursor raises `DFDLErrorKind::Parse`, whereas a valid non-matching
///   character (`'9'`) halts regex scanning cleanly so subsequent malformed bytes remain
///   for downstream binary fields.
/// - **Bit-Order Enforcement (`HexLsbf`)**: Pattern discriminators and assertions on
///   `HexLsbf` temporarily switch `BitReader::bit_order()` and restore it on exit; any
///   unaligned entry raises `DFDLErrorKind::SchemaDefinition` (`RSDE`).
/// - **Prefix Patterns & Dynamic Context**: `textNumberPattern` governs prefix parsing
///   (`Parse` on pattern mismatch, `SchemaDefinition` on negative lengths); dynamic
///   `encoding` and `byteOrder` expressions resolve against enclosing complex elements
///   and propagate into `dfdl:contentLength` and `Transformed` layer readers.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Assertions)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Bit Order and Byte Order)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberPattern`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc`)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdl:contentLength`)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Transformed Layer Framework)
#[allow(clippy::too_many_lines)]
#[test]
fn test_wave_pu36_domain1_parser() {
    // Import pattern-assertion, choice, prefix-length, and encoding types needed for PU-36 cases.
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::ElementState;
    use dfdl_hir::ir::CompiledChoice;
    use dfdl_sir::common::{CompiledAssert, PrefixLengthDescriptor};
    use dfdl_sir::types::{
        DfdlProp, FailureType, LengthKind, LengthUnits, Representation, TestKind,
    };

    // =========================================================================
    // 1. P1-1: lengthKind="pattern" respects encodingErrorPolicy="error" on non-match & 0-length match.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence>
    //   <xs:element name="p" type="xs:string" dfdl:lengthKind="pattern"
    //     dfdl:lengthPattern="[a-z]+|[a-z]*" dfdl:encoding="UTF-8" dfdl:encodingErrorPolicy="error"/>
    //   <xs:element name="tail" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>
    // </xs:sequence>
    // ```
    // Exercise both one-or-more (`[a-z]+`) and zero-or-more (`[a-z]*`) regex length patterns.
    for pat in ["[a-z]+", "[a-z]*"] {
        // Arrange: schema `root -> seq(p: String[UTF-8, pattern, encodingErrorPolicy=error], tail: 2B HexBinary)`.
        let mut sb = SchemaBuilder::new();
        // Enable strict UTF-8 decoding errors (`encoding_error_policy_error = true`).
        let mut props = ResolvedProperties {
            // Pattern-framed strings operate in text representation.
            representation: Representation::Text,
            // UTF-8 decoder validates multi-byte sequences strictly.
            encoding: EncodingKind::Utf8,
            // Treat invalid UTF-8 sequences encountered during character peeking as parse errors.
            encoding_error_policy_error: true,
            // Scan input bytes against `length_pattern` regex.
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        // Assign the iteration's regex pattern (`"[a-z]+"` or `"[a-z]*"`).
        props.ext_mut().length_pattern = Some(pat.into());
        // Pattern-framed text element `p`.
        let p_el = sb
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    // Element `p`: `xs:string` whose length is determined by `length_pattern`.
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach UTF-8 strict pattern properties.
                props,
            )
            .unwrap();
        // Following 2-byte binary `tail` proves `p` leaves unconsumed non-matching bytes in stream.
        let tail = sb
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    // Element `tail`: explicit 2-byte `xs:hexBinary` absorbing remaining raw bytes.
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary representation reads raw bytes without UTF-8 validation.
                    representation: Representation::Binary,
                    // Explicit 2-byte length.
                    length_kind: LengthKind::Explicit,
                    // Exactly 2 bytes to consume `[b'9', 0xFF]` after `p` matches 0 chars.
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Build sequential root schema `[p, tail]`.
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // `p` executes first, then `tail` consumes remaining 2 bytes.
                    members: alloc::vec![p_el, tail],
                }),
            )
            .unwrap();
        // Complex root element wrapping `seq`.
        let r = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Single root element `[1..1]`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Register root element and compile semantic schema.
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        // Act & Assert (malformed start byte): leading invalid UTF-8 byte `0xFF` must raise
        // `DFDLErrorKind::Parse` under `encodingErrorPolicy="error"`.
        let mut rd_bad = BitReader::new(
            // Byte `0xFF` is an invalid UTF-8 lead byte before `'a'`.
            SliceByteSource::new(&[0xFF, b'a']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // `ParserEngine` fails on decoding `0xFF` rather than treating it as a zero-length non-match.
        let err = ParserEngine::new(&sch, &mut rd_bad)
            .parse_document()
            .unwrap_err();
        // Verify error classification is `Parse` (`encodingErrorPolicy="error"`).
        assert_eq!(err.kind, DFDLErrorKind::Parse);

        // Valid char '9' followed by malformed byte should not falsely fail non-match.
        // Act & Assert (valid non-matching start char): pattern scanning stops at `'9'` before
        // touching `0xFF`, so `p == ""` and `tail` (2B HexBinary) consumes `[b'9', 0xFF]`.
        let mut rd_ok = BitReader::new(
            // Byte 0 `'9'` is valid UTF-8 and does not match `[a-z]+`; byte 1 `0xFF` belongs to `tail`.
            SliceByteSource::new(&[b'9', 0xFF]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse succeeds because pattern scanner stops immediately upon seeing `'9'`.
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok)
            .parse_document()
            .unwrap();
        let root_ok = doc_ok.root.unwrap();
        // Extract child 0 (`p`) from `root` and confirm empty string `""`.
        let dfdl_core::infoset::tree::InfosetNode::Element(p_node) = &root_ok.children[0];
        // Confirm `p` resolved to empty string `""` while leaving `[b'9', 0xFF]` for `tail`.
        assert_eq!(
            p_node.state,
            ElementState::Value(DfdlValue::String(String::new()))
        );
    }
    // Verify `[a-z]*` on an empty bitstream (`b""`) yields a clean zero-length match (`""`).
    {
        // Arrange: single root `xs:string` with `lengthKind="pattern"`, `lengthPattern="[a-z]*"`.
        let mut sb = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            // Strict UTF-8 error policy remains enabled even on empty input.
            encoding_error_policy_error: true,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        // Assign zero-or-more pattern `[a-z]*` via `ColdExtProperties`.
        props.ext_mut().length_pattern = Some("[a-z]*".into());
        // Root element `root` (`xs:string`).
        let r = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(r);
        let sch = sb.build_semantic().unwrap();
        // Act & Assert: empty input `b""` matches `[a-z]*` with 0 characters without EOF error.
        let mut rd_empty = BitReader::new(
            // Zero-byte source triggers immediate EOF during pattern scan.
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Empty input produces `""` for `[a-z]*`.
        let doc_empty = ParserEngine::new(&sch, &mut rd_empty)
            .parse_document()
            .unwrap();
        assert_eq!(
            doc_empty.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::new()))
        );
    }

    // =========================================================================
    // 2. P1-2: evaluate_pattern_match & peek_first_pattern_char enforce required_bit_order() & RSDE.
    // =========================================================================
    // DFDL schema equivalents:
    // ```text
    // (2a) <xs:choice><xs:element name="b1" dfdl:encoding="X-DFDL-HEX-LSBF">
    //        <dfdl:discriminator testKind="pattern">AB</dfdl:discriminator></xs:element>
    //      <xs:element name="b2" .../></xs:choice>
    // (2b) <xs:sequence><xs:element name="pre" length="3" lengthUnits="bits"/>
    //        <xs:element name="aft" dfdl:encoding="X-DFDL-HEX-LSBF">
    //          <dfdl:assert testKind="pattern">A|.</dfdl:assert></xs:element></xs:sequence>
    // ```
    // Part 2a: `Choice(b1, b2)` where `b1` uses `TestKind::Pattern` `"AB"` with `EncodingKind::HexLsbf`.
    {
        // Arrange: build `root[HexLsbf] -> ch(b1[discriminator="AB"], b2)`.
        let mut sb = SchemaBuilder::new();
        // `b1`: pattern discriminator `"AB"` decodes `0xBA` least-significant nibble first (`A`, then `B`).
        let b1 = sb
            .add_term_with_props(
                QName::local("b1"),
                TermKind::Element(CompiledElement {
                    // Choice branch 1: selected when `HexLsbf` pattern discriminator `"AB"` matches.
                    name: QName::local("b1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required branch element `[1..1]`, non-nillable.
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
                    // `HexLsbf` requires `LeastSignificantBitFirst` bit order during pattern decoding.
                    encoding: EncodingKind::HexLsbf,
                    // Pattern discriminator `"AB"` peeks nibble-swapped hex digits of `0xBA`.
                    discriminator: Some("AB".into()),
                    discriminator_test_kind: TestKind::Pattern,
                    ..Default::default()
                },
            )
            .unwrap();
        // `b2`: fallback choice branch if `b1` pattern discriminator fails.
        let b2 = sb
            .add_term_with_props(
                QName::local("b2"),
                TermKind::Element(CompiledElement {
                    // Fallback branch `b2` would be taken only if `b1`'s discriminator failed.
                    name: QName::local("b2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required branch element `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Standard 8-bit binary fallback properties for branch `b2`.
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    // Fixed 8-bit length matching `UnsignedByte`.
                    length: Some(8),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        // Choice group `[b1, b2]` wrapped by `root`.
        let ch = sb
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    // Ordered choice alternatives evaluated in declaration order.
                    branches: alloc::vec![b1, b2],
                }),
            )
            .unwrap();
        // Root element inherits `EncodingKind::HexLsbf` while the outer `BitReader` begins in MSBF.
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type wraps the `Choice` group `ch`.
                    type_ir: CompiledType::Complex(ch),
                    // Single root element `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // `HexLsbf` requires LSBF bit order when reading hex nibbles.
                    encoding: EncodingKind::HexLsbf,
                    ..Default::default()
                },
            )
            .unwrap();
        // Compile semantic schema for `HexLsbf` discriminator test.
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Input `0xBA` decodes in `HexLsbf` as `"AB"`, selecting branch `b1`.
        let mut rd = BitReader::new(
            // Start reader in `MostSignificantBitFirst` so `HexLsbf` must switch bit order temporarily.
            SliceByteSource::new(&[0xBA]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse choice and verify `b1` was selected via `HexLsbf` pattern `"AB"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let root_el = doc.root.unwrap();
        // Confirm branch `b1` appears as child 0 of `root`.
        match &root_el.children[0] {
            // Destructure child element and verify its local name is `"b1"`.
            dfdl_core::infoset::tree::InfosetNode::Element(el) => {
                assert_eq!(el.name.local_name, "b1")
            }
        }
        // Assert `BitReader` bit order is restored to `MostSignificantBitFirst` after `HexLsbf` exits.
        assert_eq!(rd.bit_order(), BitOrder::MostSignificantBitFirst);
    }
    // Part 2b: Misaligned `HexLsbf` pattern assertions (`"A"` and `"."`) trigger `SchemaDefinition` (`RSDE`).
    {
        // Test both explicit literal `"A"` and wildcard `"."` (exercising `peek_first_pattern_char`).
        for pat in ["A", "."] {
            // Arrange: sequence `[pre: 3-bit u8, aft: 8-bit u8 with HexLsbf pattern assert]`.
            let mut sb = SchemaBuilder::new();
            // `pre`: 3-bit scalar leaves the bitstream unaligned (at bit offset 3, not byte-aligned).
            let pre = sb
                .add_term_with_props(
                    QName::local("pre"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("pre"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Binary 3-bit field preceding `aft`.
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        // Consuming 3 bits shifts cursor to bit offset 3 (mid-byte).
                        length: Some(3),
                        length_units: LengthUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            // `aft`: `HexLsbf` requires LSBF bit order at a byte boundary; mid-byte entry must emit RSDE.
            let aft = sb
                .add_term_with_props(
                    QName::local("aft"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("aft"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        // 8-bit binary element payload.
                        length: Some(8),
                        length_units: LengthUnits::Bits,
                        // Entering `HexLsbf` at bit offset 3 violates `required_bit_order()` byte-boundary precondition.
                        encoding: EncodingKind::HexLsbf,
                        asserts: alloc::vec![CompiledAssert {
                            // Pattern assertion triggers `evaluate_pattern_match` / `peek_first_pattern_char`.
                            test_kind: TestKind::Pattern,
                            // Current iteration's pattern (`"A"` or `"."`).
                            test_expr: pat.into(),
                            test_ast: None,
                            compiled_regex: None,
                            // Even with `ProcessingError`, unaligned `HexLsbf` must fail with `SchemaDefinition`.
                            failure_type: FailureType::ProcessingError,
                            message: None,
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
            // Assemble sequence `[pre, aft]` so `aft` enters at bit offset 3 (unaligned).
            let seq = sb
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Sequential execution forces `aft` to evaluate its pattern assert at bit 3.
                        members: alloc::vec![pre, aft],
                    }),
                )
                .unwrap();
            // Root complex element wrapping `seq`.
            let root = sb
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        // Single root element `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile semantic schema for misaligned `HexLsbf` assertion check.
            sb.set_root(root);
            let sch = sb.build_semantic().unwrap();
            // Act: parse 2-byte stream `[0xAB, 0xCD]`; `pre` consumes 3 bits, leaving `aft` misaligned.
            let mut rd = BitReader::new(
                // Two-byte stream providing enough bits for `pre` (3b) and `aft` (8b).
                SliceByteSource::new(&[0xAB, 0xCD]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Assert: `DFDLErrorKind::SchemaDefinition` (`RSDE`) rather than silently misreading nibbles mid-byte.
            let err = ParserEngine::new(&sch, &mut rd)
                .parse_document()
                .unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }
    }

    // =========================================================================
    // 3. P1-3: read_prefix_length_desc honors desc.text_number_pattern on parse.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:element name="root" type="xs:string" dfdl:encoding="ASCII"
    //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="tns:l000"/>
    // <!-- tns:l000: xs:int, representation="text", length="4" bytes, textNumberPattern="L000;-L000" -->
    // ```
    {
        // Arrange: configure 4-byte ASCII text prefix with custom pattern `"L000;-L000"`.
        // The `"L"` literal prefix must match on parse, and `-` subpattern yields negative length -> RSDE.
        let mut sb = SchemaBuilder::new();
        let pfx_l000 = PrefixLengthDescriptor {
            // Descriptive type name used in diagnostics.
            name: "l000".into(),
            // Textual numeric prefix parsed according to `text_number_pattern`.
            representation: Representation::Text,
            // Prefix occupies 4 ASCII bytes (`"L005"`, `"X005"`, or `"-L03"`).
            length: Some(4),
            // Measure prefix length in bytes (`4` ASCII characters).
            length_units: LengthUnits::Bytes,
            // Decode prefix characters as 7-bit ASCII.
            encoding: Some(EncodingKind::Ascii),
            // ICU-style positive/negative prefix pattern requiring leading `'L'`.
            text_number_pattern: Some("L000;-L000".into()),
            ..Default::default()
        };
        // Root `xs:string` element framed by `pfx_l000`.
        let el = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation for the payload string `"hello"`.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    // Prefixed length delegates length extraction to `pfx_l000`.
                    length_kind: LengthKind::Prefixed,
                    // Prefixed payload `"hello"` is measured in ASCII bytes (`5`).
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_l000)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Compile semantic schema for `textNumberPattern` prefix test.
        sb.set_root(el);
        let sch = sb.build_semantic().unwrap();

        // Act & Assert (valid prefix): `"L005"` parses length `5` and payload `"hello"`.
        let mut rd_ok = BitReader::new(
            // `"L005"` matches `"L000"` -> value `5`; remaining 5 bytes are `"hello"`.
            SliceByteSource::new(b"L005hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse document and assert `"hello"` is extracted.
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok)
            .parse_document()
            .unwrap();
        // Confirm 5-byte payload `"hello"` was read after 4-byte prefix `"L005"`.
        assert_eq!(
            doc_ok.root.unwrap().state,
            ElementState::Value(DfdlValue::String("hello".into()))
        );

        // Act & Assert (prefix pattern mismatch): `"X005"` violates `"L000"` literal and raises `DFDLErrorKind::Parse`.
        let mut rd_bad = BitReader::new(
            // `'X'` fails the `'L'` literal prefix expectation of `"L000;-L000"`.
            SliceByteSource::new(b"X005hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert error kind is `Parse` (data does not conform to pattern).
        assert_eq!(
            // Verify mismatched prefix literal fails with `Parse`, not `SchemaDefinition`.
            ParserEngine::new(&sch, &mut rd_bad)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );

        // Act & Assert (negative prefix value): `"-L03"` (`-3`) matches `"-L000"` subpattern
        // and then fails the negative prefix length `DFDLErrorKind::SchemaDefinition` guard.
        let mut rd_neg = BitReader::new(
            // `"-L03"` matches the negative subpattern `"-L000"`, yielding `-3` which is invalid as a length.
            SliceByteSource::new(b"-L03hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Assert error kind is `SchemaDefinition` (`RSDE`) for negative prefix length.
        assert_eq!(
            // Verify negative decoded prefix length `-3` triggers `SchemaDefinition`.
            ParserEngine::new(&sch, &mut rd_neg)
                .parse_document()
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // =========================================================================
    // 4. P1-4: enclosing_complex_elements uses dynamic effective encoding for contentLength(..., 'characters').
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence>
    //   <xs:element name="enc" type="xs:string" dfdl:length="8" dfdl:encoding="ASCII"/>
    //   <xs:element name="body" dfdl:encoding="{ ../enc }" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:u8">
    //     <xs:complexType><xs:sequence>
    //       <xs:element name="payload" type="xs:string" dfdl:encoding="UTF-16BE" dfdl:length="8"/>
    //       <xs:element name="ch_len" type="xs:long" dfdl:inputValueCalc="{ dfdl:contentLength(.., 'characters') }"/>
    //     </xs:sequence></xs:complexType>
    //   </xs:element>
    // </xs:sequence>
    // ```
    {
        // Arrange: schema `root -> rseq(enc: 8B ASCII string, body[encoding="{ ../enc }", 1B u8 prefix](bseq(payload, ch_len)))`.
        let mut sb = SchemaBuilder::new();
        // `enc`: 8-byte ASCII encoding name (`"UTF-16BE"`).
        let enc = sb
            .add_term_with_props(
                QName::local("enc"),
                TermKind::Element(CompiledElement {
                    // Sibling element supplying dynamic encoding name for `body`.
                    name: QName::local("enc"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Textual ASCII representation for the 8-byte encoding identifier.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    // `"UTF-16BE"` is exactly 8 ASCII bytes.
                    length: Some(8),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `payload`: 8 bytes of UTF-16BE (`"ABCD"`, 4 characters).
        let payload = sb
            .add_term_with_props(
                QName::local("payload"),
                TermKind::Element(CompiledElement {
                    // Explicit 8-byte UTF-16BE child inside `body`.
                    name: QName::local("payload"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation decoded as 16-bit big-endian Unicode.
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    // 8 bytes = 4 UTF-16BE code units (`"ABCD"`).
                    length: Some(8),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `ch_len`: `dfdl:inputValueCalc="{ dfdl:contentLength(.., 'characters') }"` queries enclosing `body` in characters.
        let ch_len_expr = "{ dfdl:contentLength(.., 'characters') }";
        let ch_len = sb
            .add_term_with_props(
                QName::local("ch_len"),
                TermKind::Element(CompiledElement {
                    // Computed `xs:long` element; consumes 0 bitstream bits.
                    name: QName::local("ch_len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Long),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Evaluates `dfdl:contentLength(.., 'characters')` using `body`'s effective encoding.
                    input_value_calc_prop: Some(DfdlProp::expression(
                        ch_len_expr,
                        dfdl_core::expr::parse_expr(ch_len_expr).unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // Body sequence `[payload, ch_len]` inside complex element `body`.
        let bseq = sb
            .add_term(
                QName::local("bseq"),
                TermKind::Sequence(CompiledSequence {
                    // `payload` parses 8 bytes before `ch_len` inspects enclosing `body`'s content length.
                    members: alloc::vec![payload, ch_len],
                }),
            )
            .unwrap();
        // 1-byte unsigned prefix length descriptor for `body` (`8` bytes).
        let pfx_u8 = PrefixLengthDescriptor {
            name: "u8".into(),
            // 1-byte unsigned binary integer prefix.
            representation: Representation::Binary,
            // Single-byte prefix reads value `8`.
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // `body` declares dynamic `encoding="{ ../enc }"` (static fallback `Utf8`, resolved at runtime to `Utf16Be`).
        let enc_expr_str = "{ ../enc }";
        let body = sb
            .add_term_with_props(
                QName::local("body"),
                TermKind::Element(CompiledElement {
                    // Complex element `body` framed by 1-byte length prefix (`8` bytes).
                    name: QName::local("body"),
                    type_ir: CompiledType::Complex(bseq),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Static property is `Utf8` (1B/char); runtime expression overrides it to `UTF-16BE` (2B/char).
                    encoding: EncodingKind::Utf8,
                    // Dynamic encoding expression evaluated against `body`'s parent (`root`).
                    encoding_prop: DfdlProp::expression(
                        enc_expr_str,
                        dfdl_core::expr::parse_expr(enc_expr_str).unwrap(),
                    ),
                    // Content length of `body` is bounded by `pfx_u8` (`8` bytes).
                    length_kind: LengthKind::Prefixed,
                    // `body` content length is prefixed in bytes (`8`), then converted to characters via `UTF-16BE`.
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(pfx_u8)),
                    ..Default::default()
                },
            )
            .unwrap();
        // Root sequence `[enc, body]`.
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // `enc` executes before `body` so `../enc` resolves to `"UTF-16BE"`.
                    members: alloc::vec![enc, body],
                }),
            )
            .unwrap();
        // Root complex element wrapping `rseq`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    // Single root element `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic schema for dynamic `enclosing_complex_elements` encoding test.
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Wire: `"UTF-16BE"` (8B) + prefix `8` (1B) + UTF-16BE `"ABCD"` (8B).
        let mut bytes = Vec::new();
        // Bytes 0..8: encoding selector string `"UTF-16BE"`.
        bytes.extend_from_slice(b"UTF-16BE");
        // Byte 8: 1-byte unsigned prefix length `8` for `body`.
        bytes.push(8);
        // Bytes 9..17: 4 UTF-16BE characters `"ABCD"`.
        bytes.extend_from_slice(&[0x00, b'A', 0x00, b'B', 0x00, b'C', 0x00, b'D']);
        let mut rd = BitReader::new(
            // Stream the 17-byte payload in MSBF/BigEndian order.
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: `ch_len` must use `body`'s effective `UTF-16BE` encoding (8 bytes / 2 B/char = 4), not static `UTF-8` (8).
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Extract `body` (child 1 of `root`) and assert `ch_len` (child 1 of `body`) == `4`.
        let body_el = match &doc.root.unwrap().children[1] {
            // Clone `body` element so we can inspect its computed child `ch_len`.
            dfdl_core::infoset::tree::InfosetNode::Element(e) => e.clone(),
        };
        // Verify computed `ch_len` equals 4 characters rather than 8 UTF-8 bytes.
        match &body_el.children[1] {
            dfdl_core::infoset::tree::InfosetNode::Element(e) => {
                // Assert `dfdl:contentLength(.., 'characters')` returned `4`.
                assert_eq!(e.state, ElementState::Value(DfdlValue::Long(4)));
            }
        }
    }

    // =========================================================================
    // 5. P2-3: Layer parse BitReader uses eff_byte_order for Transformed layer.
    // =========================================================================
    // DFDL schema equivalent:
    // ```text
    // <xs:sequence>
    //   <xs:element name="bo_flag" type="xs:string" dfdl:length="12" dfdl:encoding="ASCII"/>
    //   <xs:sequence dfdlx:layer="identityTransformed" dfdl:byteOrder="{ ../bo_flag }">
    //     <xs:element name="val" type="xs:unsignedShort" dfdl:byteOrder="{ ../bo_flag }" dfdl:length="2"/>
    //   </xs:sequence>
    // </xs:sequence>
    // ```
    {
        // Arrange: register a local identity-transform layer so `LayerParseInput::Transformed` is exercised.
        struct IdentityTransformedLayer;
        impl dfdl_core::kernel::layer::Layer for IdentityTransformedLayer {
            fn name(&self) -> &'static str {
                "identityTransformed"
            }
            fn parse_wrap(
                &self,
                raw_bytes: &[u8],
                _ctx: &mut dfdl_core::kernel::layer::LayerParseContext<'_>,
            ) -> dfdl_core::error::DFDLResult<dfdl_core::kernel::layer::LayerParseInput> {
                Ok(dfdl_core::kernel::layer::LayerParseInput::Transformed {
                    data: raw_bytes.to_vec(),
                    orig_byte_offsets: None,
                    orig_consumed_bytes: Some(raw_bytes.len()),
                    data_bit_limit: None,
                })
            }
            fn unparse_transform(
                &self,
                _buffer: &mut alloc::vec::Vec<u8>,
                _ctx: &mut dfdl_core::kernel::layer::LayerUnparseContext<'_>,
            ) -> dfdl_core::error::DFDLResult<()> {
                Ok(())
            }
        }
        let mut layer_reg = dfdl_core::kernel::layer::LayerRegistry::new();
        layer_reg.register(alloc::sync::Arc::new(IdentityTransformedLayer));
        let mut sb = SchemaBuilder::new();
        // `bo_flag`: 12-byte ASCII string `"littleEndian"` driving dynamic `byteOrder`.
        let bo_flag = sb
            .add_term_with_props(
                QName::local("bo_flag"),
                TermKind::Element(CompiledElement {
                    // Sibling element providing dynamic `byteOrder` string `"littleEndian"`.
                    name: QName::local("bo_flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Textual ASCII representation for the 12-byte byte-order flag.
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    // `"littleEndian"` is 12 ASCII bytes.
                    length: Some(12),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Dynamic `byteOrder` expression `{ ../bo_flag }` evaluated on both `lseq` and inner `val`.
        let bo_raw = "{ ../bo_flag }";
        let bo_expr = DfdlProp::expression(bo_raw, dfdl_core::expr::parse_expr(bo_raw).unwrap());
        // `val`: 2-byte unsigned short inside the transformed layer (`0x34, 0x12` -> `0x1234` in LE).
        let val = sb
            .add_term_with_props(
                QName::local("val"),
                TermKind::Element(CompiledElement {
                    // Inner 16-bit scalar decoded using the transformed layer sub-reader's byte order.
                    name: QName::local("val"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Binary 2-byte unsigned integer whose endianness comes from `{ ../bo_flag }`.
                    representation: Representation::Binary,
                    // Static `byte_order` is `BigEndian`, overridden by `bo_expr` (`{ ../bo_flag }`).
                    byte_order: ByteOrder::BigEndian,
                    byte_order_prop: bo_expr.clone(),
                    length_kind: LengthKind::Explicit,
                    // Fixed 2-byte `UnsignedShort` payload.
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // Layered sequence `lseq` carries static `BigEndian` fallback overridden by `{ ../bo_flag }`.
        let mut lseq_props = ResolvedProperties {
            // Static fallback `BigEndian` must be superseded by `eff_byte_order` (`LittleEndian`).
            byte_order: ByteOrder::BigEndian,
            // Layer itself evaluates `byte_order_prop` before spawning the transformed sub-reader.
            byte_order_prop: bo_expr,
            ..Default::default()
        };
        // `identityTransformed` returns `LayerParseInput::Transformed`, creating a fresh sub-`BitReader`.
        lseq_props.ext_mut().layer = Some("identityTransformed".into());
        let lseq = sb
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    // Single member `val` reads from the transformed buffer.
                    members: alloc::vec![val],
                }),
                // Attach `identityTransformed` layer and dynamic `byteOrder` to `lseq`.
                lseq_props,
            )
            .unwrap();
        // Root sequence `[bo_flag, lseq]`.
        let rseq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // `bo_flag` must be parsed first so `{ ../bo_flag }` resolves at `lseq` entry.
                    members: alloc::vec![bo_flag, lseq],
                }),
            )
            .unwrap();
        // Root complex element wrapping `rseq`.
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq),
                    // Single root element `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic schema for `Transformed` layer `eff_byte_order` propagation.
        sb.set_root(root);
        let sch = sb.build_semantic().unwrap();
        // Arrange wire input: `"littleEndian"` + `[0x34, 0x12]`; outer `BitReader` is `BigEndian`,
        // so the transformed sub-reader must be initialized with `eff_byte_order = LittleEndian`.
        let mut input = b"littleEndian".to_vec();
        // Append little-endian bytes for `0x1234` (`0x34` LSB, `0x12` MSB).
        input.extend_from_slice(&[0x34, 0x12]);
        let mut rd = BitReader::new(
            SliceByteSource::new(&input),
            BitOrder::MostSignificantBitFirst,
            // Outer reader is BigEndian; layer sub-reader must adopt `LittleEndian`.
            ByteOrder::BigEndian,
        );
        // Act & Assert: `val` decodes `[0x34, 0x12]` as little-endian `0x1234` (not BE `0x3412`).
        let doc = ParserEngine::new(&sch, &mut rd)
            .with_layer_registry(&layer_reg)
            .parse_document()
            .unwrap();
        // Child 1 of `root` is `val` (layer sequence `lseq` flattens its member into `root.children`).
        match &doc.root.unwrap().children[1] {
            dfdl_core::infoset::tree::InfosetNode::Element(e) => {
                // Assert `0x34, 0x12` was read in little-endian order (`0x1234`).
                assert_eq!(
                    e.state,
                    ElementState::Value(DfdlValue::UnsignedShort(0x1234))
                );
            }
        }
    }
}
