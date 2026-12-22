//! Scalar parsing, framing, delimiter, and binary-encoding regression tests.
//!
//! This module exercises internal scalar parsing helpers and full-document
//! `ParserEngine` / `UnparserEngine` round-trips for edge cases that are awkward
//! to isolate in high-level schema fixtures alone. Specifically, it covers:
//!
//! - **Delimiter tokenization & rollback**: invalid entity references (`%#xGGGG;`),
//!   multi-byte UTF-8 character reference mismatches, out-of-range Unicode scalar
//!   values, and `\r` followed by non-`\n` checkpoint rollback for `NL`, `WSP*`,
//!   and `WSP+`.
//! - **Binary & text scalar edge cases**: two's-complement `sign_extend` bounds,
//!   binary calendar `BinarySeconds` framing constraints, strict `i64` parsing with
//!   pad trimming, calendar timezone rejection (`-00:00`), custom boolean
//!   representations, non-decimal `textStandardBase`, `xs:float` overflow, trailing
//!   decimal points, and the ASCII integer fast path.
//! - **Framing, alignment & bit-order transitions**: sub-byte binary prefix lengths
//!   followed by Mandatory Text Alignment (`MTA`), `leastSignificantBitFirst`
//!   sequences with `leadingSkip`, 12-bit UTF-8 replacement bounds, and 7-bit packed
//!   sub-byte `nilValue` trailing unused bits.
//! - **Scope, backtracking & occurrence policies**: delimiter suspension inside
//!   explicit-length complex containers, `dfdl:inputValueCalc` backtracking across
//!   choices, `emptyValueDelimiterPolicy`, `emptyElementParsePolicy="treatAsAbsent"`,
//!   `separatorSuppressionPolicy="never"`, `occursCountKind="stopValue"` assert
//!   bypass, nested `prefixLengthType`, non-integer dynamic `dfdl:length` SDEs,
//!   infix separator scoping in single-member sequences, and EOF lookahead.
//!
//! # Architecture & Test Strategy
//!
//! Because `dfdl-core` compiles DFDL schemas into a typed intermediate
//! representation (`SchemaBuilder` → `CompiledElement` / `CompiledSequence` /
//! `CompiledChoice` with `ResolvedProperties`), many subtle framing and scalar
//! interactions can be tested directly without XML schema parser overhead by
//! constructing minimal IR trees and driving `ParserEngine`, `UnparserEngine`,
//! `BitReader`, and `BitWriter` over in-memory `SliceByteSource` and
//! `VecByteSink` buffers.
//!
//! # Test Matrix Summary
//!
//! ```text
//! Test Function                                  | Core Subsystems Covered
//! -----------------------------------------------+-----------------------------------------
//! test_parser_edge_cases_and_delimiters_extended | Delimiter entities, sign_extend, CharRef,
//!                                                | NL/WSP rollback, BinarySeconds, i64/Date
//! test_wave_pu4a_scalars_booleans_and_hexbinary  | Booleans, base-16, float, hexBinary,
//!                                                | MTA, LSBF skip, bit limits, Packed7Bit,
//!                                                | IVC backtrack, EVDP, stopValue, nested PL
//! test_ascii_integer_fast_path_semantics_and_... | Signed/unsigned fast-path bounds & ZERO
//! ```
//!
//! # DFDL Framing & Scalar Invariants Verified
//!
//! 1. **Delimiter Stack Scoping (`P0-8`, `P2-9`)**: Delimited children inside an
//!    explicit-length complex box suspend outer sequence separators so embedded
//!    delimiters are consumed as data, whereas a 1-member infix-separated sequence
//!    keeps its own separator in scope for its sole scalar member.
//! 2. **Bit-Order & Alignment Transitions (`P0-6`, `P1-3`, `P1-10`)**: At a byte
//!    boundary, a sequence's `bitOrder` takes effect before `leadingSkip` is
//!    applied; sub-byte binary prefixes precede Mandatory Text Alignment (`MTA`)
//!    on text elements; and fixed-width 7-bit nil matching skips trailing
//!    unused padding bits up to the explicit container boundary.
//! 3. **Point-of-Uncertainty Backtracking (`P0-9`)**: Recoverable runtime errors
//!    (bad `xs:int` cast, `fn:error()`) in `dfdl:inputValueCalc` inside an
//!    undiscriminated `<xs:choice>` roll back both bitstream position and
//!    partial infoset children before trying the fallback branch.
//! 4. **Empty, Nil & Default Precedence (`P0-10`, `P1-18`, `P2-5`)**: Nil literal
//!    matching (`%ES;` or multi-byte UTF-8 under `endOfParent`) runs before
//!    `emptyElementParsePolicy="treatAsAbsent"`, while `emptyValueDelimiterPolicy`
//!    governs delimiter validity on empty defaulted elements.
//! 5. **Radix, Zero & Fast-Path Rules (`P1-27`, `P2-13`, ASCII fast path)**:
//!    Non-decimal `textStandardBase` excludes `xs:float` (SDE) and suppresses
//!    `textStandardZeroRep`, `"-0"` normalizes to `0` on unsigned integers, and
//!    `textStandardZeroRep` bypasses the ASCII integer fast path cleanly.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Element Defaults, Nil, and Empty Policies)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, and Bit Order)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (LengthKind and Framing Modes)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representation)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text Calendar Representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Representation)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Opaque / HexBinary Representation)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (Nillable Elements and Literal Nil Values)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separator Suppression Policy)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups and Backtracking)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (OccursCountKind and StopValue)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values / `dfdl:inputValueCalc`)

