#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

//! Wave regression tests for DFDL unparser framing, padding, escaping, bitstreams, and types.
//!
//! # Architecture Role
//!
//! This module resides under `kernel::unparser::tests::framing_and_types` and verifies
//! end-to-end and unit-level serialization invariants of `UnparserEngine`, `BitWriter`,
//! `write_fill_padding`, and `unparse_nil_payload_for_term` across synthetic `SchemaBuilder`
//! schemas, including parser round-trips with `ParserEngine` and `BitReader`.
//!
//! # Coverage & Key Invariants
//!
//! - **Raw-byte entities (`%#rXX;`)**: Emitting literal wire octets in terminators and
//!   `nilKind="literalValue"` payloads independent of target character encoding
//!   (`Utf8`, `Utf16Be`, `Ascii`) and `encodingErrorPolicy="error"`.
//! - **Text padding, justification, and truncation**: Multi-byte `Utf16Be` 2-byte character
//!   alignment during center/right `PadChar` padding (leaving odd unused bytes as `fillByte`),
//!   right-justified truncated UTF-8 placement with `textPadKind="none"`, `textOutputMinLength`
//!   applicability to numeric vs. `xs:string` elements, and `xs:hexBinary` `minLength` facet
//!   zero-filling.
//! - **Sub-byte bitstreams & alignment**: Unaligned multi-byte `write_fill_padding`, `Packed7Bit`
//!   LSBF/LE sub-byte `lengthUnits="bits"` with `ElementUnused` fill bits, `Packed6BitLsbf`
//!   complex/simple nil unparsing, and `GroupRef` -> `Sequence` `alignment="implicit"` folding
//!   above 255 bits (`512` bits).
//! - **Prefixed lengths & convergence**: Single-level and nested `prefixLengthType` descriptors
//!   (including `Text` outer + `Binary` inner, base-16 prefixes, `prefixIncludesPrefixLength="yes"`
//!   with `characters` units, center-justified prefix padding, `textPadKind="none"` stripping
//!   parent `fillByte`, and RSDE when iterative prefix convergence ends on a non-byte-aligned
//!   `bitOrder` switch).
//! - **Delimiters, expressions, and boolean representation**: Choice terminator pushing onto
//!   `active_delimiters` for branch escaping, runtime `escapeCharacter` vs. active delimiter
//!   unparse error, invalid dynamic `outputNewLine` SDE, non-evaluation of `byteOrder`
//!   expressions on enclosing `Complex` elements, and non-colliding `BinaryBooleanRep`
//!   synthesis when only `binaryBooleanFalseRep` is specified.
//!
//! # Test Inventory
//!
//! - `test_wave_pu3_unparse_raw_byte_pad_minlen_and_escape`: Waves PU3, PU6, and PU7
//!   regressions covering `%#rFF;`, UTF-16BE padding, `textOutputMinLength`, nil padding,
//!   dynamic escape conflicts, unaligned fill, PUA `U+E000`, 4-bit prefix alignment,
//!   dynamic `outputNewLine`, UTF-8 truncation, `Packed7Bit` sub-byte fill, and nested
//!   base-16 prefixes.
//! - `test_wave_pu8_unparser_choice_delim_prefix_pad_nils_and_hexbinary`: Wave PU8
//!   regressions covering `Choice` delimiter escaping, center-padded text prefixes,
//!   `%#rFF;` nil padding, and `xs:hexBinary` `minLength` zero-padding.
//! - `test_wave_pu42_domain1_bitstream_prefix_subbyte_and_alignment`: Wave PU42 Domain 1
//!   regressions covering nested `Packed6Bit` prefixes, prefix convergence vs. `bitOrder`
//!   switch RSDE, sub-byte complex/explicit `nilValue`, `prefixIncludesPrefixLength`,
//!   `textPadKind="none"` prefix fill isolation, deferred `Complex` `byteOrder` expression,
//!   and `>` 255-bit `GroupRef` alignment inheritance.
//! - `test_wave1_p0_binary_boolean_unparse_no_collision`: Wave 1 P0-5 binary boolean
//!   unparsing and round-trip parsing with `binaryBooleanFalseRep = 1` and unspecified
//!   `binaryBooleanTrueRep`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — String literal and raw-byte entities
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Character encoding and bit order
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment, skip, and `fillByte`
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length (`prefixLengthType`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape schemes
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — Text padding, justification, and truncation
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representations
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil literal values and `nilKind`
//! - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Choice framing and delimiters
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL expression evaluation
//!
//! # Key Wire Layouts Verified
//!
//! ```text
//! Test / Issue | Encoding & BitOrder     | Physical Bit / Byte Layout
//! -------------+-------------------------+----------------------------------------------
//! PU3 P0-12    | Utf16Be / MSBF          | [0x00, b'A', 0xFF] (raw-byte terminator)
//! PU3 P0-13    | Utf16Be / MSBF (9B)     | 2x 0x0020 + "ab" (4B) + 0xEE (ElementUnused)
//! PU3 P1-23    | Hex (4-bit) / MSBF      | "007" (12 bits) -> [0x00, 0x70] on flush
//! PU6 P0-1     | Binary / MSBF           | 3 bits (0b101) + 13 bits (0x5A) -> [0xBA, 0x5A]
//! PU6 P0-6     | 4b prefix + Utf8 / MSBF | [0x20, b'h', b'i'] (4b len=2 + 4b MTA fill)
//! PU6 P1-7     | Utf8 / MSBF (3B trunc)  | [b'a', 0x00, 0x00] (Right trunc + trailing fill)
//! PU6 P1-6     | Packed7Bit / LSBF LE    | 7b 'A' (0x41) + 7b fill (0x55) -> [0xC1, 0x15]
//! PU7 P1-22    | u8 + txtHex(16) + Utf8  | [1, b'a', b'0'..b'9'] (nested base-16 prefix)
//! PU8 P1-29    | Utf8 / MSBF (Choice)    | b"a/;b;" (Choice `;` escaped inside branch)
//! PU8 P2-16    | Text p4(Center) + Utf8  | b"0030123" (odd extra pad char placed on left)
//! PU8 P0-14    | Utf8 / MSBF (3B nil)    | [0xFF, b'*', b'*'] (raw nil + textPadChar)
//! PU42 P0-1    | u8 + Packed6Bit + Utf8  | 1B (2) + 2B ("12" + 4b MTA) + 12B payload = 15B
//! PU42 P0-2    | Packed6BitMsbf+5BitLsbf | 18b prefix -> RSDE; 24b prefix -> byte-aligned OK
//! PU42 P1-1    | Packed6BitLsbf / LSBF   | [0x2C] (6-bit ',' terminator, 0-bit %ES; nil)
//! PU42 P1-4    | Text p4(none) + Utf8    | b"5XXXhello" (parent fill_byte 'X' inherited)
//! W1 P0-5      | Binary boolean (8-bit)  | true -> [0xFE] (!1 & 0xFF); false -> [0x01]
//! ```
//!
//! # Invariant Mechanics
//!
//! - **Raw-byte entities (`%#rXX;`)**: When a delimiter or `nilKind="literalValue"` token
//!   contains `%#rXX;`, the unparser decodes the hex octet directly via
//!   `encode_unparse_delimiter_bytes` instead of transcoding Unicode through `EncodingKind`.
//!   This prevents `encodingErrorPolicy="error"` from rejecting `0xFF` under `Utf8` or `Ascii`.
//! - **Multi-byte `PadChar` rounding**: For fixed-width `Utf16Be` (`2` bytes/char),
//!   character padding only emits whole 2-byte code units. In a 9-byte slot with 4-byte
//!   content (`"ab"`), 2 spaces (`4` bytes) fit on the left and the remaining 1 odd byte
//!   becomes trailing `ElementUnused` `fillByte` even when `textStringJustification="right"`.
//! - **`textOutputMinLength` vs. XSD `minLength`**: DFDL §13.4 limits `textOutputMinLength`
//!   to non-string simple types (`xs:int`, etc.) when `textPadKind="padChar"`. By contrast,
//!   `xs:hexBinary` enforces XSD `minLength` via zero/fill-byte padding even under
//!   `textPadKind="none"`.
//! - **Prefix length convergence & `bitOrder`**: Nested `prefixLengthType` descriptors
//!   iterate until inner/outer prefix lengths stabilize. If `alignmentKind="manual"` and the
//!   converged prefix ends mid-byte (e.g., `18` bits) immediately before an element that
//!   switches `bitOrder` (`MSBF` -> `LSBF`), DFDL §11.2.1 mandates a Runtime SDE.
//! - **Sub-byte `nilKind="literalValue"`**: Complex and simple elements in `Packed6BitLsbf`
//!   encode nil literals and delimiters at 6-bit character granularity; `%ES;` emits `0`
//!   content bits for delimited elements or fills the full explicit bit width (`24` bits)
//!   with `fillByte`.
//! - **Deferred `Complex` `byteOrder` expressions**: Relative XPath expressions such as
//!   `{ ../bo }` inherited onto enclosing `Complex` or `Sequence` terms are only valid when
//!   evaluated in the context of a child scalar term, never on the root container itself.
//! - **Implicit alignment `>` 255 bits**: `GroupRef` -> `Sequence` inheritance stores bit
//!   alignments beyond `u8::MAX` (`64` bytes = `512` bits) without overflow truncation.
//!
//! # Engine & Schema Builder Usage
//!
//! - **`SchemaBuilder::build_semantic()`**: Used by runtime unparse/parse tests to lower
//!   HIR `TermKind` graphs into validated semantic terms, encodings, and codec plans.
//! - **`SchemaBuilder::build()`**: Used when verifying pre-lowering HIR property folding
//!   (such as `GroupRef` -> `Sequence` implicit alignment inheritance in PU42 P1-6).
//! - **`BitWriter` / `BitReader` round-trips**: Sub-byte `Packed5BitLsbf`, `Packed6Bit`,
//!   `Packed6BitLsbf`, and `Packed6BitMsbf` tests verify bit-exact serialization against
//!   `ParserEngine::parse_document()` and `ParserEngine::parse_term()` bit offsets.

use super::*;
use alloc::vec;
use dfdl_core::infoset::DfdlSimpleType;

/// Verifies Wave PU3, PU6, and PU7 unparser regressions covering raw-byte entities,
/// multi-byte padding, `textOutputMinLength`, nil unparsing, escape conflicts, bit-level
/// fill, private-use Unicode preservation, prefix alignment, dynamic `outputNewLine`,
/// UTF-8 truncation, `Packed7Bit` sub-byte padding, and nested base-16 prefixes.
///
/// # Scenarios Tested
///
/// 1. **P0-12 (Raw-byte terminator)**: `terminator="%#rFF;"` emits literal `0xFF` across
///    `Utf8`, `Utf16Be`, and `Ascii` even when `encoding_error_policy_error = true`.
/// 2. **P0-13 (UTF-16BE padding)**: `Center` and `Right` justification in 10-byte and
///    9-byte `Utf16Be` fields preserve 2-byte character alignment; the odd trailing byte
///    in the 9-byte field receives `fill_byte` (`0xEE`).
/// 3. **P1-23 (`textOutputMinLength`)**: Ignored by `xs:string`, but pads delimited
///    sub-byte `Hex`-encoded `xs:int` (`7` -> `"007"`, 12 bits flushed MSB-first as
///    `0x00, 0x70`).
/// 4. **P1-25 & P2-9 / P1-47 (Nil padding & dynamic escape conflict)**: Numeric nil
///    `"-"` pads to `"00-"` via `textOutputMinLength = 3`; implicit `literalCharacter` `"*"`
///    repeats to `"***"` from `maxLength = 3`; expression `escapeCharacter="{ '#' }"`
///    matching active terminator `"#"` fails with `DFDLErrorKind::Unparse`.
/// 5. **P0-1 (Unaligned fill)**: `write_fill_padding` after 3 initial bits pads 13 bits
///    of `0x5A` while keeping full octets aligned (`[0xBA, 0x5A]`).
/// 6. **P0-7 (PUA `U+E000`)**: Genuine Unicode Private Use Area scalar `U+E000` survives
///    unparsing verbatim without colliding with internal sentinel codepoints.
/// 7. **P0-6 (4-bit prefix + MTA)**: 4-bit binary prefix (`2`) followed by 4 bits of
///    Mandatory Text Alignment (`0x00` fill) produces `[0x20, b'h', b'i']`.
/// 8. **P1-2 (Dynamic `outputNewLine`)**: Expression `{ '%NL;' }` fails at runtime with
///    `DFDLErrorKind::SchemaDefinition`.
/// 9. **P1-7 (Truncated UTF-8 right-justified)**: Truncating `"\u{20AC}a"` (`4` bytes)
///    to `3` bytes under `textPadKind="none"` and `Right` justification drops the leading
///    3-byte Euro sign and places `fill_byte` (`0x00`) after `'a'` (`[b'a', 0x00, 0x00]`).
/// 10. **P1-6 (`Packed7Bit` sub-byte fill)**: 14-bit `Packed7Bit` (`LSBF`/`LE`) field
///     for `"A"` (7 bits) pads remaining 7 bits with `fill_byte = 0x55` (`[0xC1, 0x15]`).
/// 11. **P1-22 (Nested base-16 prefix)**: Text outer base-16 prefix (`"a"` for 10 bytes)
///     wrapped by 1-byte binary inner prefix (`1`) emits `[1, b'a', b"0123456789"...]`.
///
/// # Property & Bitstream Walkthrough
///
/// - Raw-byte entities (`%#rFF;`) bypass `EncodingKind` validation so `0xFF` emits cleanly
///   even under `Utf8` or `Ascii` with `encodingErrorPolicy="error"`.
/// - Multi-byte `Utf16Be` character padding rounds down to whole 2-byte characters, leaving
///   odd remainder bytes as `ElementUnused` `fillByte` at the end of the slot.
/// - `textOutputMinLength` governs non-string simple types (`xs:int` in 4-bit `Hex`) and
///   nilled numeric payloads, whereas `xs:string` ignores it.
/// - `write_fill_padding` aligns mid-byte starts (`bit 3`) to byte boundaries before emitting
///   whole `0x5A` octets, keeping multi-byte fill patterns byte-aligned.
/// - `Packed7Bit` (`LSBF`/`LE`) sub-byte elements emit `ElementUnused` fill bits masked from
///   `fill_byte` (`0x55`) immediately after the 7-bit character payload.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw-byte `%#rXX;` entities
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and `fillByte`
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType`
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape schemes
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — Padding, `textOutputMinLength`, and truncation
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil `literalValue` and `literalCharacter`
#[test]
fn test_wave_pu3_unparse_raw_byte_pad_minlen_and_escape() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_sir::common::{CompiledEscapeScheme, SimpleTypeFacets};
    use dfdl_sir::types::{
        DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits, NilKind, TextJustification,
        TextPadKind,
    };

    // 1. P0-12: terminator="%#rFF;" emits literal raw byte 0xFF independent of UTF-8 / UTF-16BE / US-ASCII error policy.
    // Raw-byte entities bypass character-set encoding and unmappable-character checks.
    for enc in [
        EncodingKind::Utf8,
        EncodingKind::Utf16Be,
        EncodingKind::Ascii,
    ] {
        // Arrange: Build a delimited xs:string element with strict encodingErrorPolicy="error"
        // and a literal raw-byte terminator `%#rFF;` (0xFF, invalid UTF-8 and non-ASCII).
        let mut sb = SchemaBuilder::new();
        // Register root scalar element `s` (mandatory single occurrence, non-nillable).
        let id = sb
            .add_term_with_props(
                // Term name matches root element `s`.
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Local QName `s` identifies the root element in the infoset.
                    name: dfdl_core::types::QName::local("s"),
                    // Scalar `xs:string` simple type triggers text representation rules.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar element (occurs exactly once).
                    min_occurs: 1,
                    // Bounded scalar occurrence (`Some(1)`).
                    max_occurs: Some(1),
                    // Non-nillable: ElementState::Nil is disallowed on this term.
                    is_nillable: false,
                    // No schema default value; value comes directly from the infoset node.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation in the loop's character encoding (`enc`).
                    representation: Representation::Text,
                    // Cycles through Utf8, Utf16Be, and Ascii on each iteration.
                    encoding: enc,
                    // Strict encoding error policy ensures 0xFF would fail if decoded as text.
                    encoding_error_policy_error: true,
                    // Delimited length relies solely on the `%#rFF;` raw-byte terminator.
                    length_kind: LengthKind::Delimited,
                    // Raw-byte entity `%#rFF;` emits literal 0xFF regardless of `enc`.
                    terminator_prop: Some(DfdlProp::Constant("%#rFF;".into())),
                    // Inherit default bit/byte order, alignment, and escape scheme settings.
                    ..Default::default()
                },
            )
            .unwrap();
        // Finalize root reference and lower HIR into executable semantic tables.
        sb.set_root(id);
        let sch = sb.build_semantic().unwrap();
        // Single ASCII character payload; only its encoding varies across loop iterations.
        let doc = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                // Must match root element QName `"s"`.
                dfdl_core::types::QName::local("s"),
                // Input scalar string `"A"` (0x41 in ASCII/UTF-8, 0x00 0x41 in UTF-16BE).
                ElementState::Value(DfdlValue::String("A".into())),
            ),
        );
        // Configure MSBF/BigEndian writer so UTF-16BE emits high byte 0x00 before 0x41 ('A').
        let mut w = BitWriter::new(
            // In-memory byte buffer sink collects serialized wire bytes.
            VecByteSink::new(),
            // MSB-first bit ordering.
            BitOrder::MostSignificantBitFirst,
            // Big-endian byte ordering for UTF-16BE multi-byte characters.
            ByteOrder::BigEndian,
        );
        // Act: Unparse payload followed by raw-byte terminator.
        UnparserEngine::new(&sch, &mut w)
            .unparse_document(&doc)
            .unwrap();
        // Assert: UTF-16BE encodes 'A' as 2 bytes before the 1-byte raw 0xFF terminator;
        // UTF-8 and US-ASCII encode 'A' as 1 byte before 0xFF.
        let expected = match enc {
            // Big-endian UTF-16 prefixes `'A'` with `0x00`, followed by raw `0xFF`.
            EncodingKind::Utf16Be => alloc::vec![0x00, b'A', 0xFF],
            // Single-byte UTF-8 and US-ASCII emit `b'A'` followed by raw `0xFF`.
            _ => alloc::vec![b'A', 0xFF],
        };
        // Drain underlying byte sink and verify exact byte sequence for this encoding.
        assert_eq!(w.into_sink().into_vec(), expected);
    }

    // 2. P0-13: Multi-byte UTF-16BE center/right padChar preserves 2-byte character alignment and places unused fillByte at end.
    {
        // Subcase 2a: 10-byte explicit UTF-16BE field with 4-byte content ("ab") leaves 6 pad bytes
        // (3 UTF-16BE spaces = 0x00 0x20 each). Center justification splits 3 pad chars as 2 left, 1 right.
        let mut sb = SchemaBuilder::new();
        // Define element `c` with fixed 10-byte explicit UTF-16BE width and center space padding.
        let center_id = sb
            .add_term_with_props(
                dfdl_core::types::QName::local("c"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element `c` (center-justified) in the test schema.
                    name: dfdl_core::types::QName::local("c"),
                    // Scalar `xs:string` uses `textStringJustification` and `textPadChar`.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single scalar element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation for UTF-16BE string element.
                    representation: Representation::Text,
                    // Fixed 2-byte-per-character big-endian UTF-16 encoding.
                    encoding: EncodingKind::Utf16Be,
                    // Explicit fixed length measured in bytes (`lengthUnits="bytes"`).
                    length_kind: LengthKind::Explicit,
                    // Length measured in 8-bit octets (10 bytes = 5 UTF-16BE characters).
                    length_units: LengthUnits::Bytes,
                    // Set both `length` and `length_prop` to 10 bytes for static explicit sizing.
                    length: Some(10),
                    length_prop: Some(DfdlProp::Constant(10)),
                    // Pad with ASCII space U+0020 (encoded as 0x00 0x20 in UTF-16BE).
                    text_pad_kind: TextPadKind::PadChar,
                    text_pad_char: " ".into(),
                    // Center justification distributes 3 whole spaces as 2 left, 1 right.
                    text_string_justification: TextJustification::Center,
                    // Inherit remaining default properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower schema and initialize MSBF/BigEndian bitstream writer.
        sb.set_root(center_id);
        let sch_c = sb.build_semantic().unwrap();
        let mut w_c = BitWriter::new(
            // Collect center-padded 10-byte UTF-16BE output in memory.
            VecByteSink::new(),
            // MSBF bit order and big-endian byte order for UTF-16BE output.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse 2-char UTF-16BE string into 10-byte center-padded slot.
        UnparserEngine::new(&sch_c, &mut w_c)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("c"),
                    // 2-character value `"ab"` takes 4 bytes in UTF-16BE.
                    ElementState::Value(DfdlValue::String("ab".into())),
                ),
            ))
            .unwrap();
        // Assert: 2 left spaces (4 bytes) + "ab" (4 bytes) + 1 right space (2 bytes) = 10 bytes.
        assert_eq!(
            w_c.into_sink().into_vec(),
            alloc::vec![0x00, 0x20, 0x00, 0x20, 0x00, b'a', 0x00, b'b', 0x00, 0x20]
        );

        // Subcase 2b: 9-byte explicit UTF-16BE field with right justification.
        // Content ("ab") is 4 bytes, leaving 5 bytes: only 2 whole 2-byte spaces fit on the left,
        // and the remaining 1 odd byte cannot hold a UTF-16BE char so it is written at the end as fillByte (0xEE).
        let mut sb_r = SchemaBuilder::new();
        // Define element `r` with odd 9-byte explicit length to force a 1-byte ElementUnused remainder.
        let right_id = sb_r
            .add_term_with_props(
                // Root element QName `r`.
                dfdl_core::types::QName::local("r"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element `r` (right-justified) in the test schema.
                    name: dfdl_core::types::QName::local("r"),
                    // Scalar `xs:string` element serialized in 2-byte UTF-16BE units.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single scalar element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar.
                    is_nillable: false,
                    // Value supplied by infoset document.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation for odd-width UTF-16BE element `r`.
                    representation: Representation::Text,
                    // Fixed 2-byte UTF-16BE width cannot subdivide an odd 5-byte pad budget evenly.
                    encoding: EncodingKind::Utf16Be,
                    // Explicit fixed byte length (9 bytes).
                    length_kind: LengthKind::Explicit,
                    // Byte length units.
                    length_units: LengthUnits::Bytes,
                    // Odd byte count (9) leaves 1 sub-character trailing byte after 4 chars (8 bytes).
                    length: Some(9),
                    length_prop: Some(DfdlProp::Constant(9)),
                    // PadChar emits whole 2-byte spaces before content; sub-char leftover uses `fill_byte`.
                    text_pad_kind: TextPadKind::PadChar,
                    // ASCII space character U+0020 encoded as `0x00 0x20` in UTF-16BE.
                    text_pad_char: " ".into(),
                    // Right justification places whole pad chars before content, then unused fill at end.
                    text_string_justification: TextJustification::Right,
                    // Distinct `0xEE` fillByte verifies trailing ElementUnused placement vs. 0x00/0x20.
                    fill_byte: 0xEE,
                    // Explicit `fill_byte_defined = true` overrides default zero fill.
                    fill_byte_defined: true,
                    // Inherit remaining default properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower schema and initialize MSBF/BigEndian bitstream writer.
        sb_r.set_root(right_id);
        let sch_r = sb_r.build_semantic().unwrap();
        let mut w_r = BitWriter::new(
            // Collect right-padded 9-byte UTF-16BE output plus trailing fill byte.
            VecByteSink::new(),
            // MSBF bit order and big-endian byte order for UTF-16BE output.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse 4-byte content into 9-byte right-padded slot.
        UnparserEngine::new(&sch_r, &mut w_r)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("r"),
                    // 2-char payload `"ab"` (4 bytes) leaves floor(5/2) = 2 spaces + 1 remainder byte.
                    ElementState::Value(DfdlValue::String("ab".into())),
                ),
            ))
            .unwrap();
        // Assert: 2 left UTF-16BE spaces (4 bytes) + "ab" (4 bytes) + 1 trailing ElementUnused fillByte (0xEE).
        assert_eq!(
            w_r.into_sink().into_vec(),
            alloc::vec![0x00, 0x20, 0x00, 0x20, 0x00, b'a', 0x00, b'b', 0xEE]
        );
    }

    // 3. P1-23: textOutputMinLength does not pad xs:string and DOES pad sub-byte delimited xs:int
    {
        // Subcase 3a: Per DFDL §13.4, `textOutputMinLength` applies to non-string types (numeric,
        // boolean, calendar) when `textPadKind="padChar"`, not to `xs:string` (which uses XSD `minLength`).
        let mut sb = SchemaBuilder::new();
        // Build delimited xs:string element with `textOutputMinLength = 5` and no XSD `minLength` facet.
        let sid = sb
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element QName `s`.
                    name: dfdl_core::types::QName::local("s"),
                    // String type: minimum unparse length comes from XSD `minLength`, not `textOutputMinLength`.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single scalar element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation (default UTF-8).
                    representation: Representation::Text,
                    // Delimited length without terminator emits exact payload bytes.
                    length_kind: LengthKind::Delimited,
                    // PadChar enabled, yet string ignores `textOutputMinLength = 5`.
                    text_pad_kind: TextPadKind::PadChar,
                    // Must be ignored for `xs:string`; only numeric/boolean/calendar honor this property.
                    text_output_min_length: 5,
                    ..Default::default()
                },
            )
            .unwrap();
        // Compile semantic schema and prepare default MSBF/BigEndian writer.
        sb.set_root(sid);
        let sch = sb.build_semantic().unwrap();
        // Standard MSBF/BigEndian byte writer for ASCII/UTF-8 text output.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse 2-character string "hi" with textOutputMinLength=5.
        UnparserEngine::new(&sch, &mut w)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("s"),
                    // 2-byte `"hi"` is shorter than `textOutputMinLength = 5` to test non-applicability.
                    ElementState::Value(DfdlValue::String("hi".into())),
                ),
            ))
            .unwrap();
        // Assert: String is emitted unpadded because `textOutputMinLength` does not govern `xs:string`.
        assert_eq!(w.into_sink().into_vec(), b"hi");

        // Subcase 3b: Delimited `xs:int` in 4-bit `EncodingKind::Hex` with `textOutputMinLength = 3`
        // and `textNumberPadCharacter = "0"`.
        let mut sb_sub = SchemaBuilder::new();
        let mut sub_props = ResolvedProperties {
            // Text representation using 4-bit hex digits.
            representation: Representation::Text,
            // 4-bit-per-character hexadecimal nibble encoding (sub-byte character width = 4 bits).
            encoding: EncodingKind::Hex,
            // Delimited numeric element relies on `textOutputMinLength` for minimum digit count.
            length_kind: LengthKind::Delimited,
            // Character length units count 4-bit nibbles rather than 8-bit octets.
            length_units: LengthUnits::Characters,
            // Enable PadChar padding so `textOutputMinLength` pads short numeric representations.
            text_pad_kind: TextPadKind::PadChar,
            // Generic text pad char `'0'` paired with numeric pad character below.
            text_pad_char: "0".into(),
            // Right-justify formatted digits so pad zeros prepend on the left.
            text_number_justification: TextJustification::Right,
            // Minimum 3 characters ("007" = 12 bits) triggers numeric padding for `7`.
            text_output_min_length: 3,
            ..Default::default()
        };
        // Numeric unparsing reads pad character from `text_number_extras.text_number_pad_character`.
        sub_props.text_number_extras_mut().text_number_pad_character = Some("0".into());
        // Register root `xs:int` element `n` using the 4-bit Hex text properties.
        let sub_id = sb_sub
            .add_term_with_props(
                dfdl_core::types::QName::local("n"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element QName `n`.
                    name: dfdl_core::types::QName::local("n"),
                    // Integer simple type honors `textOutputMinLength` + `textNumberPadCharacter`.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
                    // Single mandatory non-nillable integer element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar.
                    is_nillable: false,
                    default_value: None,
                }),
                sub_props,
            )
            .unwrap();
        // Lower semantic schema and allocate MSBF/BigEndian writer for nibble-packed output.
        sb_sub.set_root(sub_id);
        let sch_sub = sb_sub.build_semantic().unwrap();
        let mut w_sub = BitWriter::new(
            // Sink collects the 12-bit payload flushed to 2 MSB-aligned octets.
            VecByteSink::new(),
            // MSBF bit order places first two `'0'` nibbles in byte 0 (`0x00`), `'7'` in top nibble of byte 1.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse integer `7` -> padded to 3 hex nibbles "007" (12 bits).
        UnparserEngine::new(&sch_sub, &mut w_sub)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("n"),
                    // Single-digit value `7` formats as `"7"` before 2 leading `'0'` pad chars.
                    ElementState::Value(DfdlValue::Int(7)),
                ),
            ))
            .unwrap();
        // 3 hex nibbles "007" = 0x00, 0x70 (MSB-aligned flush)
        // First byte holds nibbles `0` and `0` (0x00); second byte holds `7` in high nibble (0x70).
        assert_eq!(w_sub.into_sink().into_vec(), alloc::vec![0x00, 0x70]);
    }

    // 4. P1-25 & P2-9: nil unparse numeric pad/minLen + implicit literalCharacter repeat; runtime ec vs active delimiter SDE
    {
        // Subcase 4a: Nilled `xs:int` with `nilKind="literalValue"`, `nilValue="-"`,
        // `textOutputMinLength = 3`, and numeric pad char `"0"` pads the nil literal just like
        // a numeric value ("00-").
        let mut sb = SchemaBuilder::new();
        let mut nid_props = ResolvedProperties {
            // Text representation for delimited numeric nil value.
            representation: Representation::Text,
            // Delimited length without explicit width falls back to `textOutputMinLength`.
            length_kind: LengthKind::Delimited,
            // LiteralValue nil serialization emits the first token (`"-"`) and applies type padding.
            nil_kind: NilKind::LiteralValue,
            // Nil literal token `"-"` (1 character).
            nil_value_prop: Some(DfdlProp::Constant("-".into())),
            // PadChar + right numeric justification pads `"-"` on the left with `'0'`.
            text_pad_kind: TextPadKind::PadChar,
            text_pad_char: "0".into(),
            // Right justification puts numeric pad characters ahead of `"-"`.
            text_number_justification: TextJustification::Right,
            // Minimum width of 3 forces 2 left pad chars around the 1-char `"-"` nil literal.
            text_output_min_length: 3,
            ..Default::default()
        };
        // Populate numeric pad character so `unparse_nil_payload_for_term` picks `'0'`.
        nid_props.text_number_extras_mut().text_number_pad_character = Some("0".into());
        // Register nillable numeric element `n` using the literalValue nil plan.
        let nid = sb
            .add_term_with_props(
                dfdl_core::types::QName::local("n"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element QName `n`.
                    name: dfdl_core::types::QName::local("n"),
                    // Numeric type causes `unparse_nil_payload_for_term` to construct a numeric dummy
                    // value so numeric padding (`textOutputMinLength`, `textNumberPadCharacter`) applies.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
                    // Required single element occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Element must be declared nillable for `ElementState::Nil` to be accepted.
                    is_nillable: true,
                    default_value: None,
                }),
                nid_props,
            )
            .unwrap();
        // Finalize schema and prepare MSBF/BigEndian writer.
        sb.set_root(nid);
        let sch = sb.build_semantic().unwrap();
        // Allocate MSBF/BigEndian writer for `b"00-"` output.
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse ElementState::Nil for nillable numeric element.
        UnparserEngine::new(&sch, &mut w)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("n"),
                    // Nil infoset state routes unparsing through `unparse_nil_payload_for_term`.
                    ElementState::Nil,
                ),
            ))
            .unwrap();
        // Assert: Right-justified numeric padding prepends two '0' characters before "-".
        assert_eq!(w.into_sink().into_vec(), b"00-");

        // Subcase 4b: Nilled `xs:string` with `lengthKind="implicit"`, `nilKind="literalCharacter"`,
        // `nilValue="*"`, and XSD `maxLength = 3` derives its repeat count from `maxLength` ("***").
        let mut sb_lc = SchemaBuilder::new();
        // Register nillable implicit-length string element `lc` with `maxLength = 3`.
        let lc_id = sb_lc
            .add_term_with_props(
                dfdl_core::types::QName::local("lc"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element QName `lc`.
                    name: dfdl_core::types::QName::local("lc"),
                    // String simple type resolves implicit length from XSD `maxLength` facet.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single element occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Must be nillable for `ElementState::Nil`.
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // Implicit length for `xs:string` falls back to `facets.max_length`.
                    length_kind: LengthKind::Implicit,
                    // LiteralCharacter repeats the single nil character (`*`) to fill the element width.
                    nil_kind: NilKind::LiteralCharacter,
                    // Single repeat character `'*'` for `nilKind="literalCharacter"`.
                    nil_value_prop: Some(DfdlProp::Constant("*".into())),
                    // XSD `maxLength = 3` dictates an implicit 3-character string slot.
                    facets: SimpleTypeFacets {
                        max_length: Some(3),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower semantic schema and create writer.
        sb_lc.set_root(lc_id);
        let sch_lc = sb_lc.build_semantic().unwrap();
        let mut w_lc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse ElementState::Nil for implicit-length literalCharacter element.
        UnparserEngine::new(&sch_lc, &mut w_lc)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("lc"),
                    // Nil state triggers `literal_character_repeat_count_term` -> 3 repeats of `*`.
                    ElementState::Nil,
                ),
            ))
            .unwrap();
        // Assert: '*' is repeated 3 times to satisfy implicit maxLength=3.
        assert_eq!(w_lc.into_sink().into_vec(), b"***");

        // P2-9 / P1-47: Dynamic expression escapeCharacter resolved against active delimiter raises Unparse error
        // Static escapeCharacter == terminator would be caught at compile time, whereas `{ '#' }`
        // evaluates dynamically during unparsing and must be rejected when matching `#`.
        let mut sb_cf = SchemaBuilder::new();
        // Build delimited string element with terminator `#` and dynamic escapeCharacter `{ '#' }`.
        let cf_id = sb_cf
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Root element QName `s`.
                    name: dfdl_core::types::QName::local("s"),
                    // Scalar `xs:string` element subject to active escape scheme.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single scalar occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // Delimited length puts `#` onto `active_delimiters` during element unparsing.
                    length_kind: LengthKind::Delimited,
                    // Active terminator `"#"` collides with runtime-evaluated escapeCharacter `{ '#' }`.
                    terminator_prop: Some(DfdlProp::Constant("#".into())),
                    escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                        // EscapeCharacter mode requires the resolved escape char to differ from active delimiters.
                        escape_kind: EscapeKind::EscapeCharacter,
                        // Dynamic DFDL expression deferring conflict detection until unparse time.
                        escape_character: Some("{ '#' }".into()),
                        // Distinct escape-escape character `/` isolates the conflict to `escape_character`.
                        escape_escape_character: Some("/".into()),
                        // Escape-block delimiters are unused in EscapeCharacter mode (`None`).
                        escape_block_start: None,
                        escape_block_end: None,
                        // No additional characters beyond active delimiters and `/` are escaped.
                        extra_escaped_characters: alloc::vec![],
                        // Default block generation policy (irrelevant to EscapeCharacter mode).
                        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
                        // Inherit remaining default escape scheme options.
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower schema and attempt unparse; conflict check runs even if `"a"` contains no `#`.
        sb_cf.set_root(cf_id);
        let sch_cf = sb_cf.build_semantic().unwrap();
        // Allocate MSBF/BigEndian writer; unparse errors before emitting content.
        let mut w_cf = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Attempt to unparse `"a"` under conflicting dynamic escapeCharacter '#' and terminator '#'.
        let err = UnparserEngine::new(&sch_cf, &mut w_cf)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    // Root element `s` matches schema term `cf_id`.
                    dfdl_core::types::QName::local("s"),
                    // Even though `"a"` contains no delimiter, the escape scheme conflict itself must fail.
                    ElementState::Value(DfdlValue::String("a".into())),
                ),
            ))
            .unwrap_err();
        // Assert: Runtime conflict surfaces as an Unparse error.
        assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::Unparse);
    }

    // Wave PU6 unparser & IO regressions (P0-1, P0-4, P0-6, P0-7, P1-1, P1-2, P1-4, P1-6, P1-7).
    {
        // P0-1: Unaligned multi-byte fill keeps full bytes byte-aligned (start bit 3, 13 bits of 0x5A).
        // Initial 3 MSBF bits `101` + 5 head fill bits (`0x5A & 0x1F = 11010`) form byte `0b101_11010 = 0xBA`;
        // the remaining 8 bits form the complete aligned octet `0x5A`.
        let mut w_fill = BitWriter::new(
            // Collect raw bit-level output bytes in memory.
            VecByteSink::new(),
            // MSBF ordering packs initial 3 bits into the top bits `[7..5]` of byte 0.
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Write 3-bit prefix `101` so the writer sits mid-byte at bit offset 3.
        w_fill.write_bits(0b101, 3).unwrap();
        // Pad 13 bits using `0x5A`: 5 head bits align to byte 1, then 1 full `0x5A` octet follows.
        write_fill_padding(&mut w_fill, 0x5A, 13).unwrap();
        // Flush byte-aligns total bit count (16 bits = 2 full bytes).
        w_fill.flush().unwrap();
        // Assert: Byte 0 = `0b101_11010 = 0xBA`, Byte 1 = `0x5A`.
        assert_eq!(w_fill.into_sink().into_vec(), alloc::vec![0xBA, 0x5A]);

        // P0-7: Genuine PUA U+E000 preserved on core round-trip.
        // Ensures internal delimiter/entity processing does not treat U+E000 as a reserved marker.
        let mut sb_pua = SchemaBuilder::new();
        // Register delimited UTF-8 `xs:string` root element `s` with default properties.
        let pua_id = sb_pua
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("s"),
                    // Scalar `xs:string` serializes U+E000 via UTF-8 text writer.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation defaults to UTF-8 encoding.
                    representation: Representation::Text,
                    // Delimited length without escape scheme passes literal UTF-8 content verbatim.
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower semantic schema before running unparser.
        sb_pua.set_root(pua_id);
        let sch_pua = sb_pua.build_semantic().unwrap();
        // Construct infoset carrying literal Unicode Private Use Area scalar U+E000.
        let pua_doc = dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // UTF-8 encoding of U+E000 is the 3-byte sequence [0xEE, 0x80, 0x80].
                ElementState::Value(DfdlValue::String(alloc::string::String::from("\u{E000}"))),
            ),
        );
        // Initialize MSBF/BigEndian writer for standard UTF-8 byte output.
        let mut w_pua = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: UTF-8 bytes of U+E000 (0xEE 0x80 0x80) are emitted unaltered.
        UnparserEngine::new(&sch_pua, &mut w_pua)
            .unparse_document(&pua_doc)
            .unwrap();
        // Confirm raw UTF-8 slice matches `"\u{E000}".as_bytes()` byte-for-byte.
        assert_eq!(w_pua.into_sink().into_vec(), "\u{E000}".as_bytes());

        // P0-6: Unparsing UTF-8 string with 4-bit binary prefix emits prefix=2 + 4 MTA fill + "hi".
        // With `alignmentKind="automatic"`, UTF-8 text requires 8-bit Mandatory Text Alignment (MTA)
        // after the 4-bit prefix, inserting 4 zero fill bits (`0x20`) before `"hi"`.
        let mut sb_pfx = SchemaBuilder::new();
        let mut pfx_props = ResolvedProperties {
            representation: Representation::Text,
            // Explicit 1-byte alignment paired with automatic alignmentKind enforces MTA for UTF-8.
            alignment: 1,
            // Byte units convert `alignment = 1` to 8 bits.
            alignment_units: dfdl_sir::types::AlignmentUnits::Bytes,
            // Automatic alignment enforces UTF-8's 8-bit Mandatory Text Alignment (MTA).
            alignment_kind: dfdl_sir::types::AlignmentKind::Automatic,
            // Prefixed length writes `u4` before element content.
            length_kind: LengthKind::Prefixed,
            // Byte length units cause prefix `u4` to record `2` (byte length of `"hi"`).
            length_units: dfdl_sir::types::LengthUnits::Bytes,
            // Explicit `0x00` fillByte ensures the 4 MTA bits between prefix and payload are zeroed.
            fill_byte: 0x00,
            // Mark `fill_byte` explicitly defined to satisfy strict alignment-fill resolution.
            fill_byte_defined: true,
            ..Default::default()
        };
        // Attach a 4-bit unsigned binary prefix descriptor (`u4`).
        pfx_props.prefix_length_type = Some(alloc::boxed::Box::new(
            dfdl_sir::common::PrefixLengthDescriptor {
                name: "u4".into(),
                // 4-bit binary integer prefix (value 2 -> bits `0010` in high nibble).
                representation: Representation::Binary,
                // Explicit 4-bit width ends mid-byte so MTA must insert 4 fill bits.
                length: Some(4),
                // Bit units specify an exact 4-bit nibble prefix.
                length_units: dfdl_sir::types::LengthUnits::Bits,
                ..Default::default()
            },
        ));
        // Register root element `p` with the 4-bit binary prefix properties.
        let pfx_id = sb_pfx
            .add_term_with_props(
                dfdl_core::types::QName::local("p"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Root element `p` owns the `u4` prefix descriptor.
                    name: dfdl_core::types::QName::local("p"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                pfx_props,
            )
            .unwrap();
        // Lower semantic schema and initialize MSBF/BigEndian writer.
        sb_pfx.set_root(pfx_id);
        let sch_pfx = sb_pfx.build_semantic().unwrap();
        // Create MSBF/BigEndian writer so 4-bit prefix `2` occupies bits `[7..4]` -> `0x20`.
        let mut w_pfx = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Unparse `"hi"` (2 bytes); prefix carries `2` in top nibble and MTA fills low nibble.
        UnparserEngine::new(&sch_pfx, &mut w_pfx)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("p"),
                    // 2-byte UTF-8 string `"hi"` follows byte 0 (`0x20`).
                    ElementState::Value(DfdlValue::String("hi".into())),
                ),
            ))
            .unwrap();
        // Assert: `[0x20, b'h', b'i']`.
        assert_eq!(w_pfx.into_sink().into_vec(), alloc::vec![0x20, b'h', b'i']);

        // P1-2: Dynamic outputNewLine rejects invalid strings such as "%NL;" or "abc".
        // DFDL §11.2 / §18 restricts `dfdl:outputNewLine` to the exact enum strings
        // `"%CR;"`, `"%LF;"`, `"%CR;%LF;"`, `"%NEL;"`, or `"%LS;"` (not `"%NL;"`).
        let mut sb_onl = SchemaBuilder::new();
        // Register delimited string element `s` with `%NL;` terminator and dynamic `outputNewLine`.
        let onl_id = sb_onl
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Root element `s` whose `%NL;` terminator exercises `output_new_line_prop`.
                    name: dfdl_core::types::QName::local("s"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // Delimited length ensures terminator `%NL;` is emitted after `"a"`.
                    length_kind: LengthKind::Delimited,
                    // `%NL;` triggers evaluation of `output_new_line_prop` during terminator unparsing.
                    terminator_prop: Some(DfdlProp::Constant("%NL;".into())),
                    ext: Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
                        // Dynamic expression returning invalid token `'%NL;'` instead of `%CR;`/`%LF;` etc.
                        output_new_line_prop: Some(DfdlProp::parse_str("{ '%NL;' }").unwrap()),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Compile semantic schema and prepare writer.
        sb_onl.set_root(onl_id);
        let sch_onl = sb_onl.build_semantic().unwrap();
        // Initialize MSBF/BigEndian writer; unparsing fails when resolving `%NL;`.
        let mut w_onl = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: Evaluating `{ '%NL;' }` during `%NL;` terminator emission must trigger an SDE.
        let err_onl = UnparserEngine::new(&sch_onl, &mut w_onl)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("s"),
                    // Simple payload `"a"` succeeds; failure occurs on subsequent `%NL;` terminator.
                    ElementState::Value(DfdlValue::String("a".into())),
                ),
            ))
            .unwrap_err();
        // Assert: Invalid runtime `outputNewLine` value produces `SchemaDefinition`.
        assert_eq!(
            err_onl.kind,
            dfdl_core::error::DFDLErrorKind::SchemaDefinition
        );

        // P1-7: Truncated UTF-8 right-justified textPadKind="none" puts fillByte AFTER content.
        // Input `"\u{20AC}a"` is 4 UTF-8 bytes (`0xE2 0x82 0xAC` + `b'a'`). With `length = 3` bytes,
        // `truncateSpecifiedLengthString = true`, and `Right` justification, truncation drops from
        // the left until the string fits: dropping the 3-byte Euro sign leaves 1 byte (`"a"`),
        // and since `textPadKind="none"`, the 2 unused bytes are appended AFTER content as `ElementUnused` fill.
        let mut sb_trunc = SchemaBuilder::new();
        // Register 3-byte explicit `xs:string` with truncation and `TextPadKind::None`.
        let tr_id = sb_trunc
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("s"),
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // Explicit fixed byte width triggers string truncation when payload exceeds 3 bytes.
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    // 3-byte container cannot hold 4-byte `"\u{20AC}a"`.
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    // `TextPadKind::None` emits unused bytes AFTER content regardless of justification.
                    text_pad_kind: dfdl_sir::types::TextPadKind::None,
                    // `Right` justification directs truncation to remove characters from the left.
                    text_string_justification: dfdl_sir::types::TextJustification::Right,
                    // Enable DFDL string truncation on the left (matching `Right` justification).
                    truncate_specified_length_string: true,
                    // Unused 2-byte ElementUnused region receives `0x00` after the surviving `'a'`.
                    fill_byte: 0x00,
                    fill_byte_defined: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower schema and allocate MSBF/BigEndian writer.
        sb_trunc.set_root(tr_id);
        let sch_trunc = sb_trunc.build_semantic().unwrap();
        // Writer captures `[b'a', 0x00, 0x00]` in order.
        let mut w_trunc = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: `b'a'` followed by two `0x00` fill bytes (NOT `0x00, 0x00, b'a'`).
        UnparserEngine::new(&sch_trunc, &mut w_trunc)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("s"),
                    // 3-byte Euro sign `\u{20AC}` + 1-byte `'a'` exceeds 3-byte target by 1 byte.
                    ElementState::Value(DfdlValue::String("\u{20AC}a".into())),
                ),
            ))
            .unwrap();
        // Verify truncated `'a'` precedes the two trailing `0x00` ElementUnused bytes.
        assert_eq!(
            w_trunc.into_sink().into_vec(),
            alloc::vec![b'a', 0x00, 0x00]
        );

        // P1-6: Sub-byte lengthUnits="bits" + textPadKind="none" emits ElementUnused fillByte bits.
        // `"A"` in 7-bit packed ASCII (`0x41` = `0b1000001`) occupies bits `[0..7)` (LSBF).
        // The remaining 7 bits `[7..14)` up to `length = 14` bits are filled from `fill_byte = 0x55`
        // (`0b01010101`, low 7 bits `0b1010101`), yielding byte 0 = `1_1000001 = 0xC1` and
        // byte 1 = `(00)_010101 = 0x15` after flush.
        let mut sb_sub = SchemaBuilder::new();
        // Register 14-bit explicit `Packed7Bit` element with `TextPadKind::None` and `fill_byte = 0x55`.
        let sub_id = sb_sub
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    name: dfdl_core::types::QName::local("s"),
                    // Scalar `xs:string` encoded in 7-bit packed septets.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    // 7-bit packed US-ASCII requires LSBF + LittleEndian bit/byte order.
                    encoding: dfdl_core::encoding::EncodingKind::Packed7Bit,
                    encoding_prop: DfdlProp::Constant(
                        dfdl_core::encoding::EncodingKind::Packed7Bit,
                    ),
                    // LSBF/LittleEndian bit/byte order packs 7-bit septets from bit 0 upward.
                    bit_order: dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst,
                    byte_order: ByteOrder::LittleEndian,
                    length_kind: LengthKind::Explicit,
                    // Sub-byte bit length units allow non-multiple-of-8 container widths (14 bits).
                    length_units: LengthUnits::Bits,
                    // 14 bits = 2 Packed7Bit characters (one written, 7 bits ElementUnused).
                    length: Some(14),
                    length_prop: Some(DfdlProp::Constant(14)),
                    // Disable PadChar so the unused 7 bits emit `fill_byte` (`0x55`) via `write_fill_padding`.
                    text_pad_kind: dfdl_sir::types::TextPadKind::None,
                    // Alternating bit pattern 0x55 = 0b01010101 tests low-7-bit masking (`0b1010101`).
                    fill_byte: 0x55,
                    fill_byte_defined: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Lower semantic schema for sub-byte 14-bit element.
        sb_sub.set_root(sub_id);
        let sch_sub = sb_sub.build_semantic().unwrap();
        // Writer must start in LSBF/LittleEndian matching the root element's bit/byte order.
        let mut w_sub = BitWriter::new(
            VecByteSink::new(),
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        // Act & Assert: Verify 14-bit LSBF/LE output `[0xC1, 0x15]`.
        UnparserEngine::new(&sch_sub, &mut w_sub)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("s"),
                    // Single `'A'` septet (0x41) leaves 7 ElementUnused bits in the 14-bit slot.
                    ElementState::Value(DfdlValue::String("A".into())),
                ),
            ))
            .unwrap();
        // Byte 0 = 0x41 | (1 << 7) = 0xC1; Byte 1 = (0x55 & 0x7F) >> 1 = 0x15 (zero-flushed top 2 bits).
        assert_eq!(w_sub.into_sink().into_vec(), alloc::vec![0xC1, 0x15]);

        // Wave PU7 P1-22: Nested prefixLengthType unparse with text outer + binary inner + base-16.
        // Inner 1-byte binary prefix encodes the byte length of the outer text prefix;
        // the outer text prefix encodes payload byte length (`10`) in base 16 (`"a"` = 1 byte).
        let mut sb_np = SchemaBuilder::new();
        // Fixed 1-byte unsigned binary prefix measuring the outer text prefix's byte span.
        let inner_np = dfdl_sir::common::PrefixLengthDescriptor {
            name: "u8".into(),
            // Binary unsigned integer representation for the innermost length field.
            representation: Representation::Binary,
            // 1 byte holds outer prefix length `1` (fit for up to 255-byte outer text prefixes).
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Variable-length base-16 text prefix measuring the root element's payload byte length.
        let outer_np = dfdl_sir::common::PrefixLengthDescriptor {
            name: "txtHex".into(),
            representation: Representation::Text,
            // Outer prefix reports payload byte count in bytes.
            length_units: LengthUnits::Bytes,
            // Radix 16 formats payload length `10` as lowercase `"a"` (1 ASCII byte).
            text_standard_base: Some(16),
            // Nest inner `u8` prefix ahead of `txtHex`.
            nested: Some(alloc::boxed::Box::new(inner_np)),
            ..Default::default()
        };
        let mut np_props = ResolvedProperties {
            representation: Representation::Text,
            // Prefixed element measures its payload `"0123456789"` in bytes (`10`).
            length_kind: LengthKind::Prefixed,
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        // Attach nested outer (`txtHex`) -> inner (`u8`) descriptor chain to root element.
        np_props.prefix_length_type = Some(alloc::boxed::Box::new(outer_np));
        // Register root element `s` with the two-level hex-text/binary prefix chain.
        let np_id = sb_np
            .add_term_with_props(
                dfdl_core::types::QName::local("s"),
                TermKind::Element(dfdl_hir::ir::CompiledElement {
                    // Element QName `s`.
                    name: dfdl_core::types::QName::local("s"),
                    // Scalar `xs:string` payload of 10 ASCII bytes.
                    type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                    // Required single scalar element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar.
                    is_nillable: false,
                    default_value: None,
                }),
                np_props,
            )
            .unwrap();
        // Lower semantic schema and initialize MSBF/BigEndian writer.
        sb_np.set_root(np_id);
        let sch_np = sb_np.build_semantic().unwrap();
        // Allocate MSBF/BigEndian writer for byte-aligned `[1, b'a', ...]` stream.
        let mut w_np = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // 10-byte payload `"0123456789"` -> outer prefix `"a"` (length 1 byte) -> inner prefix `1`.
        let payload_10 = "0123456789";
        // Act: Unparse 10-byte string with nested hex text + binary byte prefix.
        UnparserEngine::new(&sch_np, &mut w_np)
            .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
                dfdl_core::infoset::InfosetElement::simple(
                    dfdl_core::types::QName::local("s"),
                    // Convert `&str` literal `"0123456789"` into owned `String` value.
                    ElementState::Value(DfdlValue::String(payload_10.into())),
                ),
            ))
            .unwrap();
        // inner binary byte = 1 (outer hex text "a" = 1 byte), outer hex text = b"a", payload = 10 bytes.
        let mut expected_np = alloc::vec![1, b'a'];
        // Append raw ASCII bytes of the 10-byte payload `"0123456789"` after the two prefix bytes.
        expected_np.extend_from_slice(payload_10.as_bytes());
        // Assert: Complete serialized frame `[1, b'a', b'0'..b'9']` matches expected bytes.
        assert_eq!(w_np.into_sink().into_vec(), expected_np);
    }
}

