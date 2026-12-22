//! Internal white-box unit and regression tests for `UnparserEngine` framing, prefix-length
//! serialization, length-unit accounting, bounded nil representations, emptiness detection,
//! and escape-scheme application.
//!
//! # Architecture Role
//! This module resides under `kernel::unparser::tests` so it can exercise both public
//! unparsing entry points (`UnparserEngine::unparse_document`) and `pub(crate)` internal
//! kernel helpers (`write_prefix_length`, `is_empty_infoset_element`, and
//! `apply_escape_scheme_for_elem`) directly against compiled `SemanticSchema` fixtures.
//!
//! # Key Invariants Tested
//! - **Prefix-length resolution**: Dynamic `dfdl:byteOrder` evaluation for binary prefixes,
//!   non-byte-multiple `lengthUnits="bits"` text and nibble-packed (`Packed`, `Bcd`,
//!   `Ibm4690Packed`) prefixes, sub-byte bit-offset payload counting, nested prefix-of-prefix
//!   bit-order checks and alignment replay, and `prefixIncludesPrefixLength` divisibility.
//! - **Nil & padding semantics**: Raw-byte pad entities (`%#rFF;`) under strict UTF-8
//!   `encodingErrorPolicy="error"`, UTF-16BE `xs:minLength` padding, non-byte-aligned
//!   `LiteralCharacter` nils with `fillByte` trailing bits, refusal to truncate `LogicalValue`
//!   nils, `encodingErrorPolicy="error"` checks on unmappable nil pad characters, and complex
//!   `xsi:nil="true"` validation.
//! - **Emptiness & escaping**: `is_empty_infoset_element` distinctions across `EscapeBlock`
//!   (`generateEscapeBlock="always"`), padded/binary nils, `%WSP*;` nils, and `xs:hexBinary`
//!   logical nils; plus `EscapeCharacterPolicy` (`Delimiters` vs `All`), EBCDIC raw-byte
//!   separators (`%#r6B;`), and bounded `LengthKind::Explicit` ancestor delimiter shielding.
//!
//! # Normative References
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and Mandatory Text Alignment (MTA)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and bounded-ancestor scoping
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length (`prefixLengthType`, `prefixIncludesPrefixLength`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text representation, `textPadKind`, and `encodingErrorPolicy`
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape schemes (`escapeCharacter`, `escapeBlock`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Packed, BCD, and IBM 4690 packed binary numbers
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil value representation (`nilKind`, `nilValue`)
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Sequence separator suppression (`anyEmpty`)
//!
//! # Internal Architecture & Mechanics Exercised
//! - **Prefix-length resolution (`write_prefix_length_desc`, `emit_prefix_text_payload`,
//!   `write_nibble_packed_bytes`)**: Resolves effective byte order dynamically when
//!   `PrefixLengthDescriptor::byte_order` is `None`; validates `bitOrder` transitions at byte
//!   boundaries; computes `target_bytes = prefix_bits / 8` for text prefixes with trailing
//!   `fillByte` padding; enforces nibble-multiple padding for `Packed`/`Bcd`/`Ibm4690Packed`;
//!   and executes two-pass complex replay whenever outer prefix width alters child alignment.
//! - **Sub-byte payload length accounting (`count_payload_length_units`)**: Re-packs
//!   bit-shifted sub-writer buffers via `suspensions::write_bit_chunk` without flushing trailing
//!   partial bits so synthetic leading offset bits never inflate `lengthUnits="characters"`.
//! - **Nil & padding semantics (`unparse_bounded_nil_bytes`, `is_empty_infoset_element`)**:
//!   Handles `%#rXX;` raw-byte entities under strict UTF-8 `encodingErrorPolicy="error"`,
//!   enforces ASCII/charset mappability on Unicode `textPadChar`, rejects truncation on
//!   `LogicalValue` nils, validates complex `xsi:nil="true"` childless invariants, and
//!   distinguishes non-empty padded/binary nils from `%WSP*;` / `%ES;` empty representations.
//! - **Escape schemes (`apply_escape_scheme_for_elem`, `escape_text_with_encoding`)**:
//!   Advances past `best_len` on matched multi-character delimiters under `Delimiters`, maps
//!   raw-byte delimiters (`%#r6B;`) in the element's wire encoding (`Ebcdic`), splits
//!   whitespace-separated alternatives, and stops ancestor walks at `LengthKind::Explicit`.
//!
//! # Test Harness & `no_std` Conventions
//! - Fixtures construct schema IR directly via `SchemaBuilder` (bypassing XML parser overhead)
//!   and compile to `SemanticSchema` with `build_semantic()` so all expression ASTs,
//!   escape-scheme pools, and nil plans are exercised identically to compiled XSD/DFDL schemas.
//! - All allocations use `alloc` types (`Box`, `Vec`, `String`) compatible with `no_std`, and
//!   all wire outputs are captured deterministically in `BitWriter<VecByteSink>`.
//!
//! # Test Coverage Matrix
//! ```text
//! Suite                          Case    Target Mechanism                          Expected Outcome
//! ------------------------------ ------- ----------------------------------------- ----------------------------
//! test_wave_pu12_domain1_unparser P1-2   Dynamic `{ ../bo }` on binary prefix      Little-endian `0x02 0x00`
//!                                 P1-3   12-bit text & Packed/BCD/IBM4690 prefix   12b position + Unparse on 12
//!                                 P1-4   4-bit offset `count_payload_length_units` Char count `1` (`0xA1 0x41`)
//!                                 P1-5a  Nested `bitOrder` off byte boundary       `SchemaDefinition` error
//!                                 P1-5b  Binary-outer + text-inner nested prefix   `b'2', 0x00, 0x05`
//!                                 P1-5c  Complex nested text prefix alignment      Replay `"\x0213XY\x00\x00\x00..."`
//!                                 P2-1   Non-divisible `prefixIncludesPrefixLength` `SchemaDefinition` vs `0x02`
//!                                 P2-2   Unmappable `textPadChar` on nil element   `Unparse` (`UnmappableChar...`)
//! test_wave_pu20_domain3_unparser P1-15  Raw byte `%#rFF;` pad under strict UTF-8  `b"hi\xFF\xFF"`
//!                                 P1-16  UTF-16BE delimited `xs:minLength="3"`     `b"\x00a\x00 \x00 "`
//!                                 P1-18  17-bit binary `LiteralCharacter` nil      `b"--\x80"`
//!                                 P1-19  `LogicalValue` nil with `truncate=yes`    `Unparse` error
//!                                 P1-20  Empty string with `EscapeBlock::Always`   `is_empty == false`
//! test_wave_pu32_domain3_unparser P1-12  `EscapeCharacterPolicy::Delimiters` / `All` Escaped wire + round-trip
//!                                 P1-15  EBCDIC separator `%#r6B;` (`','` != `'k'`) `EBCDIC("a/,k,z")` + round-trip
//!                                 P1-16  `is_empty_infoset_element` on 4 nil kinds `pad/bin=false`, `wsp/hx=true`
//!                                 P1-17  Complex `xsi:nil="true"` invariants       `"[]"` vs `Unparse` errors
//!                                 P2-8   `apply_escape_scheme_for_elem` scoping    Bounded `mid` stops walk
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::*;
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::schema::semantic::SemanticSchema;
#[allow(unused_imports)]
use alloc::boxed::Box;

/// Regression test suite for Wave PU12 Domain 1 covering prefix-length encoding,
/// bit-offset payload length counting, nested prefix alignment replay, and nil pad-char
/// encoding validation in `UnparserEngine`.
///
/// # Scenarios Verified
/// 1. **P1-2 (Dynamic `byteOrder` inheritance on `prefixLengthType`)**: Verifies that a
///    binary `PrefixLengthDescriptor` with `byte_order: None` inherits the parent element's
///    dynamically evaluated `{ ../bo }` (`littleEndian`) across `xs:string`, `xs:hexBinary`,
///    and complex elements, emitting `0x02 0x00` instead of big-endian `0x00 0x02`.
/// 2. **P1-3 (Non-byte-multiple 12-bit prefixes)**: Verifies `write_prefix_length` for
///    12-bit (`lengthUnits="bits"`) text prefixes (zero-padded ASCII `'5'` + 4 trailing fill
///    bits, plus `DFDLErrorKind::Unparse` overflow on `12`) and 12-bit nibble-packed binary
///    prefixes (`BinaryNumberRep::Packed`, `Bcd`, and `Ibm4690Packed`), confirming exact
///    bit cursor position `12` before appending a 4-bit `0xF` marker.
/// 3. **P1-4 (Sub-byte offset payload character counting)**: Verifies that
///    `count_payload_length_units` strips synthetic leading sub-writer offset bits when
///    a `lengthUnits="characters"` complex element starts at bit offset 4, emitting a
///    4-bit count of `1` (`0xA1`) rather than `2`.
/// 4. **P1-5 (Nested prefix validation, order, and alignment replay)**:
///    - **P1-5a**: Rejects a nested prefix specifying `bit_order: LeastSignificantBitFirst`
///      when the writer sits at a non-byte-aligned bit position (`3` bits written) with
///      `DFDLErrorKind::SchemaDefinition`.
///    - **P1-5b**: Emits a binary-outer (`xs:unsignedShort`, 2 bytes) prefix preceded by a
///      text-inner (`xs:unsignedByte`, 1 byte `'2'`) prefix (`b'2', 0x00, 0x05`).
///    - **P1-5c**: Exercises multi-pass prefix replay when a variable-width text outer
///      prefix (`xs:int`) shifts a 4-byte-aligned child element `b`, updating the inner/outer
///      lengths from pass-0 (`"10"`, 0 fill) to pass-1 (`"13"`, 3 fill bytes).
/// 5. **P2-1 (`prefixIncludesPrefixLength` divisibility)**: Raises
///    `DFDLErrorKind::SchemaDefinition` when `prefixIncludesPrefixLength="yes"` pairs a
///    1-byte binary prefix with 2-byte UTF-16BE `lengthUnits="characters"`, while
///    `prefixIncludesPrefixLength="no"` succeeds (`0x02`).
/// 6. **P2-2 (`unparse_bounded_nil_bytes` pad-char encoding check)**: Verifies that an
///    unmappable `textPadChar` (`'é'`) under ASCII with `encodingErrorPolicy="error"` fails
///    with `DFDLErrorKind::Unparse` and `"UnmappableCharacterException"`.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and Mandatory Text Alignment
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length and `prefixIncludesPrefixLength`
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text `encodingErrorPolicy` and `textPadKind`
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Packed, BCD, and IBM 4690 packed representations
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Bounded literal-value nil unparsing
///
/// # Wire Layouts Verified
/// ```text
/// P1-2  : "littleEndian," + [0x02,0x00] "hi" + "," + [0x02,0x00] [0xAB,0xCD] + "," + [0x02,0x00] "xy"
/// P1-3  : [b'5'] [fill:0000 | 0xF]  (12-bit text prefix + 4-bit sentinel)
///         Packed: [0x05, 0xFF]  BCD: [0x00, 0x5F]  IBM4690: [0xFF, 0x5F]
/// P1-4  : [pad4:0xA (4b) | pcx_len:0x1 (4b)] [c:0x41 'A' (8b)]
/// P1-5b : [b'2'] [0x00, 0x05]
/// P1-5c : Pass 0: inner=0x01? -> outer="10" -> a[2..4] -> 0 pad -> b[4..12] (len=10)
///         Pass 1: inner=0x02 + outer="13" -> a[3..5] -> 3x 0x00 fill -> b[8..16] (len=13)
/// ```
///
/// # Implementation Invariants Exercised
/// - `PrefixLengthDescriptor::byte_order == None` delegates endianness resolution to
///   `UnparserEngine::eff_byte_order(term)` so dynamic `{ ../bo }` XPath expressions apply
///   identically across text strings, `xs:hexBinary`, and complex elements.
/// - `emit_prefix_text_payload` computes `target_bytes = prefix_bits / 8`, rejects multi-byte
///   overflows with `DFDLErrorKind::Unparse`, and pads remaining sub-byte bits up to
///   `prefix_bits` with `fillByte`.
/// - `write_nibble_packed_bytes` pads odd-nibble widths (`8k + 4` bits) using representation-
///   specific high nibbles (`0x0` for Packed/BCD, `0xF` for IBM 4690) and suppresses any
///   synthetic alignment pad nibble produced by the encoder.
/// - `count_payload_length_units` re-packs bit-shifted sub-writer buffers via
///   `suspensions::write_bit_chunk` without flushing trailing partial bits so only whole
///   payload bytes/characters are counted.
/// - `write_prefix_length_desc` rejects nested `bit_order` overrides off byte boundaries with
///   `DFDLErrorKind::SchemaDefinition`, and complex prefix replay re-evaluates child alignment
///   whenever the outer prefix width changes between pass 0 and pass 1.
///
/// # Edge Cases & Error Conditions
/// - Value `12` in a 12-bit (`1` whole byte) text prefix triggers `DFDLErrorKind::Unparse`
///   rather than truncating `"12"` to `"1"`.
/// - Nested `bit_order: Some(LeastSignificantBitFirst)` at bit offset `3` fails immediately
///   with `DFDLErrorKind::SchemaDefinition` (byte-alignment precondition).
/// - `prefixIncludesPrefixLength="yes"` with a 1-byte prefix and 2-byte UTF-16BE characters
///   raises `DFDLErrorKind::SchemaDefinition` due to non-integral unit division.
/// - Unmappable `textPadChar` (`'é'`) under ASCII with `encodingErrorPolicy="error"` fails
///   bounded nil unparsing with `DFDLErrorKind::Unparse` (`"UnmappableCharacterException"`).
#[test]
fn test_wave_pu12_domain1_unparser() {
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};
    use dfdl_core::schema::common::{PrefixLengthDescriptor};
    use dfdl_core::schema::types::{AlignmentKind, BinaryNumberRep, LengthKind, LengthUnits, Representation, TextJustification, TextPadKind};

    // P1-2: Dynamic byteOrder evaluates for binary prefixLengthType on xs:string, xs:hexBinary, and Complex.
    // Arrange: build a comma-separated sequence `[bo, s, hb, cx]` where `s`, `hb`, and `cx`
    // evaluate `dfdl:byteOrder="{ ../bo }"` dynamically from sibling `bo` and share a 2-byte
    // binary prefix descriptor with `byte_order: None` (inheriting the element's byte order).
    let mut b2 = SchemaBuilder::new();
    // Descriptor omits an explicit `byte_order` so `write_prefix_length_desc` falls back
    // to `eff_byte_order(term)`, picking up the dynamically evaluated `{ ../bo }`.
    let pfx_le_inheriting = PrefixLengthDescriptor {
        // 16-bit unsigned binary prefix type (`xs:unsignedShort`).
        name: "xs:unsignedShort".into(),
        // Binary integer encoding so byte order controls wire endianness.
        representation: Representation::Binary,
        // Fixed 2-byte prefix width.
        length: Some(2),
        // Express prefix width in bytes (16 bits).
        length_units: LengthUnits::Bytes,
        // Leaving `byte_order` as `None` forces inheritance from the prefixed element.
        byte_order: None,
        // Inherit default signedness (`false` for unsigned), encoding, and padding settings.
        ..Default::default()
    };
    // Element `bo`: delimited text string carrying `"littleEndian"` for child XPath lookups.
    let bo_id = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("bo"),
            TermKind::Element(CompiledElement {
                // Local QName `"bo"` referenced by sibling `{ ../bo }` expressions.
                name: dfdl_core::types::QName::local("bo"),
                // Simple string holding the byte-order keyword read via `{ ../bo }`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Mandatory single scalar occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar with no schema default.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Delimited text up to the enclosing sequence's `,` infix separator.
                representation: Representation::Text,
                // Consumes up to `,` separator in `seq2`.
                length_kind: LengthKind::Delimited,
                ..Default::default()
            },
        )
        .unwrap();
    // Element `s`: prefixed text `xs:string` whose 2-byte binary length prefix must adopt
    // the dynamically evaluated `littleEndian` byte order from `../bo`.
    let s_id = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(CompiledElement {
                // Local QName `"s"` within the root sequence.
                name: dfdl_core::types::QName::local("s"),
                // Prefixed simple string (`"hi"`, 2 ASCII/UTF-8 bytes).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Single required occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                // Simple value element cannot carry `xsi:nil`.
                is_nillable: false,
                // No schema default; value comes directly from the infoset.
                default_value: None,
            }),
            ResolvedProperties {
                // String payload is text, while its length prefix is binary.
                representation: Representation::Text,
                // Dynamic DFDL expression resolving byteOrder relative to parent `root`.
                // `parse_byte_order` wraps `{ ../bo }` into a runtime `DfdlProp::Expr`.
                byte_order_prop: dfdl_core::schema::types::DfdlProp::parse_with(
                    "{ ../bo }",
                    dfdl_core::expr::properties::parse_byte_order,
                )
                .unwrap(),
                // Measure payload in bytes and prepend the 2-byte inheriting prefix.
                length_kind: LengthKind::Prefixed,
                // Express prefix length count in bytes (`2` for `"hi"`).
                length_units: LengthUnits::Bytes,
                // Clone descriptor (`byte_order: None`) so prefix inherits `s`'s dynamic byteOrder.
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    // Element `hb`: prefixed binary `xs:hexBinary` exercising dynamic byteOrder inheritance
    // on the binary simple-type prefix path.
    let hb_id = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("hb"),
            TermKind::Element(CompiledElement {
                // Local QName `"hb"` within the root sequence.
                name: dfdl_core::types::QName::local("hb"),
                // Binary hexBinary scalar (`[0xAB, 0xCD]`).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::HexBinary),
                // Single required occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable binary element with no default value.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Binary hexBinary payload still propagates `{ ../bo }` to its length prefix.
                representation: Representation::Binary,
                // Evaluate `{ ../bo }` on `hb` so `eff_byte_order(hb)` returns `LittleEndian`.
                byte_order_prop: dfdl_core::schema::types::DfdlProp::parse_with(
                    "{ ../bo }",
                    dfdl_core::expr::properties::parse_byte_order,
                )
                .unwrap(),
                // Prefix encodes byte count of the raw hexBinary octets (`0xAB 0xCD` -> 2).
                length_kind: LengthKind::Prefixed,
                // Length units in bytes so prefix equals `2`.
                length_units: LengthUnits::Bytes,
                // Inherit `LittleEndian` into the 2-byte `xs:unsignedShort` prefix.
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting.clone())),
                ..Default::default()
            },
        )
        .unwrap();
    // Inner child `inner` (2-byte explicit text) inside complex element `cx`.
    let cx_inner = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("inner"),
            TermKind::Element(CompiledElement {
                // Local QName `"inner"` inside `cx_seq`.
                name: dfdl_core::types::QName::local("inner"),
                // Simple 2-byte text child inside complex element `cx`.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Single required occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Fixed 2-byte explicit string payload (`"xy"`).
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                // Both `length_prop` and `length` are set to 2 bytes for explicit sizing.
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(2)),
                length: Some(2),
                // Byte-length units for fixed-width inner text.
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Sequence model group wrapping `inner` inside complex element `cx`.
    let cx_seq = b2
        .add_term(
            dfdl_core::types::QName::local("cx_seq"),
            TermKind::Sequence(CompiledSequence {
                // Single child sequence forming the body of complex element `cx`.
                members: alloc::vec![cx_inner],
            }),
        )
        .unwrap();
    // Complex element `cx` exercising dynamic byteOrder inheritance on complex prefix unparsing.
    let cx_id = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("cx"),
            TermKind::Element(CompiledElement {
                // Local QName `"cx"` as final member of `seq2`.
                name: dfdl_core::types::QName::local("cx"),
                // Complex content wraps `cx_seq` (`[inner]`).
                type_ir: CompiledType::Complex(cx_seq),
                // Single required complex occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Complex element evaluates `{ ../bo }` on its own path and passes it to prefix.
                byte_order_prop: dfdl_core::schema::types::DfdlProp::parse_with(
                    "{ ../bo }",
                    dfdl_core::expr::properties::parse_byte_order,
                )
                .unwrap(),
                // Complex element prefix measures `cx_seq`'s serialized payload in bytes (`2`).
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                // Move the last copy of `pfx_le_inheriting` (`byte_order: None`) into `cx`.
                prefix_length_type: Some(alloc::boxed::Box::new(pfx_le_inheriting)),
                ..Default::default()
            },
        )
        .unwrap();
    // Outer infix comma-delimited sequence joining `bo`, `s`, `hb`, and `cx`.
    let seq2 = b2
        .add_term_with_props(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Sequence order ensures `bo` is unparsed (and addressable) before `s`, `hb`, `cx`.
                members: alloc::vec![bo_id, s_id, hb_id, cx_id],
            }),
            ResolvedProperties {
                // Infix `,` separator terminates `bo` and separates `s`, `hb`, and `cx`.
                separator_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Root complex element wrapping `seq2` and compile semantic schema.
    let r2 = b2
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Top-level document root element.
                name: dfdl_core::types::QName::local("root"),
                type_ir: CompiledType::Complex(seq2),
                // Root occurs once (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b2.set_root(r2);
    // Compile the SchemaBuilder IR into `SemanticSchema` (resolving XPath ASTs and pools).
    let sch2 = b2.build_semantic().unwrap();
    // Build infoset with `bo = "littleEndian"`, `s = "hi"` (2B), `hb = [0xAB, 0xCD]` (2B),
    // and `cx/inner = "xy"` (2B).
    let mut doc2_root = InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Child 0 (`bo`): provides `"littleEndian"` for `{ ../bo }` on subsequent siblings.
    doc2_root
        // Appends `bo` into `root`'s ordered child list.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Simple element `bo` with value `"littleEndian"`.
            dfdl_core::types::QName::local("bo"),
            ElementState::Value(DfdlValue::String("littleEndian".into())),
        )))
        .unwrap();
    // Child 1 (`s`): 2-byte UTF-8/ASCII string `"hi"`.
    doc2_root
        // Appends `s` whose prefix evaluates `{ ../bo }` to LittleEndian.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Simple element `s` with 2-byte text `"hi"`.
            dfdl_core::types::QName::local("s"),
            ElementState::Value(DfdlValue::String("hi".into())),
        )))
        .unwrap();
    // Child 2 (`hb`): 2-byte binary hexBinary `[0xAB, 0xCD]`.
    doc2_root
        // Appends `hb` whose prefix evaluates `{ ../bo }` to LittleEndian.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Simple element `hb` with 2-byte binary payload `[0xAB, 0xCD]`.
            dfdl_core::types::QName::local("hb"),
            ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])),
        )))
        .unwrap();
    // Child 3 (`cx`): complex wrapper containing 2-byte `inner = "xy"`.
    let mut cx_el = InfosetElement::complex(dfdl_core::types::QName::local("cx"));
    // Populate `cx`'s single child `inner = "xy"`.
    cx_el
        // Attaches `inner` inside complex element `cx`.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            // 2-byte fixed string `"xy"` counted by `cx`'s 2-byte LE prefix.
            dfdl_core::types::QName::local("inner"),
            ElementState::Value(DfdlValue::String("xy".into())),
        )))
        .unwrap();
    // Attach populated complex element `cx` as final child of `root`.
    doc2_root.try_add_child(InfosetNode::Element(cx_el)).unwrap();
    // Act: initialize writer with `ByteOrder::BigEndian` default to confirm the dynamic
    // `{ ../bo }` expression overrides it on every prefixed element.
    let mut w2 = BitWriter::new(
        // In-memory byte sink capturing unparsed output.
        VecByteSink::new(),
        // Standard MSB-first bit ordering and big-endian default byte ordering.
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Unparse the complete document tree from `doc2_root`.
    UnparserEngine::new(&sch2, &mut w2)
        // Wrap `doc2_root` as a standalone `InfosetDocument`.
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(doc2_root))
        .unwrap();
    // Assert: each 2-byte prefix encodes length 2 in little-endian (`\x02\x00`), not `\x00\x02`.
    assert_eq!(
        // Extract raw byte buffer from `VecByteSink`.
        w2.into_sink().into_vec(),
        b"littleEndian,\x02\x00hi,\x02\x00\xAB\xCD,\x02\x00xy"
    );

    // P1-3: Non-byte-multiple lengthUnits="bits" text & Packed/BCD/IBM4690 prefixes.
    // Arrange: 12-bit text prefix (`target_bytes = 12 / 8 = 1` whole char byte + 4 trailing
    // fill bits), padded with `'0'` when enabled.
    let mut w_bits_txt = BitWriter::new(
        // Sink for 12-bit text prefix + 4-bit `0xF` trailing nibble.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let txt12_props = ResolvedProperties {
        // Parent element uses text representation and bit-level prefix length units.
        representation: Representation::Text,
        // Prefixed element with bit-level payload measurement.
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bits,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            // Textual `xs:unsignedInt` prefix occupying 12 bits (`target_bytes = 1` + 4 fill bits).
            name: "xs:unsignedInt".into(),
            // Text-represented numeric prefix formats integer value as ASCII digits.
            representation: Representation::Text,
            // 12-bit width (`1` whole ASCII byte + `4` sub-byte `fillByte` bits).
            length: Some(12),
            length_units: LengthUnits::Bits,
            // PadChar `'0'` is configured, though `target_bytes = 1` leaves 0 whole char pad slots.
            text_pad_kind: Some(TextPadKind::PadChar),
            pad_char: Some('0'),
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        // Act: write value `5` into the 12-bit text prefix, verify cursor reaches bit 12,
        // and append a 4-bit `0xF` marker to flush the second byte cleanly.
        let (s_txt12, rid_txt12) = crate::tests::build_test_term_schema(
            // Single-element test schema with `txt12_props`.
            txt12_props.clone(),
            DfdlSimpleType::String,
            false,
        );
        // Construct engine directly over `w_bits_txt` to invoke `write_prefix_length`.
        let mut eng = UnparserEngine::new(&s_txt12, &mut w_bits_txt);
        // Write prefix length value `5` into the 12-bit text prefix field.
        eng.write_prefix_length(5, s_txt12.semantic_term(rid_txt12).unwrap())
            .unwrap();
        // Confirm exact bit width emitted (`12` bits: 8-bit `'5'` + 4-bit `fillByte` padding).
        assert_eq!(eng.writer.position().0, 12);
        // Write trailing 4 bits (`0xF`) to complete the second byte (`0x0F`).
        eng.writer.write_bits(0xF, 4).unwrap();
    }
    // Assert: byte 0 is ASCII `'5'` (8 bits), byte 1 has 4 zero fill bits (`0x0_`) + `0xF`.
    assert_eq!(w_bits_txt.into_sink().into_vec(), alloc::vec![b'5', 0x0F]);
    // Overflow check: value `12` encodes to 2 ASCII bytes (`"12"`), exceeding `target_bytes = 1`
    // for a 12-bit text prefix and raising `DFDLErrorKind::Unparse`.
    let mut w_bits_ovf = BitWriter::new(
        // Separate sink for overflow path (writer remains empty/unused on error).
        VecByteSink::new(),
        // MSB-first / big-endian writer matching the valid 12-bit case above.
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Reuse 12-bit text prefix schema to test length overflow handling.
        let (s_txt12, rid_txt12) = crate::tests::build_test_term_schema(
            // Move `txt12_props` now that no further tests need it.
            txt12_props,
            // Simple `xs:string` element, non-nillable.
            DfdlSimpleType::String,
            false,
        );
        // Multi-digit `"12"` (2 bytes) cannot fit inside `12 / 8 = 1` whole character byte.
        assert_eq!(
            UnparserEngine::new(&s_txt12, &mut w_bits_ovf)
                // Value `12` exceeds 1-byte text capacity and must fail before writing partial bits.
                .write_prefix_length(12, s_txt12.semantic_term(rid_txt12).unwrap())
                .unwrap_err()
                // Expect `DFDLErrorKind::Unparse` (runtime data error, not `SchemaDefinition`).
                .kind,
            DFDLErrorKind::Unparse
        );
    }

    // Exercise 12-bit (3-nibble) binary prefix serialization across Packed, BCD, and IBM4690:
    // - Packed (`5`): `[pad 0x0, digit 0x5, sign 0xF]` -> 12 bits + trailing `0xF` = `[0x05, 0xFF]`.
    // - BCD (`5`): `[pad 0x0, pad 0x0, digit 0x5]` -> 12 bits + trailing `0xF` = `[0x00, 0x5F]`.
    // - IBM4690 (`5`): `[pad 0xF, pad 0xF, digit 0x5]` -> 12 bits + trailing `0xF` = `[0xFF, 0x5F]`.
    for (rep, expected_bytes) in [
        // Standard packed decimal: unsigned positive sign nibble `0xF` at LSB, `0x0` high pad.
        (BinaryNumberRep::Packed, alloc::vec![0x05, 0xFF]),
        // BCD: 3 BCD digits (`0`, `0`, `5`), no sign nibble, `0x0` high pad.
        (BinaryNumberRep::Bcd, alloc::vec![0x00, 0x5F]),
        // IBM 4690 packed: `0xF` high-nibble padding instead of `0x0`.
        (BinaryNumberRep::Ibm4690Packed, alloc::vec![0xFF, 0x5F]),
    ] {
        // Fresh MSB-first writer for each 12-bit nibble-packed variant.
        let mut w_nib = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let nib_props = ResolvedProperties {
            // Prefixed element whose binary prefix uses `rep` nibble encoding.
            length_kind: LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                // Binary `xs:unsignedInt` using the loop's nibble-packed `BinaryNumberRep`.
                name: "xs:unsignedInt".into(),
                representation: Representation::Binary,
                // Selects Packed (signed nibble), BCD (zero-padded), or IBM4690 (0xF-padded).
                binary_number_rep: rep,
                // Odd-nibble 12-bit width (`3` nibbles) exercises sub-byte nibble padding.
                length: Some(12),
                // Bit-level prefix length units (`12` bits = 3 nibbles).
                length_units: LengthUnits::Bits,
                ..Default::default()
            })),
            ..Default::default()
        };
        // Act: emit the 12-bit nibble-packed prefix for `5` and confirm cursor is at bit 12.
        {
            let (s_nib, rid_nib) = crate::tests::build_test_term_schema(
                // Build single-element schema carrying the nibble-packed prefix descriptor.
                nib_props,
                // Prefixed element type `xs:string`, non-nillable.
                DfdlSimpleType::String,
                false,
            );
            // Construct engine directly over `w_nib` to invoke `write_prefix_length`.
            let mut eng = UnparserEngine::new(&s_nib, &mut w_nib);
            // Emit 3 nibbles (12 bits) for length `5`.
            eng.write_prefix_length(5, s_nib.semantic_term(rid_nib).unwrap())
                .unwrap();
            // Bit cursor must sit at 12 (byte 1, nibble 1) with no implicit byte rounding.
            assert_eq!(eng.writer.position().0, 12);
            // Append 4-bit `0xF` sentinel so the partial second byte flushes deterministically.
            eng.writer.write_bits(0xF, 4).unwrap();
        }
        // Assert: exact 2-byte big-endian nibble layout matches each decimal encoding's pad rules.
        assert_eq!(w_nib.into_sink().into_vec(), expected_bytes);
    }

    // P1-4: count_payload_length_units ignores synthetic sub-writer leading offset bits for characters.
    // Arrange: write a 4-bit binary `pad4` element (`0xA`) so the following `pcx` complex
    // element begins at bit offset 4; `pcx` has a 4-bit binary prefix (`0..8` bits total so
    // payload starts at bit offset 8, i.e., byte-aligned, or sub-writer starts at offset 4).
    let mut b4 = SchemaBuilder::new();
    // Leading 4-bit unsigned integer shifting the subsequent sibling onto a half-byte boundary.
    let pad4 = b4
        .add_term_with_props(
            dfdl_core::types::QName::local("pad4"),
            TermKind::Element(CompiledElement {
                // Local QName `"pad4"` preceding `pcx`.
                name: dfdl_core::types::QName::local("pad4"),
                // 4-bit unsigned integer `0xA` placed in the high nibble of byte 0.
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::UnsignedInt),
                // Required single scalar (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // 4-bit binary integer (`0xA`) leaves the stream at bit offset 4.
                representation: Representation::Binary,
                length_kind: LengthKind::Explicit,
                // Constant 4-bit explicit width (half-byte).
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(4)),
                // Mirror constant length `4` in resolved properties.
                length: Some(4),
                // Bit units (`4` bits).
                length_units: LengthUnits::Bits,
                ..Default::default()
            },
        )
        .unwrap();
    // 1-byte ASCII child element `c` with `alignment_kind: Manual` (1-bit aligned) so no
    // automatic alignment fill is inserted before it.
    let c_ch = b4
        .add_term_with_props(
            dfdl_core::types::QName::local("c"),
            TermKind::Element(CompiledElement {
                // Local QName `"c"` inside `pseq`.
                name: dfdl_core::types::QName::local("c"),
                // 1-byte ASCII character payload (`"A"`).
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Single required occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Manual 1-bit alignment prevents automatic MTA byte padding on `c`.
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                // Explicitly disable byte alignment (`1 bit`, `Manual`) across sub-writer boundary.
                alignment: 1,
                alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                // Fixed 1-byte (`"A"`) payload.
                length_kind: LengthKind::Explicit,
                // Constant 1-byte length (`"A"`).
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(1)),
                length: Some(1),
                // Byte units (`1` byte = 8 bits).
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Sequence inside `pcx` holding the single ASCII character element `c`.
    let p_seq = b4
        .add_term(
            dfdl_core::types::QName::local("pseq"),
            TermKind::Sequence(CompiledSequence {
                // Single child sequence forming the complex payload measured in characters.
                members: alloc::vec![c_ch],
            }),
        )
        .unwrap();
    // Prefixed complex element `pcx` measuring payload length in `LengthUnits::Characters`
    // via a 4-bit binary prefix descriptor.
    let p_cx = b4
        .add_term_with_props(
            dfdl_core::types::QName::local("pcx"),
            TermKind::Element(CompiledElement {
                // Local QName `"pcx"` starting at bit offset 4 immediately after `pad4`.
                name: dfdl_core::types::QName::local("pcx"),
                // Complex content `p_seq` unparsed into a sub-writer seeded with 4 pad bits.
                type_ir: CompiledType::Complex(p_seq),
                // Single required complex occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Character length accounting uses ASCII encoding and manual 1-bit alignment
                // so the 4-bit prefix immediately follows `pad4` without fill bits.
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                // Manual 1-bit alignment preserves the 4-bit offset entering `pcx`.
                alignment: 1,
                alignment_units: dfdl_core::schema::types::AlignmentUnits::Bits,
                alignment_kind: AlignmentKind::Manual,
                // Complex element prefix stores character count (`1`), not byte/bit-padded count.
                length_kind: LengthKind::Prefixed,
                // `Characters` triggers `count_payload_length_units` character decoding path.
                length_units: LengthUnits::Characters,
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    // 4-bit binary prefix (`0x1`) paired with 4-bit `pad4` (`0xA`) forms `0xA1`.
                    name: "xs:unsignedByte".into(),
                    representation: Representation::Binary,
                    // 4-bit binary integer holding character count `1`.
                    length: Some(4),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    // Root sequence `[pad4, pcx]` and root complex element.
    let seq4 = b4
        .add_term(
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Ordered sequence placing `pad4` (4b) ahead of `pcx` (4b prefix + 8b payload).
                members: alloc::vec![pad4, p_cx],
            }),
        )
        .unwrap();
    let r4 = b4
        .add_term(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Root complex element wrapping `seq4`.
                name: dfdl_core::types::QName::local("root"),
                type_ir: CompiledType::Complex(seq4),
                // Single required root occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Register `root` as the document entry point and compile semantic schema `sch4`.
    b4.set_root(r4);
    let sch4 = b4.build_semantic().unwrap();
    // Populate infoset: `pad4 = 0xA`, `pcx/c = "A"`.
    let mut doc4 = InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // High-nibble padding element `pad4` = `0xA`.
    doc4.try_add_child(InfosetNode::Element(InfosetElement::simple(
        // 4-bit unsigned integer `0xA` placed at bits `[0..4)`.
        dfdl_core::types::QName::local("pad4"),
        ElementState::Value(DfdlValue::UnsignedInt(0xA)),
    )))
    .unwrap();
    // Complex element `pcx` whose sub-writer is seeded with `initial_pad_bits` when measuring `c`.
    let mut pcx4 = InfosetElement::complex(dfdl_core::types::QName::local("pcx"));
    // Single ASCII character child `c = "A"` (0x41).
    pcx4.try_add_child(InfosetNode::Element(InfosetElement::simple(
        // 1-byte ASCII character `'A'` placed at bits `[8..16)` after the 4-bit count prefix.
        dfdl_core::types::QName::local("c"),
        ElementState::Value(DfdlValue::String("A".into())),
    )))
    .unwrap();
    // Attach `pcx` after `pad4` inside root infoset element `doc4`.
    doc4.try_add_child(InfosetNode::Element(pcx4)).unwrap();
    // Act: unparse the document starting at byte/bit 0.
    let mut w4 = BitWriter::new(
        // In-memory byte sink receiving `[0xA1, 0x41]`.
        VecByteSink::new(),
        // Network MSB-first / big-endian bit ordering.
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute unparser so `pcx` runs `count_payload_length_units` with `initial_pad_bits = 4`.
    UnparserEngine::new(&sch4, &mut w4)
        // Unparse root `[pad4 (0..4b), pcx_prefix (4..8b), pcx/c (8..16b)]`.
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(doc4))
        .unwrap();
    // Assert: 4-bit 0xA + 4-bit char count 1 (not 2 despite bit-offset-4 sub-writer padding!) + b'A' (0x41).
    // Byte 0 = `(0xA << 4) | 0x1 = 0xA1`; Byte 1 = ASCII `'A'` (`0x41`).
    assert_eq!(w4.into_sink().into_vec(), alloc::vec![0xA1, 0x41]);

    // P1-5: Nested prefix bit_order validation, binary-outer/text-inner, and complex alignment replay.
    // P1-5a: nested desc.bit_order non-byte-boundary RSDE.
    // Advance writer by 3 bits so the nested prefix's `LeastSignificantBitFirst` override
    // is attempted at a non-byte-aligned offset, which violates DFDL §12.1.2 bitOrder rules.
    let mut w5_bo = BitWriter::new(
        VecByteSink::new(),
        // Start writer in MSB-first / big-endian mode before misaligned write.
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Write 3 arbitrary bits (`0b101`) to misalign the stream off the byte boundary.
    w5_bo.write_bits(0b101, 3).unwrap();
    // Outer text `xs:int` prefix has `bit_order: Some(LeastSignificantBitFirst)` and wraps a
    // 1-byte binary nested prefix (`xs:unsignedByte`) under `AlignmentKind::Manual`.
    let nested_bo_props = ResolvedProperties {
        // Manual alignment skips automatic byte-alignment before the prefix.
        alignment_kind: AlignmentKind::Manual,
        // Prefixed element measuring byte count.
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bytes,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            // Outer text prefix `xs:int` requests a bit-order transition to LSB-first.
            name: "xs:int".into(),
            representation: Representation::Text,
            // Explicit bitOrder change off a byte boundary is illegal per DFDL §12.1.2.
            bit_order: Some(BitOrder::LeastSignificantBitFirst),
            nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                // Inner 1-byte binary prefix describing the outer `xs:int` text length.
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                // Fixed 1-byte inner prefix length.
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            })),
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        // Act & Assert: switching `bitOrder` off a byte boundary triggers a SchemaDefinition error.
        let (s_nbo, rid_nbo) = crate::tests::build_test_term_schema(
            nested_bo_props,
            // Target element type `xs:string`, non-nillable.
            DfdlSimpleType::String,
            false,
        );
        // `write_prefix_length` validates bit-order transitions across nested descriptors
        // before emitting prefix bytes, surfacing `DFDLErrorKind::SchemaDefinition`.
        assert_eq!(
            UnparserEngine::new(&s_nbo, &mut w5_bo)
                .write_prefix_length(5, s_nbo.semantic_term(rid_nbo).unwrap())
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    // P1-5b: binary-outer + text-inner nested prefix.
    // Outer prefix is a 2-byte big-endian binary `xs:unsignedShort` (`0x00 0x05` for value 5),
    // prefixed by an inner 1-byte text `xs:unsignedByte` encoding the outer prefix's byte width (`'2'`).
    let bin_outer_props = ResolvedProperties {
        // Prefixed element with byte-level payload units.
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bytes,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            // Fixed 2-byte binary outer prefix encoding payload length `5`.
            name: "xs:unsignedShort".into(),
            representation: Representation::Binary,
            // Outer binary prefix occupies 2 bytes (`0x00 0x05`).
            length: Some(2),
            length_units: LengthUnits::Bytes,
            nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                // Inner 1-byte text prefix recording the 2-byte length of the outer prefix.
                name: "xs:unsignedByte".into(),
                representation: Representation::Text,
                // Inner text prefix occupies 1 byte (`b'2'`).
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            })),
            ..Default::default()
        })),
        ..Default::default()
    };
    // Fresh byte-aligned big-endian writer for the binary-outer / text-inner nested prefix check.
    let mut w5_bo2 = BitWriter::new(
        // Byte sink accumulating `[b'2', 0x00, 0x05]`.
        VecByteSink::new(),
        // MSB-first / big-endian bit and byte ordering.
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        // Act: write payload length `5` through the two-level nested descriptor.
        let (s_bo2, rid_bo2) = crate::tests::build_test_term_schema(
            // Single-element schema with binary-outer (`2B`) + text-inner (`1B`) descriptor.
            bin_outer_props,
            // Simple `xs:string` element, non-nillable.
            DfdlSimpleType::String,
            false,
        );
        // Emits text `'2'` (1B inner prefix) followed by `0x00 0x05` (2B outer binary prefix).
        UnparserEngine::new(&s_bo2, &mut w5_bo2)
            // Encode payload length `5` across both nested prefix levels.
            .write_prefix_length(5, s_bo2.semantic_term(rid_bo2).unwrap())
            .unwrap();
    }
    // Assert: inner text `'2'` (outer prefix length in bytes) followed by `0x00 0x05`.
    // Note: binary-outer prefix does not trigger alignment fill before its own 2 bytes.
    assert_eq!(w5_bo2.into_sink().into_vec(), alloc::vec![b'2', 0x00, 0x05]);

    // P1-5c: complex element with nested text prefix carrying alignment shift triggers replay.
    // Child `a`: 2-byte explicit text (`"XY"`).
    let mut b5c = SchemaBuilder::new();
    let a5c = b5c
        .add_term_with_props(
            dfdl_core::types::QName::local("a"),
            TermKind::Element(CompiledElement {
                // Local QName `"a"`, 2-byte text element preceding aligned sibling `b`.
                name: dfdl_core::types::QName::local("a"),
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // 2-byte text element `a` placed immediately after the outer text prefix.
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                // Fixed 2-byte width (`"XY"`).
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(2)),
                length: Some(2),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Child `b`: 8-byte explicit text with `alignment="4" alignmentUnits="bytes"` and
    // `alignmentKind="automatic"`, causing alignment padding to depend on the prefix's width.
    let b5c_child = b5c
        .add_term_with_props(
            dfdl_core::types::QName::local("b"),
            TermKind::Element(CompiledElement {
                // Local QName `"b"`, 8-byte text element aligned to 4-byte boundary.
                name: dfdl_core::types::QName::local("b"),
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required scalar occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // 4-byte alignment forces 0 fill bytes when `a` ends at byte 4, or 3 fill bytes
                // when `a` ends at byte 5 after the outer prefix grows from 1 byte to 2 bytes.
                alignment: 4,
                alignment_units: dfdl_core::schema::types::AlignmentUnits::Bytes,
                // Automatic alignment inserts fill bytes dynamically based on actual stream offset.
                alignment_kind: AlignmentKind::Automatic,
                // Explicit 8-byte string `"12345678"` aligned to a 4-byte boundary.
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(8)),
                length: Some(8),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            },
        )
        .unwrap();
    // Sequence `[a, b]` inside complex element `root`.
    let seq5c = b5c
        .add_term(
            // Model group sequence ordering `a` before 4-byte-aligned `b`.
            dfdl_core::types::QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                // Order `a` (2B) before 4-byte-aligned `b` (8B) so alignment depends on prefix width.
                members: alloc::vec![a5c, b5c_child],
            }),
        )
        .unwrap();
    // `root` has a variable-width delimited/unbounded text outer prefix (`xs:int`, no fixed
    // length) whose own byte length is prefixed by a 1-byte binary `xs:unsignedByte`.
    let r5c = b5c
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                // Complex root wrapping `[a, b]` under a nested prefixed length scheme.
                name: dfdl_core::types::QName::local("root"),
                // Complex content wraps `seq5c` (`[a, b]`).
                type_ir: CompiledType::Complex(seq5c),
                // Required single root occurrence (`[1..1]`), non-nillable.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable complex root with no schema default.
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                // Measure complex `root` payload in bytes (`2 + 3 + 8 = 13` bytes after replay).
                length_kind: LengthKind::Prefixed,
                // Byte length units for complex `root` payload.
                length_units: LengthUnits::Bytes,
                prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                    // Variable-length text `xs:int` (`"10"` or `"13"`) whose width depends on
                    // the alignment padding inside `root`.
                    name: "xs:int".into(),
                    // Textual prefix formats integer length as ASCII decimal digits.
                    representation: Representation::Text,
                    // Outer prefix length expressed in bytes (`2` bytes for `"13"`).
                    length_units: LengthUnits::Bytes,
                    nested: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                        // 1-byte binary prefix recording the byte count of the `"13"` string (`0x02`).
                        name: "xs:unsignedByte".into(),
                        representation: Representation::Binary,
                        // Fixed 1-byte unsigned integer (`0x02` for 2-char `"13"`).
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    // Register `root` and compile semantic schema for two-pass replay.
    b5c.set_root(r5c);
    let sch5c = b5c.build_semantic().unwrap();
    // Build infoset with `a = "XY"` and `b = "12345678"`.
    let mut doc5c = InfosetElement::complex(dfdl_core::types::QName::local("root"));
    // Child `a`: 2 bytes (`"XY"`).
    doc5c
        // Appends child `a = "XY"` before aligned child `b`.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("a"),
            ElementState::Value(DfdlValue::String("XY".into())),
        )))
        .unwrap();
    // Child `b`: 8 bytes (`"12345678"`), 4-byte aligned after `a`.
    doc5c
        // Appends child `b = "12345678"` requiring 4-byte alignment.
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            dfdl_core::types::QName::local("b"),
            ElementState::Value(DfdlValue::String("12345678".into())),
        )))
        .unwrap();
    // Act: unparse document so exact prefix-length replay converges on the aligned payload size.
    let mut w5c = BitWriter::new(
        // Byte sink for the full 16-byte replayed output.
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute two-pass complex prefix unparsing until prefix width + child alignment stabilize.
    UnparserEngine::new(&sch5c, &mut w5c)
        // Unparse `doc5c` starting at stream offset 0.
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(doc5c))
        .unwrap();
    // Pass 0 estimates 1-byte inner + 1-byte outer ("10") -> a at byte 2..4 -> 0 pad -> b 8B -> len=10 ->
    // Pass 1 replays at 1-byte inner (2) + 2-byte outer ("13") -> a at byte 3..5 -> 3 fill bytes -> b at byte 8..16!
    // Verify final converged byte stream:
    // - `[0]` = `0x02` (1-byte binary inner prefix = byte length of `"13"`)
    // - `[1..3]` = `"13"` (2-byte text outer prefix = `2 (a) + 3 (fill) + 8 (b)`)
    // - `[3..5]` = `"XY"` (`a`)
    // - `[5..8]` = `0x00 0x00 0x00` (3 automatic alignment fill bytes to 4-byte boundary)
    // - `[8..16]` = `"12345678"` (`b`)
    assert_eq!(
        // `[0] = 0x02`, `[1..3] = "13"`, `[3..5] = "XY"`, `[5..8] = 3 fill bytes`, `[8..16] = "12345678"`.
        w5c.into_sink().into_vec(),
        b"\x0213XY\x00\x00\x0012345678"
    );

    // P2-1: Non-divisible prefixIncludesPrefixLength="yes" raises SDE, while "no" succeeds.
    // Arrange: 1-byte binary `xs:unsignedByte` prefix combined with UTF-16BE (16-bit code
    // units) and `lengthUnits="characters"`. Because 8 bits is not divisible by 16 bits,
    // `prefixIncludesPrefixLength="yes"` cannot express the prefix's own size in characters.
    let mut w_p21 = BitWriter::new(
        VecByteSink::new(),
        // MSB-first / big-endian writer (not flushed on SDE error path).
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let p21_yes = ResolvedProperties {
        // UTF-16BE uses 2-byte (16-bit) code units.
        encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
        // Prefixed element measuring its payload in character units.
        length_kind: LengthKind::Prefixed,
        // Character units force `prefix_includes_prefix_length` conversion from bytes to chars.
        length_units: LengthUnits::Characters,
        // `true` requires prefix's own byte length (1 byte) to be divisible by char width (2 bytes).
        prefix_includes_prefix_length: true,
        prefix_length_type: Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
            // 1-byte binary prefix is not a whole multiple of UTF-16BE's 2-byte character unit.
            name: "xs:unsignedByte".into(),
            representation: Representation::Binary,
            // 8-bit prefix width cannot divide evenly by 16-bit UTF-16BE char width.
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        })),
        ..Default::default()
    };
    {
        // Act & Assert: `prefixIncludesPrefixLength="yes"` must fail with SchemaDefinition.
        let (s_p21_yes, rid_p21_yes) = crate::tests::build_test_term_schema(
            // Clone properties so `p21_no` can reuse the same descriptor with flag flipped.
            p21_yes.clone(),
            // String element using UTF-16BE character units.
            DfdlSimpleType::String,
            false,
        );
        // Converting a 1-byte prefix width into 2-byte UTF-16BE characters is non-integral (SDE).
        assert_eq!(
            // `write_prefix_length` checks `(prefix_bits % char_bits) == 0` before encoding.
            UnparserEngine::new(&s_p21_yes, &mut w_p21)
                // Attempt to write character length `2` with `prefixIncludesPrefixLength="yes"`.
                .write_prefix_length(2, s_p21_yes.semantic_term(rid_p21_yes).unwrap())
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }
    // Control case: flipping `prefix_includes_prefix_length` to `false` excludes the prefix's
    // own byte width from character-unit conversion and writes `0x02` cleanly.
    let p21_no = ResolvedProperties {
        // Disabling `prefixIncludesPrefixLength` skips dividing prefix size by char width.
        prefix_includes_prefix_length: false,
        ..p21_yes
    };
    // Fresh writer to verify the `prefixIncludesPrefixLength="no"` control case.
    let mut w_p21_no = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    {
        let (s_p21_no, rid_p21_no) = crate::tests::build_test_term_schema(
            p21_no,
            // Same `xs:string` element schema as above, now with `prefixIncludesPrefixLength="no"`.
            DfdlSimpleType::String,
            false,
        );
        // Writing character count `2` succeeds directly into the 1-byte binary prefix (`0x02`).
        UnparserEngine::new(&s_p21_no, &mut w_p21_no)
            // Emits 1-byte unsigned integer `0x02` directly.
            .write_prefix_length(2, s_p21_no.semantic_term(rid_p21_no).unwrap())
            .unwrap();
    }
    // Assert: raw prefix value `2` written as a single unsigned byte `0x02`.
    assert_eq!(w_p21_no.into_sink().into_vec(), alloc::vec![0x02]);

    // P2-2: unparse_bounded_nil_bytes enforces encodingErrorPolicy="error" on pad_char.
    // Arrange: 3-byte ASCII nil element (`nilValue="N"`, right-justified) whose `textPadChar`
    // is non-ASCII `'é'` (U+00E9) with `encoding_error_policy_error: true`.
    let mut b22 = SchemaBuilder::new();
    let nil_el_err = b22
        .add_term_with_props(
            dfdl_core::types::QName::local("n"),
            TermKind::Element(CompiledElement {
                // Single nillable string root `"n"`.
                name: dfdl_core::types::QName::local("n"),
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                // Required single occurrence (`[1..1]`).
                min_occurs: 1,
                max_occurs: Some(1),
                // Must be nillable to exercise `unparse_bounded_nil_bytes`.
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                // ASCII encoding with strict error policy rejects non-ASCII `'é'` pad character.
                representation: Representation::Text,
                encoding: dfdl_core::encoding::EncodingKind::Ascii,
                // Enforce strict unmappable-character diagnostics during nil pad emission.
                encoding_error_policy_error: true,
                // Bounded 3-byte field requires 2 bytes of padding around 1-byte nil literal `"N"`.
                length_kind: LengthKind::Explicit,
                length_prop: Some(dfdl_core::schema::types::DfdlProp::Constant(3)),
                length: Some(3),
                // Measure bounded nil width in bytes (`3` bytes total).
                length_units: LengthUnits::Bytes,
                // LiteralValue nil writes `"N"` and pads leftover width with `textPadChar`.
                nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                nil_value_prop: Some("N".into()),
                // Right-justification left-pads the `"N"` nil literal with `'é'`.
                text_pad_kind: TextPadKind::PadChar,
                // U+00E9 `'é'` is outside 7-bit US-ASCII (`0x00..=0x7F`).
                text_pad_char: "é".into(),
                text_string_justification: TextJustification::Right,
                ..Default::default()
            },
        )
        .unwrap();
    // Mark `"n"` as schema root and build semantic schema.
    b22.set_root(nil_el_err);
    let sch22_err = b22.build_semantic().unwrap();
    // Root infoset node in `ElementState::Nil` triggers bounded nil unparsing.
    let nil_doc = dfdl_core::infoset::InfosetDocument::with_root(InfosetElement::simple(
        // Simple infoset root in `Nil` state.
        dfdl_core::types::QName::local("n"),
        ElementState::Nil,
    ));
    // Act: unparsing `ElementState::Nil` triggers 2 bytes of pad-char encoding (`3 - 1 = 2`).
    let mut w22_err = BitWriter::new(
        // In-memory writer (unparse returns error before flushing).
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Capture `DFDLError` returned by `unparse_bounded_nil_bytes`.
    let err22 = UnparserEngine::new(&sch22_err, &mut w22_err)
        // Invokes `unparse_bounded_nil_bytes`, which validates `pad_char` against ASCII.
        .unparse_document(&nil_doc)
        .unwrap_err();
    // Assert: unmappable `'é'` is rejected with `Unparse` + `UnmappableCharacterException`.
    assert_eq!(err22.kind, DFDLErrorKind::Unparse);
    // Error message must identify `UnmappableCharacterException` per Daffodil diagnostic parity.
    assert!(err22.message.as_str().contains("UnmappableCharacterException"));
}


/// Regression tests for Wave PU20 (Domain 3: pad bytes, string `minLength` units, nils,
/// and empty escape blocks).
///
/// # Scenarios Verified
/// 1. **P1-15 (Raw byte pad entity `%#rFF;` under strict UTF-8)**: Verifies that a raw-byte
///    `textPadChar` (`%#rFF;`) writes literal `0xFF` octets without failing UTF-8
///    `encodingErrorPolicy="error"` validation (`"hi\xFF\xFF"`).
/// 2. **P1-16 (Delimited `xs:string` XSD `minLength` in UTF-16BE)**: Verifies that `minLength="3"`
///    pads `"a"` with 2 space characters (4 bytes: `\x00 \x00 `) under `TextPadKind::PadChar`.
/// 3. **P1-18 (Sub-byte-aligned binary `LiteralCharacter` nil)**: Verifies that a 17-bit
///    `nilKind="literalCharacter"` (`"-"`, `fillByte = 0xFF`) emits two ASCII `'-'` bytes plus
///    1 MSB fill bit (`b"--\x80"`).
/// 4. **P1-19 (`LogicalValue` nil truncation refusal)**: Verifies that `nilKind="logicalValue"`
///    (`"NONE"`) refuses truncation into a 2-byte explicit length even when
///    `truncateSpecifiedLengthString="yes"`, raising `DFDLErrorKind::Unparse`.
/// 5. **P1-20 (Empty string with `EscapeBlock` + `GenerateEscapeBlock::Always`)**: Verifies that
///    `is_empty_infoset_element` returns `false` for `""` when escape block start/end
///    delimiters will always be generated on the wire.
///
/// # Normative References
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text padding (`textPadKind`), raw byte entities, and `truncateSpecifiedLengthString`
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape block generation (`generateEscapeBlock`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil kinds (`literalCharacter`, `logicalValue`)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) — Empty representation semantics
///
/// # Wire Layouts Verified
/// ```text
/// P1-15 : "hi" + 0xFF + 0xFF            (4 chars total; %#rFF; bypasses UTF-8 char validation)
/// P1-16 : [0x00 'a'] [0x00 ' '] [0x00 ' ']  (UTF-16BE minLength=3 -> 6 bytes)
/// P1-18 : [0x2D '-'] [0x2D '-'] [1b=1 | 0000000] -> b"--\x80" (17-bit LiteralCharacter nil)
/// P1-19 : nilValue="NONE" (4B) in 2B explicit field -> Unparse Error (no nil truncation)
/// P1-20 : "" with EscapeBlock("<", ">", Always) -> is_empty_infoset_element == false
/// ```
///
/// # Implementation Invariants Exercised
/// - `parse_raw_byte_entity` detects `%#rXX;` in `dfdl:textStringPadCharacter` so raw octet
///   padding bypasses `find_unmappable_char` even when `encodingErrorPolicy="error"` and
///   `encoding="UTF-8"`.
/// - For `LengthKind::Delimited` `xs:string` / `xs:hexBinary`, minimum output padding reads
///   XSD `xs:minLength` (in characters for UTF-16BE, 2 bytes per code unit) rather than
///   `dfdl:textOutputMinLength`.
/// - `unparse_bounded_nil_bytes` for `NilKind::LiteralCharacter` repeats the single-byte
///   literal character `length / 8` times and fills the remaining `length % 8` bits from
///   `dfdl:fillByte` (`0xFF`).
/// - `NilKind::LogicalValue` refuses truncation into a shorter explicit field regardless of
///   `truncateSpecifiedLengthString="yes"`.
/// - `is_empty_infoset_element` checks `GenerateEscapeBlock::Always` before concluding a
///   zero-length `xs:string` produces an empty physical representation.
///
/// # Edge Cases & Error Conditions
/// - Raw-byte `%#rFF;` pad entities do NOT raise UTF-8 `UnmappableCharacterException` even
///   with `encodingErrorPolicy="error"`.
/// - 17-bit binary `LiteralCharacter` nil leaves a 1-bit remainder filled from `fillByte`'s
///   MSB (`0xFF` -> `1`) and flushed MSB-first to `0x80`.
/// - `LogicalValue` nil (`"NONE"`) in a 2-byte field returns `DFDLErrorKind::Unparse`
///   regardless of `truncateSpecifiedLengthString="yes"`.
#[test]
fn test_wave_pu20_domain3_unparser() {
    use dfdl_core::QName;
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::schema::common::{CompiledEscapeScheme};
    use dfdl_core::schema::types::{DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits, NilKind, TextPadKind};
    use dfdl_hir::ir::{CompiledElement, CompiledType};

    /// Registers an element term with the given occurrence bounds, nillability, and
    /// `ResolvedProperties` inside `b`.
    ///
    /// # Arguments
    /// - `b`: Target `SchemaBuilder` accumulating terms for the single-element fixture.
    /// - `name`: Unprefixed local XML element name.
    /// - `type_ir`: Compiled simple or complex type definition.
    /// - `min_occurs`: Minimum occurrence multiplicity (`0` or greater).
    /// - `max_occurs`: Optional upper occurrence bound (`None` denotes unbounded).
    /// - `is_nillable`: Whether `xsi:nil="true"` / `ElementState::Nil` is permitted.
    /// - `props`: Resolved DFDL framing and representation properties.
    ///
    /// # Returns
    /// The assigned `NodeId` for the newly inserted term.
    ///
    /// # Panics
    /// Panics if `SchemaBuilder::add_term_with_props` rejects the term definition.
    fn make_elem(
        b: &mut SchemaBuilder,
        name: &str,
        type_ir: CompiledType,
        min_occurs: usize,
        max_occurs: Option<usize>,
        is_nillable: bool,
        props: ResolvedProperties,
    ) -> NodeId {
        // Construct a `CompiledElement` with `default_value: None` and attach `props`.
        b.add_term_with_props(
            // Local QName without namespace URI.
            QName::local(name),
            TermKind::Element(CompiledElement {
                // Local QName without namespace prefix.
                name: QName::local(name),
                // Compiled simple or complex type IR.
                type_ir,
                // Minimum and optional maximum occurrence counts.
                min_occurs,
                max_occurs,
                // Enables `xsi:nil="true"` handling when `true`.
                is_nillable,
                // Test fixtures supply explicit infoset values or `ElementState::Nil`.
                default_value: None,
            }),
            // Attach resolved framing, encoding, nil, and padding properties.
            props,
        )
        .unwrap()
    }

    /// Unparses `doc` against `schema` using a MSB-first / big-endian `BitWriter`, flushes
    /// any trailing buffered bits, and returns the resulting wire byte vector.
    ///
    /// # Arguments
    /// - `schema`: Compiled `SemanticSchema` defining the root element layout.
    /// - `doc`: Infoset document to serialize.
    ///
    /// # Returns
    /// `Ok(Vec<u8>)` containing the flushed wire bytes on success.
    ///
    /// # Errors
    /// Propagates any `DFDLError` produced by `UnparserEngine::unparse_document` or `BitWriter::flush`.
    fn run_unparse(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        // Initialize an in-memory sink with canonical MSB-first / big-endian bit ordering.
        let mut w = BitWriter::new(
            // Empty byte buffer sink.
            VecByteSink::new(),
            // Standard network bit/byte order.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute the unparser from the compiled schema root.
        UnparserEngine::new(schema, &mut w).unparse_document(doc)?;
        // Flush any partial trailing byte (e.g., 17th bit in P1-18 padded with zero bits).
        w.flush()?;
        // Consume the `BitWriter` and return the accumulated wire bytes.
        Ok(w.into_sink().into_vec())
    }

    // P1-15: %#rFF; raw byte pad character writes 0xFF bytes cleanly under UTF-8 + encodingErrorPolicy="error"
    {
        // Arrange: 4-char explicit UTF-8 string with strict encoding errors and raw-byte `%#rFF;` pad.
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            // Text representation in UTF-8.
            representation: Representation::Text,
            // UTF-8 encoding with strict error policy checks value characters, not raw-byte pad entities.
            encoding: EncodingKind::Utf8,
            // Enable strict encoding error policy (`encodingErrorPolicy="error"`).
            encoding_error_policy_error: true,
            // Explicit 4-character field so `"hi"` (2 chars) leaves 2 pad slots.
            length_kind: LengthKind::Explicit,
            // Fixed 4-character length (`2` data chars + `2` pad slots).
            length_prop: Some(DfdlProp::Constant(4)),
            // Measure length in UTF-8 character units (4 chars total).
            length_units: LengthUnits::Characters,
            // `%#rFF;` denotes a raw octet `0xFF` (invalid as standalone UTF-8, valid as DFDL pad byte).
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: String::from("%#rFF;"),
            ..Default::default()
        };
        // Register non-nillable scalar `root` element (`[1..1]`).
        let root = make_elem(
            &mut b,
            // Single root element named `"root"`.
            "root",
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar (`min=1, max=1, nillable=false`).
            1,
            Some(1),
            false,
            props,
        );
        // Mark `root` as schema root and compile semantic IR.
        b.set_root(root);
        // Build `SemanticSchema` resolving `textPadChar` raw-byte entity `%#rFF;`.
        let sch = b.build_semantic().unwrap();
        // Infoset value `"hi"` (2 chars) triggers 2 pad bytes of `0xFF`.
        let r = InfosetElement::simple(
            // Root element `root = "hi"`.
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("hi"))),
        );
        // Act & Assert: 2-char value `"hi"` pads to 4 chars with two raw `0xFF` bytes (no UTF-8 error).
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // Wire bytes: ASCII `"hi"` (`0x68 0x69`) + 2 raw `0xFF` pad bytes.
        assert_eq!(bytes, b"hi\xFF\xFF");
    }

    // P1-16: Delimited xs:string with UTF-16BE and minLength="3" pads 2 chars (4 bytes)
    {
        // Arrange: delimited UTF-16BE `xs:string` with XSD `min_length = 3` and space pad char.
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            // Text representation using 16-bit big-endian UTF-16 encoding.
            representation: Representation::Text,
            // 2 bytes per BMP character in big-endian UTF-16.
            encoding: EncodingKind::Utf16Be,
            // Delimited strings ignore `textOutputMinLength` and consult XSD `minLength` instead.
            length_kind: LengthKind::Delimited,
            // Pad trailing space characters (`\x00\x20` in UTF-16BE) up to `minLength`.
            text_pad_kind: TextPadKind::PadChar,
            // Single ASCII space character encoded into 2 UTF-16BE bytes per pad slot.
            text_pad_char: String::from(" "),
            ..Default::default()
        };
        // Set XSD `xs:minLength` facet to 3 characters.
        props.facets.min_length = Some(3);
        // Single required `xs:string` root element.
        let root = make_elem(
            &mut b,
            // Root element name `"root"`.
            "root",
            // Delimited string subject to XSD `minLength` padding.
            CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar (`min=1, max=1, nillable=false`).
            1,
            Some(1),
            false,
            props,
        );
        // Set root and compile semantic schema.
        b.set_root(root);
        // Compile `SemanticSchema` with `min_length = 3` facet attached.
        let sch = b.build_semantic().unwrap();
        // Infoset value `"a"` (1 char) needs 2 pad chars to meet `minLength = 3`.
        let r = InfosetElement::simple(
            // Root element `root = "a"`.
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::from("a"))),
        );
        // Act & Assert: 1-char `"a"` (`\x00a`) is right-padded with 2 UTF-16BE spaces (`\x00 \x00 `).
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // Total 6 bytes: `\x00a` + `\x00 ` + `\x00 `.
        assert_eq!(bytes, b"\x00a\x00 \x00 ");
    }

    // P1-18: Binary 17-bit LiteralCharacter nil emits trailing fill bits
    {
        // Arrange: binary 17-bit nillable `xs:int` with `LiteralCharacter` `"-"` and `fillByte = 0xFF`.
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            // Binary representation with ASCII charset for `LiteralCharacter` nil character encoding.
            representation: Representation::Binary,
            // ASCII encoding maps `'-'` to single byte `0x2D`.
            encoding: EncodingKind::Ascii,
            // 17-bit explicit width = 2 whole 8-bit `'-'` characters + 1 remaining bit.
            length_kind: LengthKind::Explicit,
            // 17 bits forces non-byte-aligned trailing fill padding.
            length_prop: Some(DfdlProp::Constant(17)),
            length_units: LengthUnits::Bits,
            // `0xFF` fill byte contributes `1` for the leftover 17th bit (`0x80` after flush).
            fill_byte: 0xFF,
            // `LiteralCharacter` repeats `'-'` across whole character units and fills remainder bits.
            nil_kind: NilKind::LiteralCharacter,
            // Literal character `'-'` fills the two whole 8-bit slots (`0x2D 0x2D`).
            nil_value_prop: Some(DfdlProp::Constant(String::from("-"))),
            ..Default::default()
        };
        // Nillable `xs:int` root element (`is_nillable: true`).
        let root = make_elem(
            &mut b,
            // Root element name `"root"`.
            "root",
            // Binary `xs:int` whose nil value uses ASCII `LiteralCharacter`.
            CompiledType::Simple(DfdlSimpleType::Int),
            // Required single occurrence (`min=1, max=1`), nillable.
            1,
            Some(1),
            true,
            props,
        );
        // Set root and compile semantic schema.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Nilled infoset root (`ElementState::Nil`).
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        // Act & Assert: 2 whole ASCII `'-'` bytes (16 bits) + 1 MSB fill bit (`1`) flushed as `0x80`.
        let bytes = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap();
        // Bit 16 is MSB-first `1` from `fill_byte = 0xFF`, padded by flush to `0b1000_0000 = 0x80`.
        assert_eq!(bytes, b"--\x80");
    }

    // P1-19: LogicalValue nil refuses truncation even with truncateSpecifiedLengthString="yes"
    {
        // Arrange: 2-byte explicit UTF-8 string with `truncateSpecifiedLengthString = true`,
        // `NilKind::LogicalValue`, and 4-byte `nilValue="NONE"`.
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            // Text representation in UTF-8.
            representation: Representation::Text,
            // UTF-8 encoding encodes `"NONE"` as 4 ASCII/UTF-8 bytes.
            encoding: EncodingKind::Utf8,
            // 2-byte target cannot fit 4-byte `"NONE"` nil representation.
            length_kind: LengthKind::Explicit,
            // Fixed 2-byte explicit length smaller than the 4-byte `"NONE"` nil literal.
            length_prop: Some(DfdlProp::Constant(2)),
            length_units: LengthUnits::Bytes,
            // Truncation flag applies to normal string values, never to nil representations.
            truncate_specified_length_string: true,
            // `LogicalValue` nil formats `"NONE"` (4 bytes) and must reject overflow rather than truncate.
            nil_kind: NilKind::LogicalValue,
            // Logical nil literal `"NONE"` requires 4 bytes in UTF-8.
            nil_value_prop: Some(DfdlProp::Constant(String::from("NONE"))),
            ..Default::default()
        };
        // Nillable `xs:string` root element (`is_nillable: true`).
        let root = make_elem(
            &mut b,
            "root",
            // String element whose nil literal exceeds explicit 2-byte width.
            CompiledType::Simple(DfdlSimpleType::String),
            // Required single occurrence (`min=1, max=1`), nillable.
            1,
            Some(1),
            true,
            props,
        );
        // Set root and compile semantic schema.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Nilled infoset root triggers `LogicalValue` nil serialization.
        let r = InfosetElement::simple(QName::local("root"), ElementState::Nil);
        // Act & Assert: nil literals cannot be truncated to fit; unparse must return `Unparse` error.
        let err = run_unparse(&sch, &InfosetDocument::with_root(r)).unwrap_err();
        // Confirm `DFDLErrorKind::Unparse` (not silent truncation to `"NO"`).
        assert_eq!(err.kind, DFDLErrorKind::Unparse);
    }

    // P1-20: Empty xs:string with EscapeBlock + generateEscapeBlock="always" is not treated as empty representation
    {
        // Arrange: delimited UTF-8 `xs:string` wrapped in `<` / `>` escape block with
        // `GenerateEscapeBlock::Always`.
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            // Delimited UTF-8 text string with mandatory block delimiters.
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            // Delimited empty string would normally have empty representation unless block-escaped.
            length_kind: LengthKind::Delimited,
            escape_scheme: Some(Box::new(CompiledEscapeScheme {
                // `EscapeBlock` with `Always` unconditionally writes `"<>"` even for `""`.
                escape_kind: EscapeKind::EscapeBlock,
                // Opening block delimiter `<` and closing block delimiter `>`.
                escape_block_start: Some(String::from("<")),
                escape_block_end: Some(String::from(">")),
                // Force block delimiters on every occurrence regardless of content.
                generate_escape_block: GenerateEscapeBlock::Always,
                ..Default::default()
            })),
            ..Default::default()
        };
        // Non-nillable `xs:string` root element (`[1..1]`).
        let root = make_elem(
            &mut b,
            "root",
            // Empty-string-capable scalar `xs:string`.
            CompiledType::Simple(DfdlSimpleType::String),
            // Required single scalar (`min=1, max=1`), non-nillable.
            1,
            Some(1),
            false,
            props,
        );
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Construct an `UnparserEngine` purely to query internal emptiness classification.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            // Canonical MSB-first / big-endian writer for engine instantiation.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut w);
        // Empty logical string `""` whose physical output is `"<>"` (non-empty).
        let empty_el = InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String(String::new())),
        );
        // Act & Assert: `"<>"` produces non-empty physical representation, so emptiness check is false.
        assert!(!eng.is_empty_infoset_element(&empty_el, root));
    }
}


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
    use dfdl_parser::ParserEngine;
    use crate::UnparserEngine;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_core::schema::common::{CompiledEscapeScheme};
    use dfdl_core::schema::types::{EscapeCharacterPolicy, EscapeKind, LengthKind, LengthUnits, NilKind, Representation, SeparatorPosition, SeparatorSuppressionPolicy, TextJustification, TextPadKind};
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind};
    use dfdl_core::types::QName;

    // Helper closure: unparses `doc` against `sch` with default MSB-first / big-endian writer.
    let run_u = |sch: &dfdl_core::schema::semantic::SemanticSchema, doc: &InfosetDocument| -> dfdl_core::error::DFDLResult<Vec<u8>> {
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
        (EscapeCharacterPolicy::Delimiters, "a:::b", b"a/:::b::".as_slice()),
        // Case 1b: `Delimiters` matches two disjoint `"::"` runs in `"a::::b"` -> `"a/::/::b::"`.
        (EscapeCharacterPolicy::Delimiters, "a::::b", b"a/::/::b::".as_slice()),
        // Case 1c: `Delimiters` checks `escapeEscapeCharacter` (`'%'`) before `"::"`, escaping `'/'` as `"%/"` then `"::"` as `"/::"`.
        (EscapeCharacterPolicy::Delimiters, "a/:::b", b"a%//:::b::".as_slice()),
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![s1, s2] }),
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
        assert_eq!(wire, dfdl_core::encoding::encode_text_string("a/,k,z", EncodingKind::Ebcdic));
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
        assert_eq!(p0.state, ElementState::Value(DfdlValue::String(String::from("a,k"))));
    }

    // 3. P1-16: is_empty_infoset_element on padded/binary/hexBinary/WSP* nils
    {
        // Arrange: four nillable elements exercising distinct nil representations under
        // `SeparatorSuppressionPolicy::AnyEmpty`:
        // - `pad`: 3-byte explicit string with `padChar="_"` and `nilValue="%ES;"` -> emits `"___"` (non-empty).
        let mut b = SchemaBuilder::new();
        let fixed_pad_nil_props = ResolvedProperties {
            // Textual ASCII element with fixed 3-byte explicit width.
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            // Fixed 3-byte field padded with `'_'` prevents empty representation even for `%ES;`.
            length_kind: LengthKind::Explicit,
            // Byte units (`3` bytes total).
            length_units: LengthUnits::Bytes,
            length: Some(3),
            // Left justification pads trailing `'_'` bytes to reach 3 bytes.
            text_pad_kind: TextPadKind::PadChar,
            // Underscore pad character emitted three times for `%ES;` nil.
            text_pad_char: String::from("_"),
            text_string_justification: TextJustification::Left,
            // Empty-string nil literal still emits 3 `'_'` pad bytes on the wire.
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let e_pad = b
            .add_term_with_props(
                QName::local("pad"),
                TermKind::Element(CompiledElement {
                    // Fixed-padded nillable `xs:string` named `"pad"`.
                    name: QName::local("pad"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required single occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable so `ElementState::Nil` tests nil emptiness classification.
                    is_nillable: true,
                    // No default value; tested strictly with `ElementState::Nil`.
                    default_value: None,
                }),
                // Attach fixed-length padding properties.
                fixed_pad_nil_props,
            )
            .unwrap();

        // - `bin`: implicit-length binary `xs:int` with `nilValue="%#r00;"` -> emits 4 zero bytes (non-empty).
        let bin_nil_props = ResolvedProperties {
            // Binary `xs:int` with implicit length always emits 4 bytes for `%#r00;` nil.
            representation: Representation::Binary,
            // Implicit length for `xs:int` resolves to 32 bits (4 bytes).
            length_kind: LengthKind::Implicit,
            // Raw-byte zero sentinel fills the 32-bit `xs:int` slot.
            nil_value_prop: Some("%#r00;".into()),
            ..Default::default()
        };
        let e_bin = b
            .add_term_with_props(
                QName::local("bin"),
                TermKind::Element(CompiledElement {
                    // Binary implicit-length nillable `xs:int` named `"bin"`.
                    name: QName::local("bin"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Required single occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable binary element.
                    is_nillable: true,
                    // No default value; tested strictly with `ElementState::Nil`.
                    default_value: None,
                }),
                bin_nil_props,
            )
            .unwrap();

        // - `wsp`: delimited text string with `nilValue="%WSP*;"` -> unparses 0 chars (empty).
        let wsp_nil_props = ResolvedProperties {
            // Delimited `%WSP*;` canonicalizes to zero-length string on unparse -> empty representation.
            representation: Representation::Text,
            // ASCII character encoding for delimited text element.
            encoding: EncodingKind::Ascii,
            // Delimited length allows zero-byte nil output.
            length_kind: LengthKind::Delimited,
            // `%WSP*;` (zero or more whitespace) unparses to empty string `""`.
            nil_value_prop: Some("%WSP*;".into()),
            ..Default::default()
        };
        let e_wsp = b
            .add_term_with_props(
                QName::local("wsp"),
                TermKind::Element(CompiledElement {
                    // Delimited nillable `xs:string` named `"wsp"`.
                    name: QName::local("wsp"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required single occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable text element.
                    is_nillable: true,
                    // No default value; tested strictly with `ElementState::Nil`.
                    default_value: None,
                }),
                wsp_nil_props,
            )
            .unwrap();

        // - `hx`: delimited text `xs:hexBinary` with `NilKind::LogicalValue` and `nilValue="%ES;"` (empty).
        let hex_log_nil_props = ResolvedProperties {
            // `LogicalValue` `%ES;` produces 0 bytes for delimited `xs:hexBinary` -> empty representation.
            representation: Representation::Text,
            // ASCII text representation for hexBinary nil literal.
            encoding: EncodingKind::Ascii,
            // Delimited length with no padding emits 0 bytes for `%ES;`.
            length_kind: LengthKind::Delimited,
            // LogicalValue nil evaluates `%ES;` as zero hex digits on unparse.
            nil_kind: NilKind::LogicalValue,
            nil_value_prop: Some("%ES;".into()),
            ..Default::default()
        };
        let e_hex = b
            .add_term_with_props(
                QName::local("hx"),
                TermKind::Element(CompiledElement {
                    // Delimited nillable `xs:hexBinary` named `"hx"`.
                    name: QName::local("hx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Required single occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Nillable hexBinary element.
                    is_nillable: true,
                    // No default value; tested strictly with `ElementState::Nil`.
                    default_value: None,
                }),
                hex_log_nil_props,
            )
            .unwrap();

        // Group all four nillable members in an `AnyEmpty` sequence under `root`.
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    // Sequence holding the four nillable test elements.
                    members: alloc::vec![e_pad, e_bin, e_wsp, e_hex],
                }),
                ResolvedProperties {
                    // `AnyEmpty` suppresses separators for elements with empty representation.
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Complex root hosting `seq`.
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    // Single required root occurrence (`min=1, max=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Mark `root` and compile semantic schema for emptiness checks.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Construct engine purely to invoke `is_empty_infoset_element` against each nilled node.
        let sink = VecByteSink::new();
        let mut bw = dfdl_core::io::bitstream::BitWriter::new(
            // Dummy sink and canonical MSB-first / big-endian bit writer.
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let eng = UnparserEngine::new(&sch, &mut bw);
        // Helper closure building a simple nilled `InfosetElement` for a given element name.
        let nil_el = |name: &str| InfosetElement::simple(QName::local(name), ElementState::Nil);
        // Act & Assert: fixed-pad and binary-nil are non-empty; `%WSP*;` and `%ES;` logical nil are empty.
        // `pad` emits `"___"` (3 bytes) -> not empty.
        assert!(!eng.is_empty_infoset_element(&nil_el("pad"), e_pad));
        // `bin` emits 4 zero bytes (`0x00000000`) -> not empty.
        assert!(!eng.is_empty_infoset_element(&nil_el("bin"), e_bin));
        // `wsp` canonicalizes `%WSP*;` to `""` (0 bytes) -> empty.
        assert!(eng.is_empty_infoset_element(&nil_el("wsp"), e_wsp));
        // `hx` unparses `%ES;` `LogicalValue` to 0 bytes -> empty.
        assert!(eng.is_empty_infoset_element(&nil_el("hx"), e_hex));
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![c_child] }),
            )
            .unwrap();
        let cx_props = ResolvedProperties {
            // Complex element framing `[...]` still emits around `%ES;` nil content (`"[]"`).
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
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
        assert_eq!(run_u(&sch, &InfosetDocument::with_root(ok_el)).unwrap(), b"[]");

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
            run_u(&sch, &InfosetDocument::with_root(bad_children_el)).unwrap_err().kind,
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
            run_u(&sch, &InfosetDocument::with_root(bad_val_el)).unwrap_err().kind,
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![leaf] }),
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
                TermKind::Sequence(CompiledSequence { members: alloc::vec![mid] }),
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
        );
        // Assert: `','` and `';'` from `leaf`'s split terminator `", ;"` are escaped, while
        // `"END"` and `"OUTER"` remain unescaped because bounded `mid` shields outer delimiters.
        // Expected: `"a/,b/;END OUTER"` (only `leaf`'s split `,` and `;` escaped).
        assert_eq!(esc, "a/,b/;END OUTER");
    }
}


