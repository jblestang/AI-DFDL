//! Conformance and regression test suite for Wave PU14, PU20, PU32, and PU38
//! Domain 3 parser behavior (delimiters, escape schemes, padding/trimming,
//! nillable elements, length kinds, and entity validation).
//!
//! # Architecture Role
//!
//! This module exercises the parser kernel's delimiter, escape-scheme, and nil
//! handling directly against synthetic `SchemaBuilder` IR graphs, `PropertyStore`
//! property resolution, and `BitReader` streams without full XSD parsing overhead.
//! Specifically, it validates end-to-end interactions across:
//! - `ParserEngine::parse_document` and `ParserEngine::parse_term` for text
//!   and binary scalar/complex elements.
//! - `CompiledDelimiter::compile` and `ParserEngine::match_compiled_tokens_on`
//!   for `%WSP*;`, `%NL;`, and unmappable characters across encodings.
//! - `validate_dfdl_property_entities` and
//!   `validate_dfdl_property_entities_evaluated` for static/runtime DFDL entity
//!   and empty-delimiter checks.
//! - `delim_starts_with_char` for raw-byte delimiter matching across EBCDIC,
//!   UTF-16BE, UTF-8, and ISO-8859-1.
//! - Unbuffered `ByteSource` implementations whose `peek_slice()` returns `None`.
//!
//! # Key Invariants
//!
//! - `EscapeBlock` schemes only apply to `xs:string` elements and must reject
//!   trailing non-pad characters following `escapeBlockEnd` as parse errors.
//! - Raw padding characters (including raw byte entities such as `%#rFF;`) are
//!   trimmed before `EscapeCharacter` unescaping and before strict UTF-8
//!   decoding validation.
//! - `escapeCharacterPolicy="delimiters"` only removes `escapeCharacter` when
//!   immediately preceding an active in-scope delimiter on a delimited element;
//!   bounded `lengthKind="explicit"` elements preserve `/` before outer
//!   sequence separators.
//! - Delimiters on `lengthKind="delimited"` elements or `separator` properties
//!   that can match zero characters (`%WSP*;`, `%ES;`, `%WSP*;%WSP*;`) raise
//!   `DFDLErrorKind::SchemaDefinition`, whereas `lengthKind="explicit"` allows
//!   `%WSP*;`.
//! - Raw byte entities (`%#rXX;`) cannot be mixed with literal characters or
//!   character-class entities (`%NL;`) in the same delimiter alternative.
//! - Complex nillable elements only allow `nilKind="literalValue"` with
//!   `nilValue="%ES;"`, and `emptyValueDelimiterPolicy`/`nilValueDelimiterPolicy`
//!   values of `initiator` or `terminator` require the corresponding delimiter.
//! - Multi-byte `xs:hexBinary` with `lengthKind="endOfParent"` reads all
//!   remaining bytes even when `lengthUnits="characters"` and `UTF-16BE` are
//!   configured.
//!
//! # Coverage Matrix
//!
//! ```text
//! Wave  | Test Function                                | Core Domain 3 Mechanism Verified
//! ------+----------------------------------------------+---------------------------------------------------------------
//! PU14  | test_wave_pu14_delimiters_escapes_nils_parser| EscapeBlock type scope, pad-before-unescape, NoPeekSource, SDE
//! PU20  | test_wave_pu20_domain3_parser                | Greedy %WSP*;, Unmatchable, raw pad %#rFF;, 17b nil, box/inner
//! PU32  | test_wave_pu32_domain3_parser                | Explicit Delimiters policy, %WSP*;/%#r00; SDE, EVDP/NVDP, EOF
//! PU38  | test_wave_pu38_domain3_delims                | delim_starts_with_char across EBCDIC, UTF-16BE, UTF-8, Latin-1
//! ```
//!
//! # Text Processing Pipeline Invariant
//!
//! For text-represented simple elements, the parser kernel enforces strict
//! stage ordering so delimiter framing, raw byte padding, escape schemes, and
//! charset decoding never interfere:
//!
//! ```text
//! bit stream
//!   ├─► delimiter scan / explicit length slice (raw bytes)
//!   ├─► raw pad trim (including raw byte entities such as %#rFF;)
//!   ├─► charset decode + encodingErrorPolicy check
//!   ├─► escape-scheme unescaping (EscapeCharacter / EscapeBlock on xs:string)
//!   └─► nil / empty check ──► XML Schema type coercion ──► Infoset Value/Nil
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Character Class Entities)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (`emptyValueDelimiterPolicy` and Empty Representation)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Delimiters)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="implicit"`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="explicit"` and Delimiter Scanning)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="delimited"`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`lengthKind="endOfParent"`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding and Trimming)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilValueDelimiterPolicy` and Opaque Bytes)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements, `nilKind`, and `nilValue`)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use super::super::*;
#[allow(unused_imports)]
use alloc::boxed::Box;