/// Verifies Wave PU8 unparser regressions covering choice delimiter propagation,
/// center-justified text prefix padding, raw-byte nil literals, and `xs:hexBinary`
/// `minLength` zero-padding.
///
/// # Scenarios Tested
///
/// 1. **P1-29 (Choice terminator in `active_delimiters`)**: A `Choice` group with
///    `terminator=";"` pushes `;` onto `active_delimiters` while unparsing its selected
///    delimited `xs:string` branch (`"a;b"`), causing `EscapeCharacter` (`"/"`) to
///    escape the in-content `;` into `"a/;b"` before emitting the choice terminator `;`.
/// 2. **P2-16 (Center-justified text prefix)**: A 4-character text `prefixLengthType`
///    with `padChar = '0'` and `Center` justification formats length `3` (1 char) with
///    the odd extra pad character on the LEFT (`"0030"`), producing `b"0030123"`.
/// 3. **P0-14 (Raw-byte nil padding)**: An explicit 3-byte `xs:string` element with
///    `nilKind="literalValue"` and `nilValue="%#rFF;"` emits the raw `0xFF` octet
///    followed by two `textPadChar = '*'` bytes (`[0xFF, b'*', b'*']`).
/// 4. **P1-32 & P2-15 (`xs:hexBinary` `minLength` padding)**: A delimited `xs:hexBinary`
///    element with `facets.min_length = Some(2)`, `TextPadKind::None`, and
///    `fill_byte = 0x00` pads an empty `vec![]` payload to `[0x00, 0x00]`.
///
/// # Property & Framing Details
///
/// - Enclosing `Choice` terms push their `terminator` onto `active_delimiters` before
///   descending into the chosen branch, so branch `EscapeCharacter` schemes see `;` even
///   when the branch itself defines no delimiter.
/// - Center-justified text prefixes place `ceil(pad / 2)` pad chars on the left and
///   `floor(pad / 2)` on the right (`pad = 3` -> 2 left, 1 right).
/// - Raw-byte nil tokens (`%#rFF;`) bypass text encoding validation and emit literal wire
///   octets, then pad to explicit length using `textPadChar`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Raw-byte `%#rXX;` entities
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length (`prefixLengthType`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape schemes and active delimiters
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — Center justification and padding
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil literal values
/// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) — Choice delimiters
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:minLength` facet for `xs:hexBinary`
#[test]
fn test_wave_pu8_unparser_choice_delim_prefix_pad_nils_and_hexbinary() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_sir::types::{DfdlProp, LengthUnits, NilKind};

    // P1-29: Choice terminator `;` is pushed onto active_delimiters for branch escaping.
    // Arrange: Build `r -> ch (Choice, terminator=";") -> s (xs:string, delimited, escapeCharacter="/")`.
    let mut sb_ch = SchemaBuilder::new();
    // Branch `s` uses EscapeCharacter `/` (and escapeEscape `%`), with no terminator of its own.
    let ch_s = sb_ch
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                // Branch element `s` inside Choice `ch`.
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` participates in text escape-scheme substitution.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                // Required branch occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // Delimited length triggers active-delimiter escaping during string serialization.
                length_kind: LengthKind::Delimited,
                // Escape scheme must escape any active enclosing delimiter (`;`) appearing in content.
                escape_scheme: Some(alloc::boxed::Box::new(
                    dfdl_sir::common::CompiledEscapeScheme {
                        // EscapeCharacter mode inserts `/` before any delimiter in `active_delimiters`.
                        escape_kind: dfdl_sir::types::EscapeKind::EscapeCharacter,
                        // `/` escapes active delimiters such as enclosing Choice terminator `;`.
                        escape_character: Some("/".into()),
                        // `%` escapes literal `/` occurrences in content (`escapeEscapeCharacter`).
                        escape_escape_character: Some("%".into()),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
        )
        .unwrap();
    // Enclosing Choice owns the `;` terminator; branches inherit it via active_delimiters.
    let ch_id = sb_ch
        .add_term_with_props(
            dfdl_core::types::QName::local("ch"),
            // Single-branch Choice group wrapping `ch_s`.
            TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                branches: vec![ch_s],
            }),
            ResolvedProperties {
                // Choice-level terminator must remain on `active_delimiters` while unparsing `ch_s`.
                terminator_prop: Some(DfdlProp::Constant(";".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Complex root element `r` wraps the Choice model group `ch`.
    let ch_rt = sb_ch
        .add_term(
            dfdl_core::types::QName::local("r"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                // Root element `r` holds complex model group `ch_id`.
                name: dfdl_core::types::QName::local("r"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(ch_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    // Set complex element `r` as root and build semantic tables.
    sb_ch.set_root(ch_rt);
    let sch_ch = sb_ch.build_semantic().unwrap();
    // Infoset value `"a;b"` contains the enclosing choice's `;` terminator.
    let mut r_root =
        dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("r"));
    r_root
        .children
        .push(dfdl_core::infoset::InfosetNode::Element(
            dfdl_core::infoset::InfosetElement::simple(
                // Selected choice branch element `s` carries embedded delimiter `';'`.
                dfdl_core::types::QName::local("s"),
                ElementState::Value(DfdlValue::String("a;b".into())),
            ),
        ));
    // MSBF/BigEndian writer for standard UTF-8 delimited text output.
    let mut w_ch = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse complex root `r` containing choice branch `s`.
    UnparserEngine::new(&sch_ch, &mut w_ch)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(r_root))
        .unwrap();
    // Assert: `;` inside `"a;b"` is escaped as `"/;"` and choice terminator `";"` closes output.
    assert_eq!(w_ch.into_sink().into_vec(), b"a/;b;");

    // P2-16: Center-justified text prefix puts odd extra pad char on LEFT.
    // Arrange: 4-char text prefix (`padChar='0'`, `Center`) describing byte length of `"123"` (`3`).
    let mut sb_pf = SchemaBuilder::new();
    let pf_desc = dfdl_sir::common::PrefixLengthDescriptor {
        name: "p4".into(),
        // Text representation formats prefix integer `3` as ASCII `"3"`.
        representation: Representation::Text,
        // Fixed 4-character prefix width holds `"3"` plus 3 `'0'` pad characters.
        length: Some(4),
        // Character length units count 4 ASCII characters (`"0030"`).
        length_units: LengthUnits::Characters,
        // PadChar mode pads the formatted prefix integer to 4 characters with `'0'`.
        text_pad_kind: Some(dfdl_sir::types::TextPadKind::PadChar),
        pad_char: Some('0'),
        // Center justification splits odd pad count (3) as ceil(3/2)=2 left, floor(3/2)=1 right.
        text_number_justification: Some(dfdl_sir::types::TextJustification::Center),
        ..Default::default()
    };
    let mut pf_props = ResolvedProperties {
        representation: Representation::Text,
        // Prefixed element measures its string payload `"123"` in bytes (`3`).
        length_kind: LengthKind::Prefixed,
        length_units: LengthUnits::Bytes,
        ..Default::default()
    };
    // Attach center-padded `p4` descriptor as `prefixLengthType`.
    pf_props.prefix_length_type = Some(alloc::boxed::Box::new(pf_desc));
    // Register root `xs:string` element `s` with center-padded text prefix `p4`.
    let pf_el = sb_pf
        .add_term_with_props(
            dfdl_core::types::QName::local("s"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("s"),
                // Scalar `xs:string` payload `"123"` has byte length 3.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                // Required single element occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar.
                is_nillable: false,
                default_value: None,
            }),
            pf_props,
        )
        .unwrap();
    // Lower semantic schema and allocate writer.
    sb_pf.set_root(pf_el);
    let sch_pf = sb_pf.build_semantic().unwrap();
    // MSBF/BigEndian writer for ASCII text output.
    let mut w_pf = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse `"123"` (length 3).
    UnparserEngine::new(&sch_pf, &mut w_pf)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // 3-byte value `"123"` produces prefix value `"3"` in 4-char field.
                ElementState::Value(DfdlValue::String("123".into())),
            ),
        ))
        .unwrap();
    // Assert: 3 remaining prefix chars split as 2 left (`"00"`), value `"3"`, 1 right (`"0"`) -> `"0030123"`.
    assert_eq!(w_pf.into_sink().into_vec(), b"0030123");

    // P0-14: Raw-byte %#rFF; nilValue pads to explicit length; escaped "%%#r41;" is literal "%#r41;".
    // Arrange: Explicit 3-byte nillable string with raw-byte nilValue `%#rFF;` and `*` padding.
    let mut sb_rn = SchemaBuilder::new();
    // Register explicit 3-byte nillable element `n` with raw-byte nil `%#rFF;`.
    let rn_el = sb_rn
        .add_term_with_props(
            dfdl_core::types::QName::local("n"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("n"),
                // Scalar `xs:string` element serialized as `%#rFF;` when nilled.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                // Required single element occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                // Nillable element accepts `ElementState::Nil` in infoset.
                is_nillable: true,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                // UTF-8 encoding would reject 0xFF as text, so `%#rFF;` must stay on raw-byte path.
                encoding: EncodingKind::Utf8,
                // Explicit 3-byte fixed length triggers trailing `*` padding after `0xFF`.
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                // Fixed 3-byte slot leaves 2 bytes to pad after the 1-byte raw nil octet 0xFF.
                length_prop: Some(DfdlProp::Constant(3)),
                // LiteralValue nil encoding emits `%#rFF;` verbatim as 1 raw byte.
                nil_kind: NilKind::LiteralValue,
                // `%#rFF;` takes the raw-byte fast path in `unparse_nil_payload_for_term`, avoiding UTF-8 error.
                nil_value_prop: Some("%#rFF;".into()),
                // Default left justification places `*` pad characters after the `0xFF` byte.
                text_pad_kind: dfdl_sir::types::TextPadKind::PadChar,
                text_pad_char: "*".into(),
                ..Default::default()
            },
        )
        .unwrap();
    // Lower semantic schema and prepare writer.
    sb_rn.set_root(rn_el);
    let sch_rn = sb_rn.build_semantic().unwrap();
    // MSBF/BigEndian writer collects `[0xFF, b'*', b'*']`.
    let mut w_rn = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse ElementState::Nil.
    UnparserEngine::new(&sch_rn, &mut w_rn)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("n"),
                // Nil state triggers raw-byte nil serialization + explicit-length PadChar fill.
                ElementState::Nil,
            ),
        ))
        .unwrap();
    // Assert: Literal `0xFF` byte (1 byte) left-justified + 2 trailing `'*'` pad chars.
    assert_eq!(w_rn.into_sink().into_vec(), vec![0xFF, b'*', b'*']);

    // P1-32 & P2-15: xs:hexBinary delimited minLength=2 pads empty value even under TextPadKind::None;
    // xs:string ignores textOutputMinLength in empty check.
    // Arrange: Delimited `xs:hexBinary` with XSD `minLength = 2` and `fill_byte = 0x00`.
    let mut sb_hb = SchemaBuilder::new();
    let mut hb_props = ResolvedProperties {
        // Binary hexBinary representation.
        representation: Representation::Binary,
        // Delimited length relies on XSD `minLength` facet for minimum byte output.
        length_kind: LengthKind::Delimited,
        // Even with TextPadKind::None, binary xs:hexBinary honors XSD `minLength` via `fill_byte`.
        text_pad_kind: dfdl_sir::types::TextPadKind::None,
        // Zero fill byte (`0x00`) pads short hexBinary payloads to `minLength = 2`.
        fill_byte_defined: true,
        fill_byte: 0x00,
        ..Default::default()
    };
    // Require at least 2 octets on the wire for this hexBinary element.
    hb_props.facets.min_length = Some(2);
    // Register root `xs:hexBinary` element `h` with `minLength = 2`.
    let hb_el = sb_hb
        .add_term_with_props(
            dfdl_core::types::QName::local("h"),
            TermKind::Element(dfdl_hir::ir::CompiledElement {
                name: dfdl_core::types::QName::local("h"),
                // HexBinary simple type validates/pads byte length against `facets.min_length`.
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
                // Required single element occurrence.
                min_occurs: 1,
                max_occurs: Some(1),
                // Non-nillable scalar.
                is_nillable: false,
                default_value: None,
            }),
            hb_props,
        )
        .unwrap();
    // Lower semantic schema and create writer.
    sb_hb.set_root(hb_el);
    let sch_hb = sb_hb.build_semantic().unwrap();
    // MSBF/BigEndian writer captures the two zero-filled octets.
    let mut w_hb = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Act: Unparse an empty `HexBinary(vec![])` value.
    UnparserEngine::new(&sch_hb, &mut w_hb)
        .unparse_document(&dfdl_core::infoset::InfosetDocument::with_root(
            dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("h"),
                // Empty byte vector (0 bytes) triggers `minLength = 2` zero padding.
                ElementState::Value(DfdlValue::HexBinary(vec![])),
            ),
        ))
        .unwrap();
    // Assert: Binary facet minimum length forces 2 `fill_byte` octets (`[0x00, 0x00]`).
    assert_eq!(w_hb.into_sink().into_vec(), vec![0x00, 0x00]);
}