// Relax production-crate strictness lints for concise test setup, assertions,
// and direct indexing into parsed infoset child slices.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Import parent parser test helpers (dummy_schema, parse_strict_int_i64, etc.),
// encoding definitions, and alloc Box for no_std test compatibility.
use super::super::*;
use dfdl_core::encoding::EncodingKind;
#[allow(unused_imports)]
use alloc::boxed::Box;

    /// Verifies foundational edge cases across delimiter tokenization, binary sign
    /// extension, calendar trimming, strict integer boundary parsing, and binary
    /// calendar framing constraints.
    ///
    /// # Scenarios Covered
    ///
    /// 1. Malformed hex numeric character entities and unknown DFDL named entities.
    /// 2. `sign_extend` across 1-bit, 8-bit, and 64-bit two's-complement boundaries.
    /// 3. `DelimToken::CharRef` multi-byte UTF-8 partial-match failures and out-of-range
    ///    Unicode scalar values (`0x11_0000`).
    /// 4. `NL`, `WSPStar`, and `WSPPlus` matching lone `\r` by rolling back the
    ///    peeked non-`\n` byte (`'X'`).
    /// 5. `BinaryCalendarRep::BinarySeconds` rejecting `LengthKind::Delimited` and
    ///    parsing a 4-byte `LengthKind::Explicit` epoch timestamp.
    /// 6. `parse_strict_int_i64` handling `i64::MIN` and `TextTrimKind::{Both, Head, Tail}`.
    /// 7. `parse_calendar_from_text` pad trimming and strict rejection of `-00:00`.
    ///
    /// # Boundary & Rollback Invariants
    ///
    /// - `sign_extend(val, width)`: `width == 1` preserves `0`/`1`, `width == 8`
    ///   maps `0x80` → `-128` and `0x7F` → `127`, and `width == 64` passes through
    ///   `i64::MIN` / `i64::MAX` without undefined shift overflow.
    /// - `NL` / `WSPStar` / `WSPPlus` on `b"\rX"`: after matching `\r`, peeking
    ///   `'X' != '\n'` triggers checkpoint rollback so `'X'` remains available to
    ///   the next parser term.
    /// - `BinarySeconds`: requires `LengthKind::Explicit` with 4 bytes; `Delimited`
    ///   is rejected even when an in-scope `;` delimiter is present.
    /// - `parse_calendar_from_text`: trims pad chars according to `TextTrimKind`
    ///   before ISO parsing and rejects `-00:00` under `CalendarCheckPolicy::Strict`.
    ///
    /// # Helper Function Contracts
    ///
    /// - `parse_single_delim_tokens(expr)`: parses a single DFDL delimiter pattern
    ///   containing `%#x...;` hex entities, `%#...;` decimal entities, or `%NAME;`
    ///   mnemonic entities into `Vec<DelimToken>`.
    /// - `sign_extend(raw, bit_width)`: converts an unsigned `u64` bit pattern of
    ///   width `1..=64` into a signed `i64` using two's-complement extension.
    /// - `ParserEngine::match_single_delim_tokens_with_case`: consumes a token
    ///   sequence at the current `BitReader` offset, rolling back on partial
    ///   lookahead mismatch (such as `\r` followed by `'X'`).
    /// - `ParserEngine::parse_binary_value`: parses binary simple types including
    ///   `BinaryCalendarRep::BinarySeconds` under `LengthKind::Explicit`.
    /// - `parse_strict_int_i64`: trims pad chars according to `TextTrimKind` and
    ///   parses strict decimal integers across the full `i64::MIN..=i64::MAX` range.
    /// - `parse_calendar_from_text`: trims pad chars and validates ISO-8601 calendar
    ///   lexemes under `CalendarCheckPolicy::Strict`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Character Entities and String Literals)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Two's-Complement Binary Integers)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text Calendar Parsing & Timezones)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Seconds)
    #[test]
    fn test_parser_edge_cases_and_delimiters_extended() {
        // Construct a minimal dummy schema for unit-level helper and engine checks.
        let schema = dummy_schema();

        // 1. Delimiter token parsing errors: invalid hex entity and unknown entity name.
        // DFDL 1.0 §6.3.1 requires hexadecimal character entities (%#x...;) to contain
        // valid hex digits and named entities (%NAME;) to resolve to known DFDL entities.
        // Invalid hex digit 'G' in %#xGGGG; must return a delimiter parse error.
        assert!(parse_single_delim_tokens("%#xGGGG;").is_err());
        // Unregistered DFDL mnemonic entity %nonExistentDfdlEntity; must also be rejected.
        assert!(parse_single_delim_tokens("%nonExistentDfdlEntity;").is_err());

        // 2. Binary sign extension edge cases (DFDL 1.0 §13.7.1).
        // Verify 1-bit edge behavior, 8-bit signed boundaries (-128..=127), and
        // full-width 64-bit minimum/maximum pass-through without shift overflow.
        // Note: 1-bit signed width preserves value 1 without sign-extending to -1.
        assert_eq!(sign_extend(1, 1), 1);
        // Zero bit at 1-bit width remains 0.
        assert_eq!(sign_extend(0, 1), 0);
        // Bit pattern 0x80 (0b1000_0000) at 8-bit width sign-extends to -128 (i8::MIN).
        assert_eq!(sign_extend(0x80, 8), -128);
        // Bit pattern 0x7F (0b0111_1111) at 8-bit width remains +127 (i8::MAX).
        assert_eq!(sign_extend(0x7F, 8), 127);
        // Full 64-bit MSB set (0x8000_0000_0000_0000) maps directly to i64::MIN.
        assert_eq!(sign_extend(0x8000_0000_0000_0000, 64), i64::MIN);
        // Full 64-bit positive maximum (0x7FFF_FFFF_FFFF_FFFF) maps directly to i64::MAX.
        assert_eq!(sign_extend(0x7FFF_FFFF_FFFF_FFFF, 64), i64::MAX);

        // 3. DelimToken::CharRef matching with multi-byte UTF-8 mismatch and invalid unicode.
        // Euro sign U+20AC encodes as [0xE2, 0x82, 0xAC]; matching against [0xE2, 0x00, 0x00]
        // must fail even though the leading byte 0xE2 matches.
        let euro_tok = DelimToken::CharRef(0x20AC); // Euro symbol: 0xE2 0x82 0xAC
        // Wire bytes share the 0xE2 lead byte of U+20AC but diverge at byte 1 (0x00 != 0x82).
        let mismatched_euro = [0xE2, 0x00, 0x00];
        // Wrap byte slice in an in-memory SliceByteSource.
        let src_meuro = SliceByteSource::new(&mismatched_euro);
        // Initialize MSBF/BE reader positioned at byte 0 of the malformed 3-byte sequence.
        let mut r_meuro = BitReader::new(src_meuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Construct ParserEngine over dummy schema for direct delimiter matcher invocation.
        let mut eng_meuro = ParserEngine::new(&schema, &mut r_meuro);
        // Matching against the 3-byte Euro token must fail on byte 1 (0x00 != 0x82).
        assert!(eng_meuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // DelimToken::CharRef with codepoint above Unicode maximum (0x11_0000).
        // char::from_u32 returns None above U+10FFFF; verify no panic occurs.
        let invalid_char_tok = DelimToken::CharRef(0x11_0000);
        // Valid ASCII bytes "AB" provide non-empty lookahead data for the delimiter matcher.
        let valid_bytes = [0x41, 0x42];
        // Wrap valid ASCII bytes so BitReader is not immediately at EOF.
        let src_inv = SliceByteSource::new(&valid_bytes);
        // Reader positioned on ASCII "AB" while attempting to match invalid codepoint.
        let mut r_inv = BitReader::new(src_inv, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Construct engine to verify graceful handling of invalid Unicode scalar value.
        let mut eng_inv = ParserEngine::new(&schema, &mut r_inv);
        // CharRef with invalid Unicode char falls through safely without panicking.
        let _ = eng_inv.match_single_delim_tokens_with_case(&[invalid_char_tok], false);

        // 4. DelimToken::NL, WSPStar, and WSPPlus CR not followed by LF.
        // When encountering '\r' followed by 'X', each token matcher peeks ahead for '\n'
        // and must roll back the reader checkpoint so 'X' remains unread.
        let cr_only_data = b"\rX";
        // Case 4a: DelimToken::NL on "\rX" consumes '\r' and rolls back 'X'.
        let src_cr = SliceByteSource::new(cr_only_data);
        // Position reader at byte 0 ('\r') of b"\rX".
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Bind ParserEngine to dummy schema and CR-only reader.
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        // NL matches standalone '\r' by rolling back the second byte 'X'.
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());

        // WSPStar consumes optional '\r' and restores position before 'X'.
        // Case 4b: DelimToken::WSPStar on "\rX" matches '\r' as whitespace and stops before 'X'.
        let src_wsp_cr = SliceByteSource::new(cr_only_data);
        // Fresh reader reset to byte 0 of b"\rX".
        let mut r_wsp_cr = BitReader::new(src_wsp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Fresh engine instance for WSPStar check.
        let mut eng_wsp_cr = ParserEngine::new(&schema, &mut r_wsp_cr);
        // 0-or-more whitespace matcher accepts the '\r' and leaves 'X' unconsumed.
        assert!(eng_wsp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());

        // WSPPlus requires at least one whitespace unit (satisfied by '\r') and rolls back 'X'.
        // Case 4c: DelimToken::WSPPlus on "\rX" succeeds on the single '\r' and rolls back 'X'.
        let src_wspp_cr = SliceByteSource::new(cr_only_data);
        // Fresh reader reset to byte 0 of b"\rX".
        let mut r_wspp_cr = BitReader::new(src_wspp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Fresh engine instance for WSPPlus check.
        let mut eng_wspp_cr = ParserEngine::new(&schema, &mut r_wspp_cr);
        // 1-or-more whitespace matcher succeeds on '\r' and rolls back 'X'.
        assert!(eng_wspp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 5. Binary seconds rejects Delimited and parses Explicit 4-byte (DFDL 1.0 §13.13).
        // Binary calendar representations require fixed explicit byte lengths (4 bytes for
        // binarySeconds) and are invalid under lengthKind="delimited".
        // Payload: 4-byte big-endian epoch offset (1s) followed by ';' delimiter and trailing 'A'.
        let bin_sec_data = [0x00, 0x00, 0x00, 0x01, b';', b'A'];
        // Wrap binary payload and trailing delimiter bytes in SliceByteSource.
        let src_bin_sec = SliceByteSource::new(&bin_sec_data);
        // Big-endian reader aligned at byte 0 of the 4-byte binarySeconds integer.
        let mut r_bin_sec = BitReader::new(src_bin_sec, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Construct ParserEngine over dummy schema to invoke parse_binary_value directly.
        let mut eng_bin_sec = ParserEngine::new(&schema, &mut r_bin_sec);
        // Push an in-scope ';' delimiter so Delimited mode would have a valid framing target
        // if binarySeconds allowed delimited parsing.
        eng_bin_sec.push_in_scope_delimiter(";".into(), false, EncodingKind::Utf8);
        // Configure binary calendar properties with BinarySeconds representation.
        let mut props_bin_sec = ResolvedProperties::default();
        // Set binary physical representation and BinarySeconds calendar encoding.
        props_bin_sec.representation = Representation::Binary;
        props_bin_sec.calendar_mut().binary_calendar_rep = dfdl_core::schema::types::BinaryCalendarRep::BinarySeconds;
        // Delimited lengthKind must fail before reading the 4-byte binarySeconds value.
        props_bin_sec.length_kind = LengthKind::Delimited;
        // Expect error because binary calendar types do not support delimited length scanning.
        assert!(eng_bin_sec.parse_binary_value(DfdlSimpleType::DateTime, &props_bin_sec, None).is_err());
        // Explicit 4-byte lengthKind parses the big-endian 1-second offset cleanly.
        props_bin_sec.length_kind = LengthKind::Explicit;
        // Read 4 bytes (32 bits) representing 1970-01-01T00:00:01Z (or epoch + 1s).
        let sec_val = eng_bin_sec.parse_binary_value(DfdlSimpleType::DateTime, &props_bin_sec, Some(4));
        // Confirm DateTime parsing succeeded for explicit 4-byte binarySeconds.
        assert!(sec_val.is_ok());

        // 6. Strict integer bounds with i64::MIN and padding (DFDL 1.0 §13.4).
        // Verify exact i64::MIN literal parsing, symmetric/head/tail pad trimming with '#',
        // and rejection when trimming strips the entire string down to empty.
        // Minimum signed 64-bit integer without pad trimming.
        assert_eq!(parse_strict_int_i64("-9223372036854775808", None, ".", ",", None, TextTrimKind::None), Some(i64::MIN));
        // Both-sides pad trimming strips leading and trailing '#' around "42".
        assert_eq!(parse_strict_int_i64("###42###", None, ".", ",", Some("#"), TextTrimKind::Both), Some(42));
        // Head-only pad trimming strips leading '#' before "42".
        assert_eq!(parse_strict_int_i64("###42", None, ".", ",", Some("#"), TextTrimKind::Head), Some(42));
        // Tail-only pad trimming strips trailing '#' after "42".
        assert_eq!(parse_strict_int_i64("42###", None, ".", ",", Some("#"), TextTrimKind::Tail), Some(42));
        // All-pad input "#####" trims to empty string and must return None.
        assert_eq!(parse_strict_int_i64("#####", None, ".", ",", Some("#"), TextTrimKind::Both), None);

        // 7. Calendar text trimming and prohibited timezone forms (DFDL 1.0 §13.11).
        // Verify Head/Tail/Both pad trimming on ISO date strings, failure when input is
        // solely pad characters, and strict rejection of the prohibited "-00:00" offset.
        // Symmetric '#' trimming around ISO-8601 date.
        assert!(parse_calendar_from_text("###2023-10-10###", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        // Leading '#' trimming on right-justified date field.
        assert!(parse_calendar_from_text("###2023-10-10", None, Some("#"), TextTrimKind::Head, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        // Trailing '#' trimming on left-justified date field.
        assert!(parse_calendar_from_text("2023-10-10###", None, Some("#"), TextTrimKind::Tail, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        // All-pad calendar text leaves no date payload and must return Err.
        assert!(parse_calendar_from_text("#####", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        // DFDL 1.0 §13.11 prohibits "-00:00" timezone representation under Strict calendar checks.
        assert!(parse_calendar_from_text("2023-10-10-00:00", None, None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
    }


    /// Regression test suite covering Wave PU4a, PU6, and PU7 scalar, boolean,
    /// `xs:hexBinary`, framing, alignment, bit-order, delimiter-scoping, and
    /// occurrence-policy semantics.
    ///
    /// # Scenarios Covered
    ///
    /// - **Text booleans (`P0-21`, `P2-14`, `P1-32a`)**: custom whitespace-separated
    ///   `textBooleanTrueRep` / `textBooleanFalseRep` lists with DFDL entity decoding,
    ///   rejection of un-decoded literal `%SP;T` or fallback `"true"`, and dynamic
    ///   XPath-evaluated boolean reps with right-justified `TextPadKind::PadChar`.
    /// - **Non-decimal bases & numeric edge cases (`P1-27`, `P2-13`, `P1-29`, `P1-30`)**:
    ///   `textStandardBase=16` passthrough for calendars, 39-digit (`> 38`) `xs:integer`
    ///   unparsing, `SchemaDefinition` error for `xs:float` under non-10 base,
    ///   `textStandardZeroRep` suppression when base != 10, `"-0"` acceptance for
    ///   unsigned integer types, `xs:float` exponent overflow, and trailing decimal point.
    /// - **`xs:hexBinary` framing (`P1-32b`, `P0-22`)**: delimited `lengthUnits="bits"`,
    ///   rejection of non-zero unused MSBF tail bits on sub-byte unparse, and
    ///   delimited `xs:hexBinary` with `minLength` facet.
    /// - **Bit-order & alignment framing (`P0-6`, `P1-3`, `P1-8`, `P1-10`)**:
    ///   sub-byte 4-bit binary prefix + Mandatory Text Alignment (`MTA`), sequence
    ///   `bitOrder="leastSignificantBitFirst"` applied prior to `leadingSkip`,
    ///   12-bit UTF-8 `encodingErrorPolicy="replace"` emitting `U+FFFD`, and
    ///   7-bit `Packed7Bit` `nilValue` skipping trailing `unused_bits`.
    /// - **Scoping, backtracking & occurrence policies (`P0-8`..`P0-10`, `P1-18`..`P1-23`, `P2-4`, `P2-5`, `P2-9`)**:
    ///   outer delimiter suspension inside explicit-length complex elements,
    ///   `dfdl:inputValueCalc` non-fatal error backtracking across `<xs:choice>`,
    ///   `emptyValueDelimiterPolicy` on defaulted vs non-defaulted empty elements,
    ///   `emptyElementParsePolicy="treatAsAbsent"` with nilled `%ES;`,
    ///   `separatorSuppressionPolicy="never"` trailing-separator failure at EOF,
    ///   `occursCountKind="stopValue"` assert skip on sentinel, nested
    ///   `prefixLengthType`, non-integer dynamic `dfdl:length` SDE, single-member
    ///   infix separator scoping (`Facets.tdml::scalarElementsExtra`), multi-byte
    ///   UTF-8 `nilValue` under `endOfParent`, and `BitReader` EOF lookahead.
    ///
    /// # Wire-Format Framing Diagrams
    ///
    /// Key sub-byte and delimiter-scoping layouts verified by this suite:
    ///
    /// ```text
    /// P0-6 (4-bit prefix + MTA):
    ///   Byte 0: [0010 | 0000]  -> top nibble = 2, 4-bit MTA skip to byte 1
    ///   Bytes 1..3: "hi"       -> 2-byte UTF-8 string
    ///
    /// P1-3 (LSBF sequence leadingSkip=4):
    ///   Byte 0 (0x50 = 0101_0000): LSBF bits 0..4 (0x0) skipped, bits 4..8 (0x5) -> 5
    ///
    /// P1-8 (12-bit UTF-8 container):
    ///   Bytes 0..2 ([0xC3, 0xA9]): bit limit 12 cuts mid-sequence -> "\u{FFFD}"
    ///
    /// P1-10 (Packed7Bit LSBF 2-byte nil):
    ///   Bits 0..7 ('N') | Bits 7..14 ('A') | Bits 14..16 (0b00 pad) -> Nil at EOF
    ///
    /// P0-8 (Delimiter suspension inside explicit-length complex element):
    ///   Wire: "ab,cd,ef"
    ///   `box` (length=5B) -> `inner` (delimited) consumes "ab,cd" (ignores outer ',')
    ///   outer infix `,`   -> consumes "," at byte 5
    ///   `tail` (delimited)-> consumes "ef" to EOF
    ///
    /// P1-22 (Recursive nested prefixLengthType):
    ///   Byte 0 (0x01) -> `u8` binary prefix = 1 byte
    ///   Byte 1 (b'a') -> `txtHex` base-16 text prefix (1 byte) = 10 bytes
    ///   Bytes 2..12   -> "0123456789" (10-byte UTF-8 string `s`)
    ///
    /// P2-9 (Single-member infix sequence scoping, `Facets.tdml::scalarElementsExtra`):
    ///   Wire: "hello,world"
    ///   `inner/sq` (1 member `a`, infix ',') -> `a` stops at `,` -> "hello"
    ///   `extra` (sibling after `inner`)       -> consumes remaining ",world"
    /// ```
    ///
    /// # Regression Index
    ///
    /// - `P0-6`: Mandatory Text Alignment (`MTA`) after sub-byte 4-bit binary prefix.
    /// - `P0-8`: Suspension of outer infix delimiters inside explicit-length complex box.
    /// - `P0-9`: Non-fatal runtime errors (`xs:int` cast, `fn:error()`) in `inputValueCalc`
    ///   triggering `<xs:choice>` backtracking.
    /// - `P0-10`: `emptyValueDelimiterPolicy="none"` / `"terminator"` rejecting `"[]"` on
    ///   defaulted elements while permitting `"()"` on non-defaulted empty `xs:string`.
    /// - `P0-21` / `P2-14`: Custom `textBooleanTrueRep` / `textBooleanFalseRep` entity
    ///   decoding and suppression of flexible/XML default fallbacks.
    /// - `P0-22`: Delimited `xs:hexBinary` unparse with `minLength` facet.
    /// - `P1-3`: Sequence `bitOrder="leastSignificantBitFirst"` applied prior to `leadingSkip`.
    /// - `P1-8`: 12-bit UTF-8 bounding box emitting `U+FFFD` under `encodingErrorPolicy="replace"`.
    /// - `P1-10`: Sub-byte 7-bit `Packed7Bit` `nilValue` skipping trailing unused bits.
    /// - `P1-18`: `emptyElementParsePolicy="treatAsAbsent"` preserving `%ES;` nilled element.
    /// - `P1-20`: `separatorSuppressionPolicy="never"` failing on missing trailing separator at EOF.
    /// - `P1-21`: `occursCountKind="stopValue"` skipping element assertions on sentinel.
    /// - `P1-22`: Recursive multi-level `prefixLengthType` resolution.
    /// - `P1-23`: Dynamic `dfdl:length` returning non-integer `xs:double` failing with SDE.
    /// - `P1-27` / `P2-13`: `textStandardBase=16` calendar passthrough, 39-digit (`> 38`) `xs:integer`
    ///   unparse, float SDE, `textStandardZeroRep` suppression, and `"-0"` unsigned integers.
    /// - `P1-29` / `P1-30`: `xs:float` exponent overflow and trailing decimal dot on `xs:decimal`.
    /// - `P1-32a` / `P1-32b`: Dynamic XPath boolean padding and bit-unit `xs:hexBinary` framing.
    /// - `P2-4` / `P2-5` / `P2-9`: EOF lookahead, multi-byte UTF-8 `nilValue`, and 1-member
    ///   infix sequence separator scoping.
    ///
    /// # Detailed Behavioral Specifications
    ///
    /// - **Custom Text Booleans (`P0-21`, `P2-14`, `P1-32a`)**:
    ///   When `textBooleanTrueRep` / `textBooleanFalseRep` are configured, DFDL string
    ///   entities (`%SP;`) are decoded into literal matching tokens and the parser
    ///   must NOT fall back to XML Schema `"true"`/`"false"` or match raw entity
    ///   syntax (`"%SP;T"`). Dynamic XPath expressions (`{ 'YES' }`, `{ 'NO' }`)
    ///   compose with `TextPadKind::PadChar` / `TextTrimKind::PadChar` and
    ///   `TextJustification::Right`.
    /// - **Text Number Base & Overflow (`P1-27`, `P2-13`, `P1-29`, `P1-30`)**:
    ///   `textStandardBase=16` leaves calendar patterns untouched (`"20261204"`),
    ///   formats 39-digit (`> 38`) `xs:integer` decimals via arbitrary-precision division,
    ///   raises `SchemaDefinition` for `xs:float`, and ignores `textStandardZeroRep`.
    ///   In base 10, `"-0"` parses as `0` for `UnsignedInt` and `NonNegativeInteger`,
    ///   `"1e40"` overflows `xs:float`, and `"123."` canonicalizes to `"123"`.
    /// - **HexBinary Bit Framing (`P1-32b`, `P0-22`)**:
    ///   Delimited `xs:hexBinary` with `lengthUnits="bits"` halts at terminator `"|"`,
    ///   explicit 4-bit unparse rejects non-zero MSBF tail nibbles (`0xF1`), and
    ///   delimited `xs:hexBinary` with `minLength=2` unparses longer payloads cleanly.
    /// - **Sub-Byte Alignment & Bit Order (`P0-6`, `P1-3`, `P1-8`, `P1-10`)**:
    ///   Tests interactions between sub-byte bit offsets, Mandatory Text Alignment,
    ///   LSBF sequence `leadingSkip`, 12-bit container truncation of multi-byte UTF-8,
    ///   and 7-bit `Packed7Bit` `nilValue` trailing unused bits.
    /// - **Container Scoping, Choice Backtracking & Occurrence Policies (`P0-8`..`P2-9`)**:
    ///   Validates delimiter stack isolation inside explicit containers, non-fatal
    ///   IVC error recovery across `<xs:choice>`, `emptyValueDelimiterPolicy` vs
    ///   non-defaulted empty strings, `emptyElementParsePolicy="treatAsAbsent"` with
    ///   nilled `%ES;`, `separatorSuppressionPolicy="never"` EOF failure,
    ///   `occursCountKind="stopValue"` assertion skip, nested `prefixLengthType`,
    ///   non-integer dynamic `dfdl:length` SDE, single-member infix separator
    ///   scoping, UTF-8 multi-byte `nilValue` under `endOfParent`, and non-consuming
    ///   `BitReader::reaches_document_eof_after_bytes`.
    ///
    /// # Delimiter & Bit-Order Semantics Notes
    ///
    /// - **Delimiter Suspension (`P0-8`)**: When a complex element defines an explicit
    ///   length (`lengthKind="explicit"`), outer sequence delimiters are temporarily
    ///   suspended while parsing its interior children. Once the explicit byte/bit
    ///   bound completes, the outer delimiter stack resumes so the enclosing infix
    ///   separator (`","`) is matched before the sibling element.
    /// - **Single-Member Infix Sequences (`P2-9`)**: Unlike a 2-member sequence where
    ///   the final member has no following sibling, a 1-member infix-separated
    ///   sequence retains its separator in scope for its scalar member, stopping
    ///   `inner/a` at `","` and leaving `",world"` for the outer sibling `extra`.
    /// - **Choice PoU Backtracking (`P0-9`)**: An undiscriminated `<xs:choice>`
    ///   treats runtime `inputValueCalc` errors (invalid `xs:int` cast or explicit
    ///   `fn:error()`) as recoverable parse errors, rolling back both the `BitReader`
    ///   cursor and any tentative infoset children produced by earlier sequence items.
    /// - **Recursive Prefix Lengths (`P1-22`)**: `prefixLengthType` descriptors may
    ///   themselves be `lengthKind="prefixed"`, resolving innermost-first (`u8` →
    ///   `txtHex` → `s`) while honoring each prefix level's representation and radix.
    /// - **Sub-Byte Unused Bit Consumption (`P1-10`)**: Fixed-width 7-bit encodings
    ///   (`Packed7Bit`) inside an explicit byte-sized container must still skip any
    ///   trailing unused padding bits after matching a literal `nilValue`.
    ///
    /// # Sub-Test Inventory & Expected Outputs
    ///
    /// ```text
    /// Ticket  | Input / Infoset             | Key DFDL Property              | Expected Result
    /// --------+-----------------------------+--------------------------------+------------------------
    /// P0-21   | "n", "true", "%SP;T", " T"  | textBooleanTrueRep="N %SP;T"   | Err x3, Boolean(true)
    /// P1-27   | Date("2026-12-04")          | textStandardBase=16            | b"20261204"
    /// P1-27   | 2^128 Decimal               | textStandardBase=16            | b"1000...000" (33 bytes)
    /// P1-27   | "10" (Float), "ZERO" (Int)  | textStandardBase=16, zeroRep   | SDE, Parse Err
    /// P2-13   | "-0" (UInt / NonNegInt)     | textStandardBase=10            | 0 / Decimal("0")
    /// P1-29   | "1e40" (Float)              | representation="text"          | Parse Err (overflow)
    /// P1-30   | "123." (Decimal)            | representation="text"          | Decimal("123")
    /// P1-32a  | "   NO"                     | Right pad + { 'NO' }           | Boolean(false)
    /// P1-32b  | b"\xAB\xCD|" / [0xF1] (4b)  | lengthUnits="bits"             | [0xAB, 0xCD] / Err
    /// P0-22   | [1, 2, 3, 4]                | Delimited + minLength=2        | [1, 2, 3, 4]
    /// P0-6    | b"\x20hi"                   | 4b prefix + MTA (1B)           | String("hi")
    /// P1-3    | [0x50]                      | seq LSBF + leadingSkip=4       | UnsignedByte(5)
    /// P1-8    | [0xC3, 0xA9]                | box Explicit 12 bits           | "\u{FFFD}" @ bit 12
    /// P1-10   | 'N'(7b)+'A'(7b)+0b00        | Packed7Bit + nilValue="NA"     | Nil @ EOF
    /// P0-8    | b"ab,cd,ef"                 | box Explicit 5B in ',' seq     | "ab,cd", "ef"
    /// P0-9    | b"abc", b"bad"              | IVC xs:int / fn:error in Choice| Choice backtrack -> b2
    /// P0-10   | b"[]" (default) / b"()"     | emptyValueDelimiterPolicy      | Parse Err / String("")
    /// P1-18   | b""                         | treatAsAbsent + nilValue=%ES;  | ElementState::Nil
    /// P1-20   | b"hello"                    | separatorSuppression="never"   | Parse Err (missing ',')
    /// P1-21   | b"10,20,-1"                 | stopValue="-1" + assert        | 2 children [10, 20]
    /// P1-22   | [1, b'a', "0123456789"]     | Nested u8 -> txtHex -> String  | String("0123456789")
    /// P1-23   | b"hello"                    | length="{ xs:double(2.5) }"    | SchemaDefinition Err
    /// P2-9    | b"hello,world"              | 1-member infix ',' sequence    | "hello", ",world"
    /// P2-5    | "é".as_bytes()              | endOfParent + chars + nil="é"  | ElementState::Nil
    /// P2-4    | b"abcd"                     | reaches_document_eof_after_... | false(3), true(4)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Nil, Empty, and Default Values)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty and Backtracking)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, Skip, and Bit Order)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed Length)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Base and Zero Representation)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representation)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Opaque / HexBinary Framing)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separator Suppression Policy)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (OccursCountKind StopValue)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`Facets.tdml::scalarElementsExtra`)
    #[test]
    fn test_wave_pu4a_scalars_booleans_and_hexbinary() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::{ElementState, InfosetDocument, InfosetElement};
        use dfdl_core::io::{BitWriter, VecByteSink};
        use dfdl_unparser::UnparserEngine;
        use dfdl_core::schema::common::{SimpleTypeFacets};
        use dfdl_core::schema::types::{DfdlProp, LengthKind, LengthUnits, Representation, TextPadKind};
        use dfdl_hir::ir::{CompiledElement, ResolvedProperties, TermKind};
        use dfdl_hir::SchemaBuilder;

        // Shared dummy schema and InfosetBuilder reused across direct parse_text_value checks.
        let sch = dummy_schema();
        let builder = dfdl_core::infoset::InfosetBuilder::new();

        // P0-21 & P2-14: Custom boolean reps must not fall back to parse_flexible_bool or match raw entities.
        // Per DFDL 1.0 §13.10, textBooleanTrueRep / textBooleanFalseRep specify whitespace-separated
        // DFDL string literals whose entities (e.g. %SP;) are decoded before exact matching.
        {
            // Configure case-sensitive ASCII delimited boolean with two true reps ("N" and " T")
            // and one false rep ("Y").
            let mut b_props = ResolvedProperties {
                // Physical text representation in 7-bit ASCII.
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                // Length determined by delimiter/EOF rather than fixed byte count.
                length_kind: LengthKind::Delimited,
                // Enforce exact case matching so "n" does not match "N".
                ignore_case: false,
                ..Default::default()
            };
            // Space-separated token list: "N" and "%SP;T" (which decodes to " T").
            b_props.boolean_mut().text_boolean_true_rep_prop =
                Some(DfdlProp::Constant("N %SP;T".into()));
            // Single false token "Y".
            b_props.boolean_mut().text_boolean_false_rep_prop =
                Some(DfdlProp::Constant("Y".into()));

            // Verify rejection of:
            // - "n": wrong case when ignoreCase=false
            // - "true": XML Schema default lexical form disallowed when custom reps are set
            // - "%SP;T": raw un-decoded DFDL entity text on the wire
            for bad in &[b"n".as_slice(), b"true".as_slice(), b"%SP;T".as_slice()] {
                // Construct fresh MSBF/BE BitReader over the rejected candidate slice.
                let mut r = BitReader::new(
                    SliceByteSource::new(bad),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Bind ParserEngine to dummy schema and candidate BitReader.
                let mut eng = ParserEngine::new(&sch, &mut r);
                // Must error rather than falling back to flexible/XML bool parsing.
                assert!(eng
                    .parse_text_value(DfdlSimpleType::Boolean, &b_props, None, &builder, None)
                    .is_err());
            }
            // Verify that " T" matches the decoded "%SP;T" token and yields Boolean(true).
            // Leading 0x20 byte corresponds to expanded DFDL space entity %SP;.
            let mut r_sp = BitReader::new(
                SliceByteSource::new(b" T"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse " T" via parse_text_value with the custom boolean properties.
            let val_sp = ParserEngine::new(&sch, &mut r_sp)
                .parse_text_value(DfdlSimpleType::Boolean, &b_props, None, &builder, None)
                .unwrap();
            // Confirm decoded entity match yields DfdlValue::Boolean(true).
            assert_eq!(val_sp, DfdlValue::Boolean(true));
        }

        // P1-27 & P2-13: textStandardBase != 10 (date passthrough, >38-digit big dec, float SDE, zero rep, "-0" uint).
        // Per DFDL 1.0 §13.6, non-decimal textStandardBase applies only to integer/numeric
        // text numbers (and is invalid for xs:float/xs:double/xs:decimal).
        {
            // Arrange a calendar xs:date element whose enclosing context carries textStandardBase=16.
            // Calendar formatting must ignore textStandardBase and emit "20261204".
            let mut cal_props = ResolvedProperties {
                // Text calendar element encoded in ASCII.
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                // Inherited base-16 setting that must NOT affect calendar pattern formatting.
                text_standard_base: 16,
                ..Default::default()
            };
            // Explicit calendar pattern "yyyyMMdd" for compact 8-digit ISO date output.
            cal_props.calendar_mut().calendar_pattern_prop =
                Some(DfdlProp::Constant("yyyyMMdd".into()));
            // Build single-element schema rooted at <d type="xs:date"/>.
            let mut sb_cal = SchemaBuilder::new();
            let cal_root = sb_cal
                .add_term_with_props(
                    QName::local("d"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("d"),
                        // Simple xs:date element; required single occurrence, non-nillable.
                        type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                        // Cardinality 1..1, required physical calendar value.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    cal_props,
                )
                .unwrap();
            // Finalize semantic schema with `d` as root element.
            sb_cal.set_root(cal_root);
            // Compile IR into immutable SemanticSchema for UnparserEngine.
            let sch_cal = sb_cal.build_semantic().unwrap();
            // Unparse Date("2026-12-04") and assert unmodified decimal calendar digits.
            let cal_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("d"),
                ElementState::Value(DfdlValue::Date("2026-12-04".into())),
            ));
            // Initialize BitWriter backed by an in-memory VecByteSink.
            let mut w_cal = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Execute unparse and verify base-10 calendar digits "20261204" are emitted.
            UnparserEngine::new(&sch_cal, &mut w_cal)
                .unparse_document(&cal_doc)
                .unwrap();
            // Verify unparsed output bytes match decimal "20261204" (not hex-converted).
            assert_eq!(w_cal.into_sink().into_vec(), b"20261204");

            // >38-digit integer Decimal unparses in base 16 cleanly.
            // 2^128 = 340282366920938463463374607431768211456 (39 decimal digits, exceeds i128::MAX)
            // must format as hexadecimal "100000000000000000000000000000000" using arbitrary-precision math.
            let mut sb_big = SchemaBuilder::new();
            // Base-16 ASCII text number properties.
            let big_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                // Hexadecimal radix formatting for text integer output.
                text_standard_base: 16,
                ..Default::default()
            };
            // Register root <n type="xs:integer"/> (stored as arbitrary-precision DfdlValue::Decimal).
            let big_root = sb_big
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        // Unbounded xs:integer maps to decimal string representation in infoset.
                        type_ir: CompiledType::Simple(DfdlSimpleType::Integer),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    big_props.clone(),
                )
                .unwrap();
            // Compile single-element big-integer schema.
            sb_big.set_root(big_root);
            let sch_big = sb_big.build_semantic().unwrap();
            // Construct infoset containing 2^128 as a decimal string.
            let big_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("n"),
                ElementState::Value(DfdlValue::Decimal(String::from(
                    "340282366920938463463374607431768211456",
                ))),
            ));
            // Create sink BitWriter for base-16 big-integer output.
            let mut w_big = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparse 2^128 and verify exact 33-character hex representation (1 followed by 32 zeros).
            UnparserEngine::new(&sch_big, &mut w_big)
                .unparse_document(&big_doc)
                .unwrap();
            // Assert exact 2^128 hex encoding (0x1 << 128).
            assert_eq!(w_big.into_sink().into_vec(), b"100000000000000000000000000000000");

            // Float with base 16 returns SchemaDefinition error (SDE) on parse.
            // DFDL 1.0 §13.6 restricts non-decimal textStandardBase (2, 8, 16) to integer types.
            let mut base16_zero_props = big_props;
            // Also attach a textStandardZeroRep="ZERO" to verify its interaction with base 16 below.
            base16_zero_props.text_number_extras_mut().text_standard_zero_rep =
                Some(String::from("ZERO"));
            // Input "10" would be valid for float in base 10, isolating the base-16 SDE check.
            let mut r_f = BitReader::new(
                SliceByteSource::new(b"10"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parsing xs:float under textStandardBase=16 must fail with SchemaDefinition, not Parse.
            assert_eq!(
                ParserEngine::new(&sch, &mut r_f)
                    .parse_text_value(
                        DfdlSimpleType::Float,
                        &base16_zero_props,
                        None,
                        &builder,
                        None,
                    )
                    .unwrap_err()
                    .kind,
                dfdl_core::error::DFDLErrorKind::SchemaDefinition
            );

            // textStandardZeroRep is ignored when textStandardBase != 10 (DFDL 1.0 §13.6).
            // Consequently, "ZERO" is not recognized as 0 under base 16 and fails as invalid hex.
            let mut r_z = BitReader::new(
                SliceByteSource::new(b"ZERO"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Verify "ZERO" is rejected for xs:int under base-16 properties.
            assert!(ParserEngine::new(&sch, &mut r_z)
                .parse_text_value(
                    DfdlSimpleType::Int,
                    &base16_zero_props,
                    None,
                    &builder,
                    None,
                )
                .is_err());

            // P2-13: "-0" in base 10 accepted for UnsignedInt and NonNegativeInteger.
            // Mathematically -0 equals 0, which satisfies non-negative integer bounds.
            let b10_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                // Standard decimal base 10 enables signed-zero normalization.
                text_standard_base: 10,
                ..Default::default()
            };
            // Test both fixed-width UnsignedInt(0) and arbitrary-precision NonNegativeInteger("0").
            for (st, exp) in [
                (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(0)),
                (
                    DfdlSimpleType::NonNegativeInteger,
                    DfdlValue::Decimal(String::from("0")),
                ),
            ] {
                // Feed raw ASCII "-0" for each unsigned simple type.
                let mut r_m0 = BitReader::new(
                    SliceByteSource::new(b"-0"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Confirm "-0" normalizes to positive zero without failing unsigned range checks.
                assert_eq!(
                    ParserEngine::new(&sch, &mut r_m0)
                        .parse_text_value(st, &b10_props, None, &builder, None)
                        .unwrap(),
                    exp
                );
            }
        }

        // P1-29 & P1-30: Float overflow parse error & trailing dot on xs:decimal.
        // Verify that exponents exceeding IEEE-754 single-precision max (~3.4e38) fail
        // rather than silently producing Infinity, while "123." parses cleanly as Decimal("123").
        {
            // Default base-10 ASCII text representation.
            let b10_props = ResolvedProperties {
                representation: Representation::Text,
                encoding: EncodingKind::Ascii,
                ..Default::default()
            };
            // "1e40" overflows f32::MAX and must raise a parse error.
            let mut r_ovf = BitReader::new(
                SliceByteSource::new(b"1e40"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // IEEE-754 binary32 max exponent is ~3.4028235e38; 1e40 cannot be represented finitely.
            assert!(ParserEngine::new(&sch, &mut r_ovf)
                .parse_text_value(DfdlSimpleType::Float, &b10_props, None, &builder, None)
                .is_err());

            // Trailing decimal separator with no fractional digits is valid in XML Schema xs:decimal.
            let mut r_dot = BitReader::new(
                SliceByteSource::new(b"123."),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Verify "123." canonicalizes to Decimal("123") by stripping the empty fractional part.
            assert_eq!(
                ParserEngine::new(&sch, &mut r_dot)
                    .parse_text_value(DfdlSimpleType::Decimal, &b10_props, None, &builder, None)
                    .unwrap(),
                DfdlValue::Decimal(String::from("123"))
            );
        }

        // P1-32a, P1-32b & P0-22: dynamic boolean padding, delimited hexBinary bits, tail truncation, delimited minLength.
        {
            // P1-32a: Explicit-length 5-byte text boolean with dynamic XPath true/false reps,
            // right justification, and space pad trimming ("   NO" -> false).
            let mut b_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                // Fixed 5-byte field containing 3 leading pad spaces + "NO".
                length_prop: Some(DfdlProp::Constant(5usize)),
                // PadChar uses default space (' ') for both padding and trimming.
                text_pad_kind: TextPadKind::PadChar,
                text_trim_kind: TextTrimKind::PadChar,
                ..Default::default()
            };
            // Right justification trims leading pad characters on parse.
            b_props.boolean_mut().text_boolean_justification =
                dfdl_core::schema::types::TextJustification::Right;
            // Dynamic XPath expressions evaluating to 'YES' and 'NO' at parse time.
            b_props.boolean_mut().text_boolean_true_rep_prop =
                Some(DfdlProp::parse_str("{ 'YES' }").unwrap());
            b_props.boolean_mut().text_boolean_false_rep_prop =
                Some(DfdlProp::parse_str("{ 'NO' }").unwrap());

            // Build single-element schema for padded dynamic boolean `b`.
            let mut sb_b = SchemaBuilder::new();
            let b_root = sb_b
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        // Simple xs:boolean root element.
                        type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    b_props,
                )
                .unwrap();
            // Compile padded-boolean schema with `b` as root.
            sb_b.set_root(b_root);
            let sch_b = sb_b.build_semantic().unwrap();
            // Act: parse 5-byte right-justified input "   NO".
            let mut r_b = BitReader::new(
                SliceByteSource::new(b"   NO"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse full document and inspect root element value.
            let doc_b = ParserEngine::new(&sch_b, &mut r_b).parse_document().unwrap();
            // Assert: pad trimming + dynamic expression evaluation produces Boolean(false).
            assert_eq!(
                doc_b.root.unwrap().state,
                ElementState::Value(DfdlValue::Boolean(false))
            );

            // P1-32b (parse): Delimited xs:hexBinary with lengthUnits="bits" stops at terminator "|".
            // Even when lengthUnits is Bits, delimited scanning extracts whole octets up to the
            // terminator and leaves the delimiter consumed/handled cleanly.
            let mut sb_hb = SchemaBuilder::new();
            // Configure binary delimited hexBinary element terminated by ASCII "|".
            let hb = sb_hb
                .add_term_with_props(
                    QName::local("hb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("hb"),
                        // Opaque binary blob represented as xs:hexBinary.
                        type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        // Delimited scanning with lengthUnits="bits" and "|" terminator.
                        length_kind: LengthKind::Delimited,
                        length_units: LengthUnits::Bits,
                        // Pipe '|' terminates binary byte scan without becoming part of HexBinary.
                        terminator_prop: Some(DfdlProp::Constant("|".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile delimited hexBinary schema.
            sb_hb.set_root(hb);
            let sch_hb = sb_hb.build_semantic().unwrap();
            // Act: parse 2 payload bytes [0xAB, 0xCD] followed by terminator '|'.
            let mut r_hb = BitReader::new(
                SliceByteSource::new(b"\xAB\xCD|"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse binary bytes until delimiter '|'.
            let doc_hb = ParserEngine::new(&sch_hb, &mut r_hb).parse_document().unwrap();
            // Assert: exactly [0xAB, 0xCD] is extracted without including '|'.
            assert_eq!(
                doc_hb.root.unwrap().state,
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]))
            );

            // P1-32b (unparse): Unparsing 4-bit explicit xs:hexBinary rejects non-zero low bits
            // in the MSBF tail byte (0xF1 has low nibble 0x1 != 0, which cannot fit in 4 bits).
            let mut sb_hb_unp = SchemaBuilder::new();
            // Configure explicit 4-bit binary hexBinary element `hb`.
            let hb_unp_id = sb_hb_unp
                .add_term_with_props(
                    QName::local("hb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("hb"),
                        // HexBinary element with sub-byte explicit bit length.
                        type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        // Explicit 4-bit fixed width; only the top MSBF nibble fits in 4 bits.
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        // Constant 4-bit field length leaves 4 unused bits in the single-byte value.
                        length_prop: Some(DfdlProp::Constant(4usize)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile 4-bit unparse validation schema.
            sb_hb_unp.set_root(hb_unp_id);
            let sch_hb_unp = sb_hb_unp.build_semantic().unwrap();
            // Construct infoset containing 0xF1 (non-zero unused bits in the 4-bit MSBF tail).
            let bad_hb_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![0xF1])),
            ));
            // MSBF/BE writer expecting 4 bits of output.
            let mut w_hb_bad = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Unparser must reject silent data loss of the non-zero low nibble 0x1.
            assert!(UnparserEngine::new(&sch_hb_unp, &mut w_hb_bad)
                .unparse_document(&bad_hb_doc)
                .is_err());

            // P0-22: Delimited xs:hexBinary with minLength=2 facet unparses 4 bytes cleanly
            // without requiring fill-byte padding or rejecting valid longer payloads.
            let mut sb_hb_delim = SchemaBuilder::new();
            // Configure delimited binary hexBinary element with minLength=2 facet.
            let hb_delim_id = sb_hb_delim
                .add_term_with_props(
                    QName::local("hb"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("hb"),
                        // Delimited binary blob validated against minLength=2.
                        type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Delimited,
                        // Schema facet minLength=2 bytes; payload has 4 bytes so no error or padding.
                        facets: SimpleTypeFacets {
                            min_length: Some(2),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile delimited minLength schema.
            sb_hb_delim.set_root(hb_delim_id);
            let sch_hb_delim = sb_hb_delim.build_semantic().unwrap();
            // Arrange 4-byte hexBinary value [1, 2, 3, 4] (>= minLength 2).
            let ok_hb_doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("hb"),
                ElementState::Value(DfdlValue::HexBinary(alloc::vec![1, 2, 3, 4])),
            ));
            // MSBF/BE writer for delimited hexBinary unparse.
            let mut w_hb_ok = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Act & Assert: unparses verbatim as [1, 2, 3, 4].
            UnparserEngine::new(&sch_hb_delim, &mut w_hb_ok)
                .unparse_document(&ok_hb_doc)
                .unwrap();
            // Confirm output bytes match infoset bytes 1-for-1.
            assert_eq!(w_hb_ok.into_sink().into_vec(), alloc::vec![1, 2, 3, 4]);
        }

        // Wave PU6 parser regressions (P0-6, P1-3, P1-5, P1-8, P1-9, P1-10, P2-2).
        // Focuses on sub-byte framing boundaries, bit-order transitions before leadingSkip,
        // UTF-8 replacement under bit limits, and sub-byte packed text nilValue trailing bits.
        {
            use dfdl_core::encoding::EncodingKind;
            use dfdl_core::schema::common::{PrefixLengthDescriptor};
            use dfdl_core::schema::types::{AlignmentKind, AlignmentUnits, LengthUnits};
            use dfdl_hir::ir::{CompiledSequence};

            // P0-6: Sub-byte 4-bit binary prefix + MTA before UTF-8 string parses cleanly.
            // Per DFDL 1.0 §12.1 and §12.3.4, a text element with alignmentKind="automatic"
            // triggers Mandatory Text Alignment (MTA) to a 1-byte boundary AFTER reading its
            // 4-bit binary prefixLengthType. Wire bytes: [0x20, b'h', b'i'] -> top nibble 2
            // (length=2 bytes), 4-bit MTA skip to byte 1, then 2 UTF-8 bytes "hi".
            let mut sb_pmta = SchemaBuilder::new();
            let mut pmta_props = ResolvedProperties {
                // Element `s` is text-encoded (UTF-8 by default).
                representation: Representation::Text,
                // Mandatory Text Alignment (MTA) aligns to 1-byte boundaries when alignmentKind=Automatic.
                alignment: 1,
                alignment_units: AlignmentUnits::Bytes,
                alignment_kind: AlignmentKind::Automatic,
                // Length comes from the prefix descriptor below, measured in bytes.
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Attach 4-bit unsigned binary prefix descriptor.
            pmta_props.prefix_length_type = Some(alloc::boxed::Box::new(PrefixLengthDescriptor {
                // Descriptive IR name for the 4-bit unsigned length prefix.
                name: "u4".into(),
                // Binary unsigned integer consumes exactly 4 bits (half a byte).
                representation: Representation::Binary,
                // Explicit 4-bit width measured in bits (not bytes).
                length: Some(4),
                length_units: LengthUnits::Bits,
                ..Default::default()
            }));
            // Register root element `s` of type xs:string.
            let pmta_id = sb_pmta
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        // Payload decoded as UTF-8 text string after MTA alignment.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required scalar element (min=1, max=1), non-nillable, no default.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    pmta_props,
                )
                .unwrap();
            // Compile minimal single-element semantic schema.
            sb_pmta.set_root(pmta_id);
            let sch_pmta = sb_pmta.build_semantic().unwrap();
            // Act: parse 0x20 ("hi" with 4-bit length=2 in MSBF top nibble).
            // Bit offset 0..4 = 0b0010 (2), bits 4..8 = 0b0000 (skipped by MTA), bytes 1..3 = "hi".
            let mut r_pmta = BitReader::new(
                SliceByteSource::new(b"\x20hi"),
                // MSBF/BE reader so bits 0..4 of 0x20 decode as nibble 2.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse document from bit 0; MTA must align bit 4 -> bit 8 before reading "hi".
            let doc_pmta = ParserEngine::new(&sch_pmta, &mut r_pmta).parse_document().unwrap();
            // Assert: string value equals "hi" with no prefix nibble leakage.
            assert_eq!(
                doc_pmta.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("hi".into()))
            );

            // P1-3: Sequence with bitOrder=LSBF and leadingSkip=4 bits from byte boundary switches before skip.
            // Per DFDL 1.0 §12.1, when entering a sequence at a byte boundary whose bitOrder
            // differs from the outer MSBF reader, bitOrder must switch to LSBF BEFORE applying
            // leadingSkip=4 bits. For byte 0x50 (0101_0000), LSBF skips low nibble 0x0 and
            // reads high nibble 0x5 as UnsignedByte(5).
            let mut sb_seqbo = SchemaBuilder::new();
            // Inner 4-bit LSBF unsignedByte element `b`.
            let b4_id = sb_seqbo
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        // 4-bit unsigned integer mapped to UnsignedByte in infoset.
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        // LSBF bit order within each byte, matching the parent sequence.
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        // Little-endian byte order paired with LSBF per DFDL 1.0 §12.1.
                        byte_order: ByteOrder::LittleEndian,
                        // Bit-granular alignment so no byte padding occurs after the 4-bit skip.
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        // Read exactly 4 bits (bits 4..8 in LSBF = high nibble 0x5).
                        length: Some(4),
                        length_prop: Some(DfdlProp::Constant(4)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Enclosing sequence `seq` carrying bitOrder=LSBF and 4-bit leadingSkip.
            let seqbo_id = sb_seqbo
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence { members: vec![b4_id] }),
                    ResolvedProperties {
                        // Sequence starts at bit offset 0 (byte boundary), allowing bitOrder switch.
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        // Bit alignment avoids implicit byte alignment on sequence entry.
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        // Skip 4 bits AFTER switching to LSBF (consumes low nibble 0x0 of 0x50).
                        leading_skip: 4,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root element `r` wrapping `seq`.
            let root_seqbo = sb_seqbo
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        // Complex type referencing sequence `seqbo_id`.
                        type_ir: CompiledType::Complex(seqbo_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_seqbo.set_root(root_seqbo);
            let sch_seqbo = sb_seqbo.build_semantic().unwrap();
            // Act: start reader in MSBF/BigEndian on [0x50] and parse document.
            // Note: outer reader starts MSBF; sequence framing must transition to LSBF before skip.
            let mut r_seqbo = BitReader::new(
                SliceByteSource::new(&[0x50]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_seqbo = ParserEngine::new(&sch_seqbo, &mut r_seqbo).parse_document().unwrap();
            // Assert: LSBF skip consumed bits 0..4 (0x0) and decoded bits 4..8 (0x5).
            let b_val = match &doc_seqbo.root.as_ref().unwrap().children[0] {
                dfdl_core::infoset::InfosetNode::Element(e) => &e.state,
            };
            // Confirm high nibble 0x5 was read as UnsignedByte(5).
            assert_eq!(*b_val, ElementState::Value(DfdlValue::UnsignedByte(5)));

            // P1-8: UTF-8 encodingErrorPolicy="replace" inside 12-bit bit_limit emits U+FFFD cleanly.
            // Bytes [0xC3, 0xA9] encode U+00E9 ('é'), but the parent complex container `box`
            // restricts the bit limit to 12 bits (1 full byte 0xC3 + 4 trailing bits 0xA).
            // The delimited inner UTF-8 string must stop at the 12-bit boundary, replace the
            // incomplete/invalid UTF-8 lead byte with U+FFFD, and leave the reader at bit 12.
            let mut sb_lim = SchemaBuilder::new();
            // Inner delimited UTF-8 string `s` (default encodingErrorPolicy=Replace).
            let u8_id = sb_lim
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
                    ResolvedProperties {
                        representation: Representation::Text,
                        // UTF-8 multibyte decoder with default Replace policy on truncated codepoints.
                        encoding: EncodingKind::Utf8,
                        // Delimited length stops at parent `box`'s 12-bit limit.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Wrap `s` inside an anonymous sequence `sq` for `box`'s complex type.
            let seq_lim = sb_lim
                .add_term(QName::local("sq"), TermKind::Sequence(CompiledSequence { members: vec![u8_id] }))
                .unwrap();
            // Parent complex element `box` with explicit 12-bit length bound.
            let box_lim = sb_lim
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        // Complex box containing sequence `sq`.
                        type_ir: CompiledType::Complex(seq_lim),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Explicit bit-limited container bounds child `s` to 12 bits.
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        // Hard 12-bit bounding box cuts [0xC3, 0xA9] mid-character.
                        length: Some(12),
                        length_prop: Some(DfdlProp::Constant(12)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_lim.set_root(box_lim);
            let sch_lim = sb_lim.build_semantic().unwrap();
            // Act: parse `box` directly via parse_term from [0xC3, 0xA9].
            let mut r_lim = BitReader::new(
                SliceByteSource::new(&[0xC3, 0xA9]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse `box` into a fresh InfosetBuilder to inspect final reader bit position.
            let mut b_lim = dfdl_core::infoset::InfosetBuilder::new();
            ParserEngine::new(&sch_lim, &mut r_lim)
                .parse_term(box_lim, &mut b_lim)
                .unwrap();
            let doc_lim = b_lim.document();
            // Assert: reader advanced exactly 12 bits (not 8 or 16) and inner string contains U+FFFD.
            assert_eq!(r_lim.position().0, 12);
            // Inspect child `s` inside `box` for replacement character U+FFFD.
            let inner_state = match &doc_lim.root.as_ref().unwrap().children[0] {
                dfdl_core::infoset::InfosetNode::Element(e) => &e.state,
            };
            assert_eq!(*inner_state, ElementState::Value(DfdlValue::String("\u{FFFD}".into())));

            // P1-10: Sub-byte 7-bit nilValue skips trailing unused_bits (16 bits = 2*7 + 2 unused).
            // Per DFDL 1.0 §13.16, when an explicit-length element (2 bytes = 16 bits) uses a
            // 7-bit fixed-width encoding (Packed7Bit), matching nilValue="NA" (14 bits) must still
            // consume/skip the remaining 2 trailing unused bits so the parent ends at bit 16 (EOF).
            let mut sb_sn = SchemaBuilder::new();
            let sn_id = sb_sn
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Enable nillable literal matching on element `n`.
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // 7-bit packed ASCII character encoding (7 bits per code unit).
                        encoding: EncodingKind::Packed7Bit,
                        // LSBF/LE ordering matching Packed7Bit sub-byte character layout.
                        bit_order: BitOrder::LeastSignificantBitFirst,
                        byte_order: ByteOrder::LittleEndian,
                        alignment: 1,
                        alignment_units: AlignmentUnits::Bits,
                        // Explicit 2-byte container (16 bits) leaves 2 unused bits after 2*7=14 bits.
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(2),
                        length_prop: Some(DfdlProp::Constant(2)),
                        // LiteralValue nil matching against "NA".
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        nil_value_prop: Some("NA".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb_sn.set_root(sn_id);
            let sch_sn = sb_sn.build_semantic().unwrap();
            // Arrange: encode 'N' (7 bits), 'A' (7 bits), and 2 zero padding bits in LSBF/LE.
            let mut w_sn = BitWriter::new(
                VecByteSink::new(),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            // Write 7-bit ASCII 'N' (0x4E), 7-bit ASCII 'A' (0x41), and 2 padding bits (0b00).
            w_sn.write_bits(u64::from(b'N'), 7).unwrap();
            w_sn.write_bits(u64::from(b'A'), 7).unwrap();
            w_sn.write_bits(0, 2).unwrap();
            // Flush bit buffer to complete the 2-byte wire vector.
            w_sn.flush().unwrap();
            let bytes_sn = w_sn.into_sink().into_vec();
            // Act: parse the 2-byte LSBF/LE stream.
            let mut r_sn = BitReader::new(
                SliceByteSource::new(&bytes_sn),
                BitOrder::LeastSignificantBitFirst,
                ByteOrder::LittleEndian,
            );
            let doc_sn = ParserEngine::new(&sch_sn, &mut r_sn).parse_document().unwrap();
            // Assert: element state is Nil and all 16 bits (including 2 trailing pad bits) are consumed.
            assert_eq!(doc_sn.root.as_ref().unwrap().state, ElementState::Nil);
            assert!(r_sn.is_eof());
        }

        // Wave PU7 regressions (P0-8..P0-10, P1-12..P1-25, P2-4..P2-9, P2-11).
        // Covers delimiter scoping inside explicit boxes, IVC backtracking in choices,
        // empty/nil delimiter policies, separator suppression, stopValue asserts,
        // nested prefixLengthType, dynamic length SDEs, infix sequence scoping, and EOF checks.
        {
            use dfdl_core::schema::common::{CompiledAssert, PrefixLengthDescriptor};
            use dfdl_core::schema::types::{SeparatorSuppressionPolicy};
            // P0-8: Outer in-scope delimiters suspended inside bounded explicit-length complex element.
            // Per DFDL 1.0 §12.2 and §12.3, an element with lengthKind="explicit" establishes
            // a new bounded length scope; enclosing sequence separators (here ',') do not
            // terminate delimited children (`inner`) inside `box`, so `box` consumes all 5 bytes
            // "ab,cd", the outer infix separator consumes ',', and `tail` reads "ef".
            let mut sb_b = SchemaBuilder::new();
            // Delimited inner string inside explicit 5-byte `box`.
            // Notice `inner` has no terminator of its own and relies on its parent's explicit box bound.
            let inner_s = sb_b
                .add_term_with_props(
                    QName::local("inner"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("inner"),
                        // Simple text string payload inside the fixed-width complex box.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Delimited inside explicit-length parent stops at parent's 5-byte end, not outer ','.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Anonymous sequence `bsq` containing `inner`.
            let box_seq = sb_b
                .add_term(QName::local("bsq"), TermKind::Sequence(CompiledSequence { members: vec![inner_s] }))
                .unwrap();
            // 5-byte explicit-length complex container `box`.
            let box_el = sb_b
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        // Complex element wraps `bsq` inside a 5-byte explicit length scope.
                        type_ir: CompiledType::Complex(box_seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Explicit byte bound suspends outer sequence separator scanning inside `box`.
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        // Exact 5-byte box consumes "ab,cd" (including the embedded comma).
                        length: Some(5),
                        length_prop: Some(DfdlProp::Constant(5)),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sibling `tail` after the outer infix comma separator.
            let tail_el = sb_b
                .add_term_with_props(
                    QName::local("tail"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("tail"),
                        // Second member of outer sequence; reads after the comma at byte 5.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Runs to EOF since no outer terminator exists after `tail`.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Outer infix comma-separated sequence `[box, tail]`.
            let outer_sq = sb_b
                .add_term_with_props(
                    QName::local("root_seq"),
                    TermKind::Sequence(CompiledSequence { members: vec![box_el, tail_el] }),
                    ResolvedProperties {
                        // Infix ',' separates `box` (bytes 0..5) and `tail` (bytes 6..8).
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root element `r` wrapping `root_seq`.
            let root_b = sb_b
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        // Root element delegates directly to `outer_sq`.
                        type_ir: CompiledType::Complex(outer_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile explicit-box delimiter-suspension schema.
            sb_b.set_root(root_b);
            let sch_b = sb_b.build_semantic().unwrap();
            // Act: parse "ab,cd,ef".
            // Bytes 0..5 = "ab,cd" (`box`), byte 5 = "," (outer infix sep), bytes 6..8 = "ef" (`tail`).
            let mut r_b = BitReader::new(
                SliceByteSource::new(b"ab,cd,ef"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse full document through root element `r`.
            let doc_b = ParserEngine::new(&sch_b, &mut r_b).parse_document().unwrap();
            // Assert: `inner` captures "ab,cd" (ignoring outer ',') and `tail` captures "ef".
            let root_ch = &doc_b.root.as_ref().unwrap().children;
            // Extract `box` (child 0) -> `inner` (child 0 of `box`).
            let dfdl_core::infoset::InfosetNode::Element(box_node) = &root_ch[0];
            // Single child inside `box`'s anonymous sequence is `inner`.
            let dfdl_core::infoset::InfosetNode::Element(inner_node) = &box_node.children[0];
            // Verify comma inside `box` was treated as literal data rather than delimiter.
            assert_eq!(inner_node.state, ElementState::Value(DfdlValue::String("ab,cd".into())));
            // Extract `tail` (child 1 of root).
            let dfdl_core::infoset::InfosetNode::Element(tail_node) = &root_ch[1];
            // Verify outer infix separator consumed byte 5 (',') leaving "ef" for `tail`.
            assert_eq!(tail_node.state, ElementState::Value(DfdlValue::String("ef".into())));

            // P0-9: Non-fatal runtime errors (invalid cast / fn:error()) in IVC backtrack across Choice.
            // Per DFDL 1.0 §9.3 and §17, a processing error raised during evaluation of
            // dfdl:inputValueCalc inside an undiscriminated <xs:choice> branch must behave as a
            // recoverable parse error, rolling back the bitstream and trying the next branch (`b2`).
            for (ivc_expr, input_bytes, expected_fallback) in [
                // Case 1: invalid integer cast xs:int("abc") triggers runtime cast failure.
                ("{ xs:int(../s) }", b"abc".as_slice(), "abc"),
                // Case 2: explicit fn:error() call inside conditional branch triggers processing error.
                (
                    "{ if (../s eq 'bad') then fn:error() else 1 }",
                    b"bad".as_slice(),
                    "bad",
                ),
            ] {
                // Build a fresh choice schema per IVC failure expression.
                let mut sb_ivc = SchemaBuilder::new();
                // Branch 1 first member: 3-character explicit string `s`.
                // Consumes "abc" or "bad" from the bitstream before `b1` evaluates its IVC expression.
                let s_el = sb_ivc
                    .add_term_with_props(
                        QName::local("s"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("s"),
                            // Physical string element consumed prior to evaluating `b1`.
                            type_ir: CompiledType::Simple(DfdlSimpleType::String),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            // Explicit 3-char width ensures `s` succeeds before `b1` runs.
                            length_kind: LengthKind::Explicit,
                            length_units: LengthUnits::Characters,
                            // Exactly 3 characters so `s` succeeds and reaches `b1`.
                            length_prop: Some(DfdlProp::Constant(3)),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                // Branch 1 second member: computed element `b1` whose IVC expression fails at runtime.
                let b1_el = sb_ivc
                    .add_term_with_props(
                        QName::local("b1"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("b1"),
                            // Target type xs:int forces cast/expression result coercion.
                            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            // Compiled DFDL expression evaluated with no physical bitstream consumption.
                            input_value_calc_prop: Some(DfdlProp::parse_str(ivc_expr).unwrap()),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                // Sequence branch `b1_seq` combining `s` and `b1`.
                let b1 = sb_ivc
                    .add_term(
                        QName::local("b1_seq"),
                        TermKind::Sequence(CompiledSequence {
                            // Evaluate `s` then `b1`; failure in `b1` must roll back `s` too.
                            members: vec![s_el, b1_el],
                        }),
                    )
                    .unwrap();
                // Fallback branch `b2` reading a delimited string from the rolled-back position.
                let b2 = sb_ivc
                    .add_term_with_props(
                        QName::local("b2"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("b2"),
                            // Fallback branch stores the rolled-back text as xs:string.
                            type_ir: CompiledType::Simple(DfdlSimpleType::String),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            // Delimited text string consumes all input from byte 0 after rollback.
                            representation: Representation::Text,
                            length_kind: LengthKind::Delimited,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                // Choice wrapping `[b1, b2]` and root element `r`.
                let ch_ivc = sb_ivc
                    .add_term(
                        QName::local("ch"),
                        TermKind::Choice(dfdl_hir::ir::CompiledChoice {
                            // Try `b1` first; backtrack to `b2` on non-fatal processing error.
                            branches: vec![b1, b2],
                        }),
                    )
                    .unwrap();
                // Root element `r` hosting the choice `ch`.
                let rt_ivc = sb_ivc
                    .add_term(
                        QName::local("r"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("r"),
                            // Complex root containing the choice `ch`.
                            type_ir: CompiledType::Complex(ch_ivc),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                    )
                    .unwrap();
                // Compile choice-backtracking schema.
                sb_ivc.set_root(rt_ivc);
                let sch_ivc = sb_ivc.build_semantic().unwrap();
                // Act: parse input that succeeds on `s` but triggers IVC error on `b1`.
                let mut r_ivc = BitReader::new(
                    SliceByteSource::new(input_bytes),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Execute full parse; must backtrack from `b1_seq` to `b2`.
                let doc_ivc = ParserEngine::new(&sch_ivc, &mut r_ivc).parse_document().unwrap();
                // Assert: choice backtracked to `b2` and preserved the original input text.
                let dfdl_core::infoset::InfosetNode::Element(fb) =
                    &doc_ivc.root.as_ref().unwrap().children[0];
                // Confirm `b1_seq` left no partial infoset nodes behind after rollback.
                assert_eq!(fb.name.local_name, "b2");
                // Confirm `b2` captured the full original input slice from byte 0.
                assert_eq!(
                    fb.state,
                    ElementState::Value(DfdlValue::String(expected_fallback.into()))
                );
            }

            // P0-10: emptyValueDelimiterPolicy="none" and "terminator" reject initiator on empty
            // defaulted simple elements "[]", while normal zero-length xs:string "()" succeeds.
            // Per DFDL 1.0 §9.2 and §12.2, emptyValueDelimiterPolicy governs which framing
            // delimiters are expected for an empty representation when a default value applies.
            for evdp_mode in [
                // Empty representation requires neither initiator nor terminator.
                dfdl_core::schema::types::EmptyValueDelimiterPolicy::None,
                // Empty representation requires only terminator (not initiator).
                dfdl_core::schema::types::EmptyValueDelimiterPolicy::Terminator,
            ] {
                // Arrange defaulted xs:int with initiator="[" and terminator="]".
                let mut sb_ev = SchemaBuilder::new();
                // Defaulted scalar `s` whose empty representation policy rejects `[` + `]`.
                let ev_el = sb_ev
                    .add_term_with_props(
                        QName::local("s"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("s"),
                            // Simple xs:int cannot have a normal empty representation (unlike xs:string).
                            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            // Default value triggers empty-representation defaulting rules.
                            default_value: Some(DfdlValue::Int(42)),
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            // Delimited scanning matches "[" initiator and "]" terminator.
                            length_kind: LengthKind::Delimited,
                            // Initiator "[" and terminator "]" frame the empty content in b"[]".
                            initiator_prop: Some(DfdlProp::Constant("[".into())),
                            terminator_prop: Some(DfdlProp::Constant("]".into())),
                            // Policy under test: None or Terminator (neither accepts initiator "[").
                            empty_value_delimiter_policy: evdp_mode,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                // Compile schema for defaulted empty-delimiter policy test.
                sb_ev.set_root(ev_el);
                let sch_ev = sb_ev.build_semantic().unwrap();
                // Act & Assert: "[]" has both initiator and terminator, so None/Terminator policies
                // must reject it with DFDLErrorKind::Parse rather than defaulting to 42.
                let mut r_ev = BitReader::new(
                    SliceByteSource::new(b"[]"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Parse b"[]" and capture expected Parse error.
                let err = ParserEngine::new(&sch_ev, &mut r_ev).parse_document().unwrap_err();
                // Confirm the failure is a recoverable Parse error (not an SDE).
                assert_eq!(err.kind, DFDLErrorKind::Parse);
            }
            // By contrast, a non-defaulted xs:string allows normal zero-length content between
            // initiator "(" and terminator ")" even when emptyValueDelimiterPolicy="none".
            {
                let mut sb_ev_str = SchemaBuilder::new();
                // Non-defaulted string element `s` framed by "(" and ")".
                let ev_str_el = sb_ev_str
                    .add_term_with_props(
                        QName::local("s"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("s"),
                            // xs:string admits empty string "" as a normal simple value.
                            type_ir: CompiledType::Simple(DfdlSimpleType::String),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            // No default_value: empty string is a valid normal value representation.
                            default_value: None,
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            // Delimited scanning locates "(" then scans up to ")".
                            length_kind: LengthKind::Delimited,
                            // Parenthesis delimiters framing zero-length content.
                            initiator_prop: Some(DfdlProp::Constant("(".into())),
                            terminator_prop: Some(DfdlProp::Constant(")".into())),
                            // Policy None applies only to empty representation defaulting, not normal "".
                            empty_value_delimiter_policy:
                                dfdl_core::schema::types::EmptyValueDelimiterPolicy::None,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                // Compile schema for non-defaulted empty xs:string test.
                sb_ev_str.set_root(ev_str_el);
                let sch_ev_str = sb_ev_str.build_semantic().unwrap();
                // Act: parse "()" framed by '(' and ')'.
                let mut r_ev_str = BitReader::new(
                    SliceByteSource::new(b"()"),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                // Execute full-document parse expecting zero-length string value.
                let doc_ev_str = ParserEngine::new(&sch_ev_str, &mut r_ev_str)
                    .parse_document()
                    .unwrap();
                // Assert: produces normal empty string value String("").
                assert_eq!(
                    doc_ev_str.root.as_ref().unwrap().state,
                    ElementState::Value(DfdlValue::String(String::new()))
                );
            }

            // P1-18: emptyElementParsePolicy="treatAsAbsent" preserves nilled %ES; element.
            // When nilKind="literalValue" and nilValue="%ES;", an empty input matches the nil
            // representation BEFORE empty-element absence handling, yielding ElementState::Nil.
            let mut sb_na = SchemaBuilder::new();
            let na_el = sb_na
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        // Simple string element `n` with nillable=true.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Nillable required so %ES; nilValue check takes precedence.
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // LiteralValue nil matching against empty-string entity "%ES;".
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // "%ES;" matches the empty string at EOF.
                        nil_value_prop: Some("%ES;".into()),
                        // TreatAsAbsent must not discard an element that successfully matched nilValue.
                        empty_element_parse_policy: dfdl_core::schema::types::EmptyElementParsePolicy::TreatAsAbsent,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile single-element nillable schema.
            sb_na.set_root(na_el);
            let sch_na = sb_na.build_semantic().unwrap();
            // Act: parse empty byte stream b"".
            let mut r_na = BitReader::new(
                SliceByteSource::new(b""),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse empty slice; %ES; matches before TreatAsAbsent absence logic runs.
            let doc_na = ParserEngine::new(&sch_na, &mut r_na).parse_document().unwrap();
            // Assert: element resolves to ElementState::Nil rather than being treated as absent.
            assert_eq!(doc_na.root.as_ref().unwrap().state, ElementState::Nil);

            // P1-20: separatorSuppressionPolicy="never" optional scalar after prior item fails at EOF without trailing sep.
            // Per DFDL 1.0 §14.2.2, under separatorSuppressionPolicy="never" with infix separator ",",
            // every positional sequence slot (even optional minOccurs=0 element `b`) requires its
            // preceding separator to be present in the data stream. Input "hello" terminates at EOF
            // after `a` without a comma, so parsing must fail rather than silently omitting `b`.
            let mut sb_ssp = SchemaBuilder::new();
            // Required first member `a` (minOccurs=1).
            let a_el = sb_ssp
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        // Delimited scalar text element `a`.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Required 1..1 occurrence, non-nillable, no default.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // First positional member is delimited text consuming "hello".
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Optional trailing member `b` (minOccurs=0).
            let b_opt = sb_ssp
                .add_term_with_props(
                    QName::local("b"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b"),
                        // Second positional slot; optional in XML infoset, mandatory separator on wire.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        // Optional occurrence (0..1); separator is still mandatory under Policy::Never.
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Delimited text scanning for `b` after the required infix comma.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Sequence with infix "," and separatorSuppressionPolicy="never".
            let sq_ssp = sb_ssp
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![a_el, b_opt] }),
                    ResolvedProperties {
                        // Infix comma sits between `a` and `b`.
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                        // Never suppress trailing optional member separators even at EOF.
                        separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root `r` wrapping sequence `sq`.
            let rt_ssp = sb_ssp
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        // Complex element enclosing `sq`.
                        type_ir: CompiledType::Complex(sq_ssp),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile root schema for separatorSuppressionPolicy="never".
            sb_ssp.set_root(rt_ssp);
            let sch_ssp = sb_ssp.build_semantic().unwrap();
            // Act & Assert: missing trailing comma after "hello" triggers a parse error.
            let mut r_ssp = BitReader::new(
                SliceByteSource::new(b"hello"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse must fail when attempting to match the required infix separator before `b`.
            assert!(ParserEngine::new(&sch_ssp, &mut r_ssp).parse_document().is_err());

            // P1-21: occursCountKind="stopValue" skips element assert on stop value sentinel.
            // Per DFDL 1.0 §16.1, when parsing an array with occursCountKind="stopValue",
            // encountering the sentinel (`occursStopValue="-1"`) terminates the array without
            // adding it to the infoset and WITHOUT evaluating element assertions (`{ . gt 0 }`)
            // on the sentinel itself.
            let mut sb_sv = SchemaBuilder::new();
            // Unbounded `item` array with positivity assert and stopValue="-1".
            let sv_el = sb_sv
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        // Integer array element so numeric comparison `. gt 0` is well-typed.
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Unbounded (0..unbounded) array terminated by sentinel "-1".
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        // StopValue mode halts array parsing on sentinel "-1".
                        occurs_count_kind: OccursCountKind::StopValue,
                        // Positivity assert would fail on -1 if evaluated before the stopValue check.
                        asserts: vec![CompiledAssert {
                            // DFDL expression requiring positive item values (> 0).
                            test_expr: "{ . gt 0 }".into(),
                            test_kind: dfdl_core::schema::types::TestKind::Expression,
                            // Pre-compiled AST for `. gt 0`.
                            test_ast: Some(dfdl_core::expr::parse_expr(". gt 0").unwrap()),
                            // Expression assert does not use a regex pattern.
                            compiled_regex: None,
                            // Diagnostic message emitted only if a real item <= 0 is parsed.
                            message: Some("must be positive".into()),
                            // Recoverable processing error when assertion fails.
                            failure_type: dfdl_core::schema::types::FailureType::ProcessingError,
                        }],
                        // Cold extension carrying occursStopValue="-1".
                        ext: Some(alloc::boxed::Box::new(dfdl_hir::ir::ColdExtProperties {
                            occurs_stop_value: Some("-1".into()),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Infix comma-separated sequence holding `item`.
            let sq_sv = sb_sv
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![sv_el] }),
                    ResolvedProperties {
                        // Comma separates array items "10", "20", and sentinel "-1".
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex root element `r`.
            let rt_sv = sb_sv
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        // Complex element wrapping `sq_sv`.
                        type_ir: CompiledType::Complex(sq_sv),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile stopValue schema.
            sb_sv.set_root(rt_sv);
            let sch_sv = sb_sv.build_semantic().unwrap();
            // Act: parse "10,20,-1".
            let mut r_sv = BitReader::new(
                SliceByteSource::new(b"10,20,-1"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse comma-separated array items until sentinel "-1".
            let doc_sv = ParserEngine::new(&sch_sv, &mut r_sv).parse_document().unwrap();
            // Assert: only the 2 positive occurrences [10, 20] are retained; -1 stops cleanly.
            assert_eq!(doc_sv.root.as_ref().unwrap().children.len(), 2);

            // P1-22 & P1-23: Recursive LE nested prefixLengthType parse & invalid dynamic length rejection.
            // Per DFDL 1.0 §12.3.4, a prefixLengthType can itself have lengthKind="prefixed",
            // forming a recursive chain. Here:
            //   - `inner_np`: 1-byte binary unsigned integer -> reads 0x01 (length = 1 byte)
            //   - `outer_np`: 1-byte ASCII base-16 text integer -> reads b'a' (value = 10 bytes)
            //   - `s`: 10-byte UTF-8 string -> reads "0123456789".
            let mut sb_np = SchemaBuilder::new();
            // Innermost fixed 1-byte binary length prefix `u8`.
            let inner_np = PrefixLengthDescriptor {
                name: "u8".into(),
                // Binary 1-byte unsigned prefix gives the byte length of `txtHex`.
                representation: Representation::Binary,
                // Fixed 1-byte binary prefix width.
                length: Some(1),
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Middle base-16 text prefix `txtHex` whose byte length is governed by `inner_np`.
            let outer_np = PrefixLengthDescriptor {
                name: "txtHex".into(),
                // Text prefix interpreted in base 16 ('a' -> 10 bytes for `s`).
                representation: Representation::Text,
                // Length of `s` reported in bytes.
                length_units: LengthUnits::Bytes,
                // Hexadecimal radix so 'a' decodes to 10.
                text_standard_base: Some(16),
                // Nested prefix descriptor makes `txtHex` itself lengthKind="prefixed".
                nested: Some(alloc::boxed::Box::new(inner_np)),
                ..Default::default()
            };
            // Prefixed UTF-8 string properties referencing `outer_np`.
            let mut np_props = ResolvedProperties {
                representation: Representation::Text,
                // Element length is supplied by recursive `outer_np`.
                length_kind: LengthKind::Prefixed,
                length_units: LengthUnits::Bytes,
                ..Default::default()
            };
            // Attach recursive descriptor chain `outer_np -> inner_np` onto element `s`.
            np_props.prefix_length_type = Some(alloc::boxed::Box::new(outer_np));
            // Register root element `s`.
            let np_id = sb_np
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        // String element receiving the 10-byte payload.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    np_props,
                )
                .unwrap();
            // Compile nested-prefix schema.
            sb_np.set_root(np_id);
            let sch_np = sb_np.build_semantic().unwrap();
            // Arrange wire bytes: [0x01, b'a', b"0123456789"...].
            let mut wire_np = alloc::vec![1u8, b'a'];
            // Append exact 10-byte ASCII digit payload matching decoded prefix 0x0a.
            wire_np.extend_from_slice(b"0123456789");
            // Initialize reader over the 12-byte nested-prefix buffer.
            let mut r_np = BitReader::new(
                SliceByteSource::new(&wire_np),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Act: parse nested prefix chain -> u8(1) -> txtHex("a"=10) -> "0123456789".
            let doc_np = ParserEngine::new(&sch_np, &mut r_np).parse_document().unwrap();
            // Assert: nested prefix resolution yields "0123456789".
            assert_eq!(
                doc_np.root.as_ref().unwrap().state,
                ElementState::Value(DfdlValue::String("0123456789".into()))
            );

            // P1-23: Dynamic length expression returning float or fractional decimal fails with SDE instead of 0.
            // Per DFDL 1.0 §12.3 and §18.5, dfdl:length expressions must evaluate to a
            // non-negative integer; returning xs:double(2.5) must raise SchemaDefinition.
            let mut sb_dl = SchemaBuilder::new();
            let dl_el = sb_dl
                .add_term_with_props(
                    QName::local("s"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("s"),
                        // Simple string element driven by dynamic dfdl:length expression.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Dynamic expression evaluated at parse time when resolving explicit length.
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        // Fractional double 2.5 is invalid as a byte/bit length expression.
                        length_prop: Some(DfdlProp::expression(
                            "{ xs:double(2.5) }",
                            dfdl_core::expr::parse_expr("xs:double(2.5)").unwrap(),
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile dynamic-length schema.
            sb_dl.set_root(dl_el);
            let sch_dl = sb_dl.build_semantic().unwrap();
            // Act & Assert: dynamic length evaluation must fail with SchemaDefinition.
            let mut r_dl = BitReader::new(
                SliceByteSource::new(b"hello"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Must return SchemaDefinition rather than truncating 2.5 -> 2 or coercing to 0.
            let err_dl = ParserEngine::new(&sch_dl, &mut r_dl).parse_document().unwrap_err();
            // Confirm error classification is SchemaDefinition.
            assert_eq!(err_dl.kind, DFDLErrorKind::SchemaDefinition);

            // P2-9 (Daffodil TDML-governed, Facets.tdml::scalarElementsExtra):
            // 1-member infix-separated sequence keeps `,` in scope for its scalar member,
            // while a 2-member sequence removes it for the final scalar member.
            // On input "hello,world", `inner/sq/a` stops at `,` ("hello") without consuming it,
            // and sibling `extra` outside `inner` consumes the remaining ",world".
            let mut sb_sm = SchemaBuilder::new();
            // Single delimited scalar member `a` inside 1-member infix-separated sequence `sq`.
            let sm_a = sb_sm
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        // Delimited scalar child inside 1-member infix-separated sequence.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Stops at the outer-in-scope sequence separator ',' without consuming it.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // 1-member sequence `sq` with infix "," separator (remains active for scalar `a`).
            let sm_sq = sb_sm
                .add_term_with_props(
                    QName::local("sq"),
                    TermKind::Sequence(CompiledSequence { members: vec![sm_a] }),
                    ResolvedProperties {
                        // Infix separator on 1-member sequence remains in-scope during `a`.
                        separator_prop: Some(DfdlProp::Constant(",".into())),
                        separator_position: dfdl_core::schema::types::SeparatorPosition::Infix,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Complex wrapper `inner` around `sq`.
            let sm_inner = sb_sm
                .add_term(
                    QName::local("inner"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("inner"),
                        // Complex element isolating `sq` from `extra`.
                        type_ir: CompiledType::Complex(sm_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Sibling `extra` following `inner` in an unseparated outer sequence.
            let sm_extra = sb_sm
                .add_term_with_props(
                    QName::local("extra"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("extra"),
                        // Trailing sibling outside `inner`'s infix comma scope.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // Consumes remaining unseparated bytes ",world" to EOF.
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            // Unseparated outer sequence `[inner, extra]`.
            let sm_outer_sq = sb_sm
                .add_term(
                    QName::local("outer_sq"),
                    TermKind::Sequence(CompiledSequence {
                        // Two positional members without an outer separator.
                        members: vec![sm_inner, sm_extra],
                    }),
                )
                .unwrap();
            // Root element `r`.
            let sm_rt = sb_sm
                .add_term(
                    QName::local("r"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("r"),
                        // Complex root wrapping `outer_sq`.
                        type_ir: CompiledType::Complex(sm_outer_sq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Compile `scalarElementsExtra` regression schema.
            sb_sm.set_root(sm_rt);
            let sch_sm = sb_sm.build_semantic().unwrap();
            // Act: parse "hello,world".
            let mut r_sm = BitReader::new(
                SliceByteSource::new(b"hello,world"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse document and inspect `inner/a` and `extra`.
            let doc_sm = ParserEngine::new(&sch_sm, &mut r_sm).parse_document().unwrap();
            // Assert: `a` = "hello" and `extra` = ",world".
            let root_kids = &doc_sm.root.as_ref().unwrap().children;
            // Navigate `r` -> `inner` -> `a` and `r` -> `extra`.
            let dfdl_core::infoset::InfosetNode::Element(inner_node) = &root_kids[0];
            let dfdl_core::infoset::InfosetNode::Element(a_node) = &inner_node.children[0];
            let dfdl_core::infoset::InfosetNode::Element(extra_node) = &root_kids[1];
            // Verify `a` stopped before ',' and `extra` retained leading ','.
            assert_eq!(a_node.state, ElementState::Value(DfdlValue::String("hello".into())));
            // Verify `extra` consumed the un-consumed ',' plus "world".
            assert_eq!(
                extra_node.state,
                ElementState::Value(DfdlValue::String(",world".into()))
            );

            // P2-5: UTF-8 multi-byte nilValue under lengthKind="endOfParent" lengthUnits="characters".
            // Ensures nil-value matching measures multi-byte UTF-8 characters (2 bytes for "é")
            // accurately rather than truncating at 1 byte when lengthUnits="characters".
            let mut sb_eop = SchemaBuilder::new();
            let eop_el = sb_eop
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        // Nillable UTF-8 string element `n`.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        // Nillable enables literal nil matching against "é".
                        is_nillable: true,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        // UTF-8 multi-byte character decoding.
                        encoding: EncodingKind::Utf8,
                        // EndOfParent consumes all remaining characters in parent scope.
                        length_kind: LengthKind::EndOfParent,
                        length_units: LengthUnits::Characters,
                        // Match literal nilValue string rather than %ES; or indicator.
                        nil_kind: dfdl_core::schema::types::NilKind::LiteralValue,
                        // 2-byte UTF-8 literal "é" (U+00E9 = [0xC3, 0xA9]).
                        nil_value_prop: Some("é".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Compile EndOfParent UTF-8 nil schema.
            sb_eop.set_root(eop_el);
            let sch_eop = sb_eop.build_semantic().unwrap();
            // Act & Assert: UTF-8 bytes of "é" match nilValue and yield ElementState::Nil.
            let mut r_eop = BitReader::new(
                SliceByteSource::new("é".as_bytes()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Parse 2-byte UTF-8 "é" and verify Nil infoset state.
            let doc_eop = ParserEngine::new(&sch_eop, &mut r_eop).parse_document().unwrap();
            // Confirm root element `n` is marked nilled.
            assert_eq!(doc_eop.root.as_ref().unwrap().state, ElementState::Nil);

            // P2-4: BitReader::reaches_document_eof_after_bytes accurate before consuming bytes.
            // On a 4-byte source "abcd", 3 bytes leaves 1 byte remaining (false), whereas
            // 4 bytes reaches exact document EOF (true) without advancing the cursor.
            let r_eof = BitReader::new(
                SliceByteSource::new(b"abcd"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // 3 bytes from offset 0 leaves byte 3 ('d') unread -> false.
            assert!(!r_eof.reaches_document_eof_after_bytes(3));
            // 4 bytes from offset 0 equals total source length -> true.
            assert!(r_eof.reaches_document_eof_after_bytes(4));
        }
    }

    /// Verifies semantics, type bounds, and error fallback behavior for the ASCII
    /// integer fast path in `ParserEngine::parse_text_value`.
    ///
    /// # Fast-Path Eligibility & Fallback Rules
    ///
    /// `ParserEngine::parse_text_value` accelerates ASCII/UTF-8 base-10 integer
    /// parsing when no custom formatting properties interfere (no pad/trim, no
    /// `textStandardZeroRep`, no grouping/decimal overrides). When an input is
    /// negative on an unsigned type, exceeds the target bit-width range, or uses a
    /// configured `textStandardZeroRep` token (such as `"NIL"`), parsing either
    /// delegates to the full error-reporting path or bypasses the fast path cleanly.
    ///
    /// # Boundary Test Matrix
    ///
    /// ```text
    /// Type            | Input                  | Expected Outcome
    /// ----------------+------------------------+--------------------------------
    /// xs:int          | "42", "0", "-7"        | Int(42), Int(0), Int(-7)
    /// xs:long         | "-9223372036854775808" | Long(i64::MIN)
    /// xs:short        | "-32768"               | Short(i16::MIN)
    /// xs:byte         | "127"                  | Byte(127)
    /// xs:unsignedInt  | "42" / "-1"            | UnsignedInt(42) / Err
    /// xs:unsignedLong | "0"                    | UnsignedLong(0)
    /// xs:unsignedShort| "65535"                | UnsignedShort(65535)
    /// xs:unsignedByte | "255"                  | UnsignedByte(255)
    /// xs:byte         | "200"                  | Err ("out of range")
    /// xs:int + NIL    | "NIL"                  | Int(0) (fast path bypassed)
    /// ```
    ///
    /// # Scenarios Covered
    ///
    /// - Signed fast-path bounds: `Int` (`42`, `0`, `-7`), `Long` (`i64::MIN`),
    ///   `Short` (`i16::MIN`), and `Byte` (`127`).
    /// - Unsigned fast-path bounds: `UnsignedInt` (`42`), `UnsignedLong` (`0`),
    ///   `UnsignedShort` (`65535`), and `UnsignedByte` (`255`).
    /// - Negative rejection on unsigned types (`"-1"` for `xs:unsignedInt`).
    /// - Range overflow fallback (`"200"` for `xs:byte` producing `"out of range"`).
    /// - Bypassing the fast path when `textStandardZeroRep` (here `"NIL"`) is
    ///   configured, yielding `Int(0)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation & Zero Rep)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Integer Derived Types & Value Ranges)
    #[test]
    fn test_ascii_integer_fast_path_semantics_and_errors() {
        use dfdl_core::encoding::EncodingKind;
        use dfdl_core::infoset::InfosetBuilder;
        use dfdl_core::schema::types::LengthKind;

        // Arrange minimal schema with UTF-8 delimited text defaults.
        let mut sb = SchemaBuilder::new();
        // Register root element `n` (1..1, non-nillable, no default value).
        let root = sb
            .add_term(
                QName::local("n"),
                TermKind::Element(CompiledElement {
                    // Element name `n` used in error diagnostics.
                    name: QName::local("n"),
                    // Placeholder root element; parse_text_value below overrides simple type per call.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Standard required scalar cardinality (1..1).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable and non-defaulted so numeric parsing runs directly.
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Compile minimal semantic schema for ParserEngine construction.
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        // Shared InfosetBuilder required by parse_text_value's signature.
        let builder = InfosetBuilder::new();
        // Standard UTF-8 delimited text properties eligible for the ASCII integer fast path.
        let base_props = ResolvedProperties {
            // Text representation in UTF-8 (ASCII subset).
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            // Delimited up to EOF of the input slice.
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };

        // Helper closure invoking parse_text_value on a single UTF-8 slice.
        let parse_scalar = |st: DfdlSimpleType, props: &ResolvedProperties, txt: &str| {
            // Wrap input string bytes in a fresh MSBF/BE BitReader at offset 0.
            let mut r = BitReader::new(
                // Create slice source from UTF-8 text bytes.
                SliceByteSource::new(txt.as_bytes()),
                // MSBF/BigEndian reader defaults for text decoding.
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            // Invoke parse_text_value with no explicit length override (delimited/EOF).
            ParserEngine::new(&schema, &mut r).parse_text_value(st, props, None, &builder, None)
        };

        // Assert signed integer fast-path conversions including exact minima/maxima.
        // Basic positive, zero, and negative 32-bit signed integers.
        // Positive 32-bit integer "42" -> Int(42).
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "42").unwrap(), DfdlValue::Int(42));
        // Zero literal "0" parses to Int(0).
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "0").unwrap(), DfdlValue::Int(0));
        // Leading '-' parses negative 32-bit Int(-7).
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &base_props, "-7").unwrap(), DfdlValue::Int(-7));
        // Signed 64-bit minimum (-2^63), 16-bit minimum (-2^15), and 8-bit maximum (+127).
        assert_eq!(parse_scalar(DfdlSimpleType::Long, &base_props, "-9223372036854775808").unwrap(), DfdlValue::Long(i64::MIN));
        // Exact 16-bit signed minimum (-32768 == i16::MIN).
        assert_eq!(parse_scalar(DfdlSimpleType::Short, &base_props, "-32768").unwrap(), DfdlValue::Short(i16::MIN));
        // Exact 8-bit signed maximum (127 == i8::MAX).
        assert_eq!(parse_scalar(DfdlSimpleType::Byte, &base_props, "127").unwrap(), DfdlValue::Byte(127));
        // Assert unsigned integer fast-path conversions including upper bounds.
        // Unsigned 32-bit, 64-bit zero, 16-bit max (u16::MAX), and 8-bit max (u8::MAX).
        // Positive 32-bit unsigned integer "42" -> UnsignedInt(42).
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedInt, &base_props, "42").unwrap(), DfdlValue::UnsignedInt(42));
        // Unsigned 64-bit lower bound (0).
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedLong, &base_props, "0").unwrap(), DfdlValue::UnsignedLong(0));
        // Unsigned 16-bit upper bound (65535 == u16::MAX).
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedShort, &base_props, "65535").unwrap(), DfdlValue::UnsignedShort(65535));
        // Unsigned 8-bit upper bound (255 == u8::MAX).
        assert_eq!(parse_scalar(DfdlSimpleType::UnsignedByte, &base_props, "255").unwrap(), DfdlValue::UnsignedByte(255));

        // Negative rejected on unsigned & overflow falls back to standard error path.
        // UnsignedInt must reject "-1" (unlike "-0").
        assert!(parse_scalar(DfdlSimpleType::UnsignedInt, &base_props, "-1").is_err());
        // Byte range is -128..=127, so "200" delegates to standard diagnostics containing "out of range".
        let ovf = parse_scalar(DfdlSimpleType::Byte, &base_props, "200").unwrap_err();
        // Verify standard out-of-range diagnostic message is preserved.
        assert!(ovf.to_string().contains("out of range"));

        // textStandardZeroRep="NIL" bypasses ASCII fast path when configured (DFDL 1.0 §13.6).
        // Non-digit literal "NIL" is recognized by the general text number parser as Int(0).
        let mut z_props = base_props.clone();
        // Configure textStandardZeroRep="NIL" so fast path is skipped in favor of zero-rep matching.
        z_props.text_number_extras_mut().text_standard_zero_rep = Some("NIL".into());
        // Verify "NIL" parses to Int(0).
        assert_eq!(parse_scalar(DfdlSimpleType::Int, &z_props, "NIL").unwrap(), DfdlValue::Int(0));
    }