/// Wave PU14 parser conformance tests covering escape schemes, padding/trimming
/// ordering, `hexBinary` `endOfParent` byte consumption, `implicit` string
/// length errors, `%WSP*;` separator validation, unbuffered `ByteSource`
/// scanning, and `pattern` encoding restrictions.
///
/// # Verified Scenarios
///
/// - `P0-9`: `EscapeBlock` is ignored for non-`xs:string` simple types (`xs:int`).
/// - `P1-16` / `P1-17`: `escapeBlockEnd` prefixed with `escapeEscapeCharacter`
///   and rejection of trailing non-pad characters after `escapeBlockEnd`.
/// - `P1-18`: Raw pad trimming occurs prior to `EscapeCharacter` unescaping.
/// - `P1-21`: `xs:hexBinary` with `lengthKind="endOfParent"` reads all remaining
///   bytes regardless of `lengthUnits="characters"` and `UTF-16BE`.
/// - `P2-8`: `xs:string` with `lengthKind="implicit"` without XSD facets raises
///   `DFDLErrorKind::SchemaDefinition` even if `dfdl:length` is populated.
/// - `P2-10`: Standalone `%WSP*;` in evaluated `separator` raises
///   `DFDLErrorKind::SchemaDefinition`.
/// - `P2-11`: Delimited scanning succeeds when `ByteSource::peek_slice()`
///   returns `None`.
/// - `P2-12`: `xs:hexBinary` with `lengthKind="pattern"` and non-`ISO-8859-1`
///   encoding fails semantic compilation with `DFDLErrorKind::SchemaDefinition`.
///
/// # Pipeline & Edge-Case Details
///
/// - **EscapeBlock vs numeric types (`P0-9`)**: `EscapeKind::EscapeBlock`
///   only applies when `type_ir` is `DfdlSimpleType::String`. On `xs:int`,
///   `[42]` stays unstripped and fails integer parsing.
/// - **`escapeBlockEnd` prefix ambiguity (`P1-16`, `P1-17`)**: When
///   `escapeBlockEnd` (`"!!"`) begins with `escapeEscapeCharacter` (`"!"`),
///   a single `!` followed by `x` is literal data (`"<a!x!!"` → `"a!x"`),
///   while trailing non-pad text after `!!` (`"<abc!!tail"`) fails with
///   `DFDLErrorKind::Parse`.
/// - **Padding before unescaping (`P1-18`)**: `textTrimKind="padChar"` trims
///   outer spaces from `"  / foo  "` down to `"/ foo"` prior to
///   `EscapeCharacter` unescaping (`"/ "` → `" "`), yielding `" foo"`.
/// - **Unbuffered stream fallback (`P2-11`)**: `NoPeekSource` leaves
///   `ByteSource::peek_slice()` returning `None`, forcing `ParserEngine` to
///   use sequential byte-reading delimiter lookahead.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%WSP*;` entity rules)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="implicit"`)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="delimited"`)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`lengthKind="endOfParent"`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and trimming)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape schemes)
#[test]
fn test_wave_pu14_delimiters_escapes_nils_parser() {
    use dfdl_core::infoset::ElementState;
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{EscapeKind, GenerateEscapeBlock, TextPadKind, TextTrimKind};

    // P0-9: EscapeBlock is ignored on non-xs:string elements (e.g., xs:int).
    // Arrange: build a text-represented, delimited `xs:int` element carrying an
    // `EscapeBlock` scheme (`[` .. `]`). Per DFDL 1.0 §13.2.1, escape schemes apply
    // exclusively to `xs:string` simple types and must not strip block delimiters
    // from numeric types.
    let mut b0 = SchemaBuilder::new();
    // Define `EscapeBlock` with `WhenNeeded` generation policy (`[` start, `]` end).
    let esc_blk = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("[".into()),
        escape_block_end: Some("]".into()),
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    // Register required non-nillable `xs:int` element `"n"` (`min_occurs = 1`, `max_occurs = 1`).
    let num_el = b0
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Configure text representation with delimited length and attach the escape scheme.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                escape_scheme: Some(alloc::boxed::Box::new(esc_blk)),
                ..Default::default()
            },
        )
        .unwrap();
    // Finalize root term and compile semantic schema IR.
    b0.set_root(num_el);
    let sch0 = b0.build_semantic().unwrap();
    // Act: feed `b"[42]"` in MSB-first / big-endian bit order.
    // Because `EscapeBlock` is ignored on `xs:int`, `[` and `]` are not stripped.
    let mut rd0 = BitReader::new(
        SliceByteSource::new(b"[42]"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Assert: because `[` and `]` remain in the raw text token, integer parsing fails.
    assert!(ParserEngine::new(&sch0, &mut rd0).parse_document().is_err());

    // P1-16 + P1-17: be.starts_with(eec) and reject trailing non-pad after escapeBlockEnd.
    // Arrange: configure an `EscapeBlock` scheme whose `escapeBlockEnd` (`"!!"`)
    // begins with `escapeEscapeCharacter` (`"!"`), requiring lookahead to distinguish
    // escaped end-block characters from the actual closing marker.
    let mut b1 = SchemaBuilder::new();
    // EscapeBlock: `<` opens block, `!!` closes block, `!` escapes `!!`.
    let blk_scheme = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeBlock,
        escape_block_start: Some("<".into()),
        escape_block_end: Some("!!".into()),
        escape_escape_character: Some("!".into()),
        generate_escape_block: GenerateEscapeBlock::WhenNeeded,
        ..Default::default()
    };
    // Attach escape scheme to delimited `xs:string` element `"s"`.
    let blk_el = b1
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
            // Text delimited element with no explicit terminator (runs to EOF after `!!`).
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                escape_scheme: Some(alloc::boxed::Box::new(blk_scheme)),
                ..Default::default()
            },
        )
        .unwrap();
    // Set `"s"` as root and compile semantic schema IR.
    b1.set_root(blk_el);
    let sch1 = b1.build_semantic().unwrap();
    // Act (P1-16): parse `b"<a!x!!"`, where `!x` is not an escaped `!!` and the
    // trailing `!!` closes the block cleanly at EOF.
    // Note: `escapeEscapeCharacter="!"` only escapes `escapeBlockEnd` (`"!!"`),
    // so `!` before `x` remains a literal character in the decoded value.
    let mut rd1_ok = BitReader::new(
        SliceByteSource::new(b"<a!x!!"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse document and extract the root element's infoset value.
    let doc1 = ParserEngine::new(&sch1, &mut rd1_ok)
        .parse_document()
        .unwrap();
    // Assert (P1-16): the inner `!` is preserved verbatim as `"a!x"`.
    assert_eq!(
        doc1.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("a!x".into()))
    );
    // Act (P1-17): parse `b"<abc!!tail"`, which places unpadded non-delimiter text
    // immediately after the closing `escapeBlockEnd` marker.
    // Only trailing pad characters (when configured) or an active delimiter may follow `!!`.
    let mut rd1_err = BitReader::new(
        SliceByteSource::new(b"<abc!!tail"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Invoke parser and expect an error rather than silent truncation of `"tail"`.
    let err1 = ParserEngine::new(&sch1, &mut rd1_err)
        .parse_document()
        .unwrap_err();
    // Assert (P1-17): trailing non-pad text after `escapeBlockEnd` is a parse error.
    // Verify both the error kind (`Parse`) and the specific diagnostic reason.
    assert_eq!(err1.kind, DFDLErrorKind::Parse);
    assert!(err1
        .message
        .as_str()
        .contains("trailing characters after escapeBlockEnd"));

    // P1-18: raw pad trimmed BEFORE EscapeCharacter unescaping ("  / foo  " -> " foo").
    // Arrange: centered `xs:string` with space padding/trimming and `escapeCharacter="/"`.
    // Trimming must remove both outer spaces before `/` unescapes the preserved inner space.
    let mut b2 = SchemaBuilder::new();
    // Single-character escape scheme using `'/'` without an escape-escape character.
    let esc_ch = CompiledEscapeScheme {
        escape_kind: EscapeKind::EscapeCharacter,
        escape_character: Some("/".into()),
        ..Default::default()
    };
    // Build `xs:string` element with `Center` justification so both leading and trailing
    // space pad characters are trimmed symmetrically before unescaping.
    let s2 = b2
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
            // Enable both `textPadKind` and `textTrimKind` with `PadChar` (`' '`).
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                text_pad_kind: TextPadKind::PadChar,
                text_trim_kind: TextTrimKind::PadChar,
                text_string_justification: dfdl_sir::types::TextJustification::Center,
                text_pad_char: " ".into(),
                escape_scheme: Some(alloc::boxed::Box::new(esc_ch)),
                ..Default::default()
            },
        )
        .unwrap();
    // Set root and compile semantic schema.
    b2.set_root(s2);
    let sch2 = b2.build_semantic().unwrap();
    // Act: parse `b"  / foo  "`. Leading `"  "` and trailing `"  "` are stripped first,
    // leaving `"/ foo"`, after which `/ ` unescapes to `" "`.
    // If unescaping had run before pad trimming, `/ ` would have become `" "` and
    // then been trimmed away, erroneously yielding `"foo"`.
    let mut rd2 = BitReader::new(
        SliceByteSource::new(b"  / foo  "),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute parser against the 9-byte padded and escaped input.
    let doc2 = ParserEngine::new(&sch2, &mut rd2).parse_document().unwrap();
    // Assert: leading space after `/` survives trimming and unescaping yields `" foo"`.
    assert_eq!(
        doc2.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String(" foo".into()))
    );

    // P1-21: hexBinary EndOfParent with lengthUnits="characters" & UTF-16 reads all remaining bytes.
    // Arrange: binary `xs:hexBinary` element with `UTF-16BE` encoding and
    // `lengthUnits="characters"`. Even with a 2-byte character encoding, `endOfParent`
    // for opaque bytes consumes all remaining bytes up to the parent boundary.
    let mut b3 = SchemaBuilder::new();
    // Register `xs:hexBinary` element `"hb"` with `endOfParent` length kind.
    let hb3 = b3
        .add_term_with_props(
            QName::local("hb"),
            TermKind::Element(CompiledElement {
                name: QName::local("hb"),
                type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Binary representation ignores character-width alignment when sizing
            // `endOfParent` opaque `xs:hexBinary` payloads.
            ResolvedProperties {
                representation: Representation::Binary,
                encoding: dfdl_core::encoding::EncodingKind::Utf16Be,
                length_kind: LengthKind::EndOfParent,
                length_units: LengthUnits::Characters,
                ..Default::default()
            },
        )
        .unwrap();
    // Compile semantic schema for `"hb"`.
    b3.set_root(hb3);
    let sch3 = b3.build_semantic().unwrap();
    // Act: supply an odd-length 3-byte payload (`[0xDE, 0xAD, 0xBE]`).
    // Even though `UTF-16BE` code units are 2 bytes wide, `xs:hexBinary` is opaque
    // binary data and reads until parent end without requiring an even byte count.
    let mut rd3 = BitReader::new(
        SliceByteSource::new(&[0xDE, 0xAD, 0xBE]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Parse document and verify exact 3-byte hexBinary vector output.
    let doc3 = ParserEngine::new(&sch3, &mut rd3).parse_document().unwrap();
    // Assert: all 3 bytes are read intact without UTF-16 code-unit truncation or error.
    assert_eq!(
        doc3.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::HexBinary(vec![0xDE, 0xAD, 0xBE]))
    );

    // P2-8: xs:string lengthKind="implicit" without length/maxLength facet raises SDE (props.length ignored).
    // Arrange: define an `xs:string` element with `LengthKind::Implicit` and no XSD
    // `length`/`maxLength` facet, while populating `length_prop`/`length` (`4`) which
    // per DFDL 1.0 §12.3.1 must be ignored for `lengthKind="implicit"`.
    let mut b4 = SchemaBuilder::new();
    // Register `xs:string` `"s"` without any XSD `length` / `maxLength` facet.
    let s4 = b4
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
            // `length_prop` / `length` are intentionally set to `4` to prove they
            // do not substitute for missing XSD facets under `LengthKind::Implicit`.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Implicit,
                length_prop: Some(dfdl_sir::types::DfdlProp::Constant(4)),
                length: Some(4),
                ..Default::default()
            },
        )
        .unwrap();
    // Build semantic schema (the missing facet SDE triggers when parsing `"s"`).
    b4.set_root(s4);
    let sch4 = b4.build_semantic().unwrap();
    // Act: attempt to parse 4 bytes under `lengthKind="implicit"` without facets.
    let mut rd4 = BitReader::new(
        SliceByteSource::new(b"abcd"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Assert: missing implicit string length facet produces a Schema Definition Error.
    assert_eq!(
        ParserEngine::new(&sch4, &mut rd4)
            .parse_document()
            .unwrap_err()
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-10: standalone %WSP*; in separator rejected as SDE.
    // Act & Assert: evaluated `separator="%WSP*;"` can match zero characters and is
    // rejected as a Schema Definition Error per DFDL 1.0 §6.3.2 / §12.2.
    assert_eq!(
        dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
            "separator",
            "%WSP*;"
        )
        .unwrap_err()
        .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // P2-11: streaming ByteSource with peek_slice() == None scans simple ASCII delimiters.
    /// Minimal unbuffered `ByteSource` backed by a byte slice (`0`-based byte cursor)
    /// that intentionally leaves `ByteSource::peek_slice()` at its default `None`
    /// implementation to exercise non-slice-peeking delimiter scanning fallback paths.
    ///
    /// # Fields
    ///
    /// - `.0`: Underlying immutable byte slice supplying the stream payload.
    /// - `.1`: Current 0-based byte cursor index within `.0` (`0 <= pos <= len`).
    struct NoPeekSource<'a>(&'a [u8], usize);
    impl<'a> dfdl_core::io::traits::ByteSource for NoPeekSource<'a> {
        // Note: `NoPeekSource` intentionally omits `ByteSource::peek_slice()`,
        // inheriting the default `None` return value so `ParserEngine` must
        // fall back to sequential `read_byte()` / `set_position()` lookahead.
        /// Reads and consumes the next single byte at the 0-based byte cursor.
        ///
        /// # Preconditions
        ///
        /// `self.1` is a 0-based byte offset into `self.0`.
        ///
        /// # Returns
        ///
        /// The next `u8` byte, advancing the internal cursor by `1` byte.
        ///
        /// # Errors
        ///
        /// Returns `DFDLErrorKind::Parse` (`"EOF"`) if the cursor is at or past
        /// the end of the backing slice.
        fn read_byte(&mut self) -> DFDLResult<u8> {
            // Bounds-checked lookup avoids panicking at EOF.
            let b = self
                .0
                .get(self.1)
                .copied()
                .ok_or_else(|| DFDLError::new_static(DFDLErrorKind::Parse, "EOF"))?;
            // Advance 0-based byte index safely without wrapping.
            self.1 = self.1.saturating_add(1);
            Ok(b)
        }
        /// Fills `buf` sequentially by reading `buf.len()` bytes from the stream.
        ///
        /// # Arguments
        ///
        /// - `buf`: Mutable destination slice whose entire length is populated
        ///   in stream order.
        ///
        /// # Returns
        ///
        /// `Ok(())` once every slot in `buf` has been filled.
        ///
        /// # Errors
        ///
        /// Returns `DFDLErrorKind::Parse` if EOF is reached before `buf` is filled.
        fn read_bytes(&mut self, buf: &mut [u8]) -> DFDLResult<()> {
            // Populate each byte slot sequentially via `read_byte`.
            for slot in buf.iter_mut() {
                *slot = self.read_byte()?;
            }
            Ok(())
        }
        /// Returns the current stream position as a 0-based `BitOffset`.
        ///
        /// # Units
        ///
        /// Converts the 0-based byte index (`self.1`) to bits (`self.1 * 8`).
        ///
        /// # Returns
        ///
        /// `BitOffset` equal to `byte_cursor * 8` bits.
        fn position(&self) -> dfdl_core::types::BitOffset {
            dfdl_core::types::BitOffset(self.1.saturating_mul(8))
        }
        /// Repositions the stream cursor to the byte-aligned `BitOffset`.
        ///
        /// # Arguments
        ///
        /// - `pos`: Target 0-based `BitOffset`; integer-divided by `8` to derive
        ///   the byte index (this test source only seeks on byte boundaries).
        ///
        /// # Returns
        ///
        /// `Ok(())` after updating the internal byte cursor.
        fn set_position(&mut self, pos: dfdl_core::types::BitOffset) -> DFDLResult<()> {
            // Convert 0-based bit offset back to 0-based byte offset.
            self.1 = pos.0 / 8;
            Ok(())
        }
        /// Returns the number of unread bytes remaining in the backing slice.
        ///
        /// # Returns
        ///
        /// Remaining byte count (`slice.len() - byte_cursor`), saturated at `0`
        /// if the cursor has moved past `self.0.len()`.
        fn remaining_bytes(&self) -> usize {
            self.0.len().saturating_sub(self.1)
        }
    }
    // Arrange: delimited `xs:string` element terminated by `,`.
    let mut b5 = SchemaBuilder::new();
    // Define simple text element `"a"` with constant terminator `","`.
    let a5 = b5
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            // Delimited scanning must read byte-by-byte when `peek_slice()` is `None`.
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                terminator_prop: Some(dfdl_sir::types::DfdlProp::Constant(",".into())),
                ..Default::default()
            },
        )
        .unwrap();
    // Set `"a"` as root and compile semantic schema IR.
    b5.set_root(a5);
    let sch5 = b5.build_semantic().unwrap();
    // Act: scan `b"hello,"` through `NoPeekSource` starting at byte offset `0`.
    let mut rd5 = BitReader::new(
        NoPeekSource(b"hello,", 0),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc5 = ParserEngine::new(&sch5, &mut rd5).parse_document().unwrap();
    // Assert: delimiter scanning falls back cleanly without slice peeking and yields `"hello"`.
    assert_eq!(
        doc5.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::String("hello".into()))
    );

    // P2-12: non-ISO-8859-1 hexBinary with lengthKind="pattern" fails schema build with SDE.
    // Arrange: binary `xs:hexBinary` with `lengthKind="pattern"` (`".*"`) and `UTF-8`
    // encoding, violating DFDL 1.0 §12.3.5 / DFDL-12-088R (`ISO-8859-1` required).
    let mut b6 = SchemaBuilder::new();
    // Configure binary `UTF-8` with `LengthKind::Pattern` (invalid for `xs:hexBinary`).
    let mut pat_props = ResolvedProperties {
        representation: Representation::Binary,
        encoding: dfdl_core::encoding::EncodingKind::Utf8,
        length_kind: LengthKind::Pattern,
        ..Default::default()
    };
    // Attach regex pattern `".*"` in extended properties so the pattern itself is valid.
    pat_props.ext_mut().length_pattern = Some(".*".into());
    // Add `xs:hexBinary` element `"hb"` carrying the disallowed encoding/lengthKind pair.
    let bad_pat = b6
        .add_term_with_props(
            QName::local("hb"),
            TermKind::Element(CompiledElement {
                name: QName::local("hb"),
                type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            pat_props,
        )
        .unwrap();
    // Set root and verify `build_semantic()` catches the SDE statically.
    b6.set_root(bad_pat);
    // Act & Assert: semantic validation rejects non-ISO-8859-1 binary pattern with SDE.
    assert_eq!(
        b6.build_semantic().unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );
}

/// Regression tests for Wave PU20 (Domain 3: delimiters, escape schemes,
/// raw-byte padding, nil handling, and parent boundary terminator inheritance).
///
/// # Verified Scenarios
///
/// - `P0-7` (`DelimitedTests.tdml::delimsCheck`): `%WSP*;` matches subsequent
///   non-whitespace suffixes (`"ab%WSP*;c"`), whereas `"ab%WSP*;%NL;"` fails
///   because `%WSP*;` greedily consumes `'\n'`.
/// - `P1-17`: Unmappable delimiter characters in a target encoding (e.g. `'€'`
///   in `ASCII`) compile to `CompiledDelimToken::Unmatchable` and never match
///   replacement byte `'?'`.
/// - `P0-8` (`DFDL-7-089R` `SimpleTypes.tdml::padding_escape`): Raw pad trimming
///   runs before `EscapeCharacter` unescaping (`br"\\\word/\\\"` → `"word"`).
/// - `P1-13` / `P1-21`: `PropertyStore` unescapes doubled `escapeCharacter="{{"`
///   to `"{"`, and `escapeCharacterPolicy="delimiters"` preserves `/` before
///   non-delimiter characters (`"a/b/,c,"` → `"a/b,c"`).
/// - `P1-15`: Raw byte pad entity `%#rFF;` is trimmed prior to strict UTF-8
///   decoding validation (`encodingErrorPolicy="error"`).
/// - `P1-18` / `P1-19`: `nilKind="literalCharacter"` validation on nillable
///   elements, binary 17-bit `LiteralCharacter` nil skipping the 1 unused bit,
///   and `nilKind="logicalValue"` rejecting invalid `nilValue` tokens with SDE.
/// - `P2-5`: Explicit-length parent with its own `terminator` prevents an inner
///   delimited element from omitting its terminator via
///   `documentFinalTerminatorCanBeMissing="yes"`.
/// - `P2-7`: `EscapeBlock` where `escapeBlockEnd` begins with
///   `escapeEscapeCharacter` (`"[a####,"` → `"a#"`).
///
/// # Edge Cases & Invariants
///
/// - **Greedy `%WSP*;` vs `%NL;` (`P0-7`)**: Because `'\n'` is itself a DFDL
///   whitespace character, `%WSP*;` consumes `'\n'` greedily without
///   backtracking; `"ab%WSP*;c"` matches `b"ab   cd"` (48 bits) because `'c'`
///   is non-whitespace, whereas `"ab%WSP*;%NL;"` fails on `b"ab   \n"`.
/// - **Unmappable encoding characters (`P1-17`)**: `'€'` in `ASCII` compiles
///   to `CompiledDelimToken::Unmatchable`, ensuring it never matches `'?'`.
/// - **Pad-before-unescape (`P0-8`)**: Center-trimmed `br"\\\word/\\\"`
///   strips outer `\` padding to `"word/"` before unescaping, dropping the
///   dangling `/` and yielding `"word"`.
/// - **Raw pad entity trimming (`P1-15`)**: `%#rFF;` represents raw byte `0xFF`,
///   which is illegal in UTF-8; trimming raw pad bytes before UTF-8 decoding
///   ensures `b"hi\xFF\xFF"` succeeds even under `encodingErrorPolicy="error"`.
/// - **Sub-byte binary `LiteralCharacter` nil (`P1-18`)**: A 17-bit binary
///   element with `nilKind="literalCharacter"` (`"-"`) matches whole character
///   units (`"--"`, 16 bits) and skips the 1 remaining unused bit (`pos = 17`).
/// - **Parent terminator stack (`P2-5`)**: When explicit-length parent `"box"`
///   defines `terminator="."`, inner `"inner"` (`terminator=";"`) is not final
///   in the document, so `documentFinalTerminatorCanBeMissing="yes"` does not
///   apply.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Character and Raw Byte Entities)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%WSP*;` and `%NL;` Entities)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`documentFinalTerminatorCanBeMissing`)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimiter Token Matching)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Padding and Trimming Order)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes and `escapeCharacterPolicy`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilKind` and `nilValue`)
#[test]
fn test_wave_pu20_domain3_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::infoset::ElementState;
    use dfdl_sir::common::{CompiledDelimToken, CompiledDelimiter, CompiledEscapeScheme};
    use dfdl_sir::types::{
        DfdlProp, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock, NilKind,
        TextJustification, TextTrimKind,
    };

    // P0-7 (TDML-governed DelimitedTests.tdml::delimsCheck): %WSP*; matches non-whitespace
    // suffixes after greedy whitespace, whereas %WSP*;%NL; greedily consumes '\n' and fails.
    {
        // Arrange: compile `"ab%WSP*;c"` in UTF-8 and match against `b"ab   cd"`.
        let compiled = CompiledDelimiter::compile("ab%WSP*;c", &EncodingKind::Utf8).unwrap();
        // Extract the single compiled token sequence (no whitespace-separated alternatives).
        let tokens = &compiled.alternatives[0];
        // Initialize reader at bit offset `0` over `"ab   cd"`.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"ab   cd"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act: match compiled tokens starting at bit offset 0 (`ignore_case = false`).
        ParserEngine::match_compiled_tokens_on(
            &mut rd,
            &EncodingKind::Utf8,
            tokens,
            false,
            compiled.nl_candidates.as_deref(),
        )
        .unwrap();
        // Assert: `"ab   c"` is 6 ASCII bytes = 48 bits (`'d'` remains unread).
        assert_eq!(rd.position().0, 6 * 8);

        // Arrange: compile `"ab%WSP*;%NL;"` where `%WSP*;` also matches `'\n'`.
        let nl_delim = CompiledDelimiter::compile("ab%WSP*;%NL;", &EncodingKind::Utf8).unwrap();
        // Position reader at start of `"ab   \n"` (3 spaces followed by LF).
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"ab   \n"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Act & Assert: greedy `%WSP*;` consumes the trailing `'\n'`, leaving no
        // newline token to satisfy `%NL;`, so matching fails.
        assert!(ParserEngine::match_compiled_tokens_on(
            &mut rd2,
            &EncodingKind::Utf8,
            &nl_delim.alternatives[0],
            false,
            nl_delim.nl_candidates.as_deref(),
        )
        .is_err());
    }

    // P1-17: Unmappable character in non-UTF-8 delimiter compiles to Unmatchable and does not match '?'
    {
        // Arrange: `'€'` (U+20AC) has no representation in 7-bit US-ASCII.
        let compiled = CompiledDelimiter::compile("€", &EncodingKind::Ascii).unwrap();
        // Assert: compiler emits `CompiledDelimToken::Unmatchable` rather than
        // falling back to a `?` substitution character.
        assert!(matches!(
            compiled.alternatives[0].as_slice(),
            [CompiledDelimToken::Unmatchable]
        ));
        // Act & Assert: matching against literal `b"?"` must fail without consuming input.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"?"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::match_compiled_tokens_on(
            &mut rd,
            &EncodingKind::Ascii,
            &compiled.alternatives[0],
            false,
            None,
        )
        .is_err());
    }

    // P0-8 (TDML-governed DFDL-7-089R SimpleTypes.tdml::padding_escape): raw pad trimmed before unescaping
    {
        // Arrange: centered `xs:string` with pad/trim char `'\'` and escape char `'/'`.
        let mut props = ResolvedProperties::default();
        // Set UTF-8 text representation with delimited length.
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        // Pad/trim character is `'\'`; `Center` justification trims both ends.
        props.text_pad_char = String::from("\\");
        props.text_trim_kind = TextTrimKind::PadChar;
        props.text_string_justification = TextJustification::Center;
        // Configure `EscapeCharacter` (`'/'`) with `escapeEscapeCharacter` (`'['`).
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some(String::from("/")),
            escape_escape_character: Some(String::from("[")),
            ..Default::default()
        }));
        // Register root element `"r"` and compile semantic schema.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act: parse `br"\\\word/\\\"`. Raw pad trimming strips all leading and
        // trailing `\` before unescaping, leaving `"word/"`; the lone trailing `/`
        // has no subsequent character to escape and is removed.
        let mut rd = BitReader::new(
            SliceByteSource::new(br"\\\word/\\\"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: result is `"word"`, confirming pad trimming preceded unescaping.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("word")))
        );
    }

    // P1-13 & P1-21: literal escapeCharacter="{{" and escapeCharacterPolicy="delimiters"
    {
        // Arrange & Act (P1-21): resolve `escapeCharacter="{{"` via `PropertyStore`.
        // Doubled `{{` escapes the DFDL expression delimiter to literal `"{"`.
        // Without this unescaping, `"{"` would fail expression syntax validation.
        let mut store = dfdl_hir::properties::PropertyStore::new();
        // Set escape scheme kind, doubled-brace literal character, and delimiter policy.
        store.set_property("escapeKind", "escapeCharacter").unwrap();
        store.set_property("escapeCharacter", "{{").unwrap();
        store
            .set_property("escapeCharacterPolicy", "delimiters")
            .unwrap();
        // Materialize `ResolvedProperties` and inspect the compiled escape scheme.
        let resolved = store.to_resolved_properties(None).unwrap();
        let esc = resolved.escape_scheme.as_deref().unwrap();
        // Assert (P1-21): resolved character is `"{"` and policy is `Delimiters`.
        assert_eq!(esc.escape_character.as_deref(), Some("{"));
        assert_eq!(
            esc.escape_character_policy,
            EscapeCharacterPolicy::Delimiters
        );

        // Arrange (P1-13): delimited `xs:string` with `terminator=","`,
        // `escapeCharacter="/"`, and `escapeCharacterPolicy="delimiters"`.
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties::default();
        // Configure UTF-8 delimited text with `,` terminator.
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        props.terminator_prop = Some(DfdlProp::Constant(String::from(",")));
        // Attach `EscapeCharacter` (`'/'`) scoped strictly to active delimiters.
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            escape_character: Some(String::from("/")),
            ..Default::default()
        }));
        // Build single-element schema rooted at `"r"`.
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Set root and compile semantic schema.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act (P1-13): parse `b"a/b/,c,"`. The first `/` precedes `'b'` (not a
        // delimiter), while the second `/` escapes the in-scope `,` terminator.
        // The third `,` at the end terminates the element cleanly.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a/b/,c,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parser and capture resulting infoset document.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert (P1-13): only the `/` before `,` is stripped, producing `"a/b,c"`.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("a/b,c")))
        );
    }

    // P1-15: %#rFF; raw byte entity pad character trimmed before UTF-8 malformed input check
    {
        // Arrange: 4-byte explicit `xs:string` with `textStringPadCharacter="%#rFF;"`,
        // `textTrimKind="padChar"`, and strict `encodingErrorPolicy="error"`.
        let mut store = dfdl_hir::properties::PropertyStore::new();
        // Configure raw byte `0xFF` pad character (`%#rFF;`) and pad-char trimming.
        store
            .set_property("textStringPadCharacter", "%#rFF;")
            .unwrap();
        store.set_property("textTrimKind", "padChar").unwrap();
        store.set_property("textPadKind", "padChar").unwrap();
        // Bound the field to 4 bytes and enforce strict encoding error checking.
        store.set_property("lengthKind", "explicit").unwrap();
        store.set_property("length", "4").unwrap();
        store.set_property("lengthUnits", "bytes").unwrap();
        store.set_property("encodingErrorPolicy", "error").unwrap();
        // Resolve properties and verify the raw entity string is retained verbatim.
        let resolved = store.to_resolved_properties(None).unwrap();
        // Assert: raw entity string is preserved in `ResolvedProperties::text_pad_char`.
        assert_eq!(resolved.text_pad_char, "%#rFF;");

        // Arrange: build single-element schema using the resolved `%#rFF;` pad properties.
        let mut b = SchemaBuilder::new();
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                resolved,
            )
            .unwrap();
        // Set `"r"` as root and compile semantic schema IR.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act: parse `b"hi\xFF\xFF"`. `0xFF` is invalid UTF-8, so trimming raw byte
        // padding must run before UTF-8 decoding validation.
        // Default left justification for `xs:string` trims trailing right-hand pad bytes.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hi\xFF\xFF"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse 4-byte explicit element and verify valid `"hi"` string output.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: trailing `0xFF` bytes are stripped cleanly, yielding `"hi"`.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("hi")))
        );
    }

    // P1-18 & P1-19: literalCharacter nil validation + binary unused bits + logicalValue SDE
    {
        // Arrange & Act: `nilKind="literalCharacter"` with multi-char `nilValue="nil %ES;"`
        // is tolerated when `nillable` is unset, then rejected once `nillable="true"`
        // activates literal-character nil validation.
        let mut fmt_store = dfdl_hir::properties::PropertyStore::new();
        // Set `nilKind` and an invalid multi-token `nilValue` before `nillable` is true.
        fmt_store
            .set_property("nilKind", "literalCharacter")
            .unwrap();
        fmt_store.set_property("nilValue", "nil %ES;").unwrap();
        // Non-nillable element skips `nilValue` validation during property resolution.
        assert!(fmt_store.to_resolved_properties(None).is_ok());

        // Assert: enabling `nillable="true"` rejects invalid `literalCharacter` `nilValue`.
        // Per DFDL 1.0 §13.15, `literalCharacter` requires single-character nil literals.
        fmt_store.set_property("nillable", "true").unwrap();
        assert!(fmt_store.to_resolved_properties(None).is_err());

        // Binary 17-bit LiteralCharacter nil skips remaining 1 unused bit
        // Arrange: binary `xs:int` with `length=17` bits, `ASCII` encoding, and
        // `nilKind="literalCharacter"`, `nilValue="-"`.
        let mut bin_props = ResolvedProperties::default();
        // Binary representation with 17-bit explicit length (`17 % 8 == 1` unused bit).
        bin_props.representation = Representation::Binary;
        bin_props.encoding = EncodingKind::Ascii;
        bin_props.length_kind = LengthKind::Explicit;
        bin_props.length_prop = Some(DfdlProp::Constant(17));
        bin_props.length_units = LengthUnits::Bits;
        // Repeated `'-'` fill across whole ASCII bytes (`"--"`) designates nil.
        bin_props.nil_kind = NilKind::LiteralCharacter;
        bin_props.nil_value_prop = Some(DfdlProp::Constant(String::from("-")));
        // Build nillable `xs:int` root element `"r"`.
        let mut b = SchemaBuilder::new();
        // Configure `min_occurs=1`, `max_occurs=1`, `is_nillable=true`.
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                bin_props,
            )
            .unwrap();
        // Set `"r"` as root and compile semantic schema IR.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act: parse `b"--\x00"` (two 8-bit `'-'` characters = 16 bits + 1 trailing
        // unused bit inside the 17-bit element length).
        // Total input is 24 bits (3 bytes); only the first 17 bits belong to `"r"`.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"--\x00"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse directly into `InfosetBuilder` so we can inspect the reader's bit offset.
        let mut builder = InfosetBuilder::new();
        ParserEngine::new(&sch, &mut rd)
            .parse_term(r, &mut builder)
            .unwrap();
        // Assert: reader advances exactly 17 bits (including the 1 unused bit) and
        // records a nil element state.
        assert_eq!(rd.position().0, 17);
        // Materialize infoset document and confirm `state.is_nil()` is true.
        let doc = builder.build().unwrap();
        assert!(doc.root.unwrap().state.is_nil());

        // logicalValue rejects invalid nilValue token for xs:int with SDE
        // Arrange: nillable `xs:int` with `nilKind="logicalValue"` and non-numeric
        // `nilValue="not_an_int"`.
        let mut lv_props = ResolvedProperties::default();
        lv_props.representation = Representation::Text;
        lv_props.encoding = EncodingKind::Utf8;
        lv_props.length_kind = LengthKind::Delimited;
        // `LogicalValue` requires `nilValue` to be convertible to the element's `xs:int` type.
        lv_props.nil_kind = NilKind::LogicalValue;
        lv_props.nil_value_prop = Some(DfdlProp::Constant(String::from("not_an_int")));
        // Build nillable `xs:int` element `"r"` and compile semantic schema.
        let mut b2 = SchemaBuilder::new();
        let r2 = b2
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
                lv_props,
            )
            .unwrap();
        // Set root and compile semantic schema.
        b2.set_root(r2);
        let sch2 = b2.build_semantic().unwrap();
        // Act: attempt to parse valid integer `b"42"` when `nilValue` itself is invalid.
        // `nilValue` validity for `LogicalValue` is checked even if the input is non-nil.
        let mut rd2 = BitReader::new(
            SliceByteSource::new(b"42"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Expect `SchemaDefinition` error rather than `Parse` error or silent skip.
        let err = ParserEngine::new(&sch2, &mut rd2)
            .parse_document()
            .unwrap_err();
        // Assert: invalid `logicalValue` token triggers a Schema Definition Error.
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }

    // P2-5: outer bounded element preserves terminator context so inner documentFinalTerminatorCanBeMissing stays false
    {
        // Arrange: inner delimited string with `terminator=";"` and
        // `documentFinalTerminatorCanBeMissing=true`, nested inside a 2-byte explicit
        // parent element `"box"` that has `terminator="."`.
        let mut b = SchemaBuilder::new();
        let mut inner_props = ResolvedProperties::default();
        // Configure `"inner"` as delimited UTF-8 text expecting `";"` unless at document EOF.
        inner_props.representation = Representation::Text;
        inner_props.encoding = EncodingKind::Utf8;
        inner_props.length_kind = LengthKind::Delimited;
        inner_props.terminator_prop = Some(DfdlProp::Constant(String::from(";")));
        inner_props.document_final_terminator_can_be_missing = true;
        // Register `"inner"` element term.
        let inner = b
            .add_term_with_props(
                QName::local("inner"),
                TermKind::Element(CompiledElement {
                    name: QName::local("inner"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                inner_props,
            )
            .unwrap();
        // Wrap `"inner"` inside an unannotated sequence `"seq"`.
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Configure parent element `"box"` with 2-byte explicit length and `"."` terminator.
        let mut box_props = ResolvedProperties::default();
        box_props.representation = Representation::Text;
        box_props.encoding = EncodingKind::Utf8;
        box_props.length_kind = LengthKind::Explicit;
        box_props.length_prop = Some(DfdlProp::Constant(2));
        box_props.length_units = LengthUnits::Bytes;
        box_props.terminator_prop = Some(DfdlProp::Constant(String::from(".")));
        // Register complex root element `"box"` containing `"seq"`.
        let box_el = b
            .add_term_with_props(
                QName::local("box"),
                TermKind::Element(CompiledElement {
                    name: QName::local("box"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                box_props,
            )
            .unwrap();
        // Finalize root `"box"` and compile semantic schema IR.
        b.set_root(box_el);
        let sch = b.build_semantic().unwrap();
        // Act & Assert: `b"hi."` fills `"box"`'s 2-byte payload (`"hi"`) followed by
        // `"box"`'s `"."` terminator; because `"box"` has an enclosing terminator on
        // the stack, `"inner"` is not at document end and missing `";"` fails.
        // Without preserving `"box"`'s terminator context, `"inner"` would falsely
        // treat end-of-box as end-of-document and allow its missing `";"`.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"hi."),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Verify parsing fails because `"inner"`'s `";"` terminator is missing.
        assert!(ParserEngine::new(&sch, &mut rd).parse_document().is_err());
    }

    // P2-7: EscapeBlock where escapeBlockEnd starts with escapeEscapeCharacter
    {
        // Arrange: delimited string (`terminator=","`) using `EscapeBlock` with
        // `escapeBlockStart="["`, `escapeBlockEnd="##"`, and
        // `escapeEscapeCharacter="#"`.
        let mut b = SchemaBuilder::new();
        let mut props = ResolvedProperties::default();
        // Configure delimited UTF-8 text element terminated by `,`.
        props.representation = Representation::Text;
        props.encoding = EncodingKind::Utf8;
        props.length_kind = LengthKind::Delimited;
        props.terminator_prop = Some(DfdlProp::Constant(String::from(",")));
        // Configure `EscapeBlock` where `escapeBlockEnd` (`"##"`) starts with `escapeEscapeCharacter` (`"#"`).
        props.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_escape_character: Some(String::from("#")),
            escape_block_start: Some(String::from("[")),
            escape_block_end: Some(String::from("##")),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        }));
        // Register root element `"r"` and compile semantic schema IR.
        let r = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    name: QName::local("r"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Set root and compile semantic schema.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act: parse `b"[a####,"`. The first `#` escapes the second `#` (yielding
        // literal `#`), and the remaining `##` closes `escapeBlockEnd` before `,`.
        // The trailing `,` acts as the element's enclosing delimiter terminator.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"[a####,"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parser and inspect the unescaped string state.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: unescaped block payload equals `"a#"`.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::from("a#")))
        );
    }
}

/// Regression tests for Wave PU32 (Domain 3: bounded escape-character delimiter
/// policy, empty-matching delimiter SDEs, raw-byte entity mixing rules,
/// complex nillable / EVDP / NVDP SDEs, and required empty simple elements).
///
/// # Verified Scenarios
///
/// - `P1-13`: Bounded `lengthKind="explicit"` `xs:string` with
///   `escapeCharacterPolicy="delimiters"` inside a `,`-separated sequence must
///   preserve `/` before `,` because explicit-length elements are not terminated
///   by enclosing sequence delimiters.
/// - `P1-14`: Static terminators/separators that can match zero characters
///   (`"%WSP*;"`, `", %ES;"`, `"%WSP*;%WSP*;"`) fail with
///   `DFDLErrorKind::SchemaDefinition`, while `initiator="%ES; DATA="` and
///   `lengthKind="explicit"` with `terminator="%WSP*;"` are valid.
/// - `P1-15`: Mixing raw byte entities (`%#r00;`) with literal text or `%NL;`
///   within a single delimiter alternative raises `DFDLErrorKind::SchemaDefinition`,
///   whereas separate whitespace-delimited alternatives (`"%#r00;%#r0A; END"`)
///   and escaped percents (`"%%#r00;"`) succeed.
/// - `P2-6`: Complex nillable elements reject `nilKind="literalCharacter"` or
///   non-`%ES;` `nilValue`, and `emptyValueDelimiterPolicy` /
///   `nilValueDelimiterPolicy` values of `Initiator` / `Terminator` require the
///   corresponding delimiter to be defined.
/// - `P2-7`: Required (`min_occurs = 1`) empty simple `xs:string` with
///   `emptyValueDelimiterPolicy="terminator"` and
///   `documentFinalTerminatorCanBeMissing=true` succeeds on empty input `b""`.
///
/// # Edge Cases & Invariants
///
/// - **Bounded `escapeCharacterPolicy="delimiters"` (`P1-13`)**: Inside a
///   `,`-separated sequence, an explicit-length child (`length=5` bytes) is
///   framed by byte count rather than the outer `,` separator; therefore `/`
///   before `,` in `b"a/,bc"` is data, not an escape prefix.
/// - **Zero-length delimiter prohibition (`P1-14`)**: Any delimited
///   `terminator` or sequence `separator` containing `%WSP*;` or `%ES;` as a
///   standalone alternative can match zero characters and causes infinite
///   empty-match ambiguity, so `SchemaBuilder::build_semantic` rejects it
///   with `DFDLErrorKind::SchemaDefinition`.
/// - **Raw byte mixing (`P1-15`)**: Per DFDL 1.0 §6.3.1, raw byte entities
///   (`%#rXX;`) may only combine with other raw byte entities within the same
///   delimiter alternative; mixing with literal text or `%NL;` raises SDE,
///   while whitespace-separated alternatives (`"%#r00;%#r0A; END"`) or escaped
///   `%%` (`"%%#r00;"`) are valid.
/// - **Nil & empty policy coupling (`P2-6`, `P2-7`)**: `EVDP`/`NVDP` values
///   naming `Initiator` or `Terminator` require the corresponding delimiter to
///   be non-empty, whereas `EVDP="terminator"` with `[` / `]` and
///   `documentFinalTerminatorCanBeMissing=true` accepts `b""` at EOF.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Raw Byte Entities and `%%` Escaping)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%WSP*;` and `%ES;` Validation)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (`emptyValueDelimiterPolicy`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`documentFinalTerminatorCanBeMissing`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`escapeCharacterPolicy`)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilValueDelimiterPolicy`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Complex Nillable Restrictions)
#[test]
fn test_wave_pu32_domain3_parser() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::expr::properties::entities::validate_dfdl_property_entities;
    use dfdl_core::infoset::tree::InfosetNode;
    use dfdl_core::infoset::ElementState;
    use dfdl_sir::common::CompiledEscapeScheme;
    use dfdl_sir::types::{
        EmptyValueDelimiterPolicy, EscapeCharacterPolicy, EscapeKind, NilKind,
        NilValueDelimiterPolicy, SeparatorPosition,
    };

    // P1-13: bounded explicit xs:string with escapeCharacterPolicy="delimiters" in a `,`-separated
    // sequence must NOT strip `/` before `,`!
    {
        // Arrange: 5-byte explicit `xs:string` using `escapeCharacter="/"` and
        // `escapeCharacterPolicy="delimiters"` inside an infix `,`-separated sequence.
        let mut b = SchemaBuilder::new();
        // Child element `"s"`: 5-byte explicit ASCII string with delimiter-scoped escaping.
        let s = b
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
                // Fixed 5-byte explicit length prevents outer `,` separator from acting as `"s"`'s terminator.
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(5),
                    escape_scheme: Some(alloc::boxed::Box::new(CompiledEscapeScheme {
                        escape_kind: EscapeKind::EscapeCharacter,
                        escape_character: Some("/".into()),
                        escape_character_policy: EscapeCharacterPolicy::Delimiters,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        // Enclosing sequence `"seq"` with infix `,` separator.
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![s],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Infix,
                    ..Default::default()
                },
            )
            .unwrap();
        // Complex root element `"root"` wrapping `"seq"`.
        let root = b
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
        // Finalize `"s"` -> `"seq"` -> `"root"` schema hierarchy and compile.
        b.set_root(root);
        let sch = b.build_semantic().unwrap();
        // Act: parse 5-byte payload `b"a/,bc"`. Since `"s"` has fixed explicit length,
        // `,` is data rather than an active delimiter ending `"s"`.
        // Under `escapeCharacterPolicy="delimiters"`, `/` is only removed when
        // preceding a delimiter that could terminate the current element.
        let mut rd = BitReader::new(
            SliceByteSource::new(b"a/,bc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute parser and extract child element `"s"` from `"root"`.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        let InfosetNode::Element(ref c0) = doc.root.unwrap().children[0];
        // Assert: `/` before `,` is preserved verbatim in `"a/,bc"`.
        assert_eq!(
            c0.state,
            ElementState::Value(DfdlValue::String(String::from("a/,bc")))
        );
    }

    // P1-14: Static terminator="%WSP*;" / ", %ES;" / "%WSP*;%WSP*;" on Delimited fails SDE;
    // separator="%WSP*;%WSP*;" fails SDE; initiator="%ES; DATA=" and explicit terminator="%WSP*;" pass.
    {
        // Iterate over static terminators containing an empty-matching alternative (`%WSP*;` or `%ES;`).
        for bad_term in ["%WSP*;", ", %ES;", "%WSP*;%WSP*;"] {
            // Arrange: delimited string element configured with the invalid terminator.
            let mut b = SchemaBuilder::new();
            // Build `xs:string` element `"e"` with `lengthKind="delimited"` and `bad_term`.
            let e = b
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    // Delimited length requires every terminator alternative to match >= 1 character.
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        terminator_prop: Some(bad_term.into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Finalize root element `"e"` before semantic validation.
            b.set_root(e);
            // Act & Assert: `build_semantic` rejects zero-length delimited terminator as SDE.
            assert_eq!(
                b.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }
        // Assert: concatenated `%WSP*;%WSP*;` in `separator` is also rejected as SDE.
        // Multiple consecutive `%WSP*;` tokens still collectively match zero characters.
        assert_eq!(
            validate_dfdl_property_entities("separator", "%WSP*;%WSP*;")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Assert: `%ES;` as an optional initiator alternative alongside `"DATA="` is valid.
        // Unlike terminators/separators, an initiator may optionally match empty (`%ES;`).
        assert!(validate_dfdl_property_entities("initiator", "%ES; DATA=").is_ok());

        // Arrange: `lengthKind="explicit"` (`3` bytes) allows `terminator="%WSP*;"`
        // because element length is bounded explicitly rather than by the terminator.
        let mut b_exp = SchemaBuilder::new();
        // Register 3-byte explicit `xs:string` element `"e"` with `%WSP*;` terminator.
        // Explicit length frames the 3 bytes first, then trims optional trailing whitespace.
        let e_exp = b_exp
            .add_term_with_props(
                QName::local("e"),
                TermKind::Element(CompiledElement {
                    name: QName::local("e"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // 3-byte explicit ASCII string with optional `%WSP*;` terminator.
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Ascii,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(3),
                    terminator_prop: Some("%WSP*;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        // Finalize explicit-length element `"e"` as root and compile.
        b_exp.set_root(e_exp);
        // Act & Assert: explicit-length element with `%WSP*;` terminator passes semantic validation.
        assert!(b_exp.build_semantic().is_ok());
    }

    // P1-15: Raw byte mixing SDE + valid multi-alt + %% + EBCDIC %#r6B; escape round-trip
    {
        // Assert: mixing raw byte `%#r00;` with literal `"END"` in the same token fails SDE.
        assert_eq!(
            validate_dfdl_property_entities("terminator", "END%#r00;")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Assert: mixing raw byte `%#r00;` with `%NL;` in the same token fails SDE.
        assert_eq!(
            validate_dfdl_property_entities("terminator", "%#r00;%NL;")
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Assert: pure raw-byte alternative `"%#r00;%#r0A;"` separated by whitespace from `"END"` is valid.
        // Whitespace splits `"%#r00;%#r0A; END"` into two distinct delimiter alternatives:
        // a 2-byte raw CRLF/NUL-LF sequence (`0x00 0x0A`) or the ASCII literal `"END"`.
        assert!(validate_dfdl_property_entities("terminator", "%#r00;%#r0A; END").is_ok());
        // Assert: `%%` escapes `%`, so `"%%#r00;"` is literal text `"%#r00;"` and is valid.
        // Because `%%` is a literal `%` entity rather than a raw-byte prefix, `#r00;` is plain text.
        assert!(validate_dfdl_property_entities("terminator", "%%#r00;").is_ok());
    }

    // P2-6: Complex nillable NilKind/nilValue SDE & EVDP/NVDP missing delimiter SDE
    {
        // Complex nillable with non-LiteralValue or non-%ES; -> SDE
        // Per DFDL 1.0 §13.15, nillable complex elements only support `nilKind="literalValue"`
        // with `nilValue="%ES;"`.
        for (nk, nv) in [
            (NilKind::LiteralCharacter, "%ES;"),
            (NilKind::LiteralValue, "NIL"),
        ] {
            // Arrange: nillable complex sequence element with disallowed `(nilKind, nilValue)` pair.
            let mut b = SchemaBuilder::new();
            // Empty sequence backing the complex nillable element type.
            let seq = b
                .add_term(
                    QName::local("s"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![],
                    }),
                )
                .unwrap();
            // Attach candidate `(nilKind, nilValue)` properties.
            let props = ResolvedProperties {
                nil_kind: nk,
                nil_value_prop: Some(nv.into()),
                ..Default::default()
            };
            // Mark `"root"` as `is_nillable: true` so complex nil validation runs.
            let r = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            // Set complex nillable `"root"` and run semantic checks.
            b.set_root(r);
            // Act & Assert: complex nillable precondition violation produces SDE.
            assert_eq!(
                b.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }

        // EVDP Initiator/Terminator without matching delimiter -> SDE
        // Per DFDL 1.0 §9.4.2, `emptyValueDelimiterPolicy="initiator"` or `"terminator"`
        // requires the corresponding `initiator` or `terminator` delimiter to be non-empty.
        for evdp in [
            EmptyValueDelimiterPolicy::Initiator,
            EmptyValueDelimiterPolicy::Terminator,
        ] {
            // Arrange: delimited element omitting both `initiator` and `terminator`.
            let mut b = SchemaBuilder::new();
            // Register non-nillable `xs:string` `"root"` with missing required EVDP delimiter.
            let r = b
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
                    // Neither `initiator_prop` nor `terminator_prop` is set.
                    ResolvedProperties {
                        representation: Representation::Text,
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Delimited,
                        empty_value_delimiter_policy: evdp,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Set `"root"` and verify semantic validation fails for missing EVDP delimiter.
            b.set_root(r);
            // Act & Assert: missing required EVDP delimiter raises SDE.
            assert_eq!(
                b.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }

        // NVDP Initiator/Terminator without matching delimiter -> SDE; Both with empty passes
        // Per DFDL 1.0 §13.14, `nilValueDelimiterPolicy="initiator"` or `"terminator"`
        // requires the corresponding delimiter when `nilValue` can match empty (`%ES;`).
        for nvdp in [
            NilValueDelimiterPolicy::Initiator,
            NilValueDelimiterPolicy::Terminator,
        ] {
            // Arrange: nillable delimited element with `nilValue="%ES;"` and no delimiters.
            let mut b = SchemaBuilder::new();
            // Neither `initiator_prop` nor `terminator_prop` is provided for `nvdp`.
            let props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                length_kind: LengthKind::Delimited,
                nil_value_delimiter_policy: nvdp,
                nil_value_prop: Some("%ES;".into()),
                ..Default::default()
            };
            // Mark `"root"` as `is_nillable: true` to activate NVDP validation.
            let r = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            // Set `"root"` and verify semantic validation fails for missing NVDP delimiter.
            b.set_root(r);
            // Act & Assert: missing required NVDP delimiter raises SDE.
            assert_eq!(
                b.build_semantic().unwrap_err().kind,
                DFDLErrorKind::SchemaDefinition
            );
        }
    }

    // P2-7: Required empty simple element with evdp="terminator" + documentFinalTerminatorCanBeMissing="yes"
    {
        // Arrange: required (`min_occurs = 1`) delimited `xs:string` with `[` / `]`,
        // `emptyValueDelimiterPolicy="terminator"`, and `documentFinalTerminatorCanBeMissing=true`.
        let mut b = SchemaBuilder::new();
        // Configure `[` initiator and `]` terminator with terminator-only empty policy.
        // Because `emptyValueDelimiterPolicy="terminator"` does not require `[` for an empty
        // representation and `documentFinalTerminatorCanBeMissing=true` waives the trailing `]`
        // at EOF, a zero-byte document satisfies the required `min_occurs = 1` element.
        let props = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Delimited,
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            empty_value_delimiter_policy: EmptyValueDelimiterPolicy::Terminator,
            document_final_terminator_can_be_missing: true,
            ..Default::default()
        };
        // Register required root element `"root"`.
        let r = b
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
        // Finalize schema root and compile semantic IR.
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        // Act: parse empty byte slice `b""`; final `]` may be missing at document EOF.
        let mut rd = BitReader::new(
            SliceByteSource::new(b""),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run full document parse on 0-byte input.
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        // Assert: required element parses as empty string `""`.
        assert_eq!(
            doc.root.unwrap().state,
            ElementState::Value(DfdlValue::String(String::new()))
        );
    }
}

/// Regression tests for Wave PU38 (Domain 3: encoding-aware `delim_starts_with_char`
/// raw-byte prefix matching across EBCDIC, UTF-16BE, UTF-8, and ISO-8859-1).
///
/// # Verified Behavior
///
/// Verifies that raw byte entities (`%#rXX;`) in delimiter strings are decoded
/// using the active `EncodingKind` before comparing the leading character against
/// a target Unicode `char`, rather than comparing raw byte values directly.
///
/// # Encoding Byte-Width & Code-Point Details
///
/// - **EBCDIC (`IBM037`)**: 1-byte codepage encoding where `'/'` is `0x61`
///   (`0x2F` is an ASCII control code, not `'/'`).
/// - **UTF-16BE**: Fixed 2-byte big-endian code units where `'/'` is `0x00 0x2F`
///   and `'A'` is `0x00 0x41`.
/// - **UTF-8**: Variable-width encoding where U+00E9 (`'é'`) requires the
///   2-byte sequence `0xC3 0xA9`; a lone `0xE9` byte is malformed and returns
///   `false`.
/// - **ISO-8859-1**: Single-byte Latin-1 encoding where `0xE9` maps directly
///   to U+00E9 (`'é'`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Raw Byte Entities `%#rXX;`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiter Encoding Semantics)
#[test]
fn test_wave_pu38_domain3_delims() {
    use crate::delimiters::delim_starts_with_char;
    use dfdl_core::encoding::EncodingKind;

    // EBCDIC (IBM037): byte `0x61` encodes `'/'`, whereas `0x2F` is ASCII `'/'` (control char in EBCDIC).
    // Assert positive match on EBCDIC `/` (`%#r61;`) and negative match on ASCII `/` (`%#r2F;`).
    assert!(delim_starts_with_char(
        "%#r61;",
        '/',
        false,
        &EncodingKind::Ebcdic
    ));
    assert!(!delim_starts_with_char(
        "%#r2F;",
        '/',
        false,
        &EncodingKind::Ebcdic
    ));
    // UTF-16BE: 2-byte big-endian code unit `0x00 0x2F` is `'/'`, while `0x00 0x41` is `'A'`.
    // Assert multi-byte raw entity pair `%#r00;%#r2F;` matches `'/'` and `%#r00;%#r41;` does not.
    assert!(delim_starts_with_char(
        "%#r00;%#r2F;",
        '/',
        false,
        &EncodingKind::Utf16Be
    ));
    assert!(!delim_starts_with_char(
        "%#r00;%#r41;",
        '/',
        false,
        &EncodingKind::Utf16Be
    ));
    // UTF-8: single byte `0xE9` is invalid UTF-8 (`false`), whereas `0xC3 0xA9` decodes to `'é'` (U+00E9).
    // Assert invalid single-byte UTF-8 sequence returns `false` and valid 2-byte UTF-8 `'é'` returns `true`.
    assert!(!delim_starts_with_char(
        "%#rE9;",
        'é',
        false,
        &EncodingKind::Utf8
    ));
    assert!(delim_starts_with_char(
        "%#rC3;%#rA9;",
        'é',
        false,
        &EncodingKind::Utf8
    ));
    // ISO-8859-1: single byte `0xE9` directly maps to Latin-1 `'é'` (U+00E9).
    // Assert Latin-1 `0xE9` matches `'é'` in `EncodingKind::Iso8859_1`.
    assert!(delim_starts_with_char(
        "%#rE9;",
        'é',
        false,
        &EncodingKind::Iso8859_1
    ));
}