/// White-box check for `unparse_nil_payload_for_term` with packed-6-bit LSBF encoding.
#[test]
fn test_unparse_nil_payload_packed6bit_whitebox() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_hir::ir::{CompiledElement, CompiledType};
    use dfdl_sir::types::{DfdlProp, LengthKind, LengthUnits, NilKind};
    let make_lit_sch = |nil_v: &str| {
        // Dedicated single-element schema builder for each explicit nil literal test case.
        let mut sb = SchemaBuilder::new();
        // Single nillable string root with explicit 24-bit container and `nil_v` literal.
        let rt = sb
            .add_term_with_props(
                // Local element name `"n"` for the standalone nil payload test.
                dfdl_core::types::QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element QName matches schema term registration.
                    name: dfdl_core::types::QName::local("n"),
                    // Simple `xs:string` exercises explicit sub-byte nil payload padding.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required scalar occurrence (`minOccurs = 1`).
                    min_occurs: 1,
                    // Upper bound of 1 makes this a non-array scalar element.
                    max_occurs: Some(1),
                    // Nillable flag permits nil payload serialization.
                    is_nillable: true,
                    // No default value needed when unparsing explicit nil states.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text representation encodes the nil literal string using `Packed6BitLsbf`.
                    representation: Representation::Text,
                    // 6-bit LSBF encoding packs each character into 6 bits.
                    encoding: EncodingKind::Packed6BitLsbf,
                    // Explicitly match LSBF bit order to the packed 6-bit character encoding.
                    bit_order: BitOrder::LeastSignificantBitFirst,
                    // Explicit length forces nil payload padding to fill the entire container.
                    length_kind: LengthKind::Explicit,
                    // 24 bits = 4 Packed6BitLsbf character slots.
                    length: Some(24),
                    // Compiled length expression property mirrors the static 24-bit width.
                    length_prop: Some(DfdlProp::Constant(24)),
                    // Express explicit container width in bits rather than bytes or characters.
                    length_units: LengthUnits::Bits,
                    // LiteralValue nil encoding writes `nil_v` then pads to 24 bits with `fill_byte`.
                    nil_kind: NilKind::LiteralValue,
                    // Parameterized nil literal (`"NIL"` or `"%ES;"`).
                    nil_value_prop: Some(nil_v.into()),
                    // Trailing bits beyond `nil_v` are zero-filled (`0x00`).
                    fill_byte: 0x00,
                    // Inherit defaults for remaining framing, justification, and text properties.
                    ..Default::default()
                },
            )
            .unwrap();
        // Set `rt` as root and return lowered semantic schema alongside root TermId.
        sb.set_root(rt);
        // Build immutable semantic IR required by `unparse_nil_payload_for_term`.
        (sb.build_semantic().unwrap(), rt)
    };
    // Initialize LSBF writer at bit offset 0 for the `"NIL"` explicit nil payload test.
    let mut w_p11_lit = BitWriter::new(
        // Collect raw emitted bytes for `"NIL"` packed-6-bit encoding comparison.
        VecByteSink::new(),
        // LSBF order aligns bit-packing of 6-bit code units and trailing zero fill.
        BitOrder::LeastSignificantBitFirst,
        // BigEndian byte order (irrelevant to sub-byte 6-bit character packing).
        ByteOrder::BigEndian,
    );
    // Compile schema whose nil literal is 3-character `"NIL"` (18 bits in 6-bit packed encoding).
    let (sch_lit, rt_lit) = make_lit_sch("NIL");
    // Act: Unparse `"NIL"` nil payload directly via `unparse_nil_payload_for_term`.
    let term_lit = sch_lit.semantic_term(rt_lit).unwrap();
    UnparserEngine::new(&sch_lit, &mut w_p11_lit)
        .unparse_nil_payload_for_term(term_lit, term_lit.nil_plan(&sch_lit).unwrap())
        .unwrap();
    // Assert: `"NIL"` is written in 6-bit packed encoding (not ASCII `b"NIL"`) and padded to 24 bits.
    assert_eq!(w_p11_lit.position().0, 24);
    // Flush sink to inspect the 3 packed bytes (`24 bits / 8 = 3 bytes`).
    let bytes_lit = w_p11_lit.into_sink().into_vec();
    // Packed 6-bit bytes differ from 8-bit ASCII `b"NIL"`.
    assert_ne!(bytes_lit, b"NIL");
    // Repeat direct nil-payload test with empty-string entity `"%ES;"`.
    let mut w_p11_es = BitWriter::new(
        // Fresh sink starting at bit offset 0 for the empty-entity case.
        VecByteSink::new(),
        // Maintain LSBF bit order matching `Packed6BitLsbf`.
        BitOrder::LeastSignificantBitFirst,
        // BigEndian byte order for writer construction.
        ByteOrder::BigEndian,
    );
    // Compile schema whose nil literal is `"%ES;"` (0 content bits + 24 fill bits).
    let (sch_es, rt_es) = make_lit_sch("%ES;");
    // Act: Unparse `"%ES;"` nil payload directly; must fill all 24 bits with `fill_byte`.
    let term_es = sch_es.semantic_term(rt_es).unwrap();
    UnparserEngine::new(&sch_es, &mut w_p11_es)
        .unparse_nil_payload_for_term(term_es, term_es.nil_plan(&sch_es).unwrap())
        .unwrap();
    // Assert: Empty nil literal still fills the entire 24-bit explicit container.
    assert_eq!(w_p11_es.position().0, 24);
}
