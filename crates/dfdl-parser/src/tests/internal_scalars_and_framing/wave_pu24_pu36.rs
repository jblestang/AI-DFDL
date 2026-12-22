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

    /// Verifies Wave PU24 Domain 1 I/O, framing, layer alignment, and prefix-length parity.
    ///
    /// Executes eight focused parser/unparser scenarios covering `InPlace` layer framing,
    /// odd-nibble packed prefixes, 128-bit binary prefixes, multi-byte UTF-8 padded text
    /// prefixes, `LengthKind::Pattern` Mandatory Text Alignment (`MTA`), `LSBF` +
    /// `leadingSkip` sequence prechecks, dynamic `byteOrder` elision on UTF-8 strings,
    /// and 6-bit `Icao` framing inside an outer `LSBF` bitstream.
    ///
    /// # Subtest Breakdown
    ///
    /// - **Case 1 (P0-1)**: Verifies `InPlace` layer alignment isolation (`boundaryMark`) and
    ///   mid-byte byte-boundary alignment on exit (`stlOk1`).
    /// - **Case 2 (P0-2)**: Verifies 12-bit (3-nibble) `Bcd`, `Packed`, and `Ibm4690Packed`
    ///   `prefixLengthType` parse (`4`-bit payload) and unparse (`8`-bit payload) symmetry.
    /// - **Case 3 (P1-2)**: Verifies `16`-byte (`128`-bit) `xs:nonNegativeInteger` binary
    ///   prefixes in both `BigEndian` and `LittleEndian`.
    /// - **Case 4 (P1-3)**: Verifies UTF-8 character-unit text prefixes padded with `'°'`
    ///   (`2` UTF-8 bytes per `'°'`) and `prefix_includes_prefix_length = true`.
    /// - **Case 5 (P1-4)**: Verifies `LengthKind::Pattern` performs `MTA` (`Iso8859_1` `8`-bit)
    ///   after a `3`-bit binary element before peeking `[A-Z]+`.
    /// - **Case 6 (P1-5)**: Verifies `precheck_sequence_bit_order_boundaries` accepts an
    ///   ordered `LSBF` sequence whose first element has `leadingSkip = 4` + `length = 4`.
    /// - **Case 7 (P1-6)**: Verifies UTF-8 `xs:string` skips dynamic `{ $unsetVar }` `byteOrder`
    ///   evaluation under both `Text` and inherited `Binary` representations.
    /// - **Case 8 (P2-1)**: Verifies `EncodingKind::Icao` overrides outer `LSBF`/`LittleEndian`
    ///   to `MSBF` across prefix, initiator `"A"`, value `"BC"`, and terminator `"Z"`.
    ///
    /// # Preconditions & Side Effects
    ///
    /// - Calls `dfdl_core::kernel::layer::init_test_layers()` to register the mock Daffodil STL
    ///   and delimiter layers (`boundaryMark`, `stlOk1`) once for the process.
    /// - Operates purely on in-memory `SliceByteSource` / `VecByteSink` buffers with zero
    ///   filesystem or network I/O.
    ///
    /// # Wire Framing & Invariants
    ///
    /// - **Layer Alignment Isolation (P0-1)**: `LayerParseInput::InPlace` resets alignment
    ///   modulo to the layer entry byte (0-based relative offset) rather than the outer
    ///   bitstream offset, and an unbounded `stlOk1` layer that finishes mid-byte skips to
    ///   the next byte boundary symmetrically on parse and unparse.
    /// - **Prefix Descriptors (P0-2, P1-2, P1-3)**: Supports odd-nibble 12-bit BCD, Packed,
    ///   and IBM4690Packed prefixes; 128-bit (`16`-byte) big- and little-endian integer
    ///   prefixes; and UTF-8 character-unit text prefixes padded with multi-byte `'°'`.
    /// - **Pattern & Bit-Order Rules (P1-4, P1-5, P1-6, P2-1)**: `MTA` aligns before peeking
    ///   pattern bytes; `precheck_sequence_bit_order_boundaries` accepts byte-aligned `LSBF`
    ///   switches with `leadingSkip`; UTF-8 `xs:string` skips dynamic `byteOrder`; `Icao`
    ///   forces `MSBF` across prefix, initiator, value, and terminator under outer `LSBF`.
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
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `leadingSkip`)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Bit Order and Byte Order)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Mandatory Text Alignment)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (BCD, Packed, and IBM4690Packed)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`boundaryMark` and `stlOk1` layers)
    #[test]
    fn test_wave_pu24_domain1_io_and_framing() {
        // Bring in encoding, infoset, I/O sink/writer, unparser, and IR property types.
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
        use dfdl_core::infoset::ElementState;
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::BitWriter;
        use dfdl_unparser::UnparserEngine;
        use dfdl_core::schema::common::{PrefixLengthDescriptor};
        use dfdl_core::schema::types::{AlignmentKind, AlignmentUnits, BinaryNumberRep, DfdlProp, LengthUnits, SequenceKind, TextJustification, TextPadKind};
        use dfdl_hir::ir::{ColdExtProperties};

        /// Extracts the `ElementState` of the `i`-th child element of `n`.
        ///
        /// # Arguments
        ///
        /// - `n`: Parent complex `InfosetElement` whose children are inspected.
        /// - `i`: 0-based index into `n.children` (caller ensures `i < n.children.len()`).
        ///
        /// # Returns
        ///
        /// Reference to the child element's parsed `ElementState` value or nil/empty marker.
        fn child_val(n: &InfosetElement, i: usize) -> &ElementState {
            // Destructure the sole `InfosetNode::Element` variant to expose its state.
            match &n.children[i] {
                InfosetNode::Element(el) => &el.state,
            }
        }

        // =========================================================================
        // 1. P0-1: LayerParseInput::InPlace 0-based alignment + mid-byte exit symmetry.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="root"><xs:complexType><xs:sequence>
        //   <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
        //   <xs:sequence dfdlx:layer="boundaryMark">
        //     <xs:element name="b" type="xs:unsignedByte" dfdl:length="1"/>
        //     <xs:element name="c" type="xs:unsignedShort" dfdl:length="2" dfdl:alignment="2"/>
        //   </xs:sequence>
        // </xs:sequence></xs:complexType></xs:element>
        // ```
        // Register the mock Daffodil test layers (`boundaryMark`, `stlOk1`, etc.) globally.
        dfdl_core::kernel::layer::init_test_layers();
        // Shared 1-byte unsigned binary scalar properties with 1-byte automatic alignment.
        let p_bin_u8 = ResolvedProperties {
            // Binary representation reads raw bytes without character decoding.
            representation: Representation::Binary,
            // Fixed explicit length in bytes (`1` byte).
            length_kind: LengthKind::Explicit,
            // Exact width of `xs:unsignedByte`.
            length: Some(1),
            // Explicit length measured in bytes.
            length_units: LengthUnits::Bytes,
            // 1-byte automatic alignment imposes no inter-byte padding.
            alignment: 1,
            // Alignment unit is bytes (`1`-byte boundary).
            alignment_units: AlignmentUnits::Bytes,
            // Automatic alignment enforces the type's implicit alignment.
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        // 2-byte unsigned binary scalar properties requiring 2-byte automatic alignment.
        let p_bin_u16_align2 = ResolvedProperties {
            // Binary representation for 16-bit big-endian unsigned integer.
            representation: Representation::Binary,
            // Fixed explicit length (`2` bytes = 16 bits).
            length_kind: LengthKind::Explicit,
            // Fixed 2-byte explicit length (`UnsignedShort`).
            length: Some(2),
            // Measure explicit length in bytes.
            length_units: LengthUnits::Bytes,
            // 2-byte alignment must be computed relative to the `InPlace` layer's byte 0.
            alignment: 2,
            // Measure alignment modulo in bytes.
            alignment_units: AlignmentUnits::Bytes,
            // Automatic alignment enforces the type's 2-byte alignment requirement.
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        // Construct schema: `root -> rseq(a: u8, lseq[layer="boundaryMark"](b: u8, c: u16 align 2B))`.
        let mut b_p01 = SchemaBuilder::new();
        // Bind `boundaryMark = "//"` so the layer frames everything up to `b"//"`.
        b_p01.define_variable(
            // Variable QName matching the Daffodil `boundaryMark` layer parameter.
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String(String::from("//"))),
        );
        // Layer child `b`: consumes byte offset 0 inside the layer (stream byte offset 1).
        let b_id = b_p01
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    // Element `b`: 8-bit unsigned scalar inside `lseq`.
                    name: QName::local("b"),
                    // Simple unsigned 8-bit integer (`xs:unsignedByte`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Apply `1`-byte explicit binary properties.
                p_bin_u8.clone(),
            )
            .unwrap();
        // Layer child `c`: requires 2-byte alignment relative to layer origin (skips 1 pad byte).
        let c_id = b_p01
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    // Element `c`: 16-bit unsigned scalar aligned to 2 bytes inside `lseq`.
                    name: QName::local("c"),
                    // Simple unsigned 16-bit integer (`xs:unsignedShort`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    // Required scalar occurrence `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Apply `2`-byte explicit, `2`-byte aligned binary properties.
                p_bin_u16_align2,
            )
            .unwrap();
        // Configure `dfdlx:layer="boundaryMark"` on the inner sequence `lseq`.
        let layer_seq_props = ResolvedProperties {
            // Store layer extension property in `ColdExtProperties`.
            ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                // `boundaryMark` returns `LayerParseInput::InPlace`, anchoring alignment at byte 0 of the layer slice.
                layer: Some(String::from("boundaryMark")),
                ..Default::default()
            })),
            ..Default::default()
        };
        // Assemble the layered sequence wrapping `b` and `c`.
        let layer_seq_id = b_p01
            .add_term_with_props(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    // Members execute sequentially inside the bounded `InPlace` layer window.
                    members: vec![b_id, c_id],
                }),
                layer_seq_props,
            )
            .unwrap();
        // Outer element `a`: shifts stream position to byte 1 before `lseq` begins.
        let a_id = b_p01
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Element `a`: 1-byte unsigned scalar preceding `lseq`.
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar occurrence `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Inherit 1-byte binary scalar properties.
                p_bin_u8.clone(),
            )
            .unwrap();
        // Root sequence: `[a, lseq]`.
        let root_seq_id = b_p01
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // `a` consumes 1 byte so `lseq` starts at absolute stream byte offset `1` (odd!).
                    members: vec![a_id, layer_seq_id],
                }),
            )
            .unwrap();
        // Root complex element wrapping `rseq`.
        let root_p01 = b_p01
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Document root element `root`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq_id),
                    // Single root document element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema for P0-1a.
        b_p01.set_root(root_p01);
        let sch_p01 = b_p01.build_semantic().unwrap();
        // Wire bytes: `a=0x01`, layer start (`b=0x02`, 1B align pad `0x00`, `c=0x0304=772`), mark `"//"`.
        let wire_p01 = [0x01, 0x02, 0x00, 0x03, 0x04, b'/', b'/'];
        // Act (parse): run `ParserEngine` over `wire_p01` in MSBF / BigEndian order.
        let mut rd_p01 = BitReader::new(
            // Stream over the 7-byte test fixture.
            SliceByteSource::new(&wire_p01),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse and verify `c` aligns to layer-relative offset 2 (stream byte 3) rather than stream byte 2.
        let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01)
            .parse_document()
            .unwrap();
        let root_node = doc_p01.root.as_ref().unwrap();
        // Assert: `a == 1`, `b == 2`, and `c == 0x0304 == 772` (skipping the `0x00` pad byte).
        // Child 0 (`a`): 1 byte before `lseq`.
        assert_eq!(*child_val(root_node, 0), ElementState::Value(DfdlValue::UnsignedByte(1)));
        // Child 1 (`b`): byte 0 inside `lseq` (stream byte 1).
        assert_eq!(*child_val(root_node, 1), ElementState::Value(DfdlValue::UnsignedByte(2)));
        // Child 2 (`c`): layer-aligned at layer byte 2 (stream byte 3..5), big-endian `0x0304`.
        assert_eq!(*child_val(root_node, 2), ElementState::Value(DfdlValue::UnsignedShort(772)));
        // Act & Assert (unparse): unparse back and assert exact byte-for-byte parity (including `0x00` pad and `"//"`).
        let mut wr = BitWriter::new(
            // Sink collecting unparsed bytes for exact wire comparison.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Re-serialize `doc_p01`, ensuring `lseq` emits 1 alignment pad byte before `c` and appends `"//"`.
        UnparserEngine::new(&sch_p01, &mut wr)
            .unparse_document(&doc_p01)
            .unwrap();
        // Flush any buffered bits and compare the emitted byte vector against `wire_p01`.
        wr.flush().unwrap();
        // Confirm round-trip output matches `[0x01, 0x02, 0x00, 0x03, 0x04, b'/', b'/']`.
        assert_eq!(wr.into_sink().into_vec(), wire_p01);

        // -------------------------------------------------------------------------
        // 1b. Unbounded InPlace layer (stlOk1) exiting mid-byte skips to byte boundary symmetrically.
        // -------------------------------------------------------------------------
        // DFDL schema equivalent:
        // ```text
        // <xs:sequence dfdlx:layer="stlOk1"><xs:element name="in5" ... length="5" lengthUnits="bits"/></xs:sequence>
        // <xs:element name="after" ... length="1" lengthUnits="bytes"/>
        // ```
        // Build schema: `root -> rseq(useq[layer="stlOk1"](in5: 5-bit u8), after: 1B u8)`.
        let mut b_unb = SchemaBuilder::new();
        // 5-bit unsigned integer with 1-bit alignment so `useq` finishes at bit offset 5.
        let p_5bits = ResolvedProperties {
            // Binary integer representation.
            representation: Representation::Binary,
            // Fixed explicit length (`5` bits).
            length_kind: LengthKind::Explicit,
            // Read exactly 5 bits (`10101` = 21).
            length: Some(5),
            // Length measured in bits rather than bytes.
            length_units: LengthUnits::Bits,
            // 1-bit alignment prevents padding before `in5`, ensuring mid-byte exit at bit 5.
            alignment: 1,
            // Alignment unit is bits (`1`-bit boundary).
            alignment_units: AlignmentUnits::Bits,
            ..Default::default()
        };
        // Inner 5-bit scalar inside the unbounded `stlOk1` layer.
        let in_id = b_unb
            .add_term_with_props(
                QName::local("in5"),
                TermKind::Element(CompiledElement {
                    // Element `in5`: 5-bit unsigned byte scalar.
                    name: QName::local("in5"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_5bits,
            )
            .unwrap();
        // Attach `stlOk1`, which wraps the input slice `InPlace` without fixed length limit.
        let unb_props = ResolvedProperties {
            ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                // `stlOk1` returns `LayerParseInput::InPlace` with `None` length bound.
                layer: Some(String::from("stlOk1")),
                ..Default::default()
            })),
            ..Default::default()
        };
        // Layered sequence containing only the 5-bit `in5` element.
        let unb_seq = b_unb
            .add_term_with_props(
                QName::local("useq"),
                TermKind::Sequence(CompiledSequence {
                    // Single 5-bit member leaves cursor at bit offset 5 inside byte 0.
                    members: vec![in_id],
                }),
                unb_props,
            )
            .unwrap();
        // Post-layer 1-byte element `after` (expects byte boundary after `useq` exits).
        let after_id = b_unb
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    // Element `after`: byte-aligned 8-bit unsigned integer following `useq`.
                    name: QName::local("after"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    // Required scalar `[1..1]`, non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p_bin_u8.clone(),
            )
            .unwrap();
        // Root sequence `[useq, after]`.
        let rseq_unb = b_unb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Exiting `useq` must align to byte 1 before `after` is parsed/unparsed.
                    members: vec![unb_seq, after_id],
                }),
            )
            .unwrap();
        // Root complex element wrapping `rseq`.
        let root_unb = b_unb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root complex element for unbounded layer symmetry test.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(rseq_unb),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile semantic schema for unbounded `stlOk1` layer exit test.
        b_unb.set_root(root_unb);
        let sch_unb = b_unb.build_semantic().unwrap();
        // Act & Assert (parse): wire `0b10101_000` (`in5 = 21` in top 5 MSBF bits + 3 skipped bits) and `after = 0xAA`.
        let mut rd_unb = BitReader::new(
            // Input bytes: byte 0 holds 5-bit `21` + 3 pad bits; byte 1 holds `0xAA`.
            SliceByteSource::new(&[0b1010_1000, 0xAA]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify parse exits the layer on a byte boundary so `after` reads `0xAA`.
        let doc_unb = ParserEngine::new(&sch_unb, &mut rd_unb)
            .parse_document()
            .unwrap();
        let uroot = doc_unb.root.as_ref().unwrap();
        // Assert: `in5 == 21` (binary `10101`) and `after == 0xAA` (byte 1, not shifted by 3 bits).
        // Child 0 (`in5`): top 5 MSBF bits `10101` == `21`.
        assert_eq!(*child_val(uroot, 0), ElementState::Value(DfdlValue::UnsignedByte(21)));
        // Child 1 (`after`): full byte `0xAA` read after `stlOk1` mid-byte exit alignment.
        assert_eq!(*child_val(uroot, 1), ElementState::Value(DfdlValue::UnsignedByte(0xAA)));
        // Act & Assert (unparse): verify unparse pads the remaining 3 bits after `in5` before emitting `after = 0xAA`.
        let mut wr_unb = BitWriter::new(
            // Collect unparsed bytes in a growable memory sink.
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Unparse `in5` (5 bits) -> layer exit pads 3 bits -> unparse `after` (`0xAA`).
        UnparserEngine::new(&sch_unb, &mut wr_unb)
            .unparse_document(&doc_unb)
            .unwrap();
        // Flush writer and confirm 3 trailing pad bits (`000`) fill byte 0 before `0xAA`.
        wr_unb.flush().unwrap();
        // Confirm exact round-trip parity `[0b1010_1000, 0xAA]`.
        assert_eq!(wr_unb.into_sink().into_vec(), &[0b1010_1000, 0xAA]);

        // =========================================================================
        // 2. P0-2: Odd-nibble (12-bit) BCD/packed/ibm4690Packed prefixLengthType round-trip.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="v" type="xs:unsignedByte" dfdl:lengthKind="prefixed"
        //   dfdl:lengthUnits="bits" dfdl:prefixLengthType="tns:p12"/>
        // <!-- where tns:p12 is xs:unsignedInt, binaryNumberRep in {bcd, packed, ibm4690Packed}, length="12" bits -->
        // ```
        // Test all three nibble-based binary decimal representations at 12-bit (3-nibble) width.
        for rep in [
            BinaryNumberRep::Bcd,
            BinaryNumberRep::Packed,
            BinaryNumberRep::Ibm4690Packed,
        ] {
            // Arrange: configure a 12-bit (3-nibble, odd-nibble) unsigned `xs:unsignedInt` prefix descriptor.
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            // Select nibble-decimal representation (`Bcd`, `Packed`, or `Ibm4690Packed`).
            desc.binary_number_rep = rep;
            // Prefix value counts payload bits (`Bits`), not bytes.
            desc.length_units = LengthUnits::Bits;
            // 12 bits = 3 nibbles, testing non-byte-aligned nibble packing and sign nibbles.
            desc.length = Some(12);
            // Unsigned integer prefix has no negative sign expectation.
            desc.is_signed = false;
            desc.byte_order = Some(ByteOrder::BigEndian);
            // Build prefixed `UnsignedByte` element `v` whose length units are `Bits`.
            let mut b_p02 = SchemaBuilder::new();
            let p_p02 = ResolvedProperties {
                // Binary representation for both prefix and scalar payload.
                representation: Representation::Binary,
                // Length comes from the 12-bit prefix `desc`.
                length_kind: LengthKind::Prefixed,
                // Payload width is measured in bits (`4` bits on parse, `8` bits on unparse).
                length_units: LengthUnits::Bits,
                // 1-bit alignment allows `v` to begin immediately at bit 12 (mid-byte).
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                // Attach 12-bit BCD/Packed/IBM4690Packed prefix descriptor.
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            // Root element `v` typed as `UnsignedByte`.
            let el_p02 = b_p02
                .add_term_with_props(
                    QName::local("v"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("v"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar occurrence `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    // Apply bit-prefixed binary properties.
                    p_p02,
                )
                .unwrap();
            // Register root element and compile semantic schema.
            b_p02.set_root(el_p02);
            let sch_p02 = b_p02.build_semantic().unwrap();
            // 16-bit wire encodings: first 12 bits encode prefix length `4`, final 4 bits encode `15` (`0xF`):
            // - BCD: nibbles `0, 0, 4` (`0x004`) + `F`
            // - Packed: nibbles `0, 4, C` (`0x04C`, positive sign `C`) + `F`
            // - IBM4690Packed: nibbles `F, 0, 4` (`0xF04`, leading unsigned nibble `F`) + `F`
            let wire = match rep {
                // BCD: `004` (12 bits = 4) + `F` (4 bits = 15).
                BinaryNumberRep::Bcd => [0x00, 0x4F],
                // Packed: `04C` (12 bits = +4) + `F` (4 bits = 15).
                BinaryNumberRep::Packed => [0x04, 0xCF],
                // IBM4690Packed: `F04` (12 bits = +4) + `F` (4 bits = 15).
                BinaryNumberRep::Ibm4690Packed => [0xF0, 0x4F],
                // Exhaustive arm required by `BinaryNumberRep`; unreachable in this loop.
                BinaryNumberRep::Binary => continue,
            };
            // Act (parse): read 12-bit prefix (`4`) and 4-bit payload (`15`).
            let mut rd = BitReader::new(
                // Wrap the 2-byte nibble-packed test buffer in an in-memory source.
                SliceByteSource::new(&wire),
                // Prefix nibbles and 4-bit payload are MSBF-ordered in BigEndian bytes.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse prefix `4` bits -> decode 4-bit `UnsignedByte(15)`.
            let doc = ParserEngine::new(&sch_p02, &mut rd).parse_document().unwrap();
            // Assert: decoded scalar value is `UnsignedByte(15)`.
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::UnsignedByte(15)));
            // Act (unparse): `UnsignedByte(15)` unparses at its 8-bit native width (`0x0F`), so prefix becomes `8`.
            let mut wr_p02 = BitWriter::new(
                // Collect unparsed bytes in a growable byte sink.
                VecByteSink::new(),
                // Match MSBF/BigEndian framing used by the parser.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Run `UnparserEngine` to emit the 12-bit length `8` followed by 8-bit `0x0F`.
            UnparserEngine::new(&sch_p02, &mut wr_p02).unparse_document(&doc).unwrap();
            // Flush writer to pad the final 4 bits of the 20-bit stream to byte 3.
            wr_p02.flush().unwrap();
            // Extract emitted byte vector (`3` bytes total = 20 active bits + 4 trailing pad bits).
            let unparsed_p02 = wr_p02.into_sink().into_vec();
            // Expected 20-bit unparsed stream padded to 3 bytes (`0x00_80_F0`, `0x08_F0_F0`, `0xFF_80_F0`):
            // - BCD: `0, 0, 8` + `0F` + 4 trailing pad bits `0`
            // - Packed: `0, 8, F` (unsigned sign `F`) + `0F` + `0`
            // - IBM4690Packed: `F, F, 8` + `0F` + `0`
            let expected_unparsed = match rep {
                // BCD encodes `8` as nibbles `0, 0, 8` followed by `0x0F`.
                BinaryNumberRep::Bcd => [0x00, 0x80, 0xF0],
                // Packed decimal encodes `8` with unsigned sign nibble `F` (`0, 8, F`).
                BinaryNumberRep::Packed => [0x08, 0xF0, 0xF0],
                // IBM4690Packed pads high nibbles with `F` (`F, F, 8`).
                BinaryNumberRep::Ibm4690Packed => [0xFF, 0x80, 0xF0],
                // Exhaustive arm required by `BinaryNumberRep`; unreachable in this loop.
                BinaryNumberRep::Binary => continue,
            };
            // Assert: unparsed bytes match expected 12-bit prefix + 8-bit value layout.
            assert_eq!(unparsed_p02, &expected_unparsed);
            // Act & Assert (round-trip parse): bound reader to exact 20 bits (12 prefix + 8 payload) and re-parse.
            let mut rd_rt = BitReader::new(
                // Re-feed the unparsed output buffer into a fresh `BitReader`.
                SliceByteSource::new(&unparsed_p02),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Restrict bit limit to 20 bits (12 prefix + 8 payload) excluding the 4 trailing flush-pad bits.
            rd_rt.set_bit_limit(Some(20));
            // Re-parse the 12-bit prefix (`8`) and 8-bit value (`15`).
            let doc_rt = ParserEngine::new(&sch_p02, &mut rd_rt).parse_document().unwrap();
            // Confirm round-trip parity produces `UnsignedByte(15)`.
            assert_eq!(doc_rt.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::UnsignedByte(15)));
        }

        // =========================================================================
        // 3. P1-2: >64-bit (128-bit) binary prefixLengthType unparse + parse round-trip.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="s" type="xs:string" dfdl:encoding="UTF-8"
        //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="bytes" dfdl:prefixLengthType="tns:u128"/>
        // ```
        // Verify both big-endian and little-endian 16-byte (128-bit) integer length prefixes.
        for bo in [ByteOrder::BigEndian, ByteOrder::LittleEndian] {
            // Arrange: configure a 16-byte (128-bit) unsigned `xs:nonNegativeInteger` prefix descriptor.
            // Exercises the arbitrary-precision / >64-bit integer read and write paths.
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:nonNegativeInteger");
            // Prefix width is 16 bytes (128 bits), exceeding native `u64` width.
            desc.length_units = LengthUnits::Bytes;
            // Fixed 16-byte integer prefix width.
            desc.length = Some(16);
            // Propagate loop's target `ByteOrder` (`BigEndian` or `LittleEndian`) to the prefix reader/writer.
            desc.byte_order = Some(bo);
            // Unsigned integer prefix (`xs:nonNegativeInteger`).
            desc.is_signed = false;
            // Attach prefix to a UTF-8 `xs:string` element `s` with byte-measured prefixed length.
            let mut b_p12 = SchemaBuilder::new();
            let p_p12 = ResolvedProperties {
                // Element `s` uses UTF-8 text representation.
                representation: Representation::Text,
                // Decode payload bytes as UTF-8.
                encoding: EncodingKind::Utf8,
                // Prefixed element `s` reads `N` UTF-8 bytes as indicated by `desc`.
                length_kind: LengthKind::Prefixed,
                // Length prefix value counts payload bytes.
                length_units: LengthUnits::Bytes,
                // Boxed 16-byte binary prefix descriptor.
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            // Root element `s` (`xs:string`) whose byte count is prefixed by 16-byte `desc`.
            let el_p12 = b_p12
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    // Attach 128-bit prefixed string properties.
                    p_p12,
                )
                .unwrap();
            // Register root element and compile semantic schema.
            b_p12.set_root(el_p12);
            let sch_p12 = b_p12.build_semantic().unwrap();
            // Build 128-bit encoded length `2` in `bo` followed by UTF-8 payload `"hi"`.
            let mut expected = if bo == ByteOrder::BigEndian {
                // Big-endian: 15 zero bytes then `0x02`.
                let mut v = vec![0u8; 15];
                v.push(2);
                v
            } else {
                // Little-endian: `0x02` followed by 15 zero bytes.
                let mut v = vec![2u8];
                v.extend_from_slice(&[0u8; 15]);
                v
            };
            // Append 2-byte UTF-8 string `"hi"` after the 16-byte length prefix.
            expected.extend_from_slice(b"hi");
            // Act & Assert (parse): decode 128-bit length (`2`) and `"hi"`.
            let mut rd = BitReader::new(
                // Feed 18-byte buffer (`16B prefix + 2B payload`) into reader configured with `bo`.
                SliceByteSource::new(&expected),
                BitOrder::MostSignificantBitFirst,
                bo,
            );
            // Verify parser reads 128-bit length `2` without truncating or overflowing, then decodes `"hi"`.
            let doc = ParserEngine::new(&sch_p12, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hi".into())));
            // Act & Assert (unparse): re-encode `"hi"` with 128-bit prefix in `bo` and check exact 18-byte equality.
            let mut wr_p12 = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, bo);
            // Unparse `doc` and verify the 16-byte integer prefix matches `bo` layout.
            UnparserEngine::new(&sch_p12, &mut wr_p12).unparse_document(&doc).unwrap();
            // Flush writer and compare complete 18-byte output against `expected`.
            wr_p12.flush().unwrap();
            assert_eq!(wr_p12.into_sink().into_vec(), expected);
        }

        // =========================================================================
        // 4. P1-3: UTF-8 lengthUnits="characters" text prefixLengthType (multi-byte pad '°').
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="s" type="xs:string" dfdl:encoding="UTF-8"
        //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
        //   dfdl:prefixIncludesPrefixLength="yes" dfdl:prefixLengthType="tns:p3char"/>
        // ```
        {
            // Arrange: configure a 3-character UTF-8 text prefix right-justified with 2-byte pad char `'°'` (U+00B0 = 0xC2 0xB0).
            // Because `'°'` is 1 character but 2 UTF-8 bytes, character-counting must NOT confuse byte length (`5`) with char length (`3`).
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            // Prefix itself is formatted as text rather than binary integer.
            desc.representation = Representation::Text;
            // Multi-byte UTF-8 encoding for both prefix digits/padding and payload characters.
            desc.encoding = Some(EncodingKind::Utf8);
            // Both prefix length (`3`) and prefixed value are measured in Unicode characters.
            desc.length_units = LengthUnits::Characters;
            // Fixed 3-character prefix field (`"°°8"`).
            desc.length = Some(3);
            // Right-justified numeric prefix padded on the left with `'°'`.
            desc.pad_char = Some('°');
            // Enable character padding via `TextPadKind::PadChar`.
            desc.text_pad_kind = Some(TextPadKind::PadChar);
            // Right-justify digits so pad characters appear on the left (`"°°8"`).
            desc.text_number_justification = Some(TextJustification::Right);
            // Build `xs:string` element `s` with `prefix_includes_prefix_length = true`.
            // Total length = 3 prefix chars + 5 payload chars = 8 chars.
            let mut b_p13 = SchemaBuilder::new();
            let p_p13 = ResolvedProperties {
                // Element `s` uses UTF-8 text representation.
                representation: Representation::Text,
                encoding: EncodingKind::Utf8,
                // Length comes from `desc` (`3` UTF-8 chars).
                length_kind: LengthKind::Prefixed,
                // Measure payload length in characters (`5` chars for `"hello"`).
                length_units: LengthUnits::Characters,
                // DFDL `prefixIncludesPrefixLength="true"`: prefix count includes its own 3 chars.
                prefix_includes_prefix_length: true,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                ..Default::default()
            };
            // Root `xs:string` element `s`.
            let el_p13 = b_p13
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_p13,
                )
                .unwrap();
            // Compile semantic schema for UTF-8 padded prefix test.
            b_p13.set_root(el_p13);
            let sch_p13 = b_p13.build_semantic().unwrap();
            // Wire `"°°8hello"`: 3-char prefix (`5 bytes` in UTF-8) indicates `8` total chars (`3 + 5`).
            let wire = "°°8hello".as_bytes();
            // Act & Assert (parse): decode 3 UTF-8 characters (`"°°8"` -> `8`), subtract 3 prefix chars, read 5 chars `"hello"`.
            let mut rd = BitReader::new(
                // Stream raw UTF-8 bytes (`0xC2 0xB0 0xC2 0xB0 0x38` + `"hello"`).
                SliceByteSource::new(wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse and verify extracted string equals `"hello"`.
            let doc = ParserEngine::new(&sch_p13, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hello".into())));
            // Act & Assert (unparse): verify `'°'` padding and `3 + 5 = 8` prefix count round-trip cleanly.
            let mut wr_p13 = BitWriter::new(
                // Sink collecting re-serialized UTF-8 bytes.
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparse `"hello"` and verify emitted bytes reproduce `"°°8hello"` verbatim.
            UnparserEngine::new(&sch_p13, &mut wr_p13).unparse_document(&doc).unwrap();
            wr_p13.flush().unwrap();
            assert_eq!(wr_p13.into_sink().into_vec(), wire);
        }

        // =========================================================================
        // 5. P1-4: LengthKind::Pattern enforces MTA before peeking bytes.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:sequence>
        //   <xs:element name="flag" type="xs:unsignedByte" dfdl:length="3" dfdl:lengthUnits="bits"/>
        //   <xs:element name="payload" type="xs:hexBinary" dfdl:encoding="ISO-8859-1"
        //     dfdl:alignment="1" dfdl:alignmentUnits="bits" dfdl:lengthKind="pattern"
        //     dfdl:lengthPattern="[A-Z]+"/>
        // </xs:sequence>
        // ```
        {
            // Arrange: schema `root -> seq(flag: 3-bit u8, payload: HexBinary[Iso8859_1, pattern="[A-Z]+"])`.
            let mut b_p14 = SchemaBuilder::new();
            // 3-bit prefix flag leaves BitReader mid-byte at bit offset 3.
            let flag_props = ResolvedProperties {
                // Binary representation reads 3 raw MSBF bits.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                length: Some(3),
                length_units: LengthUnits::Bits,
                // 1-bit alignment starts `flag` at bit 0 and exits at bit 3.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                ..Default::default()
            };
            // `flag`: 3-bit binary field preceding the pattern-framed payload.
            let flag_id = b_p14
                .add_term_with_props(
                    QName::local("flag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("flag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    flag_props,
                )
                .unwrap();
            // `Iso8859_1` imposes 8-bit MTA even when `alignment = 1 bit` and `Binary` representation,
            // because regex pattern matching decodes characters using the element's `encoding`.
            let pat_props = ResolvedProperties {
                // Even with `Binary` representation, `LengthKind::Pattern` enforces `MTA` for `encoding`.
                representation: Representation::Binary,
                // ISO-8859-1 requires 8-bit Mandatory Text Alignment (`MTA`) prior to scanning.
                encoding: EncodingKind::Iso8859_1,
                // Explicit `1`-bit alignment must NOT bypass 8-bit `MTA` before peeking regex bytes.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Automatic,
                length_kind: LengthKind::Pattern,
                ext: Some(alloc::boxed::Box::new(ColdExtProperties {
                    // Regex matches uppercase ASCII/Latin-1 letters `A..Z`.
                    length_pattern: Some(String::from("[A-Z]+")),
                    ..Default::default()
                })),
                ..Default::default()
            };
            // `payload` captures the matched `[A-Z]+` bytes as `xs:hexBinary`.
            let pat_id = b_p14
                .add_term_with_props(
                    QName::local("payload"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("payload"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pat_props,
                )
                .unwrap();
            // Sequence `[flag, payload]` under root complex element.
            let seq_id = b_p14
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Sequential order forces `payload` to enter immediately after 3-bit `flag`.
                        members: vec![flag_id, pat_id],
                    }),
                )
                .unwrap();
            // Complex root element wrapping `seq`.
            let root_id = b_p14
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile semantic schema for pattern MTA enforcement test.
            b_p14.set_root(root_id);
            let sch_p14 = b_p14.build_semantic().unwrap();
            // Act: wire `0b101_00000` (3-bit flag `5` + 5 skipped MTA bits) then `b'A', b'B'`.
            let mut rd = BitReader::new(
                // Byte 0 holds 3-bit `flag = 5` in MSBF top bits + 5 pad bits; bytes 1..2 hold `"AB"`.
                SliceByteSource::new(&[0b101_00000, b'A', b'B']),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Assert: MTA aligns to byte 1 before regex peeking so `payload` captures `b"AB"` (not bit-shifted garbage).
            let doc = ParserEngine::new(&sch_p14, &mut rd).parse_document().unwrap();
            // Verify `payload` (child 1) decoded raw bytes `[b'A', b'B']`.
            assert_eq!(
                *child_val(doc.root.as_ref().unwrap(), 1),
                ElementState::Value(DfdlValue::HexBinary(vec![b'A', b'B']))
            );
        }

        // =========================================================================
        // 6. P1-5: precheck_sequence_bit_order_boundaries with byte-aligned LSBF switch + 4-bit leadingSkip.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:sequence dfdl:sequenceKind="ordered">
        //   <xs:element name="e1" ... dfdl:bitOrder="leastSignificantBitFirst"
        //     dfdl:leadingSkip="4" dfdl:length="4" dfdl:lengthUnits="bits"/>
        //   <xs:element name="e2" ... dfdl:bitOrder="leastSignificantBitFirst"
        //     dfdl:length="8" dfdl:lengthUnits="bits"/>
        // </xs:sequence>
        // ```
        {
            // Arrange: ordered sequence of two LSBF/LE elements where `e1` has 4-bit `leadingSkip`.
            // Total bits across `e1` (4 skip + 4 data = 8 bits) + `e2` (8 data = 8 bits) = 16 bits (byte-aligned exit).
            let mut b_p15 = SchemaBuilder::new();
            // `e1`: byte-aligned entry transitions to LSBF, skips 4 low bits, then reads 4 bits.
            let e1_props = ResolvedProperties {
                representation: Representation::Binary,
                // Switch from outer MSBF to LSBF at byte 0.
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                // 1-bit alignment begins immediately at byte 0.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                // 4-bit `leadingSkip` must be counted toward the LSBF span (`4 + 4 + 8 = 16` bits).
                leading_skip: 4,
                length_kind: LengthKind::Explicit,
                length: Some(4),
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            // `e2`: continues in LSBF for 8 bits, reaching the next byte boundary cleanly.
            let e2_props = ResolvedProperties {
                representation: Representation::Binary,
                // Retain LSBF/LE across the second element so the entire 16-bit span stays in LSBF.
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                length_kind: LengthKind::Explicit,
                // 8-bit field completes byte 1, returning to byte alignment before sequence exit.
                length: Some(8),
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            // Element `e1` (`UnsignedByte`, 4 bits after 4-bit skip).
            let e1 = b_p15
                .add_term_with_props(
                    QName::local("e1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    e1_props,
                )
                .unwrap();
            // Element `e2` (`UnsignedByte`, 8 bits).
            let e2 = b_p15
                .add_term_with_props(
                    QName::local("e2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e2"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    e2_props,
                )
                .unwrap();
            // Ordered sequence triggers `precheck_sequence_bit_order_boundaries` at sequence entry;
            // accounting for `e1.leading_skip = 4` confirms the LSBF run starts and ends on byte boundaries.
            let seq = b_p15
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![e1, e2],
                    }),
                    ResolvedProperties {
                        // Ordered sequence validates bit-order transitions across contiguous members.
                        sequence_kind: SequenceKind::Ordered,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Root complex element wrapping `seq`.
            let root = b_p15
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
            // Compile semantic schema (must pass `precheck_sequence_bit_order_boundaries` during parse/unparse).
            b_p15.set_root(root);
            let sch = b_p15.build_semantic().unwrap();
            // Act (parse): wire `[0xA0, 0xFF]`; in LSBF, skipping low 4 bits (`0x0`) leaves `e1 = 0xA`, then `e2 = 0xFF`.
            let mut rd = BitReader::new(
                // Outer `BitReader` begins in MSBF/BigEndian before `seq` switches to LSBF.
                SliceByteSource::new(&[0xA0, 0xFF]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse `seq`, confirming `leadingSkip = 4` + `length = 4` + `length = 8` satisfies byte boundaries.
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            // Act & Assert (unparse): unparse under outer MSBF/BE and verify exact `[0xA0, 0xFF]` round-trip.
            let mut wr_p15 = BitWriter::new(
                VecByteSink::new(),
                // Outer `BitWriter` starts in MSBF/BigEndian matching the parser.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparse `e1` (with 4-bit zero leading skip) and `e2` back into `[0xA0, 0xFF]`.
            UnparserEngine::new(&sch, &mut wr_p15).unparse_document(&doc).unwrap();
            wr_p15.flush().unwrap();
            assert_eq!(wr_p15.into_sink().into_vec(), &[0xA0, 0xFF]);
        }

        // =========================================================================
        // 7. P1-6: Dynamic byteOrder not evaluated on xs:string with dynamic UTF-8 or inherited binary repr.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="s" type="xs:string" dfdl:representation="text|binary"
        //   dfdl:encoding="{ 'UTF-8' }|UTF-8" dfdl:byteOrder="{ $unsetVar }" dfdl:length="2"/>
        // ```
        // Test both `Text` with dynamic `{ 'UTF-8' }` and `Binary` with constant `Utf8`.
        for (rep, enc_prop) in [
            (
                // Case 7a: `representation="text"` with runtime `{ 'UTF-8' }` expression.
                Representation::Text,
                DfdlProp::<EncodingKind>::parse_with("{ 'UTF-8' }", |s| {
                    EncodingKind::parse_name(s).map_err(dfdl_core::encoding::encoding_error_to_dfdl)
                })
                .unwrap(),
            ),
            // Case 7b: `representation="binary"` inherited onto `xs:string` with constant `Utf8`.
            (Representation::Binary, DfdlProp::Constant(EncodingKind::Utf8)),
        ] {
            // Arrange: attach a poison `{ $unsetVar }` `byteOrder` expression that would fail if evaluated.
            // Because `xs:string` in UTF-8 has no endianness dependency, neither parse nor unparse may evaluate it.
            let mut b_p16 = SchemaBuilder::new();
            let p_p16 = ResolvedProperties {
                // Alternate between `Text` and `Binary` representation (strings decode via `encoding` in both).
                representation: rep,
                encoding: EncodingKind::Utf8,
                encoding_prop: enc_prop,
                // Poison dynamic expression: evaluating `$unsetVar` would return an unset-variable error.
                byte_order_prop: DfdlProp::parse_with("{ $unsetVar }", |_| Ok(ByteOrder::BigEndian))
                    .unwrap(),
                // Read exactly 2 bytes (`"hi"`).
                length_kind: LengthKind::Explicit,
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Root `xs:string` element `s` (2 explicit bytes).
            let el = b_p16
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
                    p_p16,
                )
                .unwrap();
            // Compile semantic schema with unresolvable `$unsetVar` inside `byte_order_prop`.
            b_p16.set_root(el);
            let sch = b_p16.build_semantic().unwrap();
            // Act & Assert (parse): decode `b"hi"` without triggering `$unsetVar` lookup error.
            let mut rd = BitReader::new(
                // Two-byte UTF-8 payload `"hi"`.
                SliceByteSource::new(b"hi"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse succeeds and yields `DfdlValue::String("hi")`.
            let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(doc.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("hi".into())));
            // Act & Assert (unparse): re-encode `"hi"` without evaluating `byte_order_prop`.
            let mut wr_p16 = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparse emits `b"hi"` without querying `$unsetVar`.
            UnparserEngine::new(&sch, &mut wr_p16).unparse_document(&doc).unwrap();
            wr_p16.flush().unwrap();
            assert_eq!(wr_p16.into_sink().into_vec(), b"hi");
        }

        // =========================================================================
        // 8. P2-1: Inherently-MSBF ICAO-6-BIT delimiter/prefix symmetry under outer LSBF.
        // =========================================================================
        // DFDL schema equivalent:
        // ```text
        // <xs:element name="icao" type="xs:string" dfdl:encoding="X-DFDL-ICAO-6-BIT"
        //   dfdl:bitOrder="leastSignificantBitFirst" dfdl:byteOrder="littleEndian"
        //   dfdl:lengthKind="prefixed" dfdl:lengthUnits="characters"
        //   dfdl:initiator="A" dfdl:terminator="Z" dfdl:prefixLengthType="tns:icao1"/>
        // ```
        {
            // Arrange: configure a 1-character (6-bit) ICAO-6-BIT `prefixLengthType` descriptor.
            // `EncodingKind::Icao` is inherently MSBF even when the surrounding element declares `LSBF`.
            let mut desc = PrefixLengthDescriptor::for_builtin("xs:unsignedInt");
            // Prefix uses 6-bit ICAO character encoding (`"2"` for 2 payload characters).
            desc.encoding = Some(EncodingKind::Icao);
            // Prefix length is 1 ICAO character (6 bits) encoding the payload length in characters (`2`).
            desc.length_units = LengthUnits::Characters;
            desc.length = Some(1);
            // Element `icao`: outer LSBF/LE stream with 1-char ICAO prefix + `"A"` initiator + `"Z"` terminator.
            let mut b_p21 = SchemaBuilder::new();
            let p_p21 = ResolvedProperties {
                representation: Representation::Text,
                // Inherently MSBF 6-bit character encoding.
                encoding: EncodingKind::Icao,
                // Outer stream declares `LSBF` + `LittleEndian`, which ICAO must override to `MSBF` consistently.
                bit_order: BitOrder::LeastSignificantBitFirst,
                byte_order: ByteOrder::LittleEndian,
                // 1-bit alignment packs 6-bit ICAO characters contiguously without byte padding.
                alignment: 1,
                alignment_units: AlignmentUnits::Bits,
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Characters,
                prefix_length_type: Some(alloc::boxed::Box::new(desc)),
                // Initiator `"A"` and terminator `"Z"` are also encoded in 6-bit MSBF ICAO.
                initiator_prop: Some(DfdlProp::Constant(String::from("A"))),
                terminator_prop: Some(DfdlProp::Constant(String::from("Z"))),
                ..Default::default()
            };
            // Root element `icao` (`xs:string`).
            let el = b_p21
                .add_term_with_props(
                    QName::local("icao"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("icao"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required scalar `[1..1]`, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    p_p21,
                )
                .unwrap();
            // Compile semantic schema for ICAO-6-BIT prefix + delimiter symmetry test.
            b_p21.set_root(el);
            let sch = b_p21.build_semantic().unwrap();
            // Start from an infoset containing `"BC"` (2 chars * 6 bits = 12 payload bits).
            let doc_in = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("icao"),
                ElementState::Value(DfdlValue::String("BC".into())),
            ));
            // Act (unparse): outer LSBF/LE writer; ICAO forces MSBF across prefix, initiator, value, terminator.
            let mut wr_p21 = BitWriter::new(
                // Accumulate 30 ICAO bits + 2 flush-padding bits (`4` bytes).
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            // Emit 6-bit prefix (`"2"`), 6-bit initiator (`"A"`), 12-bit value (`"BC"`), and 6-bit terminator (`"Z"`).
            UnparserEngine::new(&sch, &mut wr_p21).unparse_document(&doc_in).unwrap();
            wr_p21.flush().unwrap();
            let wire = wr_p21.into_sink().into_vec();
            // Act & Assert (parse): total encoded width = 5 ICAO chars (1 prefix + 1 initiator + 2 content + 1 terminator) = 30 bits.
            let mut rd = BitReader::new(
                // Re-read generated wire bytes with outer LSBF/LE reader to confirm ICAO overrides bit order symmetrically.
                SliceByteSource::new(&wire),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            // Bound reader to 30 bits so unparsed 2-bit flush padding is excluded.
            rd.set_bit_limit(Some(30));
            // Parse back within the exact 30-bit budget and confirm `"BC"` round-trips intact.
            let parsed = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
            assert_eq!(parsed.root.as_ref().unwrap().state, ElementState::Value(DfdlValue::String("BC".into())));
        }
    }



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
    use dfdl_core::schema::common::{CompiledAssert, PrefixLengthDescriptor};
    use dfdl_core::schema::types::{DfdlProp, FailureType, LengthKind, LengthUnits, Representation, TestKind};
    use dfdl_hir::ir::{CompiledChoice};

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
        let err = ParserEngine::new(&sch, &mut rd_bad).parse_document().unwrap_err();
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
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
        let root_ok = doc_ok.root.unwrap();
        // Extract child 0 (`p`) from `root` and confirm empty string `""`.
        let dfdl_core::infoset::tree::InfosetNode::Element(p_node) = &root_ok.children[0];
        // Confirm `p` resolved to empty string `""` while leaving `[b'9', 0xFF]` for `tail`.
        assert_eq!(p_node.state, ElementState::Value(DfdlValue::String(String::new())));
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
        let doc_empty = ParserEngine::new(&sch, &mut rd_empty).parse_document().unwrap();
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
            dfdl_core::infoset::tree::InfosetNode::Element(el) => assert_eq!(el.name.local_name, "b1"),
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
            let err = ParserEngine::new(&sch, &mut rd).parse_document().unwrap_err();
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
        let doc_ok = ParserEngine::new(&sch, &mut rd_ok).parse_document().unwrap();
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
            ParserEngine::new(&sch, &mut rd_bad).parse_document().unwrap_err().kind,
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
            ParserEngine::new(&sch, &mut rd_neg).parse_document().unwrap_err().kind,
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
        // Arrange: register test layers so `identityTransformed` (`LayerParseInput::Transformed`) is available.
        dfdl_core::kernel::layer::init_test_layers();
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
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Child 1 of `root` is `val` (layer sequence `lseq` flattens its member into `root.children`).
        match &doc.root.unwrap().children[1] {
            dfdl_core::infoset::tree::InfosetNode::Element(e) => {
                // Assert `0x34, 0x12` was read in little-endian order (`0x1234`).
                assert_eq!(e.state, ElementState::Value(DfdlValue::UnsignedShort(0x1234)));
            }
        }
    }
}


