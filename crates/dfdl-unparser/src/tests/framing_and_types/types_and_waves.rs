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
use dfdl_core::infoset::DfdlSimpleType;
use alloc::vec;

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
        use dfdl_core::schema::common::{CompiledEscapeScheme, SimpleTypeFacets};
        use dfdl_core::schema::types::{DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits, NilKind, TextJustification, TextPadKind};

        // 1. P0-12: terminator="%#rFF;" emits literal raw byte 0xFF independent of UTF-8 / UTF-16BE / US-ASCII error policy.
        // Raw-byte entities bypass character-set encoding and unmappable-character checks.
        for enc in [EncodingKind::Utf8, EncodingKind::Utf16Be, EncodingKind::Ascii] {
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
            UnparserEngine::new(&sch, &mut w).unparse_document(&doc).unwrap();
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
            UnparserEngine::new(&sch_pua, &mut w_pua).unparse_document(&pua_doc).unwrap();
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
                alignment_units: dfdl_core::schema::types::AlignmentUnits::Bytes,
                // Automatic alignment enforces UTF-8's 8-bit Mandatory Text Alignment (MTA).
                alignment_kind: dfdl_core::schema::types::AlignmentKind::Automatic,
                // Prefixed length writes `u4` before element content.
                length_kind: LengthKind::Prefixed,
                // Byte length units cause prefix `u4` to record `2` (byte length of `"hi"`).
                length_units: dfdl_core::schema::types::LengthUnits::Bytes,
                // Explicit `0x00` fillByte ensures the 4 MTA bits between prefix and payload are zeroed.
                fill_byte: 0x00,
                // Mark `fill_byte` explicitly defined to satisfy strict alignment-fill resolution.
                fill_byte_defined: true,
                ..Default::default()
            };
            // Attach a 4-bit unsigned binary prefix descriptor (`u4`).
            pfx_props.prefix_length_type = Some(alloc::boxed::Box::new(
                dfdl_core::schema::common::PrefixLengthDescriptor {
                    name: "u4".into(),
                    // 4-bit binary integer prefix (value 2 -> bits `0010` in high nibble).
                    representation: Representation::Binary,
                    // Explicit 4-bit width ends mid-byte so MTA must insert 4 fill bits.
                    length: Some(4),
                    // Bit units specify an exact 4-bit nibble prefix.
                    length_units: dfdl_core::schema::types::LengthUnits::Bits,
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
                            output_new_line_prop: Some(
                                DfdlProp::parse_str("{ '%NL;' }").unwrap(),
                            ),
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
            assert_eq!(err_onl.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);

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
                        text_pad_kind: dfdl_core::schema::types::TextPadKind::None,
                        // `Right` justification directs truncation to remove characters from the left.
                        text_string_justification: dfdl_core::schema::types::TextJustification::Right,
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
            assert_eq!(w_trunc.into_sink().into_vec(), alloc::vec![b'a', 0x00, 0x00]);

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
                        encoding_prop: DfdlProp::Constant(dfdl_core::encoding::EncodingKind::Packed7Bit),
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
                        text_pad_kind: dfdl_core::schema::types::TextPadKind::None,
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
            let inner_np = dfdl_core::schema::common::PrefixLengthDescriptor {
                name: "u8".into(),
                // Binary unsigned integer representation for the innermost length field.
                representation: Representation::Binary,
                // 1 byte holds outer prefix length `1` (fit for up to 255-byte outer text prefixes).
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Variable-length base-16 text prefix measuring the root element's payload byte length.
            let outer_np = dfdl_core::schema::common::PrefixLengthDescriptor {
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
        use dfdl_core::schema::types::{DfdlProp, LengthUnits, NilKind};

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
                            dfdl_core::schema::common::CompiledEscapeScheme {
                                // EscapeCharacter mode inserts `/` before any delimiter in `active_delimiters`.
                                escape_kind: dfdl_core::schema::types::EscapeKind::EscapeCharacter,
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
                    TermKind::Choice(dfdl_hir::ir::CompiledChoice { branches: vec![ch_s] }),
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
            let mut r_root = dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("r"));
            r_root.children.push(dfdl_core::infoset::InfosetNode::Element(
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
            let pf_desc = dfdl_core::schema::common::PrefixLengthDescriptor {
                name: "p4".into(),
                // Text representation formats prefix integer `3` as ASCII `"3"`.
                representation: Representation::Text,
                // Fixed 4-character prefix width holds `"3"` plus 3 `'0'` pad characters.
                length: Some(4),
                // Character length units count 4 ASCII characters (`"0030"`).
                length_units: LengthUnits::Characters,
                // PadChar mode pads the formatted prefix integer to 4 characters with `'0'`.
                text_pad_kind: Some(dfdl_core::schema::types::TextPadKind::PadChar),
                pad_char: Some('0'),
                // Center justification splits odd pad count (3) as ceil(3/2)=2 left, floor(3/2)=1 right.
                text_number_justification: Some(dfdl_core::schema::types::TextJustification::Center),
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
                        text_pad_kind: dfdl_core::schema::types::TextPadKind::PadChar,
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
                text_pad_kind: dfdl_core::schema::types::TextPadKind::None,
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
        use dfdl_parser::ParserEngine;
        use dfdl_core::io::{BitReader, SliceByteSource};
        use dfdl_core::schema::common::{PrefixLengthDescriptor};
        use dfdl_core::schema::types::{AlignmentKind, AlignmentUnits, BinaryNumberRep, DfdlProp, LengthKind, LengthUnits, NilKind, Representation};
        use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType};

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
        let doc_p01 = ParserEngine::new(&sch_p01, &mut rd_p01).parse_document().unwrap();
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
            text_number_justification: Some(dfdl_core::schema::types::TextJustification::Right),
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
            &dfdl_core::infoset::InfosetDocument::with_root(dfdl_core::infoset::InfosetElement::simple(
                dfdl_core::types::QName::local("s"),
                // 5-character string converges to an 18-bit prefix total (6 bits short of byte alignment).
                ElementState::Value(DfdlValue::String("ABCDE".into())),
            )),
        );
        // Assert: Unaligned bit-order switch at bit 18 raises Runtime SchemaDefinition error.
        assert_eq!(res_p02_err.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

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
        let doc_p02_ok = ParserEngine::new(&sch_p02_ok, &mut rd_p02_ok).parse_document().unwrap();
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
                TermKind::Sequence(CompiledSequence { members: vec![c_child] }),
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
                dfdl_core::infoset::InfosetElement::simple(dfdl_core::types::QName::local("n"), ElementState::Nil),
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
            UnparserEngine::new(&sch_lit, &mut w_p11_lit)
                .unparse_nil_payload_for_term(sch_lit.semantic_term(rt_lit).unwrap(), "NIL")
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
            UnparserEngine::new(&sch_es, &mut w_p11_es)
                .unparse_nil_payload_for_term(sch_es.semantic_term(rt_es).unwrap(), "%ES;")
                .unwrap();
            // Assert: Empty nil literal still fills the entire 24-bit explicit container.
            assert_eq!(w_p11_es.position().0, 24);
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
        let doc_p13 = ParserEngine::new(&sch_p13, &mut rd_p13).parse_document().unwrap();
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
            text_pad_kind: Some(dfdl_core::schema::types::TextPadKind::None),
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
        // Assert: Wire bytes are `b"5XXXhello"`, and `ParserEngine` trims `b'X'` fill bytes to decode length `5`.
        assert_eq!(&bytes_p14, b"5XXXhello");
        // Reader verifies parser strips trailing `ElementUnused` (`b'X'`) bytes rather than rejecting `"5XXX"` as non-numeric.
        let mut rd_p14 = BitReader::new(
            // Parse back `b"5XXXhello"` to verify parser strips trailing `b'X'` fill bytes under `textPadKind="none"`.
            SliceByteSource::new(&bytes_p14),
            // Mirror writer bit order (`MostSignificantBitFirst`).
            BitOrder::MostSignificantBitFirst,
            // Mirror writer byte order (`BigEndian`).
            ByteOrder::BigEndian,
        );
        // Run full round-trip parse of `"5XXXhello"`.
        let doc_p14 = ParserEngine::new(&sch_p14, &mut rd_p14).parse_document().unwrap();
        // Confirm round-tripped payload equals `"hello"`.
        assert_eq!(
            doc_p14.root.as_ref().unwrap().state,
            ElementState::Value(DfdlValue::String("hello".into()))
        );

        // 6. P1-5: Dynamic byteOrder="{ ../bo }" must NOT be evaluated on Complex root
        // Arrange: `root` (Complex) and `seq` (Sequence) carry inherited `byte_order_prop = { ../bo }`,
        // which is only valid relative to sibling leaf `n` (`../bo` resolves to `root/bo`).
        let bo_ast = dfdl_core::expr::parse_expr("../bo").unwrap();
        // Construct expression property `DfdlProp<ByteOrder>` from parsed relative XPath `../bo`.
        let bo_prop = dfdl_core::schema::types::DfdlProp::<ByteOrder>::expression("{ ../bo }", bo_ast);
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
                TermKind::Sequence(CompiledSequence { members: vec![bo_el, n_el] }),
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
        let mut root_node = dfdl_core::infoset::InfosetElement::complex(dfdl_core::types::QName::local("root"));
        // Child 0: `bo = "bigEndian"`.
        root_node.children.push(dfdl_core::infoset::InfosetNode::Element(
            // Construct scalar infoset leaf for `"bo"` carrying the dynamic byteOrder name.
            dfdl_core::infoset::InfosetElement::simple(
                // Sibling QName `"bo"` referenced by `{ ../bo }`.
                dfdl_core::types::QName::local("bo"),
                // Literal string value `"bigEndian"` matches DFDL `byteOrder` enum syntax.
                ElementState::Value(DfdlValue::String("bigEndian".into())),
            ),
        ));
        // Child 1: `n = 1` (unparsed as 0x00000001 once `../bo` resolves to `"bigEndian"`).
        root_node.children.push(dfdl_core::infoset::InfosetNode::Element(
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
        assert_eq!(sch_p16.get_term(c_p16).unwrap().properties.alignment_in_bits(), 512);
    }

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
        use dfdl_core::io::{BitReader, source::SliceByteSource};
        use dfdl_parser::ParserEngine;
        use dfdl_core::schema::types::{BinaryBooleanRep, DfdlProp, LengthKind, Representation};
        use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties};

        // P0-5: Binary boolean with falseRep=1 and unspecified trueRep does not collide on unparse.
        // Arrange: 8-bit explicit binary xs:boolean with `binaryBooleanFalseRep = 1` and default `trueRep`.
        let mut sb_b = SchemaBuilder::new();
        let mut b_props = ResolvedProperties {
            // Binary representation reads/writes raw unsigned bit patterns.
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length_units: dfdl_core::schema::types::LengthUnits::Bits,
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
        let mut wb_true = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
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
        let mut rd_true = BitReader::new(SliceByteSource::new(&bytes_true), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Verify parser restores `ElementState::Value(DfdlValue::Boolean(true))`.
        assert_eq!(
            ParserEngine::new(&sch_b, &mut rd_true).parse_document().unwrap().root.unwrap().state,
            ElementState::Value(DfdlValue::Boolean(true))
        );
        // Act (false): Unparse `false` -> expects explicit `falseRep = 0x01`.
        let mut wb_false = BitWriter::new(VecByteSink::new(), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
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
        let mut rd_false = BitReader::new(SliceByteSource::new(&bytes_false), BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Verify parser restores `ElementState::Value(DfdlValue::Boolean(false))`.
        assert_eq!(
            ParserEngine::new(&sch_b, &mut rd_false).parse_document().unwrap().root.unwrap().state,
            ElementState::Value(DfdlValue::Boolean(false))
        );
    }

