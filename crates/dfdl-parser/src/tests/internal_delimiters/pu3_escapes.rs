//! Unit and regression tests for DFDL delimiters, escape schemes, pattern lengths, nil values,
//! nested length prefixes, and `xs:hexBinary` framing (waves PU3 and PU8).
//!
//! # Architecture Role
//! This module resides under `crates/dfdl-core/src/kernel/parser/tests/internal_delimiters`
//! and exercises the interaction between `ParserEngine`, `UnparserEngine`, delimiter token
//! matching (`crates::kernel::parser::delimiters`), escape-scheme processing
//! (`CompiledEscapeScheme`), property entity validation
//! (`crates::expr::properties::entities`), literal character repetition
//! (`literal_character_repeat_count_core`), and logical value equality
//! (`dfdl_values_logically_equal`).
//!
//! Instead of loading external `.dfdl.xsd` / TDML files, each scenario constructs a minimal
//! in-memory `SemanticSchema` using `SchemaBuilder` and `ResolvedProperties` (or evaluates
//! `PropertyStore` resolution directly), feeds raw byte slices through `SliceByteSource` and
//! `BitReader`, and asserts either the resulting `InfosetDocument` / `ElementState`, exact
//! bit-offset cursor advancement (`BitReader::position`), or expected `DFDLErrorKind` failures.
//!
//! # Subsystems and Invariants Exercised
//! - **DFDL String Literals and Character Class Entities**:
//!   - Greedy `%WSP*;` consumption versus non-backtracking `%NL;` (`%WSP*;%NL;` failure).
//!   - Single-character `%WSP;` matching only `'\r'` (8 bits) out of `"\r\n"`, and recognizing
//!     Unicode `U+180E` (Mongolian Vowel Separator).
//!   - `%NL;` exclusion of `U+2029` and EBCDIC literal `'?'` (`0x6F`).
//!   - CRLF (`"\r\n"`) atomicity in `%NL;%LF;` matching and `delim_starts_with_char` prefix checks.
//!   - `first_delimiter_alternative` splitting space-separated delimiter lists with `%%` and `\`.
//! - **Encoding and Case-Insensitive Delimiter Matching**:
//!   - `delim_ignore_case` across EBCDIC (`0x81` matching `'A'`), non-ASCII Unicode (`"é"` vs
//!     `"É"`), and character entities (`"%#x41;"` matching `b"a"`).
//!   - CP1252 character entity `%#x80;` (Unicode `U+0080`) rejecting raw CP1252 byte `0x80`
//!     (`'€'`, `U+20AC`).
//! - **Delimiter Precedence and Preemption**:
//!   - Longer enclosing delimiter `"::"` preempting an inner child terminator `":"`.
//!   - ADEXP-style inner terminator `"%WSP+; %SP;"` not being falsely preempted by an outer
//!     prefix separator `"%WSP*;-%WSP*; -"`.
//! - **Escape Schemes (`EscapeBlock` and `EscapeCharacter`)**:
//!   - Pad preservation inside `EscapeBlock` delimiters (`"\"ab  \"  "` yields `"ab  "`).
//!   - Bijective unparse/parse roundtrips and Appendix A §31.4 block-end escaping.
//!   - Trailing `escapeEscapeCharacter` handling (`"[abc,%%]"` yielding `"abc,%"`).
//!   - Single-character scope of `EscapeCharacter` against multi-character separators (`"::"`).
//!   - `SchemaDefinition` / unparse error when `escapeEscapeCharacter` is omitted while
//!     escaping the block-end delimiter, and parse error on bounded explicit-length trailing
//!     non-pad garbage (`"\"ab\"cd"`).
//!   - Single-decode semantics for `"%%SP;"` in `PropertyStore` (`"%SP;"`, not `' '`).
//! - **Length Calculation Edge Cases**:
//!   - `lengthKind="pattern"` regex scanning past 1 MiB when the match terminates early.
//!   - Nested `prefixIncludesPrefixLength="yes"` subtracting both outer and inner prefix sizes.
//!   - `xs:hexBinary` `lengthKind="implicit"` ignoring inherited `representation="text"` and
//!     `lengthUnits="bits"`, plus `DFDLErrorKind::SchemaDefinition` on missing facet length or
//!     `lengthUnits="characters"`.
//! - **Nil Value Processing**:
//!   - Implicit-length `xs:string` nil with literal `"{1}"` and `maxLength=3`.
//!   - `nilValueDelimiterPolicy="none"` ignoring element terminators during nil scanning.
//!   - Complex zero-length `%ES;` nil followed by sibling elements, versus complex delimited
//!     `%ES;` nil rejecting space-padded non-empty content.
//!   - Raw-byte `%#rFF;` nil bypassing `encodingErrorPolicy="error"` on UTF-8 streams.
//!   - `xs:string` nil inheriting `representation="binary"` with `TextTrimKind::PadChar`.
//!   - `literal_character_repeat_count_core` multi-byte character counts (`UTF-16BE`, `UTF-8`)
//!     and Unicode `ignoreCase` in `dfdl_values_logically_equal`.
//!
//! # Framing and Indexing Conventions
//! - **Bit-offset positions**: `BitReader::position()` returns `(bit_offset, ...)` using
//!   0-based bit indexing (`8` bits per byte; e.g., `'\r'` advances position from `0` to `8`).
//! - **Default framing**: Unless an encoding or test specifically overrides framing, `BitReader`
//!   and `BitWriter` operate in `BitOrder::MostSignificantBitFirst` and `ByteOrder::BigEndian`.
//! - **Wave IDs (`P0-*`, `P1-*`, `P2-*`)**: Trace each assertion block to its originating
//!   compliance regression ticket across waves PU3 and PU8.
//!
//! # Test Matrix
//! - `P0-11` (`PU3`): Greedy `%WSP*;%NL;` failure vs `%WSP*;END` success.
//! - `P0-14` (`PU3`, `PU8`): EscapeBlock pad preservation; raw-byte `%#rFF;` nil on strict UTF-8.
//! - `P0-15` (`PU3`, `PU8`): EscapeBlock roundtrips & Appendix A §31.4; `representation="binary"` string nil.
//! - `P1-17` (`PU3`): Single-char `%WSP;` consuming 8 bits of CRLF and accepting `U+180E`.
//! - `P1-18` (`PU3`): `%NL;` rejection of `U+2029` and EBCDIC `'?'` (`0x6F`).
//! - `P1-19` (`PU3`): Longest enclosing `"::"` preempting `":"`; ADEXP child `%WSP+;` vs prefix `" -"`.
//! - `P1-20` (`PU3`): `ignoreCase` on EBCDIC `0x81`, Unicode `"é"`, and `%#x41;`.
//! - `P1-21` (`PU3`): Explicit-length EscapeBlock rejecting trailing non-pad `"cd"`.
//! - `P1-22` (`PU3`): `first_delimiter_alternative` preserving `"%%"` and `"\\"`.
//! - `P1-24` (`PU3`): `lengthKind="pattern"` matching past 1 MiB when match terminates early.
//! - `P1-25` (`PU3`): Implicit `"{1}"` nil, `nvdp="none"`, and 0-byte complex `%ES;` nil + sibling.
//! - `P1-26` (`PU8`): Single-decode `"%%SP;"` -> `"%SP;"` in `PropertyStore`.
//! - `P1-27` (`PU8`): Single-character `EscapeCharacter` `/` against `"::"` infix separator.
//! - `P1-28` (`PU8`): Trailing `escapeEscapeCharacter` `%%` inside `[abc,%%]`.
//! - `P1-30` (`PU8`): `literal_character_repeat_count_core` for UTF-16BE and UTF-8.
//! - `P1-31` (`PU8`): Complex delimited `%ES;` nil rejecting `"   "` pad spaces.
//! - `P1-32` (`PU8`): Implicit `xs:hexBinary` ignoring inherited `Text` and `Bits`.
//! - `P1-33` (`PU8`): Dynamic evaluated `"%ES;"` rejected on `separator`.
//! - `P2-10` (`PU3`): Invalid `textStringJustification="none"` and nested `prefixIncludesPrefixLength`.
//! - `P2-12`..`P2-14` (`PU8`): CRLF atomicity, `%#x23;foo` start char, CP1252 `0x80` mismatch.
//! - `P2-17` (`PU8`): Full Unicode `ignoreCase` in `dfdl_values_logically_equal`.
//! - `P2-18` (`PU8`): `%#r41;` allowed on `textStringPadCharacter` and rejected on `escapeCharacter`.
//! - `P2-19` (`PU8`): `xs:hexBinary` SDEs for missing `facets.length` and `lengthUnits="characters"`.
//!
//! # Harness Data Flow
//! ```text
//!   SchemaBuilder / PropertyStore + ResolvedProperties
//!                         │
//!                         ▼  (build_semantic / to_resolved_properties)
//!                  SemanticSchema
//!                         │
//!                         ▼  + SliceByteSource -> BitReader
//!   ParserEngine / UnparserEngine / delimiters / entities
//!                         │
//!                         ├──▶ InfosetDocument / ElementState (Value | Nil)
//!                         ├──▶ BitReader::position() (consumed bit offset)
//!                         └──▶ DFDLError (Parse | SchemaDefinition)
//! ```
//!
//! # Normative References
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL String Literals.
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL Character Entities.
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Character Class Entities (`%NL;`, `%WSP;`, `%WSP*;`, `%WSP+;`, `%ES;`).
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — Byte Value Entities (`%#rNN;`).
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Character Encoding and `encodingErrorPolicy`.
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters (`initiator`, `terminator`, `ignoreCase`).
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length Calculations and `lengthUnits`.
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — Implicit Length (`lengthKind="implicit"`).
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — Explicit and Delimited Lengths.
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed Length and `prefixIncludesPrefixLength`.
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — Pattern Length (`lengthKind="pattern"`).
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text Simple Types, Padding, and Trimming.
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape Schemes (`escapeBlock`, `escapeCharacter`).
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — Text Pad Character and Justification.
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Nil Value Processing (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`).
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque `xs:hexBinary` Representation.
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence Separators and `separatorPosition`.
//! - [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240) — Escape Scheme Examples.

// Suppress clippy lints typical of compact test harnesses (`unwrap`, `expect`, indexing, arithmetic).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Import parser engine, schema builder, IR types, bit-stream readers, and test helpers from parent.
use super::super::*;
// Keep `Box` in scope for test configurations that allocate boxed descriptors/schemes.
#[allow(unused_imports)]
use alloc::boxed::Box;

    /// Verifies wave PU3 delimiter matching, escape-block roundtrips, pattern scanning,
    /// nil-value semantics, and nested prefixed lengths.
    ///
    /// # Scenarios Covered
    /// 1. **Greedy `%WSP*;` & `%NL;` / `%WSP;` / `ignoreCase` (`P0-11`, `P1-17`, `P1-18`, `P1-20`)**:
    ///    - Confirms `%WSP*;%NL;` fails on `"hello   \n"` because greedy `%WSP*;` consumes `'\n'`,
    ///      whereas `"%WSP*;END"` matches `"hello   END"` leaving `BitReader` at EOF.
    ///    - Confirms `%WSP;` consumes only 8 bits (`'\r'` out of `"\r\n"`) and accepts `U+180E`.
    ///    - Confirms `%NL;` rejects `U+2029` and EBCDIC `'?'` (`0x6F`).
    ///    - Confirms `delim_ignore_case` across EBCDIC (`0x81` vs `"A"`), Unicode (`"é"` vs `"É"`),
    ///      and hex character entities (`"%#x41;"` vs `b"a"`).
    /// 2. **Delimiter Alternative Splitting (`P1-22`)**:
    ///    - Verifies `first_delimiter_alternative` extracts `"%%"` from `"%% ;"` and `"\\"` from
    ///      `"\\ a"`.
    /// 3. **Longest / Enclosing Delimiter Preemption (`P1-19`)**:
    ///    - Verifies outer sequence terminator `"::"` preempts child terminator `":"` on `"a::"`.
    ///    - Verifies ADEXP-style child terminator `"%WSP+; %SP;"` is not preempted by outer
    ///      prefix separator `"%WSP*;-%WSP*; -"` on `"-TAG -VAL"`.
    /// 4. **Escape Blocks (`P0-14`, `P0-15`, `P1-21`)**:
    ///    - Preserves trailing pad characters protected inside `"\"ab  \"  "`.
    ///    - Roundtrips logical strings containing block delimiters and escape-escape characters via
    ///      `UnparserEngine` and `ParserEngine`, plus Appendix A §31.4 `"\"a\\\\\"b\""`.
    ///    - Rejects `escape_text` when `escapeEscapeCharacter` is `None` and delimiter escaping is
    ///      needed, and rejects bounded 6-byte `"\"ab\"cd"` trailing non-pad garbage.
    /// 5. **Pattern Length Streaming (`P1-24`)**:
    ///    - Parses `lengthKind="pattern"` (`"[a-z]+"`) over a 1,050,000-byte input when the match
    ///      stops at byte 3 (`"abc"`).
    /// 6. **Nil Semantics & Nested Prefix Subtraction (`P1-25`, `P2-10`)**:
    ///    - Parses implicit `xs:string` nil `"{1}"` with `maxLength = 3`.
    ///    - Verifies `nilValueDelimiterPolicy="none"` ignores `terminator=";"` on `"NIL;"` so nil
    ///      matching fails and falls back to parsing value `"NIL"`.
    ///    - Parses zero-byte complex `%ES;` nil followed by a 2-byte explicit sibling `"hi"`.
    ///    - Verifies `textStringJustification="none"` is rejected during property resolution.
    ///    - Verifies nested `prefixIncludesPrefixLength="yes"` subtracts both outer (1 byte /
    ///      8 bits) and inner (1 byte) prefix lengths from an inner count of 4 bytes to read `"hi"`.
    ///
    /// # Preconditions and Units
    /// - All `SliceByteSource` inputs are 0-indexed byte slices read in MSB-first / big-endian
    ///   order unless stated otherwise.
    /// - `BitReader::position().0` is measured in **bits** (1 ASCII byte = 8 bits).
    /// - Explicit lengths in this test use `LengthUnits::Bytes`, except `inner_pfx` in scenario 6
    ///   which specifies `LengthUnits::Bits` (`Some(8)` = 1 byte).
    /// - `SchemaBuilder::build_semantic()` requires a root element registered via `set_root`.
    ///
    /// # Returns and Failure Modes
    /// - Unit test returns `()` on success and panics via `assert!` / `assert_eq!` / `.unwrap()`
    ///   if any parser, unparser, or property-resolution invariant fails.
    /// - Negative test cases (`"%WSP*;%NL;"`, `"%NL;"` on `U+2029` / EBCDIC `0x6F`, `"a::"`,
    ///   `no_eec_blk.escape_text`, `"\"ab\"cd"`, `textStringJustification="none"`) explicitly assert
    ///   `is_err()`.
    ///
    /// # Wire Diagrams (Selected Cases)
    /// ```text
    /// ADEXP sequence (-TAG -VAL):
    ///   '-'       "TAG"     ' '        '-'       "VAL"
    ///   prefix    tag       tag term   val init  val content
    ///   sep                                      (EOF)
    ///
    /// Nested prefixIncludesPrefixLength="yes" (\x01\x04hi):
    ///   [0x01]              [0x04]                    "hi"
    ///   outer_pfx (1B)      inner_pfx (1B, val=4)     payload (4 - 1 - 1 = 2B)
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Character entities.
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Character class entities (`%WSP;`, `%WSP*;`, `%NL;`, `%ES;`).
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Character encodings (UTF-8, EBCDIC).
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters, `ignoreCase`, and preemption.
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind="prefixed"` and `prefixIncludesPrefixLength`.
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — `lengthKind="pattern"`.
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `escapeBlock` schemes.
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — Text padding and justification.
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Nil values and `nilValueDelimiterPolicy`.
    /// - [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240) — Escape scheme roundtrip rules.
    #[test]
    fn test_wave_pu3_delimiters_escapes_pattern_and_nils() {
        // Encoding variants (`Ebcdic`, default `Utf8`) for delimiter matching and `ignoreCase`.
        use dfdl_core::encoding::EncodingKind;
        // Infoset element states (`Value` vs `Nil`) verified after parse/unparse cycles.
        use dfdl_core::infoset::ElementState;
        // Schema IR descriptors for escape schemes, lengths, prefix descriptors, and nil policies.
        use dfdl_core::schema::common::{CompiledEscapeScheme, PrefixLengthDescriptor, SimpleTypeFacets};
        use dfdl_core::schema::types::{DfdlProp, EscapeKind, GenerateEscapeBlock, LengthUnits, NilValueDelimiterPolicy, TextJustification, TextTrimKind};

        // 1. P0-11 & P1-17 & P1-18: %WSP*;%NL; backtracking, single-char %WSP;, U+180E, %NL; without U+2029/EBCDIC '?'
        {
            // Arrange: build a delimited text string element terminated by "%WSP*;%NL;".
            // Under DFDL §6.3.2 / Daffodil DelimitedTests.tdml::delimsCheck, "%WSP*;" is greedy
            // without backtracking, so it consumes trailing spaces AND the '\n' character, leaving
            // nothing for "%NL;" to match.
            let mut sb = SchemaBuilder::new();
            // Define scalar element `s` (`xs:string`, exactly one occurrence, non-nillable).
            // Text representation + `LengthKind::Delimited` forces scanning for `terminator_prop`.
            let root = sb
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        // Local element name `s` with `xs:string` simple type.
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Cardinality 1..1: required scalar element.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Non-nillable scalar; no default fallback value.
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Text representation with delimited length forces terminator scanning.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Terminator requires optional whitespace followed immediately by a newline.
                        terminator_prop: Some(DfdlProp::Constant("%WSP*;%NL;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Mark `s` as the root element of the schema.
            sb.set_root(root);
            // Compile semantic schema so delimiter tables and root element metadata are built.
            let sch = sb.build_semantic().unwrap();
            // Per DFDL / Daffodil DelimitedTests.tdml::delimsCheck, greedy %WSP*; consumes '\n'
            // so %WSP*;%NL; must fail on "hello   \n".
            // Act & Assert: feed 9 ASCII bytes ending in spaces + '\n' and verify parse failure.
            // `BitReader` starts at bit 0 in MSB-first / big-endian framing mode.
            let mut r_fail = BitReader::new(
                // 9-byte UTF-8/ASCII buffer: "hello" (5B) + 3 spaces (3B) + LF (1B).
                SliceByteSource::new(b"hello   \n"),
                // MSB-first bit order and big-endian byte order (standard text framing).
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse fails with a missing-terminator error because `%NL;` has no input left.
            assert!(ParserEngine::new(&sch, &mut r_fail).parse_document().is_err());

            // Arrange: contrast with "%WSP*;END" where literal "END" is disjoint from whitespace,
            // allowing greedy "%WSP*;" to stop cleanly at 'E' and match the terminator.
            let mut sb_end = SchemaBuilder::new();
            // Re-declare scalar `s` (`xs:string`, 1..1) with terminator `"%WSP*;END"`.
            let root_end = sb_end
                .add_term_with_props(
                    // Local name `s` matching simple `String` element.
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required single scalar occurrence; non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Text representation with delimited length scanning for `terminator_prop`.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Greedy `%WSP*;` stops as soon as `'E'` (non-whitespace) is encountered.
                        terminator_prop: Some(DfdlProp::Constant("%WSP*;END".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register `root_end` and build its compiled semantic schema.
            sb_end.set_root(root_end);
            let sch_end = sb_end.build_semantic().unwrap();
            // Act: parse "hello   END" (11 bytes = 88 bits) from byte offset 0.
            let mut r = BitReader::new(
                // 11-byte input: `"hello"` (5B) + `"   "` (3B) + `"END"` (3B).
                SliceByteSource::new(b"hello   END"),
                // Standard MSB-first / big-endian bit-stream reader.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Execute full-document parse (including leftover-data EOF check).
            let doc = ParserEngine::new(&sch_end, &mut r).parse_document().unwrap();
            // Assert: element value is "hello" (3 spaces absorbed into terminator) and reader is at EOF.
            assert_eq!(
                doc.root.unwrap().state,
                ElementState::Value(DfdlValue::String("hello".into()))
            );
            // Confirm all 88 bits (5 value bytes + 6 terminator bytes) were consumed.
            assert!(r.is_eof());

            // %WSP; consumes single char ('\r' only out of "\r\n") and matches U+180E.
            // Assert: exact string-level match fails because "\r\n" is two characters while %WSP;
            // matches only a single whitespace code point (`case_insensitive = false`).
            assert!(!crate::delimiters::match_dfdl_string_literal(
                "%WSP;", "\r\n", false
            ));
            // Act & Assert: streaming delimiter match consumes only '\r' (8 bits) of b"\r\n",
            // leaving '\n' unread in the `BitReader`.
            let mut r_crlf = BitReader::new(
                // 2-byte CRLF sequence (`0x0D 0x0A`).
                SliceByteSource::new(b"\r\n"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Invoke low-level `match_literal_delimiter` directly on the 2-byte CRLF stream.
            ParserEngine::new(&sch, &mut r_crlf)
                .match_literal_delimiter("%WSP;")
                .unwrap();
            // Position is reported in bits: 1 byte (`0x0D`) == 8 bits (`\n` remains at bits 8..16).
            assert_eq!(r_crlf.position().0, 8);

            // Act & Assert: U+180E (Mongolian Vowel Separator, UTF-8 0xE1 0xA0 0x8E) is included in
            // the DFDL %WSP; character class per DFDL §6.3.2.
            let mut r_180e = BitReader::new(
                // 3-byte UTF-8 encoding of U+180E.
                SliceByteSource::new("\u{180E}".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Verify `%WSP;` consumes the 3-byte UTF-8 sequence for U+180E.
            assert!(ParserEngine::new(&sch, &mut r_180e)
                .match_literal_delimiter("%WSP;")
                .is_ok());

            // P1-18: %NL; rejects U+2029 and EBCDIC literal '?' (0x6F).
            // DFDL §6.3.2 defines %NL; over LF, CR, CRLF, NEL (U+0085), and LS (U+2028),
            // intentionally excluding Paragraph Separator (U+2029).
            let mut r_u2029 = BitReader::new(
                // 3-byte UTF-8 encoding of U+2029 (`0xE2 0x80 0xA9`).
                SliceByteSource::new("\u{2029}".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Must fail because U+2029 (UTF-8 `0xE2 0x80 0xA9`) is not in the DFDL `%NL;` set.
            assert!(ParserEngine::new(&sch, &mut r_u2029)
                .match_literal_delimiter("%NL;")
                .is_err());

            // Arrange: EBCDIC schema to verify %NL; does not treat EBCDIC '?' (0x6F) as NEL.
            // (ASCII/EBCDIC transcoding errors sometimes map unmappable bytes to '?', which must
            // not alias newline.)
            let mut sb_ebc = SchemaBuilder::new();
            // Root element `e` configured with `EncodingKind::Ebcdic`.
            let e_root = sb_ebc
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("e"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Single required element occurrence.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Single-byte EBCDIC encoding (e.g., IBM-037 / CP500 family).
                        encoding: EncodingKind::Ebcdic,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `e` and compile EBCDIC semantic schema.
            sb_ebc.set_root(e_root);
            let sch_ebc = sb_ebc.build_semantic().unwrap();
            // Act & Assert: 1-byte EBCDIC 0x6F ('?') fails to match %NL;.
            let mut r_q = BitReader::new(
                // Single EBCDIC byte `0x6F` ('?').
                SliceByteSource::new(&[0x6F]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Configure parser's active delimiter encoding directly for unit-level delimiter check.
            let mut p_ebc = ParserEngine::new(&sch_ebc, &mut r_q);
            p_ebc.delim_encoding = EncodingKind::Ebcdic;
            // EBCDIC NEL is 0x15 (or 0x25 depending on variant), never 0x6F ('?').
            assert!(p_ebc.match_literal_delimiter("%NL;").is_err());

            // P1-20: ignoreCase across EBCDIC, Unicode non-ASCII, and %#x41;.
            // Arrange & Act: EBCDIC 0x81 decodes to lowercase 'a'; with delim_ignore_case = true it
            // matches delimiter "A".
            let mut r_eb_a = BitReader::new(
                // Single EBCDIC byte `0x81` ('a').
                SliceByteSource::new(&[0x81]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_eb_ic = ParserEngine::new(&sch_ebc, &mut r_eb_a);
            // Override active delimiter encoding and case-sensitivity flags on the engine.
            p_eb_ic.delim_encoding = EncodingKind::Ebcdic;
            p_eb_ic.delim_ignore_case = true;
            // Case-folding applies after decoding EBCDIC byte 0x81 -> 'a'.
            assert!(p_eb_ic.match_literal_delimiter("A").is_ok());

            // Arrange & Act: UTF-8 lowercase "é" (U+00E9, 2 bytes) matches uppercase "É" (U+00C9)
            // when `delim_ignore_case` is enabled.
            let mut r_uni = BitReader::new(
                // 2-byte UTF-8 encoding of U+00E9 (`0xC3 0xA9`).
                SliceByteSource::new("é".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_uni = ParserEngine::new(&sch, &mut r_uni);
            // Default `delim_encoding` is UTF-8; enable case-insensitive matching.
            p_uni.delim_ignore_case = true;
            // Non-ASCII Unicode case folding must compare decoded characters, not ASCII-only bytes.
            assert!(p_uni.match_literal_delimiter("É").is_ok());

            // Arrange & Act: character entity "%#x41;" (uppercase 'A') matches lowercase b"a" when
            // `delim_ignore_case` is enabled.
            let mut r_cref = BitReader::new(
                // Single ASCII lowercase `'a'` (`0x61`).
                SliceByteSource::new(b"a"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut p_cref = ParserEngine::new(&sch, &mut r_cref);
            p_cref.delim_ignore_case = true;
            // Hex character entity `0x41` resolves to `'A'`, then folds to `'a'` under ignoreCase.
            assert!(p_cref.match_literal_delimiter("%#x41;").is_ok());
        }

        // 2. P1-22: first_delimiter_alternative handles %% and literal \
        // Verify unparser primary-delimiter selection preserves escaped percent ("%%") and literal
        // backslash ("\\") as the first whitespace-separated alternative without misinterpreting
        // them as escape syntax.
            // `%%` denotes an escaped percent sign in DFDL string literals; the space separates
            // the first alternative (`"%%"`) from the second (`";"`).
            assert_eq!(
                crate::delimiters::first_delimiter_alternative("%% ;"),
                "%%"
            );
            // A literal backslash is not a DFDL escape character, so `"\\ a"` splits at `' '`
            // and yields `"\\"`.
            assert_eq!(
                crate::delimiters::first_delimiter_alternative("\\ a"),
                "\\"
            );

        // 3. P1-19: Own terminator ":" is preempted by longer enclosing "::"
        {
            // Arrange: child element "c" has terminator ":" inside a sequence whose own
            // terminator is "::". Per DFDL §12.2 longest-match delimiter precedence, "::" at the
            // boundary preempts ":", leaving "c" unable to match its own terminator before EOF.
            let mut sb = SchemaBuilder::new();
            // Child `c` expects a single-colon terminator `":"`.
            let child = sb
                .add_term_with_props(
                    QName::local("c"),
                    TermKind::Element(CompiledElement {
                        // Simple string child `c` inside `seq`.
                        name: QName::local("c"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Inner terminator is a proper prefix of the enclosing sequence's `"::"`.
                        terminator_prop: Some(DfdlProp::Constant(":".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence `seq` carries the longer enclosing terminator `"::"`.
            let seq = sb
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Ordered member list containing only `child`.
                        members: alloc::vec![child],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Enclosing 2-character delimiter preempts child's 1-character `":"`.
                        terminator_prop: Some(DfdlProp::Constant("::".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root wrapping `seq` so both inner and outer terminators are on the delimiter stack.
            let root = sb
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
            sb.set_root(root);
            let sch = sb.build_semantic().unwrap();
            // Act & Assert: parsing b"a::" fails because "::" consumes the colon pair as the
            // enclosing sequence's terminator rather than letting child "c" consume ":".
            let mut r = BitReader::new(
                // 3-byte input: content `'a'` followed immediately by the enclosing `"::"`.
                SliceByteSource::new(b"a::"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Child `c` terminates early without consuming its required `:` -> Parse error.
            assert!(ParserEngine::new(&sch, &mut r).parse_document().is_err());

            // Child's own terminator " " inside an outer prefix-separated sequence (separator " -")
            // must still match " " on "-TAG -VAL" without being preempted by the outer separator.
            // Arrange: model an ADEXP-like field sequence `(tag, val)` where:
            // - `tag` has terminator list "%WSP+; %SP;"
            // - `val` has initiator "-"
            // - `outer_seq` has prefix separator list "%WSP*;-%WSP*; -"
            // At the boundary after "TAG", the remaining input is " -VAL". Because " -VAL" starts
            // with " -" (the second alternative of `outer_seq`'s prefix separator, which applies
            // between `field` occurrences rather than inside `field`), `tag` must still match its
            // own whitespace terminator "%WSP+;" so `val` can consume "-" and "VAL".
            let mut sb_adexp = SchemaBuilder::new();
            // First child of `field_seq`: delimited `tag` terminated by whitespace (`%WSP+;` or `%SP;`).
            let tag = sb_adexp
                .add_term_with_props(
                    QName::local("tag"),
                    TermKind::Element(CompiledElement {
                        // Simple string child `tag` (1..1, non-nillable).
                        name: QName::local("tag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required single occurrence within `field_seq`.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Text representation parsed up to whitespace terminator.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Two whitespace alternatives: greedy `%WSP+;` or single `%SP;`.
                        terminator_prop: Some(DfdlProp::Constant("%WSP+; %SP;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Second child of `field_seq`: delimited `val` initiated by `"-"`.
            let val = sb_adexp
                .add_term_with_props(
                    QName::local("val"),
                    TermKind::Element(CompiledElement {
                        // Simple string child `val` (1..1, non-nillable).
                        name: QName::local("val"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required single occurrence; bounded by EOF / outer delimiter.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Leading `'-'` belongs to `val`'s initiator after `tag`'s space terminator.
                        initiator_prop: Some(DfdlProp::Constant("-".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence pairing `tag` followed by `val`.
            let field_seq = sb_adexp
                .add_term(
                    QName::local("field_seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Ordered children: `tag` precedes `val`.
                        members: alloc::vec![tag, val],
                    }),
                )
                .unwrap();
            // Single occurrence complex `field` element wrapping `(tag, val)`.
            let field = sb_adexp
                .add_term(
                    QName::local("field"),
                    TermKind::Element(CompiledElement {
                        // Complex type backed by `field_seq`.
                        name: QName::local("field"),
                        type_ir: CompiledType::Complex(field_seq),
                        // Exactly one `field` inside `outer_seq`.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Outer sequence with `Prefix` separator `"%WSP*;-%WSP*; -"` preceding `field`.
            let outer_seq = sb_adexp
                .add_term_with_props(
                    QName::local("outer_seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Single member `field` preceded by prefix separator.
                        members: alloc::vec![field],
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Alternatives: optional-wsp + '-' + optional-wsp, or literal `" -"`.
                        separator_prop: Some(DfdlProp::Constant("%WSP*;-%WSP*; -".into())),
                        // Prefix policy emits/parses separator before each `field` occurrence.
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Prefix,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root wrapping `outer_seq`.
            let root_adexp = sb_adexp
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        // Root element `root` (1..1) containing `outer_seq`.
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(outer_seq),
                        // Single root occurrence; non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Register root and compile ADEXP semantic schema.
            sb_adexp.set_root(root_adexp);
            let sch_adexp = sb_adexp.build_semantic().unwrap();
            // Act: parse b"-TAG -VAL" (leading "-" matched by prefix separator, then tag="TAG",
            // space terminator consumed by `tag`, "-VAL" consumed by `val`).
            let mut r_adexp = BitReader::new(
                // 9-byte ADEXP-like record: prefix `-`, tag `TAG`, delimiter ` `, initiator `-`, val `VAL`.
                SliceByteSource::new(b"-TAG -VAL"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_adexp = ParserEngine::new(&sch_adexp, &mut r_adexp)
                .parse_document()
                .unwrap();
            // Assert: `field` contains `tag = "TAG"` and `val = "VAL"`.
            let doc_root = doc_adexp.root.unwrap();
            // Outer sequence produced exactly one `field` child.
            assert_eq!(doc_root.children.len(), 1);
            // Destructure the single `field` complex element from the root's children.
            let dfdl_core::infoset::tree::InfosetNode::Element(ref field_el) = doc_root.children[0];
            // `field` contains both `tag` and `val` children.
            assert_eq!(field_el.children.len(), 2);
            // Extract `tag` (index 0) and `val` (index 1) simple elements for state assertions.
            let dfdl_core::infoset::tree::InfosetNode::Element(ref tag_el) = field_el.children[0];
            let dfdl_core::infoset::tree::InfosetNode::Element(ref val_el) = field_el.children[1];
            // Verify `tag` did not absorb the space and `val` stripped its `-` initiator.
            assert_eq!(tag_el.state, ElementState::Value(DfdlValue::String("TAG".into())));
            assert_eq!(val_el.state, ElementState::Value(DfdlValue::String("VAL".into())));
        }

        // 4. P0-14 & P0-15 & P1-21: EscapeBlock & EscapeCharacter pad preservation, bijective eec roundtrip, bounded trailing garbage
        {
            // Arrange: EscapeBlock quoted by '"' with escapeEscapeCharacter='\' and
            // GenerateEscapeBlock::Always, combined with PadChar=' ' right-trimming.
            let block_scheme = CompiledEscapeScheme {
                // Block-delimited escape scheme rather than single-character prefix escaping.
                escape_kind: EscapeKind::EscapeBlock,
                // Unused for `EscapeBlock` mode.
                escape_character: None,
                // Backslash escapes both `escapeEscapeCharacter` (`\`) and `escapeBlockEnd` (`"`).
                escape_escape_character: Some("\\".into()),
                // Symmetric double-quote (`"`) start and end block delimiters.
                escape_block_start: Some("\"".into()),
                escape_block_end: Some("\"".into()),
                // No additional characters require escaping beyond block delimiters/eec.
                extra_escaped_characters: alloc::vec![],
                // Always wrap unparsed strings in `"..."` regardless of delimiter presence.
                generate_escape_block: GenerateEscapeBlock::Always,
                ..Default::default()
            };
            let mut sb = SchemaBuilder::new();
            // Scalar string element `s` using left justification with trailing `' '` pad trimming
            // and the `block_scheme` escape block configuration.
            let s_id = sb
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required 1..1 scalar element.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // Configure pad-character trimming with ASCII space (`0x20`).
                        text_trim_kind: TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        // Left justification trims trailing pad characters (right side).
                        text_string_justification: TextJustification::Left,
                        // Attach boxed escape block scheme to `s`.
                        escape_scheme: Some(alloc::boxed::Box::new(block_scheme.clone())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Mark `s` as root and compile the schema.
            sb.set_root(s_id);
            let sch = sb.build_semantic().unwrap();

            // P0-14: protected spaces inside block are NOT stripped.
            // Trimming applies outside the escape block (stripping the 2 trailing spaces after the
            // closing '"'), while the 2 spaces inside "\"ab  \"" remain part of the logical value.
            let mut r_sp = BitReader::new(
                // 8-byte wire payload: `"ab  "` (6 bytes) followed by 2 trailing pad spaces.
                SliceByteSource::new(b"\"ab  \"  "),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_sp = ParserEngine::new(&sch, &mut r_sp).parse_document().unwrap();
            // Assert: `"ab  "` retains its two protected interior trailing spaces.
            assert_eq!(
                doc_sp.root.unwrap().state,
                ElementState::Value(DfdlValue::String("ab  ".into()))
            );

            // EscapeBlock roundtrip for non-trailing eec cases and Appendix A §31.4 (a\\]b -> a\]b).
            // Unparse each logical string; for values without a dangling trailing escape character
            // ("a\\\"b" and "a\\b"), re-parse the generated wire bytes and verify exact identity.
            // ("foo\\" has a trailing escapeEscapeCharacter immediately before escapeBlockEnd.)
            for logical in ["a\\\"b", "a\\b", "foo\\"] {
                // Create an in-memory `BitWriter` backed by a byte vector to capture unparsed wire bytes.
                let mut w = dfdl_core::io::bitstream::BitWriter::new(
                    // Growable byte sink receiving serialized UTF-8 output.
                    dfdl_core::io::sink::VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Build a single-element infoset document carrying the logical string value.
                let u_doc = dfdl_core::infoset::InfosetDocument::with_root(
                    dfdl_core::infoset::InfosetElement::simple(
                        // Root element name matches schema's `s`.
                        QName::local("s"),
                        ElementState::Value(DfdlValue::String(logical.into())),
                    ),
                );
                // Unparse logical string -> escaped wire representation inside `"..."`.
                dfdl_unparser::UnparserEngine::new(&sch, &mut w)
                    .unparse_document(&u_doc)
                    .unwrap();
                // Extract raw bytes written by `UnparserEngine`.
                let wire = w.into_sink().into_vec();
                // Prepare a fresh `BitReader` over the unparsed wire bytes for roundtrip verification.
                let mut rp = BitReader::new(
                    SliceByteSource::new(&wire),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Re-parse non-trailing-escape cases and assert exact roundtrip equality.
                if logical != "foo\\" {
                    let parsed = ParserEngine::new(&sch, &mut rp).parse_document().unwrap();
                    // Verify roundtrip preserves the exact logical string.
                    assert_eq!(
                        parsed.root.unwrap().state,
                        ElementState::Value(DfdlValue::String(logical.into())),
                        "failed roundtrip for {:?}",
                        logical
                    );
                }
            }
            // Act & Assert: Appendix A §31.4 example — `"\"a\\\\\"b\""` parses as `a\"b`:
            // After opening `"`, `\\"` is an even run (2) of `escapeEscapeCharacter` (`\`) followed
            // by `escapeBlockEnd` (`"`), and non-pad `"b\""` remains after `"`. Therefore the engine
            // emits one literal `\` (`run_len / 2`), keeps the `"` as literal content (since
            // non-pad text follows), appends `b`, and closes on the final `"`.
            let mut r_app_a = BitReader::new(
                // Wire bytes: `"a\\"b"` (7 bytes).
                SliceByteSource::new(b"\"a\\\\\"b\""),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let parsed_app_a = ParserEngine::new(&sch, &mut r_app_a).parse_document().unwrap();
            // Parsed infoset string must equal `a\"b`.
            assert_eq!(
                parsed_app_a.root.unwrap().state,
                ElementState::Value(DfdlValue::String("a\\\"b".into()))
            );

            // Missing eec raises Unparse error when escaping ec/blockEnd.
            // Without `escapeEscapeCharacter`, `"a\"b"` cannot escape the embedded block-end `"`.
            let no_eec_blk = CompiledEscapeScheme {
                // Override `escape_escape_character` to `None` while keeping `"` start/end delimiters.
                escape_escape_character: None,
                ..block_scheme.clone()
            };
            // Calling `escape_text` with no active delimiters (`None`) and no extra escaped chars (`&[]`)
            // still requires escaping `"` (`escapeBlockEnd`), which fails without `eec`.
            assert!(no_eec_blk
                .escape_text("a\"b", None, None, None, None, &[])
                .is_err());

            // P1-21: bounded escapeBlock rejects trailing non-pad garbage ("\"ab\"cd" -> Err).
            // Arrange: explicit 6-byte left-justified space-padded element with EscapeBlock.
            let mut sb_bnd = SchemaBuilder::new();
            // Element `s` with fixed 6-byte bounded length (`LengthKind::Explicit`).
            let bnd_id = sb_bnd
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        // Simple string element `s` (1..1, non-nillable).
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        // Explicit length measured in bytes (6 bytes total).
                        length_units: LengthUnits::Bytes,
                        // Fixed 6-byte field width covers `b"\"ab\"cd"` completely.
                        length: Some(6),
                        length_prop: Some(DfdlProp::Constant(6)),
                        // Pad trimming expects only `' '` after the closing block delimiter.
                        text_trim_kind: TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        // Left justification trims trailing (right-side) pad characters.
                        text_string_justification: TextJustification::Left,
                        // Reuse the `"`-delimited escape block scheme on the bounded element.
                        escape_scheme: Some(alloc::boxed::Box::new(block_scheme)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile bounded schema with root `s`.
            sb_bnd.set_root(bnd_id);
            let sch_bnd = sb_bnd.build_semantic().unwrap();
            // Act & Assert: bytes after the closing `"` must be pad characters (`' '`); `"cd"` is
            // non-pad garbage and must trigger a parse error.
            let mut r_bad = BitReader::new(
                // 6-byte input: `"ab"` (4 bytes) + invalid trailing `"cd"` (2 bytes).
                SliceByteSource::new(b"\"ab\"cd"),
                // MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Bounded escape block unescaper rejects non-pad trailing characters.
            assert!(ParserEngine::new(&sch_bnd, &mut r_bad).parse_document().is_err());
        }

        // 5. P1-24: lengthKind="pattern" succeeds past 1 MiB when match stops early
        {
            // Arrange: text element with `lengthKind="pattern"` matching `"[a-z]+"` in bytes.
            // Input has 1,050,000 bytes (> 1 MiB) starting with "abc" followed by '0' bytes.
            // The streaming regex scanner must stop at byte 3 without failing on total input size.
            let mut sb = SchemaBuilder::new();
            let mut pat_props = ResolvedProperties {
                representation: Representation::Text,
                // Pattern length kind scans forward until the regex stops matching.
                length_kind: LengthKind::Pattern,
                // Pattern match length is tracked in bytes.
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Store both the raw pattern string and the precompiled `DfdlRegex` engine handle.
            pat_props.ext_mut().length_pattern = Some("[a-z]+".into());
            pat_props.ext_mut().length_pattern_regex = dfdl_core::pattern::DfdlRegex::new("[a-z]+")
                .ok()
                .map(alloc::sync::Arc::new);
            // Attach pattern properties to element `p` (`xs:string`).
            let root = sb
                .add_term_with_props(
                    QName::local("p"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("p"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pat_props,
                )
                .unwrap();
            // Register root element `p` and compile semantic schema.
            sb.set_root(root);
            let sch = sb.build_semantic().unwrap();
            // Allocate 1,050,000 bytes filled with `'0'` and overwrite bytes `[0..3]` with `"abc"`.
            let mut big = alloc::vec![b'0'; 1_050_000];
            big[0] = b'a';
            big[1] = b'b';
            big[2] = b'c';
            // Act: invoke `parse_term` directly (bypassing document leftover check) and verify
            // the matched prefix is `"abc"`.
            let mut r = BitReader::new(
                // 1.05 MB byte buffer starting with `"abc"` followed by `'0'` digits.
                SliceByteSource::new(&big),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Create empty infoset builder to capture the parsed `p` node.
            let mut ib = dfdl_core::infoset::InfosetBuilder::new();
            // `parse_term` stops once `[a-z]+` fails on `big[3] == b'0'`.
            ParserEngine::new(&sch, &mut r).parse_term(root, &mut ib).unwrap();
            // Assert: `InfosetBuilder` root value holds `"abc"` (3 bytes consumed).
            assert_eq!(
                ib.document().root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("abc".into()))
            );
        }

        // 6. P1-25 & P2-10: implicit string nil, literal "{1}", nvdp="none", complex "%ES;" nil, UTF-16 delimited nil, nested prefixIncludesPrefixLength="yes"
        {
            // Implicit string nil & literal "{1}" nilValue
            // Arrange: `lengthKind="implicit"` `xs:string` with `maxLength = 3` (implied byte
            // length 3) and literal `nilValue = "{1}"` (no `%` entity expansion on `{1}`).
            let mut sb = SchemaBuilder::new();
            // Nillable `xs:string` element `n` with `LengthKind::Implicit` and `max_length = 3`.
            let n_str = sb
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        // Simple string element `n` (1..1, nillable).
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Enable nil-value detection against `"{1}"`.
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Implicit length for `xs:string` comes from XSD `maxLength` facet.
                        length_kind: LengthKind::Implicit,
                        // Literal nil matching against `"{1}"` across the 3-character implicit width.
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // `{1}` is a literal string, not a DFDL entity or regex quantifier.
                        nil_value_prop: Some(DfdlProp::Constant("{1}".into())),
                        facets: SimpleTypeFacets {
                            // `max_length = 3` defines the 3-character implicit field size.
                            max_length: Some(3),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `n` and build semantic schema.
            sb.set_root(n_str);
            let sch_nil = sb.build_semantic().unwrap();
            // Act & Assert: input `b"{1}"` matches the literal nil value and produces `Nil`.
            let mut r_nil = BitReader::new(
                // Exact 3-byte literal nil representation `"{1}"`.
                SliceByteSource::new(b"{1}"),
                // MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the 3-byte document and verify `ElementState::Nil`.
            let d_nil = ParserEngine::new(&sch_nil, &mut r_nil).parse_document().unwrap();
            // Assert: root element transitioned to `ElementState::Nil`.
            assert_eq!(d_nil.root.unwrap().state, ElementState::Nil);

            // nvdp="none" with terminator=";" does not terminate nil scan on ";"
            // Arrange: delimited nillable string with `nilValue="NIL"`, `terminator=";"`, and
            // `nilValueDelimiterPolicy="none"`. Because nil scanning does not stop at ";" when
            // `nvdp="none"`, the nil check sees `"NIL;"` != `"NIL"`, fails to match nil, and
            // normal delimited parsing then consumes `"NIL"` up to `";"`.
            let mut sb_nv = SchemaBuilder::new();
            // Nillable delimited element `v` testing `NilValueDelimiterPolicy::None`.
            let nv_id = sb_nv
                .add_term_with_props(
                    QName::local("v"),
                    TermKind::Element(CompiledElement {
                        // Simple string element `v` (1..1, nillable).
                        name: QName::local("v"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Enable nillable processing so nil scan runs before value parsing.
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        nil_value_prop: Some(DfdlProp::Constant("NIL".into())),
                        // Policy `None` disables initiator/terminator stripping during nil matching.
                        nil_value_delimiter_policy: NilValueDelimiterPolicy::None,
                        // Element terminator `";"` still applies to non-nil value parsing.
                        terminator_prop: Some(DfdlProp::Constant(";".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `v` and build semantic schema.
            sb_nv.set_root(nv_id);
            let sch_nv = sb_nv.build_semantic().unwrap();
            // Feed `"NIL;"` (4 bytes); nil scan reads through EOF (`"NIL;"`), mismatches `"NIL"`,
            // and delimited value parse consumes `"NIL"` followed by `";"`.
            let mut r_nv = BitReader::new(
                // 4-byte ASCII input `"NIL;"`.
                SliceByteSource::new(b"NIL;"),
                // MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Execute document parse; nil mismatch falls back to delimited string `"NIL"`.
            let d_nv = ParserEngine::new(&sch_nv, &mut r_nv).parse_document().unwrap();
            // Nil scan ignored terminator ";", saw "NIL;" != "NIL", fell back to non-nil "NIL".
            let root_nv = d_nv.root.unwrap();
            // Confirm `v` parsed as string value `"NIL"`, NOT `ElementState::Nil`.
            assert_eq!(root_nv.state, ElementState::Value(DfdlValue::String("NIL".into())));

            // Complex bounded length=0 %ES; nil followed by sibling
            // Arrange: sequence `[ncx, sib]` where `ncx` is a nillable complex element with
            // explicit length 0 bytes and `nilValue="%ES;"`, followed by 2-byte sibling `sib`.
            let mut sb_cx = SchemaBuilder::new();
            // Empty inner sequence representing the complex type of `ncx`.
            let empty_seq = sb_cx
                .add_term(
                    QName::local("es"),
                    // Zero-member sequence so non-nil path consumes nothing by structure.
                    TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
                )
                .unwrap();
            // Nillable complex element `ncx` with explicit 0-byte length and empty-string nil `%ES;`.
            let nil_cx = sb_cx
                .add_term_with_props(
                    QName::local("ncx"),
                    TermKind::Element(CompiledElement {
                        // Complex element backed by `empty_seq`.
                        name: QName::local("ncx"),
                        type_ir: CompiledType::Complex(empty_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Nillable complex element checked against `%ES;` before parsing `empty_seq`.
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        // Zero-byte bounded region satisfies `%ES;` nil without advancing reader.
                        length: Some(0),
                        length_prop: Some(DfdlProp::Constant(0)),
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // `%ES;` matches the 0-byte empty string representation.
                        nil_value_prop: Some(DfdlProp::Constant("%ES;".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Following sibling `sib` expects 2 explicit ASCII bytes (`"hi"`).
            let sib = sb_cx
                .add_term_with_props(
                    QName::local("sib"),
                    TermKind::Element(CompiledElement {
                        // Scalar string element `sib` (1..1, non-nillable).
                        name: QName::local("sib"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        // Fixed 2-byte explicit width for `"hi"`.
                        length: Some(2),
                        length_prop: Some(DfdlProp::Constant(2)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Enclosing sequence ordering `[ncx, sib]`.
            let outer = sb_cx
                .add_term(
                    QName::local("outer"),
                    TermKind::Sequence(CompiledSequence {
                        // Sibling `sib` immediately follows 0-byte nil element `ncx`.
                        members: alloc::vec![nil_cx, sib],
                    }),
                )
                .unwrap();
            // Root element `rt` hosting `outer`.
            let rt_cx = sb_cx
                .add_term(
                    QName::local("rt"),
                    TermKind::Element(CompiledElement {
                        // Complex document root `rt` (1..1, non-nillable).
                        name: QName::local("rt"),
                        type_ir: CompiledType::Complex(outer),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile complex-nil + sibling schema.
            sb_cx.set_root(rt_cx);
            let sch_cx = sb_cx.build_semantic().unwrap();
            // Act & Assert: `ncx` consumes 0 bytes as `ElementState::Nil`, leaving both bytes of
            // `b"hi"` for `sib`.
            let mut r_cx = BitReader::new(
                // 2-byte payload intended entirely for `sib`.
                SliceByteSource::new(b"hi"),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the 2-byte sequence and inspect both children under `rt`.
            let d_cx = ParserEngine::new(&sch_cx, &mut r_cx).parse_document().unwrap();
            let ch_cx = &d_cx.root.unwrap().children;
            // Child 0 (`ncx`) must be `Nil`; child 1 (`sib`) must hold `"hi"`.
            let dfdl_core::infoset::tree::InfosetNode::Element(ref n_node) = ch_cx[0];
            assert_eq!(n_node.state, ElementState::Nil);
            let dfdl_core::infoset::tree::InfosetNode::Element(ref sib_node) = ch_cx[1];
            assert_eq!(sib_node.state, ElementState::Value(DfdlValue::String("hi".into())));

            // P2-10: nested prefixIncludesPrefixLength="yes" subtracts outer+inner prefix bits, and parse_justification rejects "none".
            // Verify "none" is not a valid `dfdl:textStringJustification` enumeration value
            // (valid values are `left`, `right`, `center`).
            let mut ps_just = dfdl_hir::properties::PropertyStore::new();
            let _ = ps_just.set_property("textStringJustification", "none");
            // Resolution must return an error for invalid justification `"none"`.
            assert!(ps_just.to_resolved_properties(None).is_err());

            // Arrange: two-level prefixed length (`outer_pfx` = 1 byte, `inner_pfx` = 8 bits)
            // with `prefix_includes_prefix_length = true` on `np` (`lengthUnits = Bytes`).
            let mut sb_np = SchemaBuilder::new();
            // Inner prefix descriptor: 8-bit unsigned binary integer encoding the total byte count.
            let inner_pfx = PrefixLengthDescriptor {
                // Standard 8-bit unsigned integer simple type for prefix length field.
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                // Inner prefix itself occupies 8 bits (1 byte) on the wire.
                length: Some(8),
                length_units: LengthUnits::Bits,
                // No min/max facet bounds or padding on binary prefix integer.
                min_inclusive: None,
                max_inclusive: None,
                pad_char: None,
                // Unsigned count (non-negative).
                is_signed: false,
                // Binary representation leaves text/byte/bit-order overrides as `None`.
                encoding: None,
                byte_order: None,
                bit_order: None,
                // Base of the prefix chain (no deeper nested prefix).
                nested: None,
                ..Default::default()
            };
            // Outer prefix descriptor: 1-byte unsigned binary integer pointing to `inner_pfx`.
            let outer_pfx = PrefixLengthDescriptor {
                // Standard 8-bit unsigned integer simple type for outer prefix field.
                name: "xs:unsignedByte".into(),
                representation: Representation::Binary,
                // Outer prefix occupies 1 byte (8 bits) on the wire.
                length: Some(1),
                length_units: LengthUnits::Bytes,
                // Unbounded unsigned binary prefix; no text pad or encoding overrides.
                min_inclusive: None,
                max_inclusive: None,
                pad_char: None,
                // Unsigned count; inherits default binary framing.
                is_signed: false,
                encoding: None,
                byte_order: None,
                bit_order: None,
                // Chain to `inner_pfx` so outer value counts inner prefix length.
                nested: Some(alloc::boxed::Box::new(inner_pfx)),
                ..Default::default()
            };
            // Target element `np` whose length is determined by the nested prefix chain.
            let np_id = sb_np
                .add_term_with_props(
                    QName::local("np"),
                    TermKind::Element(CompiledElement {
                        // Target scalar `xs:string` element `np` (1..1, non-nillable).
                        name: QName::local("np"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // `Prefixed` delegates payload byte length to `prefix_length_type`.
                        length_kind: LengthKind::Prefixed,
                        length_units: LengthUnits::Bytes,
                        // Subtract both outer (8 bits) and inner (8 bits) prefix widths from count.
                        prefix_includes_prefix_length: true,
                        // Boxed outer descriptor automatically recurses into `inner_pfx`.
                        prefix_length_type: Some(alloc::boxed::Box::new(outer_pfx)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `np` and compile semantic schema.
            sb_np.set_root(np_id);
            let sch_np = sb_np.build_semantic().unwrap();
            // outer=1 byte (8 bits) + inner=4 bytes (value "hi" 2B + outer 1B + inner 1B = 4) -> payload = 2B ("hi")
            // Act & Assert: wire bytes `\x01\x04hi` decode outer prefix = 1 (covering inner prefix
            // byte) and inner prefix = 4; subtracting 1 + 1 = 2 prefix bytes yields 2 payload bytes.
            let mut r_np = BitReader::new(
                // 4-byte wire buffer: outer=0x01, inner=0x04, payload="hi".
                SliceByteSource::new(b"\x01\x04hi"),
                // MSB-first / big-endian framing for both binary prefixes and UTF-8 text.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the 4-byte stream and extract decoded string `"hi"`.
            let d_np = ParserEngine::new(&sch_np, &mut r_np).parse_document().unwrap();
            // Verify final decoded string is `"hi"` (2 bytes).
            assert_eq!(
                d_np.root.unwrap().state,
                ElementState::Value(DfdlValue::String("hi".into()))
            );
        }
    }


    /// Verifies wave PU8 delimiter entity validation, escape schemes, nil representations,
    /// `xs:hexBinary` framing errors, and Unicode `ignoreCase` nil equality.
    ///
    /// # Scenarios Covered
    /// - **Single-Decode Escape Block Properties (`P1-26`)**:
    ///   - Resolves `"{"`, `"}"`, and `"%%SP;"` through `PropertyStore` and verifies `"%%SP;"`
    ///     decodes once to `"%SP;"` rather than a literal space `' '`.
    /// - **Single-Character `EscapeCharacter` Scope (`P1-27`)**:
    ///   - Configures `escapeCharacter = "/"` and `extraEscapedCharacters = [':']` on an element
    ///     inside an infix `"::"`-separated sequence; verifies `"a/:::b"` yields `"a:"` and `"b"`.
    /// - **Trailing `escapeEscapeCharacter` in `EscapeBlock` (`P1-28`)**:
    ///   - Verifies `"[abc,%%]"` with `[` / `]` delimiters and `escapeEscapeCharacter = "%"`
    ///     parses to `"abc,%"`.
    /// - **Entity Validation SDEs (`P1-33`, `P2-18`)**:
    ///   - Rejects dynamic `"%ES;"` on `separator` via `validate_dfdl_property_entities_evaluated`.
    ///   - Allows raw-byte `"%#r41;"` on `textStringPadCharacter` but rejects it on `escapeCharacter`.
    /// - **CRLF Atomicity, Prefix Matching, and CP1252 Entities (`P2-12`, `P2-13`, `P2-14`)**:
    ///   - Confirms `"%NL;%LF;"` does not match `"\r\n"` because `%NL;` consumes `"\r\n"` atomically.
    ///   - Confirms `delim_starts_with_char` matches `"%#x23;foo"` against `'#'` under UTF-8.
    ///   - Confirms `%#x80;` (Unicode `U+0080`) fails to match raw CP1252 byte `0x80` (`'€'`).
    /// - **Raw-Byte & Binary-Inherited String Nils (`P0-14`, `P0-15`, `P1-30`)**:
    ///   - Matches `%#rFF;` `nilValue` on strict UTF-8 (`encodingErrorPolicy="error"`).
    ///   - Matches `"NIL  "` against `nilValue="NIL"` on a 5-byte `xs:string` with
    ///     `representation="binary"` and `TextTrimKind::PadChar`.
    ///   - Verifies `literal_character_repeat_count_core` returns `2` for 4-byte UTF-16BE `"X"` and
    ///     4-byte UTF-8 `"é"`.
    /// - **Complex `%ES;` Nil Padding Guard (`P1-31`)**:
    ///   - Verifies a nillable delimited complex element with `nilValue="%ES;"` and space padding
    ///     does not treat `"   "` as `Nil`.
    /// - **`xs:hexBinary` Framing & SDEs (`P1-32`, `P2-19`)**:
    ///   - Confirms implicit `xs:hexBinary` ignores inherited `representation="text"` and
    ///     `lengthUnits="bits"`, reading `facets.length = 2` bytes (`[0xDE, 0xAD]`).
    ///   - Confirms `DFDLErrorKind::SchemaDefinition` when implicit `xs:hexBinary` lacks
    ///     `facets.length` or explicit `xs:hexBinary` specifies `lengthUnits="characters"`.
    /// - **Unicode Case-Insensitive Logical Nil Comparison (`P2-17`)**:
    ///   - Verifies `dfdl_values_logically_equal` treats `"ü"` and `"Ü"` as equal when
    ///     `ignore_case = true`.
    ///
    /// # Preconditions and Units
    /// - Character-entity and delimiter helpers (`match_dfdl_string_literal`,
    ///   `delim_starts_with_char`, `match_single_delim_tokens_on`) operate on decoded Unicode
    ///   scalar values or `EncodingKind`-specific byte streams (`UTF-8`, `CP1252`, `ASCII`).
    /// - `literal_character_repeat_count_core` computes integer repetition counts as
    ///   `byte_length / encoded_char_bytes` (`4 / 2 = 2` for both UTF-16BE `'X'` and UTF-8 `'é'`).
    /// - `xs:hexBinary` lengths are always measured in **bytes** (`LengthUnits::Characters` is a
    ///   `SchemaDefinition` error).
    ///
    /// # Returns and Failure Modes
    /// - Unit test returns `()` on success and panics via assertions if any expectation fails.
    /// - Expected error paths explicitly assert `is_err()` for invalid entities (`"%ES;"`,
    ///   `"%#r41;"` on `escapeCharacter`), CP1252 `0x80` mismatch, and `DFDLErrorKind::SchemaDefinition`
    ///   on malformed `xs:hexBinary` properties.
    ///
    /// # Wire Diagrams (Selected Cases)
    /// ```text
    /// EscapeCharacter single-char scope ("a/:::b" with ec='/', sep="::"):
    ///   'a'   '/'   ':'     "::"            'b'
    ///   val   esc   lit ':' infix separator val
    ///   --> a = "a:", b = "b"
    ///
    /// EscapeBlock trailing eec ("[abc,%%]" with bs='[', be=']', eec='%'):
    ///   '['    "abc,"   "%%"      ']'
    ///   start  content  lit '%'   end
    ///   --> s = "abc,%"
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — Character entities (`%#x23;`, `%#x80;`).
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Character class entities (`%NL;`, `%LF;`, `%SP;`, `%ES;`).
    /// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — Raw byte entities (`%#r41;`, `%#rFF;`).
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Encodings (`UTF-8`, `UTF-16BE`, `CP1252`, `ASCII`) and `encodingErrorPolicy`.
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters and dynamic `%ES;` prohibition.
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — `escapeCharacter` and `escapeBlock` schemes.
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) — Nil values (`%ES;`, `logicalValue`, `literalCharacter`).
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Opaque `xs:hexBinary` length and representation rules.
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Infix sequence separators.
    #[test]
    fn test_wave_pu8_delimiters_escapes_nils_and_hexbinary() {
        // Encoding variants (`Utf8`, `Utf16Be`, `Cp1252`, `Ascii`) tested in delimiter/nil paths.
        use dfdl_core::encoding::EncodingKind;
        // Infoset node states (`Value` vs `Nil`) asserted after parsing.
        use dfdl_core::infoset::ElementState;
        // Constant property wrapper (`DfdlProp::Constant`) for delimiters, lengths, and nil values.
        use dfdl_core::schema::types::DfdlProp;

        // P1-26 & P1-27 & P1-28: literal "{", "%%SP;" single-decode, single-char escape, trailing eec.
        // Arrange: configure an escapeBlock scheme in `PropertyStore` and resolve properties.
        let mut ps_blk = dfdl_hir::properties::PropertyStore::new();
        // Set `escapeKind="escapeBlock"` with `{` / `}` block delimiters and `"%%SP;"` escape char.
        ps_blk.set_property("escapeKind", "escapeBlock").unwrap();
        ps_blk.set_property("escapeBlockStart", "{").unwrap();
        ps_blk.set_property("escapeBlockEnd", "}").unwrap();
        // `"%%SP;"` consists of escaped percent `%%` followed by literal `SP;`.
        ps_blk.set_property("escapeEscapeCharacter", "%%SP;").unwrap();
        // Resolve raw property strings into typed `ResolvedProperties` (with no parent scope).
        let resolved_blk = ps_blk.to_resolved_properties(None).unwrap();
            // Inspect the compiled `CompiledEscapeScheme` produced by property resolution.
            let es_blk = resolved_blk.escape_scheme.as_ref().unwrap();
            // Assert: literal braces are preserved verbatim.
            assert_eq!(es_blk.escape_block_start.as_deref(), Some("{"));
            assert_eq!(es_blk.escape_block_end.as_deref(), Some("}"));
            // `%` + `SP;` decodes once in resolve to `%SP;` (literal `%%` + `SP;`, NOT space `' '`).
            assert_eq!(es_blk.escape_escape_character.as_deref(), Some("%SP;"));

            // P1-27: escapeCharacter escapes only 1 char even when separator is "::".
            // Arrange: element `a` uses `escapeCharacter = "/"` and `extraEscapedCharacters = [':']`
            // inside an infix sequence separated by `"::"`.
            let mut sb_ec = SchemaBuilder::new();
            // Element `a`: delimited `xs:string` with `EscapeKind::EscapeCharacter`.
            let ec_a = sb_ec
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        // First sequence child `a` (`xs:string`).
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Cardinality 1..1, non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Delimited text parsed up to enclosing sequence's `"::"` separator.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            dfdl_core::schema::common::CompiledEscapeScheme {
                                // EscapeCharacter scheme escapes the single following character.
                                escape_kind: dfdl_core::schema::types::EscapeKind::EscapeCharacter,
                                // `/` acts as the single-character escape prefix.
                                escape_character: Some("/".into()),
                                // `/` also escapes itself (`//` -> literal `/`).
                                escape_escape_character: Some("/".into()),
                                // `:` is explicitly escaped so `/:` produces literal `:`.
                                extra_escaped_characters: vec![':'],
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Element `b`: plain delimited `xs:string` following the `"::"` separator.
            let ec_b = sb_ec
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        // Local element `b` (1..1, non-nillable).
                        name: QName::local("b"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Exactly one occurrence following `"::"`.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Delimited text with no escape scheme on `b`.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence `[a, b]` with 2-character infix separator `"::"`.
            let ec_sq = sb_ec
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        // Sequence children `[a, b]` separated by `"::"`.
                        members: vec![ec_a, ec_b],
                    }),
                    ResolvedProperties {
                        // Two-colon separator distinguishes `"::"` from escaped single `':'`.
                        separator_prop: Some(DfdlProp::Constant("::".into())),
                        // `Infix` places `"::"` strictly between `a` and `b`.
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Root element `r` hosting sequence `sq`.
            let ec_rt = sb_ec
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        // Root element `r` wrapping `sq`.
                        name: QName::local("r"),
                        type_ir: CompiledType::Complex(ec_sq),
                        // Single root occurrence; non-nillable.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Register root `r` and compile the semantic schema.
            sb_ec.set_root(ec_rt);
            let sch_ec = sb_ec.build_semantic().unwrap();
            // Act: in `b"a/:::b"`, `/` escapes only the first `:` (yielding literal `:` in `a`),
            // leaving the remaining `"::"` unescaped to act as the infix sequence separator.
            let mut r_ec = BitReader::new(
                // 6-byte wire stream: `a` + `/:` (escaped `:`) + `::` (separator) + `b`.
                SliceByteSource::new(b"a/:::b"),
                // MSB-first bit order / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_ec = ParserEngine::new(&sch_ec, &mut r_ec).parse_document().unwrap();
            // Assert: `a` = `"a:"`, `b` = `"b"`.
            let ch_ec = &doc_ec.root.as_ref().unwrap().children;
            // Destructure child 0 (`a`) and child 1 (`b`) from the root infoset element.
            let dfdl_core::infoset::InfosetNode::Element(n0) = &ch_ec[0];
            let dfdl_core::infoset::InfosetNode::Element(n1) = &ch_ec[1];
            // Verify unescaped value of `a` includes single `:` and `b` holds `"b"`.
            assert_eq!(n0.state, ElementState::Value(DfdlValue::String("a:".into())));
            assert_eq!(n1.state, ElementState::Value(DfdlValue::String("b".into())));

            // P1-28: EscapeBlock trailing escapeEscapeCharacter `[abc,%%]` parses as `"abc,%"`.
            // Arrange: bracketed escape block where `%` escapes both `%` and `]`.
            let mut sb_eb = SchemaBuilder::new();
            // Delimited `xs:string` element `s` wrapped in `[` ... `]` escape block.
            let eb_el = sb_eb
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        // Scalar string `s` (1..1, non-nillable).
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required single element occurrence.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        escape_scheme: Some(alloc::boxed::Box::new(
                            dfdl_core::schema::common::CompiledEscapeScheme {
                                // `EscapeBlock` delimited by `[` and `]`.
                                escape_kind: dfdl_core::schema::types::EscapeKind::EscapeBlock,
                                // Asymmetric bracket delimiters `[` (start) and `]` (end).
                                escape_block_start: Some("[".into()),
                                escape_block_end: Some("]".into()),
                                // `%` escapes `%` (`%%` -> `%`) and `]` (`%]` -> `]`).
                                escape_escape_character: Some("%".into()),
                                // Unparser wraps in `[`...`]` only when delimiters/escape chars appear.
                                generate_escape_block:
                                    dfdl_core::schema::types::GenerateEscapeBlock::WhenNeeded,
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `s` and compile semantic schema.
            sb_eb.set_root(eb_el);
            let sch_eb = sb_eb.build_semantic().unwrap();
            // Act & Assert: `%%` immediately before `]` decodes to literal `'%'` and does NOT
            // escape the closing `']'`.
            let mut r_eb = BitReader::new(
                // 8-byte wire slice: `[abc,%%]`.
                SliceByteSource::new(b"[abc,%%]"),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the bracketed escape block and inspect the unescaped string value.
            let doc_eb = ParserEngine::new(&sch_eb, &mut r_eb).parse_document().unwrap();
            // Assert: unescaped logical value equals `"abc,%"`.
            assert_eq!(
                doc_eb.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("abc,%".into()))
            );

            // P1-33 & P2-18: Dynamic separator %ES; rejected as SDE; %#r41; rejected in padChar.
            // Evaluated delimiter expressions cannot resolve to empty string (%ES;).
            assert!(
                dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
                    // Property name `"separator"` rejects evaluated `"%ES;"` per DFDL §12.2.
                    "separator",
                    "%ES;"
                )
                .is_err()
            );
            // Raw byte entities (%#rNN;) are permitted in pad characters (`textStringPadCharacter`)
            // per DFDL §6.3.3 / §13.4, but forbidden in `escapeCharacter`.
            assert!(dfdl_core::expr::properties::entities::validate_dfdl_property_entities(
                // Byte `0x41` ('A') is a valid single-byte pad character specification.
                "textStringPadCharacter",
                "%#r41;"
            )
            .is_ok());
            // `escapeCharacter` requires a character (or non-raw-byte character entity), not `%#r41;`.
            assert!(dfdl_core::expr::properties::entities::validate_dfdl_property_entities(
                // `%#r41;` is rejected for `escapeCharacter` because raw bytes are disallowed there.
                "escapeCharacter",
                "%#r41;"
            )
            .is_err());

            // P2-12 & P2-13 & P2-14: CRLF atomicity, CP1252 CharRef 0x80, delim_starts_with_char.
            // `%NL;` matches `"\r\n"` as a single atomic newline, leaving nothing for `%LF;`.
            assert!(!crate::delimiters::match_dfdl_string_literal(
                // Compound delimiter `"%NL;%LF;"` against 2-byte `"\r\n"` (`case_insensitive = false`).
                "%NL;%LF;", "\r\n", false
            ));
            // Verify entity-prefixed delimiter `"%#x23;foo"` reports starting character `'#'` (0x23).
            assert!(crate::delimiters::delim_starts_with_char(
                // DFDL character entity `%#x23;` decodes to `'#'`, matching expected first char.
                "%#x23;foo",
                // Expected leading character `'#'` (U+0023), exact case (`false`), UTF-8 encoding.
                '#',
                false,
                &EncodingKind::Utf8
            ));
            // In CP1252, byte `0x80` decodes to Euro sign U+20AC, NOT Unicode control U+0080 (`%#x80;`).
            let mut cp_reader = BitReader::new(
                // Single CP1252 byte `0x80` (`'€'`).
                SliceByteSource::new(&[0x80]),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Tokenize `"%#x80;"` into compiled delimiter tokens and attempt CP1252 match.
            let cp_toks = dfdl_hir::ir::parse_single_delim_tokens("%#x80;").unwrap();
            // Must fail because CP1252 `0x80` maps to U+20AC ('€'), not code point U+0080.
            assert!(
                ParserEngine::match_single_delim_tokens_on(
                    // Reader positioned at `0x80` with CP1252 decoder and case-sensitive matching.
                    &mut cp_reader,
                    &EncodingKind::Cp1252,
                    &cp_toks,
                    false
                )
                .is_err()
            );

            // P0-14: Raw-byte %#rFF; nilValue succeeds on UTF-8 encodingErrorPolicy="error".
            // Arrange: 1-byte UTF-8 element with strict encoding errors; byte 0xFF is invalid UTF-8
            // as text, so nil matching must compare the raw-byte entity at the byte level.
            let mut sb_rn = SchemaBuilder::new();
            // Nillable explicit 1-byte UTF-8 string `n` with `encoding_error_policy_error = true`.
            let rn_el = sb_rn
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        // Nillable string element `n` (1..1).
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required single scalar occurrence.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // UTF-8 encoding with strict error checking (`encodingErrorPolicy="error"`).
                        encoding: EncodingKind::Utf8,
                        // Strict UTF-8 error policy would reject 0xFF if decoded as text.
                        encoding_error_policy_error: true,
                        length_kind: LengthKind::Explicit,
                        // Explicit 1-byte bounded width (`0xFF` is a lone invalid UTF-8 lead byte).
                        length_units: LengthUnits::Bytes,
                        length_prop: Some(DfdlProp::Constant(1)),
                        // LiteralValue nil matching compares raw-byte entities before text decode.
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // Raw byte entity `%#rFF;` matches byte `0xFF` directly before UTF-8 decode.
                        nil_value_prop: Some("%#rFF;".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile schema for raw-byte nil check.
            sb_rn.set_root(rn_el);
            let sch_rn = sb_rn.build_semantic().unwrap();
            // Act & Assert: 0xFF matches `%#rFF;` and produces `ElementState::Nil`.
            let mut r_rn = BitReader::new(
                // Single raw byte `0xFF` (invalid UTF-8).
                SliceByteSource::new(&[0xFF]),
                // MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the 1-byte stream and verify `ElementState::Nil` without encoding error.
            let doc_rn = ParserEngine::new(&sch_rn, &mut r_rn).parse_document().unwrap();
            // Confirm nil recognition succeeded without raising a UTF-8 decoding error.
            assert_eq!(doc_rn.root.as_ref().unwrap().state, ElementState::Nil);

            // P0-15 & P1-30: xs:string nil inheriting representation="binary" + UTF-16 implicit int literalCharacter = 4 bytes.
            // Arrange: `xs:string` still uses text/character semantics for literal nil trimming
            // even when inheriting `representation="binary"` from an ancestor scope.
            let mut sb_nr = SchemaBuilder::new();
            // Nillable 5-byte ASCII `xs:string` inheriting `Representation::Binary` and `PadChar`.
            let nr_el = sb_nr
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Inherited `Binary` representation does not disable string nil trimming.
                        representation: Representation::Binary,
                        // ASCII 1-byte-per-character encoding for `"NIL  "`.
                        encoding: EncodingKind::Ascii,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        // 5-byte explicit field holds 3-byte `"NIL"` + 2 trailing pad spaces.
                        length_prop: Some(DfdlProp::Constant(5)),
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        nil_value_prop: Some("NIL".into()),
                        // PadChar `' '` trimming strips trailing spaces before comparing `"NIL"`.
                        text_trim_kind: dfdl_core::schema::types::TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register root `s` and compile schema.
            sb_nr.set_root(nr_el);
            let sch_nr = sb_nr.build_semantic().unwrap();
            // Act & Assert: trailing pad spaces are trimmed from `b"NIL  "`, matching `"NIL"`.
            let mut r_nr = BitReader::new(
                // 5-byte ASCII input: `"NIL"` padded with 2 spaces.
                SliceByteSource::new(b"NIL  "),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_nr = ParserEngine::new(&sch_nr, &mut r_nr).parse_document().unwrap();
            // Assert: trimmed `"NIL"` matches `nilValue="NIL"` -> `ElementState::Nil`.
            assert_eq!(doc_nr.root.as_ref().unwrap().state, ElementState::Nil);

    // Assert: for 4-byte implicit binary int with UTF-16BE encoding, `'X'` takes 2 bytes per
    // character so `literalCharacter` repeats 4 / 2 = 2 times.
    assert_eq!(
        dfdl_core::kernel::shared::coercion::literal_character_repeat_count_core(
            // No explicit `length` property (`None`).
            None,
            Representation::Binary,
            LengthKind::Implicit,
            LengthUnits::Bytes,
            // No `facets.length` (`None`); implicit binary width is 4 bytes (`Some(4)`).
            None,
            Some(4),
            &EncodingKind::Utf16Be,
            // Single BMP code unit (`2` bytes in UTF-16BE).
            "X"
        ),
        2
    );
            // Assert: for 4-byte explicit UTF-8 text, `'é'` takes 2 bytes so `literalCharacter`
            // repeats 4 / 2 = 2 times.
            assert_eq!(
                dfdl_core::kernel::shared::coercion::literal_character_repeat_count_core(
                    // Explicit length = 4 bytes (`Some(4)`), no facet or binary-width override.
                    Some(4),
                    Representation::Text,
                    LengthKind::Explicit,
                    LengthUnits::Bytes,
                    None,
                    None,
                    &EncodingKind::Utf8,
                    // U+00E9 encodes as 2 bytes (`0xC3 0xA9`) in UTF-8.
                    "é"
                ),
                2
            );

            // P1-31: complex %ES; nil rejects padded spaces; implicit binary int rejects 1-byte nil.
            // Arrange: delimited nillable complex element with `nilValue="%ES;"` and `PadChar=' '`.
            // Space trimming does not collapse `"   "` into `%ES;` for a complex element's nil check.
            let mut sb_cx = SchemaBuilder::new();
            // Inner delimited string child `s` of complex element `c`.
            let cx_child = sb_cx
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        // Simple delimited string child `s` (1..1, non-nillable).
                        name: QName::local("s"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Delimited text consumes remaining `"   "` if parent `c` is non-nil.
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence `sq` containing child `s`.
            let cx_seq = sb_cx
                .add_term(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence {
                        // Single child `s` inside complex element `c`.
                        members: vec![cx_child],
                    }),
                )
                .unwrap();
            // Nillable complex element `c` with `nilValue="%ES;"` and `PadChar=' '`.
            let cx_el = sb_cx
                .add_term_with_props(
                    QName::local("c"),
                    TermKind::Element(CompiledElement {
                        // Complex element `c` wrapping `sq` (1..1, nillable).
                        name: QName::local("c"),
                        type_ir: CompiledType::Complex(cx_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // `%ES;` matches only zero-length input, not whitespace-padded `"   "`.
                        nil_value_prop: Some("%ES;".into()),
                        // Pad trimming does not strip `"   "` before complex `%ES;` nil testing.
                        text_trim_kind: dfdl_core::schema::types::TextTrimKind::PadChar,
                        text_pad_char: " ".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Register complex root `c` and compile schema.
            sb_cx.set_root(cx_el);
            let sch_cx = sb_cx.build_semantic().unwrap();
            // Act & Assert: `"   "` is parsed as non-nil complex content, not `ElementState::Nil`.
            let mut r_cx = BitReader::new(
                // 3-byte all-spaces payload (`"   "`).
                SliceByteSource::new(b"   "),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse the 3-space stream; complex element falls through to its child sequence `sq`.
            let doc_cx = ParserEngine::new(&sch_cx, &mut r_cx).parse_document().unwrap();
            // Assert: complex element state is NOT `ElementState::Nil`.
            assert_ne!(doc_cx.root.as_ref().unwrap().state, ElementState::Nil);

            // P1-32 & P2-19: xs:hexBinary implicit ignores inherited text + lengthUnits="bits",
            // and missing facets / lengthUnits="characters" return SDE.
            // Per DFDL §13.15, `xs:hexBinary` is always opaque binary bytes: `facets.length = 2`
            // reads 2 bytes (`[0xDE, 0xAD]`) even when inherited `representation=Text` / `Bits`.
            let schema = dummy_schema();
            // Configure properties simulating inherited `Text` + `Bits` on implicit `xs:hexBinary`.
            let mut hb_imp_props = ResolvedProperties {
                // Inherited text representation is overridden by `xs:hexBinary` opaque binary rules.
                representation: Representation::Text,
                length_kind: LengthKind::Implicit,
                // Inherited `Bits` lengthUnits is likewise ignored for implicit `xs:hexBinary`.
                length_units: LengthUnits::Bits,
                ..Default::default()
            };
            // Implicit `xs:hexBinary` derives its exact byte count from XSD `length` facet (2 bytes).
            hb_imp_props.facets.length = Some(2);
            let mut r_hb = BitReader::new(
                // 2-byte binary payload `[0xDE, 0xAD]` (16 bits).
                SliceByteSource::new(&[0xDE, 0xAD]),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse via `parse_simple_value_with_content_start` and extract the `DfdlValue`.
            let v_hb = ParserEngine::new(&schema, &mut r_hb)
                .parse_simple_value_with_content_start(
                    // Target simple type `HexBinary` with diagnostic label `"hb"`.
                    DfdlSimpleType::HexBinary,
                    Some("hb"),
                    &hb_imp_props,
                    // Empty infoset builder context (no prior sibling references needed).
                    &InfosetBuilder::new(),
                )
                .unwrap()
                .0;
            // Verify raw byte vector `[0xDE, 0xAD]` was read as 2 bytes (16 bits), not 2 bits.
            assert_eq!(v_hb, DfdlValue::HexBinary(vec![0xDE, 0xAD]));

            // Assert: `lengthKind="implicit"` on `xs:hexBinary` without an XSD `length` facet is a
            // Schema Definition Error.
            let hb_no_facet = ResolvedProperties {
                // Binary representation + `Implicit` length without `facets.length` -> SDE.
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            };
            let mut r_hbe = BitReader::new(
                // Single probe byte `[0xAA]` (SDE triggers before/during length resolution).
                SliceByteSource::new(&[0xAA]),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Missing `facets.length` must fail with `DFDLErrorKind::SchemaDefinition`.
            assert_eq!(
                ParserEngine::new(&schema, &mut r_hbe)
                    .parse_binary_value(DfdlSimpleType::HexBinary, &hb_no_facet, None)
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
            // Assert: `lengthUnits="characters"` is invalid for binary `xs:hexBinary` -> SDE.
            let hb_chars = ResolvedProperties {
                representation: Representation::Binary,
                // Explicit length 2 measured in `Characters` (invalid for binary hexBinary).
                length_kind: LengthKind::Explicit,
                // `Characters` is prohibited for opaque `xs:hexBinary` under DFDL §13.15.
                length_units: LengthUnits::Characters,
                // Explicit length expression evaluates to 2 characters (invalid unit).
                length_prop: Some(DfdlProp::Constant(2)),
                ..Default::default()
            };
            let mut r_hbc = BitReader::new(
                // 2-byte dummy buffer `[0xAA, 0xBB]` for explicit-length binary parse check.
                SliceByteSource::new(&[0xAA, 0xBB]),
                // Standard MSB-first / big-endian framing.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Explicit `length_units = Characters` on `HexBinary` must return `SchemaDefinition`.
            assert_eq!(
                ParserEngine::new(&schema, &mut r_hbc)
                    .parse_binary_value(DfdlSimpleType::HexBinary, &hb_chars, Some(2))
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );

            // P2-17: Unicode ignoreCase in logicalValue nil comparison.
            // Assert: `dfdl_values_logically_equal` performs full Unicode case folding ("ü" == "Ü").
            assert!(crate::element::dfdl_values_logically_equal(
                // Lowercase U+00FC `"ü"` compared against uppercase U+00DC `"Ü"`.
                &DfdlValue::String("ü".into()),
                &DfdlValue::String("Ü".into()),
                DfdlSimpleType::String,
                // `ignore_case = true` enables case-insensitive logicalValue nil matching.
                true
            ));
    }
